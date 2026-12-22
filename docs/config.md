# ferroscreend configuration

`ferroscreend` reads `/etc/ferroscreen/ferroscreen.toml`.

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

The config is refused when one of these rules is broken. A TOML syntax error stops at the first one. Otherwise every
unknown key, secret-looking key and bad value is reported together, each with its line in the file. No message
repeats a value from the file.

- **Unknown keys are errors.** This catches typos.
- **`listen` must be a loopback IP address and port** (`127.0.0.0/8` or `[::1]`), FS-NFR-16. `0.0.0.0`, a LAN address
  or a host name is refused. The screen's own browser is the only client. Host actions (#36, #37) will get a separate
  origin that the helper owns; `listen` only ever serves the proxy.
- **The key never goes in this file.** A key that looks like a secret (`key`, `*_key`, `*apikey`, `*token*`,
  `*secret*`, `*password*`), at any depth, is refused, and so is a user or password in `upstream`.
- `upstream`'s host is a name (ASCII letters, digits, `-`, `.`) or an IPv6 address in `[...]`; an optional port is 1
  to 65535. It has no query or fragment. `key_file` is an absolute path. `screen_name` is 1 to 64 printable
  characters.
