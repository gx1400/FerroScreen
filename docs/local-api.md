# The local API: `/_ferroscreen/v1`

FerroSpot's `/screen` page runs in the kiosk browser and is loaded through `ferroscreend`. On the same origin,
`ferroscreend` answers a few paths itself, so the page can find out that it runs on a FerroScreen and control the
screen it is shown on ([#11](https://github.com/gx1400/FerroScreen/issues/11), FS-FR-9). This is the contract for
those paths. The code is `crates/ferroscreend/src/local_api.rs`.

- Everything is under `/_ferroscreen/v1/`. A change that breaks a client gets a new prefix (`/v2`); new fields and new
  capability names may appear under `/v1` at any time, so a client ignores what it doesn't know.
- Nothing below `/_ferroscreen/` is ever forwarded to FerroSpot. A path that isn't listed here answers `404`. The
  prefix is matched exactly: `/_FerroScreen/` is not the helper's and is handled like any other path, so the
  [proxy](proxy.md) forwards it.
- Bodies are JSON, in both directions. No answer is cached (`Cache-Control: no-store`). Every JSON body the helper
  sends carries `"source": "ferroscreen"`.
- The page works without the helper. In a normal browser these paths reach FerroSpot, which answers every path
  outside `/api` with its own page (`200`, HTML), so the page can't go by the status alone. **The page shows the
  screen controls only when `GET /_ferroscreen/v1/info` answers `200` with `Content-Type: application/json` and a
  body that parses as JSON with `"source": "ferroscreen"`.** Anything else (HTML, a network error, a body that
  doesn't parse, another `source`) means no helper: hide the controls.

| Path | Methods | What |
|---|---|---|
| [`info`](#info) | `GET` | The helper, the screen and what it can do |
| [`screen`](#screen) | `GET`, `PUT` | Whether the screen is on, and turning it on. Turning it off is refused for now |
| [`backlight`](#backlight) | `GET`, `PUT` | Brightness |
| [`night`](#night) | `GET`, `PUT` | Night mode |
| [`events`](#events) | `GET` | A stream of the above as it changes |

## Who may call it

The local API sits behind the [request gate](proxy.md) like everything else on this listener: a loopback peer, the
listener's own `Host`, and no other origin (FS-SR-7, FS-SR-8).

**A change needs two more things** (FS-SR-13). Every request that isn't a `GET` or `HEAD` must carry:

1. `Origin`, once, naming the listener itself, for example `Origin: http://127.0.0.1:7391`. A browser adds it to
   every `fetch` `PUT` by itself. Here the rule is stricter than the gate's: a change with no `Origin` at all is
   refused.
2. The header `X-FerroScreen: 1`. A page on another site can't add a custom header without the browser asking first,
   and the gate refuses that question.

```js
await fetch("/_ferroscreen/v1/night", {
  method: "PUT",
  headers: { "X-FerroScreen": "1" },
  body: JSON.stringify({ mode: "on" }),
});
```

Neither stops another program on the same machine, which can send any header it likes. That is why nothing here can
do more than a person standing at the screen could: there is no route for the key, the upstream address, the PIN,
pairing, the network, updates, or restarting and powering off the box, and there never will be on this listener
(FS-SR-15).

## `info`

`GET /_ferroscreen/v1/info`

```json
{
  "source": "ferroscreen",
  "version": "0.1.0",
  "screen_name": "Shack",
  "paired": true,
  "key": null,
  "capabilities": {
    "backlight": true,
    "dpms": false,
    "night": true,
    "pin": false,
    "host": false,
    "network": false,
    "updates": false
  }
}
```

| Field | Meaning |
|---|---|
| `source` | Always `"ferroscreen"`: the helper answered, not FerroSpot |
| `version` | `ferroscreend`'s version |
| `screen_name` | `screen_name` from the [config](config.md), or `null` |
| `paired` | Whether a screen key is stored |
| `key` | `null` for now. Once pairing ([#24](https://github.com/gx1400/FerroScreen/issues/24)) stores them: `{"id": …, "name": …}`, the key's public id and name. **Never the key**, a part of it or a hash of it (FS-SR-2) |
| `capabilities.backlight` | Brightness can be read and set: show the slider |
| `capabilities.dpms` | The page can turn the screen off: show *Screen off*. **Always `false` so far**, on every box, because `PUT screen` refuses `off` until the helper can wake the screen ([#19](https://github.com/gx1400/FerroScreen/issues/19)). After that it says whether the box can do it, by its backlight or by the compositor |
| `capabilities.night` | The helper keeps the night mode |
| `capabilities.pin` | A screen PIN is set ([#26](https://github.com/gx1400/FerroScreen/issues/26)). Always `false` so far |
| `capabilities.host`, `.network`, `.updates` | The System tier's helper pages exist on this box (#37 to #39). Always `false` so far. Their controls are not part of this API |

## `screen`

`GET /_ferroscreen/v1/screen` answers `{"state": "on"}` or `{"state": "off"}`.

`PUT /_ferroscreen/v1/screen` with `{"state": "on"}` turns the screen on and answers with the state read back.

**`{"state": "off"}` is refused for now** with `403 screen_off_refused`, on every box and before the display is
touched. Waking the screen on a touch or a key after it was turned off is the helper's job, not the page's (FS-SR-14),
and that part isn't built yet ([#19](https://github.com/gx1400/FerroScreen/issues/19)). Until it is, a page that
could turn the screen off could leave it dark for good. #19 lifts the refusal in the same change that adds the wake.

- The screen can still be off, for example after `ferroscreend --screen off` on the box; `GET` says so and
  `{"state": "on"}` turns it on.
- `capabilities.dpms` is `false` meanwhile, so the page shows no *Screen off* button. `GET` and `{"state": "on"}`
  don't depend on it.
- On a box with no display backend at all, `GET` and `{"state": "on"}` answer `404 not_available`.

## `backlight`

`GET /_ferroscreen/v1/backlight` answers `{"percent": 40, "min": 10}`.

`PUT /_ferroscreen/v1/backlight` with `{"percent": 40}` sets the brightness and answers in the same form, with the
value read back.

- `percent` is a whole number from 0 to 100. Anything else is `400 bad_request`.
- **The floor** (FS-SR-14): a value below 10 is raised to 10, so the page can't make the screen unreadable. The answer
  holds what was set. `min` is that floor; a slider should start there.
- Brightness and on/off are separate: setting the brightness doesn't turn the screen on.
- Without `capabilities.backlight` (an HDMI monitor) both answer `404 not_available`.

## `night`

`GET /_ferroscreen/v1/night` answers `{"mode": "auto", "active": false}`.

`PUT /_ferroscreen/v1/night` with `{"mode": "on"}`, `{"mode": "off"}` or `{"mode": "auto"}` sets the mode and answers
in the same form.

- `mode` is what was last chosen; `active` is whether night mode applies right now. The page shows its night theme
  while `active` is `true`.
- `auto` follows the schedule, which comes with [#20](https://github.com/gx1400/FerroScreen/issues/20), as does the
  lower brightness at night. Until then `auto` is never active.
- The mode is kept in memory: after a restart of `ferroscreend` it is `auto` again.

## `events`

`GET /_ferroscreen/v1/events` answers `200` with `Content-Type: text/event-stream` and stays open: the helper's local
state as [server-sent events](https://html.spec.whatwg.org/multipage/server-sent-events.html), so the page doesn't
have to poll. In the page it is `new EventSource("/_ferroscreen/v1/events")`.

```text
event: screen
data: {"state":"on"}

event: night
data: {"mode":"auto","active":false}

event: paired
data: {"paired":false}

event: heartbeat
data: {}
```

| Event | Data | Sent when |
|---|---|---|
| `screen` | What `GET screen` answers | The screen's state, as the helper last read or set it, changed |
| `night` | What `GET night` answers | The mode or `active` changed |
| `paired` | `{"paired": true}` or `false`, as in `info` | A screen key was stored or removed |
| `heartbeat` | `{}` | Nothing else was sent for a while: every 15 s on a quiet stream |

- **A stream opens with the current state:** one `night` and one `paired` event, and `screen` first when the helper
  knows it. After that, one event per change, with the whole new value. Setting a value to what it already is sends
  nothing.
- **The stream carries the latest state, not a history.** There is no `id:` and no replay with `Last-Event-ID`. A
  page that reads slowly gets the newest value of each event and may miss the ones in between; after a reconnect
  the opening events bring it up to date.
- `screen` reports what the helper did or read. A screen turned off some other way (`ferroscreend --screen off` on
  the box) shows on the stream once something reads it with `GET screen`. A box with no display backend sends no
  `screen` event.
- No heartbeat for more than two intervals means the helper is gone: close the stream and open it again.
- More event names will come under `/v1` (the wake after a touch with
  [#19](https://github.com/gx1400/FerroScreen/issues/19), update progress with
  [#39](https://github.com/gx1400/FerroScreen/issues/39)), and `screen` may gain states. Ignore what you don't know.
- **Open streams are bounded** (FS-SR-11): at most 4 at once on a screen. One more answers `503 too_many_streams`, as
  JSON like any other error. A page needs one; its slot is free again when the browser closes the connection.
- It is read-only (`GET`), and nothing on it holds the key, the upstream address, the PIN or anything about the
  network or the host (FS-SR-13).

## Errors and limits

An error has the same fields as a refusal by the gate, with fixed text and nothing from the request:

```json
{"error":"not_found","message":"FerroScreen has nothing at this address.","source":"ferroscreen"}
```

`source` tells the page that the helper answered, not FerroSpot.

| Status | `error` | `message` |
|---|---|---|
| `403` | `origin_required` | Only FerroScreen's own page can change this. |
| `403` | `header_required` | A change needs the X-FerroScreen header. |
| `400` | `bad_request` | The body isn't the JSON this takes, or a value is out of range. |
| `413` | `too_large` | The body is too large. |
| `404` | `not_found` | FerroScreen has nothing at this address. |
| `404` | `not_available` | This screen has no such control. |
| `403` | `screen_off_refused` | The page can't turn the screen off yet. |
| `503` | `busy` | The screen is still handling the last request. |
| `503` | `too_many_streams` | Too many event streams are open. |
| `500` | `backend_failed` | The screen didn't take the change. See the FerroScreen log. |

The gate's own refusals (`wrong_host`, `other_origin` and the rest) are in [proxy.md](proxy.md). A method a path
doesn't have answers `405` with no body.

- **Body size:** at most 256 bytes. Unknown fields are refused, not ignored.
- **One display call at a time** (FS-SR-11). Reading or changing the screen or the backlight can take a moment. While
  one such call runs, another answers `503 busy` at once and nothing waits in a queue. A slider should send its
  value when the finger lifts, or wait for each answer before sending the next.
- **Event streams:** at most 4 at once, and each holds one copy of the state, never a queue of changes
  ([`events`](#events)).
