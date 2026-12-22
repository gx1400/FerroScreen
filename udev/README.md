# udev/

udev rules that let the unprivileged `ferroscreen` user drive the display hardware, so nothing else needs root
(FS-NFR-6). Nothing here yet.

- `90-ferroscreen-backlight.rules`: write access to `/sys/class/backlight/*` for the `ferroscreen` group, used by
  `ferroscreend`'s sysfs backlight backend ([#18](https://github.com/gx1400/FerroScreen/issues/18)).

The installer ([`install/`](../install/README.md)) puts these rules in place.
