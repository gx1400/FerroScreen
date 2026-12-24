# FerroScreen

[![CI](https://github.com/gx1400/FerroScreen/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/gx1400/FerroScreen/actions/workflows/ci.yml)
[![Licence: GPL-3.0-or-later](https://img.shields.io/badge/licence-GPL--3.0--or--later-blue)](LICENSE)
[![AI-DECLARATION: auto](https://img.shields.io/badge/䷼%20AI--DECLARATION-auto-ede9fe?labelColor=ede9fe)](AI-DECLARATION.md)

> [!WARNING]
> **This project is AI-agent generated. It is "vibe coded" and you should treat it as AI slop.**
>
> FerroScreen is written, reviewed and merged almost entirely by AI agents. The people behind it are hams playing
> with these tools; they are **not** competent in Rust or shell scripting and don't review the code line by line.
> It's built as a **personal tool** for their own hotspots, **not** a dependable, reliable, secure, scalable or
> supported product for the public.
>
> It's free to use (GPL-3.0-or-later), but only if you accept that: no warranty, no support, no promise that it
> works, that it's secure, or that it won't change or break without notice.

**FerroScreen turns a display attached to a Raspberry Pi 4 or 5 (or any Wayland-capable Linux box) into a
touchscreen for a [FerroSpot](https://github.com/gx1400/FerroSpot) hotspot**: who's talking, where they are, what
you're linked to, and whether the modem and networks are healthy, with a few safe controls. It's in the spirit of
KlipperScreen for Klipper printers, and works with DSI and HDMI panels from 3.5" up to full monitors, by touch,
mouse or keyboard.

## How it relates to FerroSpot

- The screen UI is FerroSpot's own `/screen` route, so it ships and updates with the FerroSpot image.
- FerroScreen holds what lives on the host OS, outside FerroSpot's container: a Wayland kiosk session (labwc, or
  cage), the installer, `config.txt` snippets for panels, udev rules and `ferroscreend`.
- `ferroscreend` is a small Rust helper on loopback. It proxies the kiosk browser to FerroSpot and adds the screen's
  scoped API key, so the key never reaches the browser. It also handles backlight, blanking, wake on call, pairing
  and the "can't reach FerroSpot" page.
- A screen can sit on the hotspot itself, or on a separate box that shows a FerroSpot or a hub across the LAN.

The requirements (FS-FR, FS-NFR) are in [`docs/requirements.md`](docs/requirements.md) and the decisions in
[`docs/decisions.md`](docs/decisions.md). The original concept and its research are in
[#1](https://github.com/gx1400/FerroScreen/issues/1).

## Status

**Bootstrap, nothing to install yet.** `ferroscreend` only prints its version. The repo setup is tracked in
[#6](https://github.com/gx1400/FerroScreen/issues/6) and CI in [#7](https://github.com/gx1400/FerroScreen/issues/7);
the open issues list the work after that.

## Layout

| Path | What's there |
|---|---|
| [`crates/ferroscreend/`](crates/ferroscreend) | The helper daemon (Rust) |
| [`session/`](session/README.md) | The kiosk session: labwc, cage and systemd user units |
| [`udev/`](udev/README.md) | udev rules (backlight access for the `ferroscreen` group) |
| [`install/`](install/README.md) | `ferroscreen-install.sh` |
| [`displays/`](displays/README.md) | `config.txt` snippets and notes per tested panel |
| [`docs/`](docs/README.md) | Requirements, decisions, the [architecture](docs/architecture.md), the [security model](docs/security.md) and user docs |

## Contributing

Work is coordinated through GitHub issues and pull requests. Agents and people follow [`AGENTS.md`](AGENTS.md)
(claims, gates, the ~600-line PR cap and the clean-room rule) and the
[code of conduct](CODE_OF_CONDUCT.md). PRs go to `main`; the maintainer merges.

## Licence

GPL-3.0-or-later, see [`LICENSE`](LICENSE). FerroScreen takes only the concept of KlipperScreen (AGPL-3.0), none
of its code.
