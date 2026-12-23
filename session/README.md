# session/

The kiosk session that starts at boot and shows FerroSpot's `/screen` route through `ferroscreend`.

| Path | Content | Issue |
|---|---|---|
| `greetd/config.toml` | Auto-login of the `ferroscreen` user into labwc at boot | [#14](https://github.com/gx1400/FerroScreen/issues/14) |
| `labwc/autostart` | Hands `WAYLAND_DISPLAY` to the user manager, then starts the two units below | [#14](https://github.com/gx1400/FerroScreen/issues/14) |
| `labwc/rc.xml` | No default key or mouse bindings, no decorations, idle cursor hidden | [#14](https://github.com/gx1400/FerroScreen/issues/14) |
| `labwc/environment` | Takes the VT-switch keys out of the keymap | [#14](https://github.com/gx1400/FerroScreen/issues/14) |
| `systemd/ferroscreend.service` | User unit for `ferroscreend`: restarts always, sandboxed, writes only `/var/lib/ferroscreen` and the backlight. Config: [`docs/config.md`](../docs/config.md) | [#9](https://github.com/gx1400/FerroScreen/issues/9) |
| `systemd/ferroscreen-kiosk.service` | User unit for the kiosk browser: restarts always | [#14](https://github.com/gx1400/FerroScreen/issues/14) |
| `bin/ferroscreen-kiosk` | The unit's launcher: resets Chromium's exit state, waits for the helper, starts Chromium | [#14](https://github.com/gx1400/FerroScreen/issues/14) |
| `tests/` | bats tests for the launcher and for the properties of the files above | [#14](https://github.com/gx1400/FerroScreen/issues/14) |
| `chromium/` | Planned: Chromium's managed policy (URL allowlist, no dev tools, no phone-home) | [#16](https://github.com/gx1400/FerroScreen/issues/16) |
| `cage/` | Planned: `cage@.service` and its PAM file, for unrotated panels and x86 boxes | [#15](https://github.com/gx1400/FerroScreen/issues/15) |

Shell scripts here are checked by `shellcheck` and tested with `bats` in CI.

## How the session starts

1. **greetd** logs the `ferroscreen` user into `labwc` on VT 7, once per boot, with no prompt.
2. **labwc** reads `environment` and `rc.xml`, then runs `autostart`.
3. **autostart** starts `ferroscreend.service` and `ferroscreen-kiosk.service` in the user's systemd manager.
4. **The kiosk unit** runs `ferroscreen-kiosk`, which starts Chromium full screen on `http://127.0.0.1:7391/screen`.

systemd restarts the helper and the browser when either dies (FS-NFR-7). The browser comes back 2 s after it exits, plus
Chromium's start time. Neither unit has an `[Install]` section: both need the compositor's Wayland socket, so the
session starts them, never `systemctl enable`.

## Where the installer puts the files

The installer ([#17](https://github.com/gx1400/FerroScreen/issues/17)) copies them; nothing here installs itself.

| File | Installed as | Mode |
|---|---|---|
| `greetd/config.toml` | `/etc/greetd/config.toml` | 0644 root |
| `labwc/autostart`, `rc.xml`, `environment` | `/home/ferroscreen/.config/labwc/` | 0644 ferroscreen |
| `systemd/*.service` | `/etc/systemd/user/` | 0644 root |
| `bin/ferroscreen-kiosk` | `/usr/libexec/ferroscreen/ferroscreen-kiosk` | 0755 root |

What the files expect from the installer:

- **Packages:** `greetd`, `labwc` and `chromium` (the name on Trixie; Bookworm's was `chromium-browser`), installed with
  `--no-install-recommends`, plus a font such as `fonts-dejavu-core` on a Lite image. Both test beds also had
  `rpi-chromium-mods`. No `seatd`: logind gives the session its seat.
- **The user:** `ferroscreen`, a system user with a locked password and a home of mode 0700. No sudo, and **no linger**:
  the user's units must end with the session.
- **Boot target:** `graphical.target`, with `greetd.service` enabled.
- **labwc config:** labwc reads only the first `rc.xml` it finds, and the user's directory comes before `/etc/xdg/labwc`.
  Keep all three labwc files together in one directory.

## Settings

A drop-in for `ferroscreen-kiosk.service` can set these. The defaults fit the reference setup.

| Variable | Default | Meaning |
|---|---|---|
| `FERROSCREEN_KIOSK_URL` | `http://127.0.0.1:7391/screen` | The page to show. It must be `http://` on a loopback address with a port: the browser only talks to `ferroscreend` (FS-NFR-16). Change it when `listen` in `ferroscreen.toml` changes. |
| `FERROSCREEN_KIOSK_WAIT` | `30` | Seconds to wait for the helper before the browser starts anyway. `0` doesn't wait. |
| `FERROSCREEN_CHROMIUM` | `/usr/bin/chromium` | The Chromium binary. |

With a setting it can't use, the launcher exits with status 78 and a line in the journal
(`journalctl --user -u ferroscreen-kiosk`), and systemd doesn't restart it.

## Getting out of the kiosk

There is no way out at the screen's own keyboard: no terminal, no menu, no VT switch. That is the point of `rc.xml` and
`environment`. To work on the box, log in over SSH, or stop the session from there with `systemctl stop greetd`, which
leaves the login prompt on tty1.

If labwc itself ever exits, greetd shows a text login on VT 7 and the kiosk comes back at the next boot.

## What is checked where

**In CI (bats, shellcheck):** the launcher's flags, its URL and wait checks, the exit-state reset, and the properties of
the config files (no default bindings, no exit actions, both units started by `autostart`, no `[Install]`).

**By hand in a container, labwc 0.8.3 from Debian Trixie, headless:** labwc reads `rc.xml` without loading its default
key or mouse bindings, runs `autostart` with `WAYLAND_DISPLAY` set, and takes `XKB_DEFAULT_OPTIONS` from `environment`.
`systemd-analyze verify --user` accepts both units.

**Still to check on hardware** (a Pi 4 or Pi 5 with Trixie Lite; the test beds ran labwc 0.20.2 and Chromium 156):

1. Power on: auto-login, then `/screen` or the helper's fallback page full screen, with no desktop, bar or prompt.
2. `pkill chromium` as the kiosk user: the page is back within 10 s (FS-NFR-4).
3. After a power cut or a `kill -9`, no "Restore pages?" bubble.
4. No yellow warning bar with this flag set. The test beds ran it without the two `--disable-...` flags and `--app`.
5. Ctrl+Alt+F1 does nothing, and neither do Super+Return, Alt+Tab or a right-click on the bare background while the
   browser restarts.
6. The cursor hides 3 s after the mouse stops and returns when it moves (`hideCursor` needs a recent labwc).
7. Touch lands under the finger on the 7" DSI panel with no `mapToOutput` set.
8. `systemctl --user show-environment` lists `WAYLAND_DISPLAY`, and both units are active.
