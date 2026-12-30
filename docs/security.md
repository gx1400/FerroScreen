# Security model

What FerroScreen protects, from whom, and the security requirements (FS-SR-n) that issues, PRs and reviews cite. FerroSpot's own model is in gx1400/FerroSpot `docs/security.md`; its SR-19 says what a screen key may do on the FerroSpot side. FS-NFR-16 points here.

A paired screen is an operator's seat (maintainer decision on #4, 2026-12-22): whoever can touch it may link, unlink, switch modes, restart services, restart or power off the box, update it and change its Wi-Fi. That is accepted and not a finding. The model is about everyone and everything else.

## What is protected

| Asset | Where it lives | Why it matters |
|---|---|---|
| The screen key | `/var/lib/ferroscreen/key` (0600) or the systemd credential `screen-key`; in `ferroscreend`'s memory | Status, Operate and System scopes on the hotspot for up to 90 days. For a remote screen it works from the LAN unless the admin set a source limit |
| The pairing exchange | the request id and poll secret in memory; the short code on the screen | Whoever completes it gets a key |
| The PIN hash | a file of its own (FS-SR-18) | A 4 to 8 digit PIN can be guessed offline from its hash in minutes |
| A Wi-Fi passphrase in transit | typed on a helper page, handed to NetworkManager (#38) | Access to the owner's network |
| The host rights | polkit rules for restart, power-off, the update unit, Wi-Fi (#37 to #39) | Taking the hotspot off the air, or off the network |
| The kiosk session | auto-login user `ferroscreen`, labwc, Chromium | A way out of the kiosk is a shell as the user that holds the key and the host rights |
| What the box installs | the release binary, the installer, OS packages | Code on every screen |

## Who might attack, and from where

| Actor | Starts with | Wants |
|---|---|---|
| B1 A person at the screen who is not the operator (the club counter, US-7) | touch, and on the reference setup a keyboard and mouse (#3); the USB ports | past the PIN; out of the kiosk to a shell; the key |
| B2 The page itself: a wrong or hostile upstream, or text from the air that reaches the page as markup | script running in the proxy's origin, with every proxied call the key allows | the key, the PIN, a host action, the Wi-Fi passphrase; a way out of the browser |
| B3 A web page in another browser on the same box (desktop installs), including DNS rebinding | requests to `127.0.0.1:7391` | to use the proxy's key without holding it |
| B4 A device on the LAN | the screen box's address; for a remote screen, the traffic between helper and hotspot | the key off the wire; to pass as the hotspot; to get its own pairing approved |
| B5 Another local user or process on the box | loopback, and any world-readable file | the key, or to act through the proxy |
| B6 A tampered release, installer, dependency or OS mirror | what the box downloads | code as `ferroscreen`, or as root in the update unit |

Not modelled: someone with the SD card in hand, or with a shell as `ferroscreen` or root. They own the screen and its key. The answer is *Revoke* in FerroSpot (gx1400/FerroSpot#244) and physical care.

Accepted, and said plainly:
- **B5 is an operator.** The proxy can't tell the kiosk browser from another local process: both arrive from loopback, and a process can send any `Origin` it likes. On a dedicated screen box nobody else has an account. FerroScreen is not for a shared multi-user PC.
- **The browser and the helper run as the same user** (#14: both are user units of `ferroscreen`, because the helper needs the Wayland socket for `wlopm` and the user bus for the kiosk watchdog). So code that escapes Chromium's sandbox reads the key file. FS-NFR-10's "read only by `ferroscreend`" holds against other users, not against that. See decision point 1 for the host rights.
- **The PIN is a deterrent** (#26), not an access control against someone with a keyboard and time.

## Entry points

| Entry point | Main threats | Controls | Open |
|---|---|---|---|
| The proxy listener `127.0.0.1:7391` (#10) | B3 riding the key; B2 reaching refused routes with an encoded path; the key sent to the wrong server; request smuggling | FS-SR-3, 7 to 12 | not built; the loopback bind is on `main` |
| The local API `/_ferroscreen/v1` (#11) | B2 or B3 darkening the screen for good, or reaching more than screen controls | FS-SR-8, 13, 14 | `info`, `night`, `backlight`, `screen` (read it, turn it on) and the `events` stream are on `main` ([local-api.md](local-api.md)). Turning the screen off is refused until the wake after a screen-off (#19) is built, so the page can't darken it for good. The page heartbeat is not built |
| The helper-owned origin (#37 to #39, #26, #23, #24) | B2 starting a host action, reading the PIN, framing a confirmation page, re-pointing the screen | FS-SR-15 to 19 | not built; decision point 1 |
| The key file and pairing (#24, #25) | B5 reading it; a leak into a log, a response or a URL; a hostile server answering the pairing | FS-SR-1 to 6 | reading, the mode check, the atomic write and reload on change are on `main` (#25); pairing, which calls the write, is not built |
| The link to a remote hotspot (#3) | B4 reading the key on plain HTTP; a fake hotspot | FS-SR-3, 4; FerroSpot SR-19's source limit | decision point 2 |
| The kiosk session (#14, #16) | B1 leaving the browser or the session; B2 opening `file:` or an outside site; Chromium phoning home | FS-SR-20 to 23 | session files (#14) and browser policy (#16) built and tested in CI; not yet checked on hardware; installer part (#17) not built |
| Install and updates (#17, #29, #39) | B6 | FS-SR-24, 25 | not built; CI has cargo-deny and gitleaks |

**What a compromised screen can reach.** If the page is hostile (B2): everything the key's scopes allow on the hotspot, since that is what the page is for, plus screen on/off, brightness and night mode. Not the key, not a refused route (FS-SR-10), not a host action, the PIN or Wi-Fi (FS-SR-15). If the box itself is taken (a shell as `ferroscreen`): the key, so everything in FerroSpot's Screen preset until the admin revokes it, and the host rights of that box. Never, in either case: accounts, API keys, secrets, settings, RF, backups or firmware, because FerroSpot refuses them to a screen key (SR-19) whatever the proxy does.

## Security requirements

"Where" names the issues that must meet the line. State is against `main` at 247fd28.

| ID | Requirement | Where | State |
|---|---|---|---|
| **The key** | | | |
| FS-SR-1 | The key is stored only in the key file or the systemd credential. The file is 0600, owned by the helper's user, in a directory only that user can enter. It is created with that mode (never created wider and narrowed after) and replaced atomically. A key file that anyone else can read is not used, and the helper says which file and why. | #25, #24 | Met in `key.rs`, tested: the mode check on read (and the daemon refuses to start on it, as `--check-config` in `ExecStartPre` does); `key::store` creates the temp file 0600, fsyncs, renames and fsyncs the directory, and refuses a directory others can enter; the key is read again when the file changes. Calling `store` from pairing: #24. Creating `/var/lib/ferroscreen` 0700: the installer (#17) |
| FS-SR-2 | The key leaves the helper only as the `Authorization` header of a request to the upstream. It is never in a response to the browser (including `info`, error and fallback pages), a log line, a URL, an environment variable, a command line or a debug print. Memory holding it is zeroized on drop. | #25, #10, #11 | Met for what is built: `Debug` is redacted, the config refuses a key in the file, and every copy the helper makes is zeroized on drop (hyper's copy in the outgoing header is not, see `docs/proxy.md`). `tests/proxy.rs` checks every answer (`info` and error answers included) and the whole suite's TRACE log for the key; `tests/cli.rs` checks the daemon's output. The unreachable page (#12) meets it: `tests/proxy.rs` checks its answers for the key too. The unpaired page (#12) and pairing (#24) must keep to it |
| FS-SR-3 | The key belongs to the upstream it was paired with. It is sent only to that scheme, host and port. The helper follows no redirect; a `3xx` goes back to the browser as it is. Changing `upstream` (setup re-entry in #23, or the config file) deletes the key, and the screen pairs again. | #10, #23, #24 | To build. #23 doesn't say this yet |
| FS-SR-4 | For an `https` upstream the certificate is always checked, against the system roots or the pinned CA. No setting turns the check off. A TLS failure shows the fallback page with the reason and sends nothing. | #10 | Met: `tls.rs`, `proxy.rs`, tested. A page load gets the fallback page with class `tls` (`fallback.rs`, #12, tested) |
| FS-SR-5 | A key always expires. Renewal starts from the stored key, can't change its scopes or source limit (FerroSpot SR-19) and swaps the file atomically. On `401` from the upstream the helper deletes the key and shows the unpaired page. There is no setting for a key that never expires. | #24 | To build (needs gx1400/FerroSpot#244) |
| FS-SR-6 | The pairing request id, its poll secret and the short code are held in memory only, never logged, and dropped when the pairing ends either way. The QR code's address is built from the configured upstream, never from a field in the upstream's answer. The key from the last poll goes straight to FS-SR-1's storage. | #24 | To build |
| **The proxy** | | | |
| FS-SR-7 | Every listener the helper opens binds a loopback address and refuses a peer that isn't loopback. Nothing FerroScreen installs listens on the LAN. | #9, #10, #37 | Bind: met (`config.rs`, `lib.rs::bind`, tested). Peer check: to build |
| FS-SR-8 | Before anything else, each listener refuses a request whose `Host` is not its own literal address and port, and a request from another origin: an `Origin` other than its own, or a `Sec-Fetch-Site` of `cross-site` or `same-site`. The one exception is a top-level page load by `GET` (`Sec-Fetch-Mode: navigate`), so the helper's two origins can link to each other; no `GET` changes anything. This runs before the key is added. It stops another browser's pages and DNS rebinding (B3); it doesn't stop a local process (B5, accepted). | #10, #11 | To build |
| FS-SR-9 | The browser never holds anything FerroSpot would accept. Going up, the proxy removes `Authorization`, `Proxy-Authorization` and `Cookie` and sets its own `Authorization`; coming down, it removes `Set-Cookie`. It forwards no `CONNECT` and no protocol upgrade, and strips hop-by-hop headers both ways. | #10 | To build |
| FS-SR-10 | The deny list holds whatever the key allows. It is matched on the normalised path (percent-decoding, `.` and `..` segments, repeated slashes, case as FerroSpot treats it), relative to the upstream's base path, and the path sent upstream is the one that was matched. A path that isn't in canonical form is refused with `400`. A refused request sends nothing upstream. The list in `docs/` is checked against the list in code. | #10, #26 | To build |
| FS-SR-11 | What the page can hold open or queue in the helper is bounded: body and header sizes, connections, event streams, and time limits on every upstream call except the stream. Hitting a bound gives an error, not a slow helper (FS-NFR-2's 20 MiB). | #10, #11 | Met (`proxy::Limits`, `conn.rs`, `local_api::MAX_STREAMS`, tested; request headers at hyper's default, see `docs/proxy.md`). Memory under load: not measured |
| FS-SR-12 | Nothing from the upstream or from the air becomes markup or a log injection in the helper's own output. Helper pages escape every value they didn't write themselves (the upstream address, a caller, an error reason) and never show an upstream body. Log lines carry no request headers, query strings or bodies, and strip control characters. | #10, #12, #13 | Logs: stated in `docs/config.md`, nothing to log yet. Pages: the unreachable page is built (`fallback.rs`: values set as text from an escaped JSON block, no upstream body; a test per class checks the stub's words don't appear); the unpaired page is #12 part B |
| **The local API and the helper-owned origin** | | | |
| FS-SR-13 | On the proxy listener, `/_ferroscreen/v1` offers only what the proxied page may do: `info`, `screen`, `backlight`, `night`, `events` and the page heartbeat. Nothing there reads or changes the key, the upstream, the PIN, the network or the host. Changes need the listener's own `Origin` and the custom header. | #11 | Met for `info`, `screen`, `backlight`, `night` and `events` (`local_api.rs`, tested). The page heartbeat: to build |
| FS-SR-14 | The page can't make the screen unusable. Brightness has a floor, values are range-checked, and a blanked screen wakes on any touch or key whatever the page last asked for. | #11, #18, #19 | To build |
| FS-SR-15 | Everything else the helper does for a person (host restart and power-off, updates, Wi-Fi, PIN entry, pairing, changing the upstream) answers only on a **helper-owned origin**: a second loopback listener that proxies nothing and serves only the helper's embedded pages. Every change needs an exact `Origin` match (FS-SR-8). The listener sends no CORS headers, sets and reads no cookies (cookies are shared between ports on one host, so the proxied page would see them), and every page forbids framing (`frame-ancestors 'none'`). The proxied page may link to these pages; it can't call them. | #37, #38, #39, #26, #23, #24; #11 must not add them | To build. Decided by the team on #4 (2026-12-22, point 3). It widens that decision to pairing and the upstream change: decision point 3 |
| FS-SR-16 | Host restart, power-off and updates act only on a second call carrying a one-time token: issued on the helper-owned origin, valid 30 s, single use, tied to the one action. | #37, #39 | To build |
| FS-SR-17 | The helper is never root and has no sudo rule, setuid file or capability. Each host right is one polkit rule for one named action or unit, added and removed by the installer. No value from a request reaches a command line, a unit name or a D-Bus argument, except the Wi-Fi name and passphrase handed to NetworkManager. | #37, #38, #39, #17 | To build. Which user holds the rules: decision point 1 |
| FS-SR-18 | The PIN's Argon2id hash is in a 0600 file of its own, not in `ferroscreen.toml`. The PIN and the hash are never logged or returned. The keypad is drawn on the helper-owned origin. The unlocked state lives in the helper's memory. Wrong tries back off for the whole screen, not per connection, and the count survives a helper restart. The lock is enforced in the helper for proxied routes and helper endpoints alike; reads are never locked. | #26 | To build. #26's text says the hash is in the config: to change |
| FS-SR-19 | A Wi-Fi passphrase goes to NetworkManager and nowhere else: not shown back, not logged, not in a response or the event stream. | #38 | To build |
| **The kiosk** | | | |
| FS-SR-20 | The browser loads the helper's two origins and nothing else. Blocked by a managed policy the kiosk user can't write: every other URL including `file:`, `chrome:`, `view-source:` and `javascript:` typed or linked; developer tools; downloads; file dialogs; printing; new windows; outside protocol handlers; extensions; sign-in and sync. | #16 | Policy file built (`session/chromium/ferroscreen.json`, values pinned by `session/tests/chromium-policy.bats`); it also keeps what the page loads on the box, through a proxy setting whose bypass names only `127.0.0.1:7391`, so other loopback ports aren't reachable either (seen in Chromium 156). Open: the allowlist and the bypass name only `:7391`, the second origin needs an entry in both when that listener is built; a second window opened on a tap isn't stopped by policy; the installer (#17) must make the file root-owned; not yet seen on hardware |
| FS-SR-21 | Chromium keeps its sandbox. The unit never passes `--no-sandbox`, `--disable-web-security` or a remote debugging port. A test reads the unit and policy files for these. | #14, #16 | Built: `session/tests/kiosk.bats` pins the launcher's flag list and refuses these switches, `session-files.bats` checks the unit and every session file, `chromium-policy.bats` checks `DeveloperToolsAvailability` and `RemoteDebuggingAllowed`. The sandbox itself running on hardware: to check |
| FS-SR-22 | There is no way from the keyboard, mouse or touch to a shell or another program: no compositor binding exits, launches or switches consoles. If the browser stops it is started again; if the compositor stops, the login ends and starts again, and never leaves a shell on the console. The kiosk user has a locked password and no sudo. | #14, #16, #17 | To build |
| FS-SR-23 | The box opens no connection of its own. The helper talks to the upstream, and to an update source only when someone presses *Check*; Chromium talks to the helper only. The 10-minute capture in #16 is the test. | #16, #39 | Chromium's part built: the policy, and `session/tests/outbound-check.sh` as the test; it passed for 10 minutes in a container (`session/README.md`). The capture on the reference hardware and the helper's update source (#39): to do |
| **Install and updates** | | | |
| FS-SR-24 | The installer checks the checksum and the attestation of what it downloads before running or installing it, over HTTPS. It never enables SSH, opens a port or changes the firewall. Uninstall removes every polkit rule, unit and policy file it added. | #17, #29 | To build |
| FS-SR-25 | An update from the screen runs a fixed command in a unit the installer shipped and verifies FerroScreen's own download the same way. Dependencies are scanned in CI. | #39, #7 | cargo-deny and gitleaks: in CI (PR #34; I didn't check action pinning). The rest: to build |

## What a review checks

A "no" or "not sure" on a PR that touches the area is a requested change citing the FS-SR.

1. A new place the key, a pairing value, the PIN or a passphrase is held or passed: it can't reach a response, a log, a URL or the browser, and a test greps for it. (FS-SR-2, 6, 18, 19)
2. A new outbound request: it goes to the configured upstream only, follows no redirect and checks the certificate. (FS-SR-3, 4, 23)
3. A new route on the proxy listener: it is a proxied path or one of FS-SR-13's six, with the `Host` and `Origin` checks in front. (FS-SR-8, 13)
4. A change to the deny list or the path matcher: a test per row, including an encoded and a non-canonical form, and the docs list still matches. (FS-SR-10)
5. A new helper function that changes something outside the display: it is on the helper-owned origin, with tests that the proxied origin and a framed page are refused. (FS-SR-15, 16)
6. A new host right: one polkit rule, one named action, nothing from the request in the command, and the installer removes it. (FS-SR-17)
7. A new helper page: self-contained, escapes what it shows, no cookies. (FS-SR-12, 15)
8. A change to the unit, session or policy files: the flags test still passes and no new way out of the kiosk appears. (FS-SR-20 to 22)
9. Anything new that the page can hold or queue is bounded, with a test at the bound. (FS-SR-11)
10. A new download: checksum and attestation before use. (FS-SR-24, 25)

## Open decisions

Three points wait on a team decision (fs-pm decides; fs-analyst proposes). The model above refers to them by number.

1. **Who holds the host rights.** Today's design gives the polkit rules to `ferroscreen`, the user Chromium also runs as. Then code that gets out of the browser's sandbox can ask logind or NetworkManager directly, past the PIN and the confirmation token. Options: **(a)** the helper-owned origin for #37 to #39 is a small separate system service under its own user, and the polkit rules name that user; the session helper keeps the proxy, the key and the display. **(b)** Keep one user and write the risk down. I recommend (a): FS-SR-15 already needs a second listener, so the split costs one more unit, and it has to be chosen before #37 is built. It doesn't change #10, #11, #16 or #25. The key stays with the session user in both options.
2. **A remote hotspot on plain HTTP.** The key then crosses the LAN readable (B4). Options: **(a)** allow it, with a notice at pairing and on the paired page, and the docs recommend HTTPS and FerroSpot's source limit; **(b)** refuse to pair over plain HTTP to a non-loopback address unless a config line allows it. I recommend (a) for v0.1, because FerroSpot serves plain HTTP by default and (b) would stop most remote screens at first setup. It isn't in the FS-SR list until decided.
3. **FS-SR-15 goes further than the decision on #4**, which named host actions and the PIN keypad. I added pairing and "change FerroSpot address" (#23, #24): on the proxy's origin a hostile page could re-point the screen or start a pairing. With FS-SR-3 the damage is small (the key is deleted on a change), so this is the cheaper one to drop if it complicates #12 and #23.

Not covered: the Phase B native client (#31), the hub as an upstream, and anything measured on a rig.
