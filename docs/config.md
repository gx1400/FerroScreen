# ferroscreend configuration

`ferroscreend` reads `/etc/ferroscreen/ferroscreen.toml`. Use `--config <path>` to read a different file.

```toml
# FerroSpot (or hub) base URL, http or https. Required.
upstream = "http://127.0.0.1:8080"
# Optional, for an https upstream with its own CA or a self-signed certificate (see below):
# upstream_ca_file = "/etc/ferroscreen/hotspot-ca.pem"
# Where the kiosk browser connects. Loopback only. Default:
listen = "127.0.0.1:7391"
# Optional name shown for this screen.
screen_name = "Shack"
# The screen key, written at pairing. Default:
key_file = "/var/lib/ferroscreen/key"
# Optional, for boxes with more than one backlight or monitor (see below):
backlight_device = "10-0045"
output = "HDMI-A-1"
```

The idle, night and PIN sections come with later issues.

## Rules

`ferroscreend` refuses to start, and `--check-config` exits 1, when one of these rules is broken. A TOML syntax error
stops at the first one. Otherwise every unknown key, secret-looking key and bad value is reported together, each with
its line in the file. No message repeats a value from the file.

- **Unknown keys are errors.** This catches typos.
- **`listen` must be a loopback IP address and port** (`127.0.0.0/8` or `[::1]`), FS-NFR-16. `0.0.0.0`, a LAN address
  or a host name is refused. The screen's own browser is the only client. Host actions (#36, #37) will get a separate
  origin that the helper owns; `listen` only ever serves the proxy.
- **The key never goes in this file.** A key that looks like a secret (`key`, `*_key`, `*apikey`, `*token*`,
  `*secret*`, `*password*`), at any depth, is refused, and so is a user or password in `upstream`.
- `upstream`'s host is a name (ASCII letters, digits, `-`, `.`) or an IPv6 address in `[...]`; an optional port is 1
  to 65535. It has no query or fragment. `key_file` is an absolute path. `screen_name` is 1 to 64 printable
  characters.
- `upstream_ca_file` is an absolute path, and only goes with an `https` upstream.
- `backlight_device` and `output` are plain names: 1 to 64 letters, digits, `-`, `_`, `.` or `:`, not starting with
  `.` or `-`. `output` may also be `*`.

## Screen brightness and power

