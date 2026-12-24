# udev/

udev rules that let the unprivileged `ferroscreen` user drive the display hardware, so nothing else needs root
(FS-NFR-6).

- [`90-ferroscreen-backlight.rules`](90-ferroscreen-backlight.rules): gives the `video` group write access to each
  backlight's `brightness` and `bl_power` in `/sys/class/backlight/*`, for `ferroscreend`'s sysfs backlight backend
  ([#18](https://github.com/gx1400/FerroScreen/issues/18), [docs/config.md](../docs/config.md#screen-brightness-and-power)).

The installer ([`install/`](../install/README.md)) puts these rules in place. To apply one by hand before the installer
exists:

```console
$ sudo install -m 644 udev/90-ferroscreen-backlight.rules /etc/udev/rules.d/
$ sudo udevadm control --reload
$ sudo udevadm trigger --action=add --subsystem-match=backlight
$ ls -l /sys/class/backlight/*/brightness
```
