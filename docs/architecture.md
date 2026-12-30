# Architecture

How FerroScreen is put together: the pieces on the screen's box, how a request travels from the kiosk browser to
FerroSpot, the integration options that were weighed, and what lives in FerroSpot versus this repo. It comes from the
concept in [#1](https://github.com/gx1400/FerroScreen/issues/1) and decisions 1–10 in [decisions.md](decisions.md).
The requirements are in [requirements.md](requirements.md) and the security model in [security.md](security.md).

`#N` is an issue in this repo, `gx1400/FerroSpot#N` a FerroSpot issue; bare numbers that follow a FerroSpot issue in
the same list, and every number in the FerroSpot column of "What lives where", are FerroSpot's too. "decision N"
without a link is FerroSpot's.
Parts marked *to build* aren't on `main` yet; the state is against `main` at 86db5fc.

## In short

A kiosk browser (Chromium on Wayland) shows FerroSpot's `/screen` route through `ferroscreend`, a small Rust helper on
the screen's box (decisions 2 and 3). The helper is a loopback reverse proxy that adds the screen's scoped API key to
every request, the event stream included, so the key never reaches the browser. It also does what a browser can't:
backlight and blanking, wake on a call, the "can't reach FerroSpot" page, pairing, the optional PIN, and the host
actions of the System tier (decision 8). FerroScreen talks to FerroSpot only through FerroSpot's HTTP API, its typed
SSE stream and a scoped key (decision 1).

## The pieces

```
 ┌──────────── screen box (Pi 4/5, or the hotspot itself) ──────────────────────┐
 │  greetd auto-login → labwc (Wayland), user "ferroscreen"                     │
 │   └─ Chromium full screen on http://127.0.0.1:7391/screen                    │
 │          │ one origin: the page, /api/*, /_ferroscreen/v1/*                  │
 │          ▼                                                                   │
 │   ferroscreend (Rust)                                                        │
 │     proxy listener 127.0.0.1:7391                                            │
 │       • request gate: peer, Host, Origin, canonical path, deny list          │
 │       • reverse proxy → upstream, sets Authorization: Bearer <screen key>    │
 │         (drops the browser's Authorization and Cookie, and Set-Cookie)       │
 │       • /_ferroscreen/v1: info, screen, backlight, night, events             │
 │     own stream subscription → wake on a call, kiosk watchdog                 │
 │     display: sysfs backlight or wlopm, blanking, night schedule              │
 │     built-in pages: can't reach FerroSpot, unpaired                          │
 │     helper-owned origin (second loopback listener, proxies nothing):         │
 │       host restart and power-off, updates, Wi-Fi, PIN keypad, pairing,       │
 │       FerroSpot address                                                      │
 │   key file /var/lib/ferroscreen/key (0600) or systemd credential             │
 └───────────────────────────────────┬──────────────────────────────────────────┘
                                     │ HTTP(S): REST + typed SSE (decision 44)
                                     ▼
          FerroSpot (127.0.0.1:8080, a hotspot on the LAN, or a hub)
          /screen route (gx1400/FerroSpot#240) · scoped keys and the Screen preset
          (gx1400/FerroSpot#183, #243, #244) · link control (#241) · modes (#41)
          · service restarts and logs (#618) · names in events (#245)
```

| Piece | What it does | Where | State |
|---|---|---|---|
| greetd + labwc session | Auto-login at boot, no key bindings out of the kiosk, rotation and touch mapping (decision 6) | `session/` | On `main` (#14; #21 in part). Restart after labwc exits: #50. cage alternative: #15 |
| Chromium | Shows `/screen` full screen; reaches only the helper's origins (FS-SR-20) | `session/bin/ferroscreen-kiosk`, `session/chromium/ferroscreen.json` | Launcher (#14) and policy lockdown (#16) on `main`; installed by #17 |
| `ferroscreend` config and key | Reads `ferroscreen.toml` and the key file, refuses a world-readable key | `crates/ferroscreend` | On `main` (#9, [config.md](config.md)). Writing the key: #25 |
| Request gate | The five checks before anything is forwarded | `gate.rs` | On `main` (#10, [proxy.md](proxy.md)); a request that passes gets `404` for now |
| Reverse proxy | Forwards to the upstream with the key, SSE passed through | `crates/ferroscreend` | To build (#10) |
| Local API `/_ferroscreen/v1` | Brightness, screen on/off, night mode and helper events for the page | `crates/ferroscreend` | Built (#11, [local-api.md](local-api.md)); screen off waits for #19 |
| Display backends | sysfs backlight, or `wlopm` for HDMI | `display.rs`, `udev/` | On `main` (#18). Blanking and wake: #19. Night mode: #20 |
| Own stream subscription | Wakes the screen on a call; reloads a dead page | `crates/ferroscreend` | To build (#13) |
| Built-in pages | "Can't reach FerroSpot" and "This screen was unpaired" | `crates/ferroscreend` | "Can't reach the hotspot" built ([proxy.md](proxy.md#the-fallback-page)); unpaired page to build (#12) |
| Helper-owned origin | Host actions, Wi-Fi, PIN keypad, pairing, the FerroSpot address | `crates/ferroscreend` | To build (#37, #38, #39, #26, #24, #23) |
| Installer | Puts the files in place, adds and removes the privileged pieces (decision 9) | `install/` | To build (#17) |

## The request flows

### A proxied request

Every page load, API call and the event stream take the same path.

```mermaid
sequenceDiagram
    participant B as Chromium
    participant H as ferroscreend :7391
    participant F as FerroSpot
    B->>H: GET /api/v1/... (no key)
    H->>H: gate: loopback peer, Host, Origin, canonical path, deny list
    alt refused
        H-->>B: 400/403 JSON, nothing sent upstream
    else passed
        H->>F: same path, Authorization: Bearer <screen key>
        F->>F: scopes and audit for the key
        F-->>H: response
        H-->>B: response, without Set-Cookie
    end
```

1. Chromium sends the request to `127.0.0.1:7391`, the only address it knows. It holds no key and no cookie.
2. The gate checks the peer, `Host`, `Origin` and `Sec-Fetch-Site`, the path's canonical form and the deny list, in
   that order ([proxy.md](proxy.md), FS-SR-7, 8, 10). A refusal answers with a fixed JSON body and sends nothing
   upstream.
3. The proxy removes `Authorization`, `Proxy-Authorization` and `Cookie`, sets its own `Authorization` with the key,
   and forwards the path it matched, unchanged, to the configured upstream only. It follows no redirect, checks the
   certificate on `https`, and forwards no `CONNECT` or upgrade (FS-SR-3, 4, 9).
4. FerroSpot decides what the key may do: its scopes and the Screen preset (gx1400/FerroSpot#244, its SR-19) are the
   first control, the deny list the second. FerroSpot audits the action under the screen's key.
5. The response goes back with `Set-Cookie` and hop-by-hop headers removed.

The browser sees one same-origin app, so no CORS is needed, even for a remote FerroSpot (gx1400/FerroSpot#246).

### The live stream

The page opens `EventSource` on `/api/v1/stream` through the proxy, which can't send headers itself: that is why the
key lives in the helper (decision 3). The proxy passes the stream through without a time limit and without buffering.
On a drop the page reconnects with `Last-Event-ID` and catches up; a FerroSpot restart (new boot id) gives a fresh
snapshot (FS-NFR-8, decision 44). Separately, the helper keeps its own subscription to wake the screen on a call
(FS-FR-20) and to reload the page if its stream has been dead for over 60 s (FS-NFR-7, #13).

### Screen controls

Brightness, *Screen off now* and night mode (FS-FR-9) are calls from the page to `/_ferroscreen/v1` on the same
listener. They are answered by the helper and never forwarded. A change needs the listener's own `Origin` and the
custom header, and nothing there touches the key, the upstream, the PIN, the network or the host (FS-SR-13, #11). The
helper writes the sysfs backlight or calls `wlopm`; a blanked screen always wakes on a touch or key (FS-SR-14).

### Host actions (System tier)

Host restart and power-off, updates and Wi-Fi (FS-FR-28 to 30) never go through the proxied page. The page only links
to the helper-owned origin, a second loopback listener that serves the helper's own pages and proxies nothing
(FS-SR-15):

1. The operator taps *Restart* on `/screen`; the page navigates to the helper-owned origin.
2. That page asks for confirmation (and the PIN, if set, on a keypad the helper draws, FS-FR-10).
3. The confirmation carries a one-time token, valid 30 s, for that one action (FS-SR-16).
4. The helper starts the action through one polkit rule for that action, which the installer added (FS-NFR-6,
   FS-SR-17). No value from the request reaches a command line.

Wi-Fi works when FerroSpot can't be reached, because none of it goes upstream (FS-FR-30). Which user holds the polkit
rules (the session user, or a separate service user) is open decision 1 in [security.md](security.md); it has to be
settled before #37 is built.

### When things go wrong

| Situation | What the screen shows | Requirement |
|---|---|---|
| FerroSpot unreachable (DNS, network, wrong address, TLS failure) | The helper's "can't reach FerroSpot" page, with the reason and the address; nothing sent | FS-FR-24, FS-SR-4, #12 |
| Stream quiet or dropped | Stale, then Offline with the time of last contact, on the page | FS-FR-24 |
| `401` from FerroSpot | The helper deletes the key and shows "This screen was unpaired" | FS-NFR-10, FS-SR-5, #12 |
| A refused route | The fixed JSON refusal; the page shows it in place | FS-FR-11, [proxy.md](proxy.md) |

### First boot and pairing

With no FerroSpot address set, the helper's setup page shows the screen's own address and asks for FerroSpot's, or
finds `127.0.0.1:8080` (FS-FR-25, #23). It then runs FerroSpot's "Pair a screen" device-code flow: the screen shows a
code and QR, the owner approves it on a phone, and the key from the last poll goes straight into the key file
(gx1400/FerroSpot#244, #24, #25, FS-SR-6). Changing the address later deletes the key, and the screen pairs again
(FS-SR-3). Keys last 90 days and renew themselves while paired and in use (decision 8).

## Integration options compared

From #1. Option (a) is the transport, (d) is the v1 UI on top of it (decisions 1 and 2).

| | (a) HTTP API + typed SSE + scoped key | (b) MQTT directly | (c) WebSocket JSON-RPC (Moonraker-style) | (d) Kiosk browser on FerroSpot's `/screen` | (e) Native toolkit app |
|---|---|---|---|---|---|
| **What it is** | The client reads `GET /api/v1/stream` (decision 44) and REST, and acts through REST with a Screen key (gx1400/FerroSpot#183, #244) | The client subscribes to the G4KLX programs' MQTT topics on FerroSpot's broker | A new two-way RPC endpoint | Chromium on Wayland shows a FerroSpot page; (a) underneath | GTK, Qt/QML, Flutter, or Rust Slint/egui; (a) underneath |
| **Server work** | None beyond gx1400/FerroSpot#146, #183 and the small prerequisites | Opening the broker | A new protocol, auth path and tests | A route (gx1400/FerroSpot#240) | None beyond (a) |
| **Auth and audit** | FerroSpot's scopes and audit for every action | **Bypassed**: the broker's ACL is per program, not per person | Scopes re-implemented | As (a) | As (a) |
| **Security** | Good | **Poor**: the broker is loopback-only and ACL'd by design (decisions 16 and 43); a remote screen would need it on the network | OK once built | Good, with the key in the helper | Good |
| **Coupling** | Public, versioned API | Internal topics and upstream JSON, which change with G4KLX pins | Its own API | Lowest: the UI ships with the server | API only |
| **Live updates** | Push, replay on reconnect | Push | Push | Push | Push |
| **Remote screen or hub** | Yes, as hub federation (decision 32) | No: a hub never has broker access | Yes | Yes | Yes |
| **UI cost** | (transport) | (transport) | (transport) | **Lowest**: reuses FerroSpot's React UI, tokens, device classes, demo, i18n and tests | **Highest**: a second UI codebase |
| **RAM on the screen box** | — | — | — | Higher: Chromium about 300–500 MB (estimate) | Lower: tens of MB for Slint/Rust, 100 MB or more for GTK or Qt (estimates) |
| **Small boards, SPI panels** | — | — | — | No (Zero 2 W unusable) | Possible (Slint and Qt have KMS/DRM backends) |
| **Verdict** | **Use**, the transport | **Reject** | **Reject**: SSE is the recorded transport (decision 44) | **Use** for v1 | **Later**, Phase B, only if (d) is too heavy (#31) |

Why (a) with (d):

1. **One protocol.** The web UI and hubs already use the HTTP API and the stream (decision 32); a screen is one more
   client of it.
2. **FerroSpot's security model applies as it is.** A screen key has scopes, expiry, a source limit, revocation and
   audit. MQTT would bypass all of that.
3. **The key never reaches the browser.** The helper adds it, which also removes the need for CORS.
4. **The cheapest UI, kept in step.** `/screen` is a FerroSpot route, so it can't fall behind the API it calls.
5. **The host-OS part belongs outside FerroSpot's container.** Backlight, blanking, auto-login, the compositor,
   rotation, touch mapping and `config.txt` live on the host; that is this repo.
6. **Room for Phase B.** A native client could use the same key, API and stream later, with no server change (#31).
   A WPE WebKit / `cog` measurement against Chromium is #32.

## What lives where

| In FerroSpot (gx1400/FerroSpot) | In FerroScreen (this repo) |
|---|---|
| The `/screen` UI: layouts from 480×320 to 4K, touch and keyboard, idle clock, night theme, radio switcher (#240) | The kiosk session: greetd, labwc (or cage), the Chromium launcher and policy (`session/`) |
| The HTTP API and typed stream, names in events (#146, #245) | `ferroscreend`: the request gate, the reverse proxy with the key, the local API |
| Scoped keys, the Screen preset, per-screen tier choice, pairing approval and revocation (#183, #243, #244) | The pairing client and the key file (#24, #25) |
| **Status and Operate tiers:** link control, mode pause and resume (#241, #41) | Display power: backlight, blanking, wake on call, night schedule (#18 to #20) |
| **System tier, FerroSpot side:** service restarts and logs (#112, #618) | **System tier, host side:** host restart and power-off, updates, Wi-Fi and network, on the screen's own box (#37, #38, #39) |
| Docs for remote screens and API clients (#246) | The installer, udev rule, polkit rules, display notes (`install/`, `udev/`, `displays/`) |

FerroSpot has no host API: host restart, power-off, updates and Wi-Fi come only from a FerroScreen helper on its own
box (decision 8, team decision 6; gx1400/FerroSpot#617, option A). A screen on a separate box therefore restarts its
own box, not the hotspot's. Whatever the key allows, a screen never creates accounts or API keys, shows or changes
secrets, or touches RF settings, firmware or backups (FS-FR-11); FerroSpot refuses those to a screen key and the
helper's deny list refuses them again.

## Where it runs

- **Same box** (the reference setup, decision 7): FerroSpot's container and FerroScreen on one Pi 4/5, `upstream` is
  `http://127.0.0.1:8080`, and the key is limited to loopback by default (decision 8, team decision 4).
- **Separate box:** a Pi or any Wayland Linux box on the LAN, pointed at a hotspot or a hub. The traffic crosses the
  LAN; whether plain HTTP is allowed there is open decision 2 in [security.md](security.md). With a hub, the screen
  switches between radios or is pinned to one (FS-FR-23).

Everything on the box runs as the unprivileged `ferroscreen` user; the only privileged pieces are the installer step,
the backlight udev rule and one polkit rule per host action (FS-NFR-6). Nothing FerroScreen installs listens on the
LAN (FS-SR-7), and the box opens no connection of its own beyond the upstream and an update check the operator
presses (FS-NFR-11, FS-SR-23).
