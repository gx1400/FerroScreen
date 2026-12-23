# FerroScreen requirements

This file is the source of truth for FerroScreen's goals and its FS-FR and FS-NFR requirements. They were moved here
from [#1](https://github.com/gx1400/FerroScreen/issues/1) by [#8](https://github.com/gx1400/FerroScreen/issues/8),
with the changes that followed the maintainer's decision on
[#4](https://github.com/gx1400/FerroScreen/issues/4#issuecomment-7955838034) (see
[fs-analyst's change list](https://github.com/gx1400/FerroScreen/issues/1#issuecomment-7956321520) and
[decisions.md](decisions.md)). A change that weakens a requirement needs the maintainer's agreement first, recorded in
`decisions.md` (`AGENTS.md`).

How to read the references:

- `#N` is an issue in this repo; `gx1400/FerroSpot#N` is a FerroSpot issue.
- "decision N" and "NFR-N" without the `FS-` prefix are FerroSpot's (its `docs/decisions.md` and
  `docs/requirements.md`). FerroScreen's own decisions are numbered in [decisions.md](decisions.md).
- `[Sn]` points to the sources at the end of this file, retrieved 2026-12-19.

FerroScreen is a local touchscreen or desktop UI for a FerroSpot hotspot, with KlipperScreen as the use-case
baseline, for a Pi 4 or Pi 5 (or any Linux box) that drives a display instead of running headless. The screen UI
itself is FerroSpot's `/screen` route (gx1400/FerroSpot#240). FerroScreen holds what lives on the host OS: the helper
`ferroscreend`, the Wayland kiosk session, the installer and the display notes.

## Goals

1. A full, glanceable, touch-first UI on a display attached to the box: who's talking, where they are, what we're
   linked to, whether the modem and networks are healthy.
2. **Local control** on the screen, with KlipperScreen as the use-case baseline: link and unlink, change talkgroup or
   room, switch modes, restart services, restart or power off the box, install updates, join Wi-Fi, plus brightness
   and screen off.
3. Works on **DSI** panels (Raspberry Pi Touch Display 2 at 720×1280, the original 7" 800×480, Waveshare and similar
   3.5"–7") and on **HDMI** (small panels up to full monitors).
4. **Touch, mouse or keyboard**, each fully usable on its own.
5. **Responsive** from 480×320 (3.5") through 800×480 / 1024×600 (5"–7") to 1920×1080 and more, portrait or
   landscape.
6. Same box as FerroSpot (Pi 4/5 with a HAT and a screen), or a separate box pointed at a FerroSpot or a hub over the
   LAN.
7. Boots straight into the screen, recovers by itself, needs no keyboard after setup.

## Non-goals

- Replacing the web UI's **settings**: the screen never creates accounts or API keys, never shows or changes secrets
  (BrandMeister key, passwords) and never changes RF settings (frequency, power, callsign, CW ID). Backups and
  firmware stay in the browser too.
- Nextion HMI files, OLEDs, or MMDVM-Display: unchanged (decisions 28 and 43).
- The Pi Zero 2 W as a FerroScreen host (see "Hardware floor").
- Audio, a radio "front panel" (VFO knobs), or running FerroSpot itself; FerroScreen is a client.
- A FerroSpot-run cloud service: a remote screen talks only to the user's own FerroSpot or hub (NFR-3).

## Hardware floor

- **Target:** Raspberry Pi 4 (2 GB or more) and Pi 5, Raspberry Pi OS Trixie (Debian 13), 64-bit; also any
  x86-64/arm64 Linux with a Wayland compositor.
- **Best effort:** Pi 3B+ (1 GB): Chromium is tight; expect slow first paint.
- **Not supported:** **Pi Zero 2 W.** 512 MB of RAM is FerroSpot's floor (NFR-1, decision 22) and already budgeted; a
  Chromium kiosk on a 512 MB Pi is "dreadful, due entirely to swapping" in a field report, which also puts 2 GB as
  about the minimum for Chromium [S9]. The Zero series also has no DSI connector and is listed as incompatible with
  Touch Display 2 [S6]. Zero 2 W hotspots keep the OLED and Nextion paths, or use a FerroScreen on another device (any
  Pi 4/5, an old laptop, or a tablet's browser on `/screen`). A native client (Phase B, #31) could revisit this.

## User stories

| # | As a… | I want to… | So that… |
|---|---|---|---|
| US-1 | ham at the desk | glance at the screen and see who's talking: callsign, name, location, TG/room, RF or network, signal | I don't have to open a browser or squint at a Nextion |
| US-2 | operator | switch the YSF reflector or DMR talkgroup, or unlink, with two taps | I can follow a net without a laptop |
| US-3 | operator | run a parrot test and see my own BER/RSSI on the echo | I know my radio and hotspot are good before calling CQ |
| US-4 | owner | see network and modem health at a glance (logged in, linked, modem OK, CPU temperature) | I notice a failed BrandMeister login or a dead modem immediately |
| US-5 | family member in the shack at night | have the screen go dark (night mode or off) and come back only on a call or a touch | it doesn't light up the room |
| US-6 | anyone | see a big clock with the last caller when nothing's happening | the screen is useful idle and doesn't burn in |
| US-7 | club owner with a screen on a counter | let visitors watch but not unlink or change anything, by leaving Operate and System off for that screen at pairing (gx1400/FerroSpot#244), or by setting the PIN with `links` in its guard list (#26) | nobody can take the repeater-link off the air |
| US-8 | owner with two radios and a hub | point one screen at the hub and swipe between radios, or pin it to one | one screen shows the whole station (decision 32) |
| US-9 | keyboard user (or a rotary encoder mapped to keys) | use every function with arrow keys, Tab, Enter and Escape, with a visible focus ring | the screen works without touch or with an accessibility setup |
| US-10 | owner | pair a new screen by approving a code on my phone | I never type a 50-character key on a 3.5" on-screen keyboard |

## Functional requirements (FS-FR)

### Screens and content

- **FS-FR-1 Now.** The live caller, large: callsign, first name, location (DMR ID database, decision 42), talker alias
  when there is one, target (TG/reflector, with name when known: gx1400/FerroSpot#245), RF/Net, slot, live duration,
  live RSSI/BER. When idle: the last caller in a muted style and "idle for 3 min".
- **FS-FR-2 Activity.** The last calls as large rows (time, callsign, name, target, duration, source), kerchunks left
  out as on the dashboard (decision 38), tap a row for its details.
- **FS-FR-3 Networks.** Each network and link: state (logged in / linking / failed / off), current TG(s) per slot,
  YSF/FCS room, and the controls of FS-FR-8 where allowed.
- **FS-FR-4 Radio.** RX/TX frequency, mode(s), modem state and firmware, colour code and slot, TX/RX activity.
- **FS-FR-5 System.** Services up/down, CPU temperature and load, uptime, FerroSpot version, the screen's own name and
  FerroSpot address, and the actions of FS-FR-27 to FS-FR-30 where the screen has them. No secrets, no config values
  beyond what the dashboard shows anonymously (gx1400/FerroSpot#228).
- **FS-FR-6 Status strip.** Always visible: station callsign, clock, connection pill (Live / Stale / Offline, as
  gx1400/FerroSpot#187), on-air indicator, link summary.
- **FS-FR-7 Idle clock.** After a configurable idle time (default 5 min), a large clock with date, last caller and link
  summary; it dims and shifts a few pixels every minute (burn-in), and any call brings Now back.

### Controls

- **FS-FR-8 Link control.** Link/unlink, change TG or YSF/FCS room from a list (recent and favourites first), parrot
  test (gx1400/FerroSpot#241). Each action asks for confirmation, shows progress and the result in place (no toasts,
  decision 25), and is shown only when the screen's key has `links:control` (gx1400/FerroSpot#243).
- **FS-FR-9 Screen controls.** Brightness slider, *Screen off now*, night mode toggle. Shown only when the local helper
  is present (the page works without it).
- **FS-FR-10 Optional screen PIN.** **Off by default.** When set (in FerroScreen's config), the System tier (FS-FR-27
  to FS-FR-30) and mode switching (FS-FR-26) need a 4–8 digit PIN entered on the screen; wrong PINs are rate-limited.
  The PIN's guard list can add link control (FS-FR-8); its default is `system, modes` (#26). The keypad is drawn by
  the helper, not the proxied page (#36). A deterrent for people in the room, not a replacement for the key's scopes.
- **FS-FR-11 What a screen may do.** Physical access to a paired screen means being the operator. Three tiers, all on
  once paired: **Status** (dashboard, Now, health, logs), **Operate** (link and unlink, change talkgroup or reflector,
  switch modes) and **System** (restart services, FerroSpot and system updates, host restart and power-off, Wi-Fi and
  network). Each tier can be unticked per screen at pairing (gx1400/FerroSpot#244). **Never on a screen, whatever the
  key allows:** creating accounts or API keys, viewing or changing secrets, RF settings (frequency, power, callsign,
  CW ID), firmware flashing and backups. The helper refuses to forward those (#10).
- **FS-FR-26 Mode switching.** Pause and resume a mode from the screen, with confirmation while a call is on the air;
  shown only with `modes:control`. Built by gx1400/FerroSpot#41 and gx1400/FerroSpot#618.
- **FS-FR-27 Service restart.** Restart a FerroSpot service from the System page; shown only with
  `services:restart`. Built by gx1400/FerroSpot#112 and gx1400/FerroSpot#618.
- **FS-FR-28 Host restart and power-off.** Restart or power off the box the screen runs on. Always asks first, and
  says when the hotspot goes off the air or a call is running. Built by #37.
- **FS-FR-29 Updates.** Show installed and available versions of the operating system packages, FerroScreen and (same
  box) FerroSpot; check only on a press; install one or all after confirmation. Built by #39.
- **FS-FR-30 Wi-Fi and network.** Show the network state and address; scan, join and forget Wi-Fi networks. Works
  when FerroSpot can't be reached. Built by #38.
- **FS-FR-31 Logs.** Recent service logs, masked, read-only; shown only with `logs:read`. Built by
  gx1400/FerroSpot#618.

### Input

- **FS-FR-12 Touch.** Every function by touch; targets at least 48 CSS px; swipe between pages and buttons for the same
  thing; long-press never required.
- **FS-FR-13 Mouse.** Every function by mouse; the cursor hides after a few seconds without movement (and is hidden
  entirely on a touch-only setup).
- **FS-FR-14 Keyboard.** Full keyboard navigation: arrows or PageUp/PageDown between pages, Tab/Shift+Tab through
  controls, Enter/Space to activate, Escape to close dialogs, digits for the PIN; a visible focus ring on everything
  (both themes); no keyboard traps. Works with a USB keypad or a rotary encoder that emits key events.
- **FS-FR-15 Text entry.** Typed input on the screen: the optional PIN (built-in numeric keypad), the FerroSpot address
  during setup, and a Wi-Fi name and passphrase (the helper's own on-screen keyboard, #38).

### Layout

- **FS-FR-16 Responsive.** 480×320 (3.5") through 800×480 and 1024×600 (5"–7"), 720×1280 / 1280×720 (Touch Display 2,
  either way round), up to 1920×1080 and 4K. 480×320 is also KlipperScreen's minimum [S15]. The layout picks by
  viewport size **and** aspect ratio; KlipperScreen does the same, switching to a vertical layout when width/height < 1
  [S3].
- **FS-FR-17 Portrait and landscape.** Both are first-class; at 480×320 landscape only one panel at a time, at 1080p
  two or three panels side by side.
- **FS-FR-18 DPI scaling.** Type and spacing scale with viewport (CSS `clamp()`), honour the compositor's scale factor
  (Pi OS supports HiDPI scaling settings [S8]), and a user font-size step (small/medium/large/max, like KlipperScreen's
  `font_size` [S2]).

### Display power

- **FS-FR-19 Blanking.** After an idle time (default 10 min, 0 = never): backlight off (`/sys/class/backlight`) where
  the panel has one, otherwise DPMS off through the compositor (wlr output power management, e.g. `wlopm --off '*'`,
  as in the cited labwc kiosk [S9]).
- **FS-FR-20 Wake.** On a touch, key or mouse movement, and (configurable, default on) on a call start from the
  stream. A wake-touch is swallowed for ~1 s so it can't press the control under the finger (KlipperScreen's
  `screensaver_wake_delay` exists for the same reason [S2]).
- **FS-FR-21 Night mode.** A schedule (e.g. 22:00–07:00) or a toggle: dark low-blue theme, low brightness, optional
  "wake only for calls on these TGs".

### Theme, radios, connection

- **FS-FR-22 Theme from FerroSpot.** The screen uses FerroSpot's tokens (decision 27: RX green / TX red, never colour
  alone, status tones with icon + words), light/dark following FerroSpot, plus the night theme.
- **FS-FR-23 Several radios.** Pointed at a hub, the screen shows the fleet (decision 32): a radio switcher, or pinned
  to one radio with `/r/<radio>/screen`. With one radio the switcher doesn't exist.
- **FS-FR-24 Connection states.** Connecting, Live, Stale (no heartbeat for > 2 intervals, values kept and dashed, as
  gx1400/FerroSpot#187), Offline (with "last contact 12:03" and the FerroSpot address), and a local fallback page from
  the helper when the FerroSpot can't be reached at all (DNS, network, wrong address).
- **FS-FR-25 Setup on the screen.** First boot without a configured FerroSpot: the screen shows its own address, asks
  for the FerroSpot address (or finds `localhost:8080`), then shows the pairing code and QR (gx1400/FerroSpot#244).

## Non-functional requirements (FS-NFR)

- **FS-NFR-1 Target hardware.** Pi 4 (2 GB+) and Pi 5 on Pi OS Trixie arm64; any Wayland-capable Linux
  (x86-64/arm64). Pi Zero 2 W unsupported (see above).
- **FS-NFR-2 Memory budget.** FerroScreen (compositor + browser + `ferroscreend`) ≤ 600 MiB RSS steady on a Pi 4 2 GB
  while FerroSpot runs on the same box within its own decision 22 budget; `ferroscreend` alone ≤ 20 MiB. Targets, to
  be measured in the repo's CI on hardware.
- **FS-NFR-3 CPU budget.** Idle (no call, clock showing) ≤ 5 % of one core on a Pi 4; during a call with 4/s RSSI
  updates (decision 44) ≤ 25 %; no animation runs while idle except the once-a-minute clock shift;
  `prefers-reduced-motion` honoured.
- **FS-NFR-4 Start time.** Power-on to a live screen ≤ 45 s on a Pi 4 (≤ 30 s Pi 5) including FerroSpot's own start;
  restart of the kiosk alone ≤ 10 s.
- **FS-NFR-5 Latency.** A call start appears on the screen ≤ 500 ms (p95) after FerroSpot sees it on the bus, on
  loopback or a LAN.
- **FS-NFR-6 Unprivileged.** Runs as a dedicated `ferroscreen` user (groups `video`, `render`, `input`), never root.
  The privileged pieces are the installer step, the backlight udev rule giving that group write access to
  `/sys/class/backlight/*/brightness`, and **one polkit rule or fixed root unit per host action** (restart and
  power-off, updates, Wi-Fi), each added and removed by the installer. No sudo rule, no setuid, no request data on a
  command line.
- **FS-NFR-7 Kiosk auto-start and self-healing.** Starts at boot with auto-login into the kiosk session; systemd
  restarts the browser and helper on crash; Chromium's "restore pages?" bar suppressed; a watchdog reloads the page if
  the stream is dead for > 60 s.
- **FS-NFR-8 Reconnect.** The stream reconnects with backoff and `Last-Event-ID` (decision 44), so a short outage
  shows Stale and then catches up without a full reload; a FerroSpot restart (new boot id) gets a fresh snapshot.
- **FS-NFR-9 No secrets on screen.** The API key, the PIN and FerroSpot passwords never appear on screen, in the URL,
  in page source or in logs; the screen shows only the key's public id and name. A Wi-Fi passphrase is write-only: it
  is visible only while typed with "show" on, and never shown back, logged or returned.
- **FS-NFR-10 Key storage.** The key lives in one file owned by `ferroscreen`, mode 0600 (or a systemd credential),
  read only by `ferroscreend`, never passed to the browser. Revocable in FerroSpot (gx1400/FerroSpot#244); the screen
  shows "This screen was unpaired" on `401`. Key lifetime: FerroScreen [decision 8](decisions.md).
- **FS-NFR-11 Offline, local-only.** Works with no internet at all: no CDN fonts or scripts, no map tiles by default.
  Chromium runs with background networking, component updates and other phone-home features off, so the box makes no
  outbound connections of its own (NFR-3 spirit).
- **FS-NFR-12 Updates.** The screen UI updates with FerroSpot (it's a FerroSpot route). FerroScreen itself and the
  operating system update **from the screen** (FS-FR-29) or by re-running the installer.
- **FS-NFR-13 Accessibility.** WCAG 2.2 AA where it applies to a kiosk: contrast in all three themes including night,
  never colour alone, focus visible, target size, `aria-live="polite"` caller announcements rate-limited
  (gx1400/FerroSpot#36). axe clean in CI at every reference size.
- **FS-NFR-14 i18n-ready.** All strings through FerroSpot's i18n (gx1400/FerroSpot#131); layouts tolerate 30 % longer
  strings and RTL; 24 h / 12 h clock and locale date formats (KlipperScreen ships Weblate translations and a
  `24htime` switch [S1][S2]).
- **FS-NFR-15 Licence.** FerroScreen GPL-3.0-or-later, compatible with FerroSpot's GPL-3.0. Every dependency
  GPL-3.0-compatible. KlipperScreen is AGPL-3.0 [S1]: we take the **concept** only, clean room; no code copied.
- **FS-NFR-16 Security of the device.** Loopback-only helper; the kiosk browser can reach only the configured
  FerroSpot origin and the helper (URL allowlist policy); no browser dev tools, no address bar, no file dialogs;
  Ctrl+Alt+F-keys / compositor exit bindings disabled in the kiosk session; SSH off by default on images we document.
  Host-level actions can't be started by content from the upstream: they are served only from a helper-owned origin
  with a one-time confirmation token (#36).
- **FS-NFR-17 Testability.** The helper has unit and integration tests (proxy adds the key, strips incoming
  `Authorization`, refuses non-loopback, backlight writes, wake logic); the `/screen` route is tested in FerroSpot with
  screenshots at four sizes; the FerroSpot demo build (decision 21) shows `/screen` so the UI can be reviewed without
  hardware.

## Sources

Retrieved 2026-12-19, from the research appendix on
[#1](https://github.com/gx1400/FerroScreen/issues/1#issuecomment-7871526615).

- [S1] KlipperScreen repository (README, licence AGPL-3.0, translations on Weblate):
  https://github.com/KlipperScreen/KlipperScreen
- [S2] KlipperScreen docs, Configuration: https://klipperscreen.readthedocs.io/en/latest/Configuration/
- [S3] KlipperScreen `screen.py` (GTK 3, monitor geometry, `vertical_mode`, DPMS):
  https://github.com/KlipperScreen/KlipperScreen/blob/master/screen.py
- [S6] Raspberry Pi documentation, Touch Display 2:
  https://www.raspberrypi.com/documentation/accessories/touch-display-2.html
- [S8] 9to5Linux, Raspberry Pi OS 2025-11-24 (HiDPI scaling, labwc):
  https://9to5linux.com/new-raspberry-pi-os-release-adds-support-for-setting-hidpi-scaling-updates-labwc
- [S9] Raspberry Pi Forums, "A Chromium Kiosk for Wayland/labwc" (2025-08):
  https://forums.raspberrypi.com/viewtopic.php?t=390764
- [S15] KlipperScreen docs, Hardware (480×320 minimum, known-good screens):
  https://klipperscreen.readthedocs.io/en/latest/Hardware/

The other sources of the appendix (S4, S5, S7, S10–S14, S16–S19) back the architecture and install notes, not these
requirements.
