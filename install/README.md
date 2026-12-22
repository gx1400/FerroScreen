# install/

`ferroscreen-install.sh`: sets up a Pi OS Trixie (or other Wayland-capable) box as a FerroScreen. It installs the
packages, creates the `ferroscreen` user and groups, adds the udev rules and session files, installs `ferroscreend`
with its config, and turns on auto-login. Nothing here yet.

- Interactive or silent (settings from environment variables), safe to re-run, with an uninstall mode:
  [#17](https://github.com/gx1400/FerroScreen/issues/17).
- How FerroScreen is packaged (this script, a `.deb`, or a ready Pi OS image) is still open:
  [#5](https://github.com/gx1400/FerroScreen/issues/5).

Scripts here are POSIX shell, checked by `shellcheck` and tested with `bats` in CI.
