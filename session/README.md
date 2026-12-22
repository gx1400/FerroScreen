# session/

The kiosk session that starts at boot and shows FerroSpot's `/screen` route through `ferroscreend`.
Nothing here yet.

| Path | Planned content | Issue |
|---|---|---|
| `labwc/` | Autostart, `rc.xml` snippets (touch mapping), output rotation and scale examples. labwc is the default compositor. | [#14](https://github.com/gx1400/FerroScreen/issues/14) |
| `cage/` | `cage@.service` and its PAM file, for unrotated panels and x86 boxes | [#15](https://github.com/gx1400/FerroScreen/issues/15) |
| `systemd/` | User units for `ferroscreend` and the kiosk browser | [#14](https://github.com/gx1400/FerroScreen/issues/14) |

Chromium's lockdown policy (URL allowlist, no dev tools, no phone-home) is [#16](https://github.com/gx1400/FerroScreen/issues/16).
Shell scripts here are checked by `shellcheck` and tested with `bats` in CI.