`ferroscreend` picks one backend (#18):

1. **sysfs backlight**, the device named in `backlight_device`. Without one it uses the first device in
   `/sys/class/backlight`, preferring type `firmware`, then `platform`, then `raw` (the kernel's advice), then name
   order. The Touch Displays and most DSI panels have one. Brightness 0–100 maps onto the device's `max_brightness`
   on a square curve, rounded up: 1 % is the lowest lit step, and the lower half of the slider covers the dimmest
   quarter of the range, where the eye notices each step most.
   Off and on write `bl_power`. The udev rule in [`udev/`](../udev/README.md) gives the `video` group write access.
2. **wlopm** (wlr output power management), when there's no backlight and `wlopm` is in `PATH`: HDMI monitors. It
   turns the `output` off and on (all outputs when unset or `*`). Brightness is unsupported. `wlopm` talks to the
   compositor, so the unit needs `WAYLAND_DISPLAY` in the user manager's environment (the labwc session, #14).
3. **none**: no brightness or screen-off control. The screen still works.

A missing or broken backlight never stops `ferroscreend`; `--check-config` reports it on the `display:` line.

To set brightness or power once, by hand or to test a panel:

```console
$ ferroscreend --brightness 40
sysfs backlight 10-0045 (max 31): brightness 40%, on
$ ferroscreend --screen off
sysfs backlight 10-0045 (max 31): brightness 40%, off
```

Each exits 1, with the reason, when there's no backend or the write fails.

## An https upstream

With `upstream = "https://…"` the helper checks FerroSpot's certificate on every connection (FS-SR-4): it must chain
to a trusted CA, be in date and be valid for the host in `upstream`, by name or by IP address. **No setting turns the
check off.** A certificate that isn't accepted gets a `502` and nothing is sent, neither the request nor the key
([proxy.md](proxy.md#errors)).

Which CAs are trusted:

1. **The system's**, from Debian's bundle `/etc/ssl/certs/ca-certificates.crt` (package `ca-certificates`). This is
   right for a certificate from a public CA.
2. **Only those in `upstream_ca_file`**, when it is set: a PEM file with one or more certificates. The system's are
   then not trusted. Use it for a hotspot with a certificate from your own CA, or with FerroSpot's self-signed one
   (`self_signed = true`): the file is then that certificate itself, `tls/self-signed/cert.pem` in FerroSpot's data
   directory. Copy it from the hotspot's disk or over SSH, not from the connection you are about to pin, and never
   copy `key.pem` beside it.

The file holds certificates only, never a private key, and can be world-readable. It is read once, when the helper
starts: restart `ferroscreend` after changing it. FerroSpot renews its self-signed certificate with the same key, and
a pinned copy of the old one keeps matching as long as the certificate's subject (the hotspot's name) stays the same;
after a name change, copy the new certificate. If the file can't be used, `--check-config` says why and exits 1; the
helper still starts, for its own pages, and answers `502` instead of forwarding.

## The screen key

The key comes from one of two places:

1. the systemd credential `screen-key`, when the unit passes one (`LoadCredential=screen-key:<file>`);
2. otherwise `key_file`.

No key means the screen isn't paired yet. That's normal: the screen then shows only the anonymous view. The key value is
never logged or printed.

`key_file` must be a regular file that only its owner can read: mode 0600 (`chmod 600 <file>`), FS-NFR-10. Any group
or other permission makes `--check-config` report it as `insecure` and the key unusable. The systemd credential isn't
held to this, since systemd writes it read-only for the service. An empty or relative `$CREDENTIALS_DIRECTORY` is
ignored.

A key that can't be used (`insecure`, `unreadable` or `malformed`) also stops the daemon at start, with a log line
naming the file and the reason, for example
`the screen key can't be used: file /var/lib/ferroscreen/key: insecure: mode 0644, must be 0600`. A missing key
doesn't: the screen starts unpaired. If the file becomes unusable while the helper runs, requests go without a key
until it is fixed.

The helper reads the key again whenever the file changes (a new inode, size, time or mode), so a re-pair applies
without a restart. Pairing (#24) writes it atomically: a temp file created 0600 in the same directory, fsynced, renamed
over `key_file`, then the directory fsynced. That directory must be one only the `ferroscreen` user can enter (mode
0700); a write into any other directory is refused. The key in the helper's memory is wiped when it is dropped.

## Checking the config

```console
$ ferroscreend --check-config
config: /etc/ferroscreen/ferroscreen.toml
upstream: http://127.0.0.1:8080
listen: 127.0.0.1:7391
screen_name: Shack
display: sysfs backlight 10-0045 (max 31) (brightness 40%, on)
key: file /var/lib/ferroscreen/key (missing)
ok
```

With an `https` upstream there is one more line, before `key:`, naming the roots in use, for example
`tls: pinned CA file /etc/ferroscreen/hotspot-ca.pem (1 trusted)`, or the reason they can't be used, which is
an error.

The key state is `ok`, `missing` (not paired), `insecure: mode <mode>, must be 0600`, `unreadable: <reason>` or
`malformed`. The last three are errors. The exit code is 0 when the config is usable and 1 otherwise.

## Logs

Logs go to stderr, so journald collects them under systemd. Each line has `key=value` fields. Set the level with
`FERROSCREEN_LOG`, for example `FERROSCREEN_LOG=debug`; the default is `info`. Logs never contain request headers, the
key or the PIN (FS-NFR-9).
