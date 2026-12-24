# The local API: `/_ferroscreen/v1`

FerroSpot's `/screen` page runs in the kiosk browser and is loaded through `ferroscreend`. On the same origin,
`ferroscreend` answers a few paths itself, so the page can find out that it runs on a FerroScreen and control the
screen it is shown on ([#11](https://github.com/gx1400/FerroScreen/issues/11), FS-FR-9). This is the contract for
those paths. The code is `crates/ferroscreend/src/local_api.rs`.

- Everything is under `/_ferroscreen/v1/`. A change that breaks a client gets a new prefix (`/v2`); new fields and new
  capability names may appear under `/v1` at any time, so a client ignores what it doesn't know.
- Nothing below `/_ferroscreen/` is ever forwarded to FerroSpot. A path that isn't listed here answers `404`. The
  prefix is matched exactly: `/_FerroScreen/` is not the helper's and is handled like any other path, so it will be
  forwarded once the [proxy](proxy.md) forwards.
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

`night`, `screen` (on and off), `backlight` (brightness) and the `events` stream are not built yet; they are the
next parts of #11. Until then the capabilities below only say what the box could do, and the rule for changes
below has no route to apply to.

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
    "dpms": true,
    "night": false,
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
| `capabilities.dpms` | The screen can be turned off and on, by its backlight or by the compositor: show *Screen off* |
| `capabilities.night` | The helper keeps the night mode. `false` until that part is built |
| `capabilities.pin` | A screen PIN is set ([#26](https://github.com/gx1400/FerroScreen/issues/26)). Always `false` so far |
| `capabilities.host`, `.network`, `.updates` | The System tier's helper pages exist on this box (#37 to #39). Always `false` so far. Their controls are not part of this API |

## Errors

An error has the same fields as a refusal by the gate, with fixed text and nothing from the request:

```json
{"error":"not_found","message":"FerroScreen has nothing at this address.","source":"ferroscreen"}
```

`source` tells the page that the helper answered, not FerroSpot.

| Status | `error` | `message` |
|---|---|---|
| `403` | `origin_required` | Only FerroScreen's own page can change this. |
| `403` | `header_required` | A change needs the X-FerroScreen header. |
| `404` | `not_found` | FerroScreen has nothing at this address. |

The gate's own refusals (`wrong_host`, `other_origin` and the rest) are in [proxy.md](proxy.md). A method a path
doesn't have answers `405` with no body.
