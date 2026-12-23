# displays/

`config.txt` snippets and notes for each tested panel, and the matrix of what's been tested on which board
([#22](https://github.com/gx1400/FerroScreen/issues/22)). No panel notes yet.

Planned: the Raspberry Pi Touch Display 2 (5" and 7"), the original 7" Touch Display, Waveshare DSI panels, small
HDMI panels and SPI panels. Rotation, touch mapping and touch calibration are
[#21](https://github.com/gx1400/FerroScreen/issues/21).

## Rotation

In the kiosk session, rotate with the installer's `ROTATE` setting: it turns the output and the touch input together
([`session/README.md`, Rotation and touch](../session/README.md#rotation-and-touch)). That is the way for every panel
FerroScreen supports, because the session always runs labwc. A resistive panel whose touch lands beside the finger is
calibrated with `ferroscreen-display calibrate`
([`session/README.md`, Touch calibration](../session/README.md#touch-calibration)).

## Touch Display 2 without a desktop

Raspberry Pi's own documentation for the Touch Display 2 (read 2026-12-23,
<https://www.raspberrypi.com/documentation/accessories/touch-display-2.html>) gives two settings that work below the
compositor. Neither is needed in the FerroScreen session; they are for a box that shows the console only, or to
correct a panel whose touch is mirrored before labwc sees it.

- **Console rotation** on the kernel command line (`/boot/firmware/cmdline.txt`), in degrees clockwise:
  `video=DSI-1:720x1280@60,rotate=90`. It turns every connected display, not only the panel.
- **Touch axes** as options of the panel's overlay in `config.txt`, for example
  `dtoverlay=vc4-kms-dsi-ili9881-7inch,invx,invy`:

  | Option | Effect |
  |---|---|
  | `invx` | Inverts the touch X axis (left/right) |
  | `invy` | Inverts the touch Y axis (up/down) |
  | `swapxy` | Swaps the touch X and Y axes |

  Use them only when touch is wrong with no rotation set
  (for example a panel mounted upside down in its case): with them and a `ROTATE` setting together, the correction
  is applied twice.

Keep every `config.txt` line under 98 characters: the firmware drops the rest of a longer line.
