# The proxy's request gate

The kiosk browser loads everything from `ferroscreend` on `listen` (default `127.0.0.1:7391`), and `ferroscreend`
forwards to FerroSpot with the screen key added. Before a request is forwarded or the key is read, it passes the gate
described here ([#10](https://github.com/gx1400/FerroScreen/issues/10), FS-FR-11, and the threat model in
[#36](https://github.com/gx1400/FerroScreen/issues/36)). The code is `crates/ferroscreend/src/gate.rs`.

Forwarding itself is not built yet: a request that passes the gate gets `404`. Paths below `/_ferroscreen/` are never
forwarded; the helper answers them itself ([local-api.md](local-api.md)).

## The checks, in order

| # | Refused | Answer | `error` |
|---|---|---|---|
| 1 | A peer that isn't a loopback address | `403` | `peer_not_local` |
| 2 | A `Host` header that isn't the listener's own address and port (`127.0.0.1:7391`), a missing or repeated one, or a request line that names another host | `403` | `wrong_host` |
| 3 | An `Origin` other than the listener's own (`http://127.0.0.1:7391`), or a `Sec-Fetch-Site` other than `same-origin` or `none` | `403` | `other_origin` |
| 4 | A path that isn't in canonical form | `400` | `path_not_canonical` |
| 5 | A request on the deny list | `403` | `not_on_a_screen` |

Checks 2 and 3 stop a page in another browser, or on another site, from using the screen's key through DNS rebinding or
a cross-site request (FS-SR-7 and FS-SR-8 of the threat model). They don't stop another program on the same machine,
which can send any header it likes.

- **`localhost` is refused too.** The kiosk must load the page by the address in `listen`, for example
  `http://127.0.0.1:7391/screen`.
- **The one exception to check 3** is a top-level page load: a `GET` with `Sec-Fetch-Mode: navigate` and
  `Sec-Fetch-Dest: document`. It lets FerroScreen's own pages on another port link to the proxied page. A `GET` changes
  nothing in FerroSpot, and the exception doesn't cover checks 1, 2, 4 or 5.

**Canonical form.** The path starts with `/`; has no empty, `.` or `..` segment (one trailing slash is fine); has no
backslash, space or control character; and uses a percent-escape only for a space (`%20`) or a non-ASCII byte. So
`/api//v1/config`, `/api/v1/x/../config`, `/api/v1/%63onfig` and `/api/v1%2Fconfig` are all refused. The gate never
repairs a path: the path it matched is the path that is sent. The query string isn't part of the match.

A refusal has a JSON body, with fixed text and nothing from the request:

```json
{"source":"ferroscreen","error":"not_on_a_screen","message":"A screen can't do this. Sign in to FerroSpot in a browser."}
```

## The deny list

A screen never creates accounts or API keys, never shows or changes secrets, and never touches RF settings, whatever
its key allows (FS-FR-11, the decision on [#4](https://github.com/gx1400/FerroScreen/issues/4)). FerroSpot's scopes
are the first control and this list is the second. Anything not on it is forwarded, and the key's scopes decide:
service restarts, mode switching, link control, logs and the update check.

- A row matches whatever the letter case, and with or without a trailing slash.
- FerroSpot saves every setting through `/api/v1/config`: frequency, power, callsign, CW ID, the band-check override
  and every password. So the proxy refuses every write to it. Reading it stays allowed (FerroSpot masks the secrets).
- *Reserved* rows name routes FerroSpot doesn't have yet (API keys, backups, firmware flashing, screen pairing). They
  are refused ahead of time and will follow FerroSpot's real route names when they exist.

<!-- A test compares these two tables with the code (`gate::tables_markdown`). Change them there. -->

| Refused | Methods | Why |
|---|---|---|
| `/api/v1/auth` and below | any | Accounts: sign-in, first-run setup, security settings |
| `/api/v1/users` and below | any | Accounts (reserved) |
| `/api/v1/accounts` and below | any | Accounts (reserved) |
| `/api/v1/keys` and below | any | API keys (reserved) |
| `/api/v1/hubs` and below | any | Hub links (reserved) |
| `/api/v1/screens` and below | any | Other screens' keys: listing and revoking (reserved) |
| `/api/v1/config` | any but `GET`, `HEAD` | Secrets and RF settings: every setting is saved here |
| `/api/v1/backup` and below | any | Secrets: a backup holds them (reserved) |
| `/api/v1/restore` and below | any | Secrets: a restore replaces them (reserved) |
| `/api/v1/firmware` and below | any | RF: modem firmware flashing (reserved) |
| `/api/v1/modem/firmware` and below | any | RF: modem firmware flashing (reserved) |

| Still allowed | Methods | Why |
|---|---|---|
| `/api/v1/auth/session` | `GET`, `HEAD` | The page asks who it is |
| `/api/v1/screens/pair` and below | `POST` | The screen's own pairing (reserved) |

The second table is checked first: it lists what stays allowed inside a refused path.
