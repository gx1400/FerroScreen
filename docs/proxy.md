# The proxy: request gate and forwarding

The kiosk browser loads everything from `ferroscreend` on `listen` (default `127.0.0.1:7391`), and `ferroscreend`
forwards to FerroSpot with the screen key added ([#10](https://github.com/gx1400/FerroScreen/issues/10)). Before a
request is forwarded or the key is read, it passes the gate (FS-FR-11; FS-SR-7, 8 and 10 of
[`security.md`](security.md)). The code is `crates/ferroscreend/src/gate.rs`; forwarding is `proxy.rs`,
[described below](#forwarding), and the bounds on connections are `conn.rs`. Paths below `/_ferroscreen/` are
never forwarded; the helper answers them itself ([local-api.md](local-api.md)).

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

## Forwarding

What passes the gate goes to `upstream`, with the path and query as the browser sent them (after the upstream's own
path, if it has one). Two paths are never forwarded: `/healthz`, and `/_ferroscreen` and below, which belong to the
helper.

- **Only to the configured host and port.** Each request gets a new connection there. The helper follows no redirect:
  a `3xx` goes back to the browser as it is (FS-SR-3).
- **An `https` upstream's certificate is always checked** (FS-SR-4), against the system's CAs or the pinned
  `upstream_ca_file` ([config.md](config.md#an-https-upstream)); no setting turns the check off. The TLS handshake
  ends before the request is written, so a certificate that isn't accepted, or any other handshake failure, sends
  nothing: no request and no key. Without usable CAs the helper doesn't connect at all. The key is never sent in
  the clear to a server that was configured as `https`. TLS is 1.2 or 1.3 by rustls, HTTP/1.1 only.
- An upstream with a path is forwarded as described, but hasn't been tried against a FerroSpot set up that way.
- **No `CONNECT`, no `TRACE` and no protocol upgrade.** An ordinary `CONNECT host:port` has no path, so the gate
  refuses it with `400`; `TRACE`, a request with `Upgrade` and any other `CONNECT` get `501`, before the key is read.
  `TRACE` is refused because an upstream that echoes it would send the key back to the caller (FS-SR-2). Hop-by-hop
  headers are removed in both directions, and so is any header that `Connection` names.
- **Bodies are streamed, never collected**, in both directions, and the helper doesn't change their encoding. So the
  event stream (`text/event-stream`) arrives as FerroSpot sends it, and `Last-Event-ID` goes up like any other header.

### What the browser holds

Nothing FerroSpot would accept (FS-SR-2, FS-SR-9).

| Direction | Removed | Set by the helper |
|---|---|---|
| Up | `Authorization`, `Proxy-Authorization`, `Cookie`; `Forwarded`, `X-Forwarded-*`, `X-Real-IP`; `Origin`; `Expect` | `Host`: the upstream's own; `Authorization: Bearer <key>` when there is a key |
| Down | `Set-Cookie`, `Set-Cookie2`; `X-FerroScreen-Failure` | nothing |

- The key is read again whenever its file changes (one `stat` per request), so a screen paired later needs no restart.
  With no key, or one that can't be used (see [config.md](config.md#the-screen-key)), the request goes without
  `Authorization`. The helper's copies of the key, and of the `Bearer` text built from it, are zeroized when dropped;
  the copy hyper keeps in the outgoing header (marked sensitive) is not.
- `Origin` names the helper's listener, which FerroSpot would refuse as another site's. The gate has already checked
  it. `Sec-Fetch-*` go up unchanged.
- FerroSpot believes the forwarding headers when they come from a trusted proxy, so the page doesn't get to send
  them. The helper adds none: FerroSpot sees the helper as the client.
- The helper can't stop FerroSpot from repeating the key in a body. It sends the key only to the configured upstream.

### Bounds

Hitting a bound gives an error at once; nothing queues in the helper (FS-SR-11). The values are fixed in code
(`proxy::Limits`).

| Bound | Value | When hit |
|---|---|---|
| Connections to the listener open at once | 64 | the next one waits in the kernel's backlog until one closes |
| A connection with nothing read or written | 90 s | the connection is closed |
| Request line and headers | hyper's default: a read buffer of about 408 KiB, at most 100 headers | `431` |
| Request body | 1 MiB | `413` |
| Requests being forwarded at once | 32 | `503` |
| Event streams open at once | 4 | `503` |
| Connecting to the upstream, the TLS handshake included | 5 s | `504` |
| Until the answer's status and headers | 30 s | `504` |
| The answer's status line and headers | about 64 KiB: the size of the read buffer, so a head somewhat over it can still pass | `502` |
| Between two pieces of a body | 30 s | the answer is cut off |
| A whole body, except the event stream | 5 min | the answer is cut off |
| Between two pieces of the event stream | 60 s | the stream is cut off, and the page connects again |

FerroSpot sends a heartbeat on the stream every 5 s. When the helper stops, open requests get one second to finish.

- The time limits on a body measure the upstream side. A browser that stops reading holds its slots until its
  connection has gone 90 s without anything written to it.
- The event-stream slot is taken when the answer's headers say `text/event-stream`, so a fifth stream reaches FerroSpot
  before it is refused.

### Errors

The same JSON body as a refusal, with fixed text. A page load the upstream couldn't answer gets the
[fallback page](#the-fallback-page) instead.

| Answer | `error` | Meaning |
|---|---|---|
| `400` | `path_not_canonical` | From the gate: also an ordinary `CONNECT host:port`, which has no path |
| `404` | `not_found` | A `/_ferroscreen` path the helper doesn't have |
| `413` | `body_too_large` | The request body is over the bound |
| `501` | `not_forwarded` | `TRACE`, a request with `Upgrade`, or a `CONNECT` the gate let through |
| `502` | `upstream_certificate` | An `https` upstream's certificate wasn't accepted: unknown CA, another host's, expired or not yet valid |
| `502` | `upstream_tls` | The TLS handshake failed for another reason (for example plain HTTP on that port), or the CA file can't be used |
| `502` | `upstream_unreachable` | The connection was refused, the name didn't resolve, or there was no route |
| `502` | `upstream_bad_answer` | The answer wasn't HTTP, its headers were over the bound, or it tried to switch protocols |
| `503` | `too_busy` | Too many requests or event streams are open |
| `504` | `upstream_timeout` | Connecting or the answer's headers took too long, or the upstream's host didn't answer (host unreachable) |

**Failure classes.** When the upstream itself is the problem, the answer also carries `X-FerroScreen-Failure` with
one of the classes the fallback page tells apart ([#12](https://github.com/gx1400/FerroScreen/issues/12)). The page
uses it to tell a failed retry from an answer. The helper removes the header from the upstream's own answers, so only
the helper sets it.

| Class | When | `error` |
|---|---|---|
| `network` | No route to the upstream (network unreachable), or its name didn't resolve while the screen has no address of its own (loopback and IPv4 link-local don't count) | `upstream_unreachable` |
| `refused` | The connection was refused | `upstream_unreachable` |
| `timeout` | Connecting or the answer's headers took too long, or the upstream's host didn't answer (host unreachable: a hotspot that is off, on the screen's own subnet) | `upstream_timeout` |
| `dns` | The name didn't resolve, and the screen has an address | `upstream_unreachable` |
| `tls` | The TLS handshake failed, the certificate included | `upstream_certificate`, `upstream_tls` |
| `wrong` | Something answered, but not with HTTP the helper can use | `upstream_bad_answer` |

The screen's own addresses are read from `/proc/net/fib_trie` and `/proc/net/if_inet6` (loopback and link-local ones
left out). The other errors in the table above (`not_found`, `body_too_large`, `not_forwarded`, `too_busy`) are about
the request, so they have no class.

A failed request is logged with its method, path and `error`, never the query, a header or a body (FS-SR-12): at
`warn` for a `5xx`, at `debug` otherwise. A failed TLS handshake adds one `warn` line with rustls's reason, cut to
200 characters and without control characters, since it can quote the certificate.

## The fallback page

A top-level page load (`GET` or `HEAD` with `Sec-Fetch-Dest: document`, which a script can't set) that fails with a
class gets **Can't reach the hotspot** instead of the JSON error, at the same status and URL
([#12](https://github.com/gx1400/FerroScreen/issues/12), FS-FR-24). The code is `fallback.rs`; the page is one file,
`fallback/page.html`, with its strings in `fallback/strings.en.json`. Its look and wording follow the issue's UI
criteria.

- **Nothing from the network.** Style and script are inline, and the CSP allows exactly those two by their SHA-256,
  plus `connect-src 'self'` for the retry. No font, image or script is fetched (FS-NFR-11).
- **Nothing from the upstream.** The page shows fixed text from the string table, chosen by class, and values the
  helper holds itself: the configured `upstream`, the screen's addresses, `screen_name` (or the host name), the times
  of the last answer and of the first failure, the number of failed tries, the version. They travel in a JSON block
  with `<` and `>` escaped, and the script sets them as text, never as markup (FS-SR-12).
- **Retry.** The page loads its own URL again through the helper after 2, 4, 8, 15 and 30 s, then every 30 s, with
  ±10 % jitter and a 5 s limit on each try. **Try now** tries at once and starts the delays over. An answer without
  `X-FerroScreen-Failure` means the upstream answered, and the page opens its URL again. The helper doesn't retry on
  its own: the page's tries are the helper's tries.
- **Times** show only while the clock is synchronised (systemd-timesyncd's `/run/systemd/timesync/synchronized`),
  since a Pi has no clock of its own.
- **Theme:** dark, or night while night mode is on ([local-api.md](local-api.md)). Light waits until the helper
  knows FerroSpot's theme.
- Strings follow FerroSpot's `en.json` layout: each key has an `@key` entry with its description for translators.

`scripts/fallback-screenshots.mjs` renders the screenshots in `img/screenshots/unreachable-*` from the page the
helper builds (`cargo run --example fallback_pages`) and runs axe-core on every class, theme and size.
