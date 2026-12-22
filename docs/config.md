# ferroscreend configuration

`ferroscreend` reads `/etc/ferroscreen/ferroscreen.toml`. Use `--config <path>` to read a different file.

```toml
# FerroSpot (or hub) base URL, http or https. Required.
upstream = "http://127.0.0.1:8080"
# Where the kiosk browser connects. Loopback only. Default:
listen = "127.0.0.1:7391"
# Optional name shown for this screen.
screen_name = "Shack"
# The screen key, written at pairing. Default:
key_file = "/var/lib/ferroscreen/key"
```

The display, idle, night and PIN sections come with later issues.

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

## Checking the config

```console
$ ferroscreend --check-config
config: /etc/ferroscreen/ferroscreen.toml
upstream: http://127.0.0.1:8080
listen: 127.0.0.1:7391
screen_name: Shack
key: file /var/lib/ferroscreen/key (missing)
ok
```

The key state is `ok`, `missing` (not paired), `insecure: mode <mode>, must be 0600`, `unreadable: <reason>` or
`malformed`. The last three are errors. The exit code is 0 when the config is usable and 1 otherwise.

## Logs

Logs go to stderr, so journald collects them under systemd. Each line has `key=value` fields. Set the level with
`FERROSCREEN_LOG`, for example `FERROSCREEN_LOG=debug`; the default is `info`. Logs never contain request headers, the
key or the PIN (FS-NFR-9).
