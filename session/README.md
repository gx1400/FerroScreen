# session/

The kiosk session that starts at boot and shows FerroSpot's `/screen` route through `ferroscreend`.

| Path | Content | Issue |
|---|---|---|
| `greetd/config.toml` | Auto-login of the `ferroscreen` user into labwc at boot | [#14](https://github.com/gx1400/FerroScreen/issues/14) |
| `labwc/autostart` | Hands `WAYLAND_DISPLAY` to the user manager, applies the rotation, then starts the two units below | [#14](https://github.com/gx1400/FerroScreen/issues/14), [#21](https://github.com/gx1400/FerroScreen/issues/21) |
| `labwc/rc.xml` | No default key or mouse bindings, no decorations, idle cursor hidden; the touch block for rotation | [#14](https://github.com/gx1400/FerroScreen/issues/14), [#21](https://github.com/gx1400/FerroScreen/issues/21) |
| `bin/ferroscreen-display` | Rotation, touch mapping and calibration: `configure` (installer), `calibrate` and `apply` (autostart). See [Rotation and touch](#rotation-and-touch) | [#21](https://github.com/gx1400/FerroScreen/issues/21) |
| `labwc/environment` | Takes the VT-switch keys out of the keymap | [#14](https://github.com/gx1400/FerroScreen/issues/14) |
| `systemd/ferroscreend.service` | User unit for `ferroscreend`: restarts always, sandboxed, writes only `/var/lib/ferroscreen` and the backlight. Config: [`docs/config.md`](../docs/config.md) | [#9](https://github.com/gx1400/FerroScreen/issues/9) |
| `systemd/ferroscreen-kiosk.service` | User unit for the kiosk browser: restarts always | [#14](https://github.com/gx1400/FerroScreen/issues/14) |
| `bin/ferroscreen-kiosk` | The unit's launcher: resets Chromium's exit state, waits for the helper, starts Chromium | [#14](https://github.com/gx1400/FerroScreen/issues/14) |
| `chromium/ferroscreen.json` | Chromium's managed policy: only the helper's origin loads, no dev tools, no calls home. See [Browser lockdown](#browser-lockdown) | [#16](https://github.com/gx1400/FerroScreen/issues/16) |
| `tests/` | bats tests for the launcher and for the properties of the files above | [#14](https://github.com/gx1400/FerroScreen/issues/14), [#16](https://github.com/gx1400/FerroScreen/issues/16) |
| `tests/outbound-check.sh` | Run on a box: fails when it connects anywhere but the upstream. See [Outbound-connection check](#outbound-connection-check) | [#16](https://github.com/gx1400/FerroScreen/issues/16) |
| `cage/` | Planned: `cage@.service` and its PAM file, for unrotated panels and x86 boxes | [#15](https://github.com/gx1400/FerroScreen/issues/15) |

Shell scripts here are checked by `shellcheck` and tested with `bats` in CI.

## How the session starts

1. **greetd** logs the `ferroscreen` user into `labwc` on VT 7, once per boot, with no prompt.
2. **labwc** reads `environment` and `rc.xml`, then runs `autostart`.
3. **autostart** starts `ferroscreend.service` and `ferroscreen-kiosk.service` in the user's systemd manager.
4. **The kiosk unit** runs `ferroscreen-kiosk`, which starts Chromium full screen on `http://127.0.0.1:7391/screen`.

systemd restarts the helper and the browser when either dies (FS-NFR-7). The browser comes back 2 s after it exits, plus
Chromium's start time. Neither unit has an `[Install]` section: both need the compositor's Wayland socket, so the
session starts them, never `systemctl enable`.

## Where the installer puts the files

The installer ([#17](https://github.com/gx1400/FerroScreen/issues/17)) copies them; nothing here installs itself.

| File | Installed as | Mode |
|---|---|---|
| `greetd/config.toml` | `/etc/greetd/config.toml` | 0644 root |
| `labwc/autostart`, `rc.xml`, `environment` | `/home/ferroscreen/.config/labwc/` | 0644 ferroscreen |
| `systemd/*.service` | `/etc/systemd/user/` | 0644 root |
| `bin/ferroscreen-kiosk`, `bin/ferroscreen-display` | `/usr/libexec/ferroscreen/` | 0755 root |
| `chromium/ferroscreen.json` | `/etc/chromium/policies/managed/ferroscreen.json` | 0644 root |
| (written by `ferroscreen-display configure`) | `/home/ferroscreen/.config/labwc/ferroscreen-display` | 0644 |

What the files expect from the installer:

- **Packages:** `greetd`, `labwc` and `chromium` (the name on Trixie; Bookworm's was `chromium-browser`), installed with
  `--no-install-recommends`, plus a font such as `fonts-dejavu-core` on a Lite image. Both test beds also had
  `rpi-chromium-mods`. No `seatd`: logind gives the session its seat.
- **The user:** `ferroscreen`, a system user with a locked password and a home of mode 0700. No sudo, and **no linger**:
  the user's units must end with the session.
- **Boot target:** `graphical.target`, with `greetd.service` enabled.
- **labwc config:** labwc reads only the first `rc.xml` it finds, and the user's directory comes before `/etc/xdg/labwc`.
  Keep all three labwc files together in one directory.
- **The policy:** root owns the file and its directories, and the kiosk user can't write them: a policy the browser's
  own user could edit locks nothing. Chromium reads every file in that directory, so the installer leaves no other
  file there, and adds no flags under `/etc/chromium.d/` (Debian's `chromium` wrapper reads those).

## Settings

A drop-in for `ferroscreen-kiosk.service` can set these. The defaults fit the reference setup.

| Variable | Default | Meaning |
|---|---|---|
| `FERROSCREEN_KIOSK_URL` | `http://127.0.0.1:7391/screen` | The page to show. It must be `http://` on a loopback address with a port: the browser only talks to `ferroscreend` (FS-NFR-16). Change it when `listen` in `ferroscreen.toml` changes, together with the three addresses in the policy file. |
| `FERROSCREEN_KIOSK_WAIT` | `30` | Seconds to wait for the helper before the browser starts anyway. `0` doesn't wait. |
| `FERROSCREEN_CHROMIUM` | `/usr/bin/chromium` | The Chromium binary. |

With a setting it can't use, the launcher exits with status 78 and a line in the journal
(`journalctl --user -u ferroscreen-kiosk`), and systemd doesn't restart it.

## Rotation and touch

Most panels need nothing here: with one output and no rotation, labwc maps touch to the screen by itself (the 7" DSI
panel on rig-pi4 needed no setting). For a panel mounted another way, or a box with more than one output, the installer
([#17](https://github.com/gx1400/FerroScreen/issues/17)) takes `ROTATE=0|90|180|270` (degrees clockwise) and an
optional output name, and runs, as the kiosk user:

```sh
runuser -u ferroscreen -- /usr/libexec/ferroscreen/ferroscreen-display configure 90 DSI-1
```

`configure` refuses to run as root (exit 78): it writes inside the kiosk user's own directory, where a root write could
be redirected through a link that user planted.

That writes two things into `~ferroscreen/.config/labwc/`, and is safe to run again with other values:

- **`rc.xml`, between its two `ferroscreen-display` marker lines:** `<touch mapToOutput="DSI-1">` when an output is
  named, and for a rotation a libinput `calibrationMatrix` for touch devices. labwc doesn't turn touch with the output
  on its own; its docs (labwc-config(5), *TOUCH*) say to set that matrix, and the three matrices are the ones they
  list for 90, 180 and 270 degrees clockwise.
- **`ferroscreen-display`:** the two values, `rotate=` and `output=`. At each session start, `autostart` runs
  `ferroscreen-display apply`, which turns the output with `wlr-randr --output DSI-1 --transform 90` (labwc has no
  `rc.xml` setting for that). The file is read line by line, never sourced. Without an output name, `apply` rotates
  the only output and refuses to guess when there are several. The package `wlr-randr` is needed only for a rotation.

Output names are the ones `wlr-randr` lists: `DSI-1` for a DSI panel, `HDMI-A-1` and `HDMI-A-2` for the HDMI ports.
A setting it can't use makes either command exit with status 78 and a line on stderr, and changes nothing; at session
start the kiosk then comes up unrotated. Touch Display 2 options for a box without labwc (kernel overlay `invx`, `invy`,
`swapxy`) are in [`displays/`](../displays/README.md).

**The cursor** (FS-FR-13) needs no setting. labwc hides it after `hideCursorDelay` (3 s) without mouse input, and as
soon as touch input starts; only a mouse or touchpad shows it again. So a touch-only screen shows it at most for the
first 3 s of the session, and a screen with a mouse (rig-pi5sx) shows it while the mouse moves. Touch has no mouse
emulation, so a tap never moves it.

### Touch calibration

Capacitive panels need none. A resistive SPI panel whose touch lands beside the finger gets a calibration, written by
`ferroscreen-display calibrate` as the kiosk user (it refuses root, like `configure`). It reads samples on stdin, one
line per touch: `TX TY SX SY`, the target that was shown and where the touch landed, both as fractions of the
screen's width and height from the top left (`0.1 0.1 0.12 0.08`), taken with the current `rc.xml` in effect. Three to
16 samples; four targets near the corners is the usual set.

```sh
printf '%s\n' '0.1 0.1 0.12 0.08' '0.9 0.1 0.93 0.09' '0.9 0.9 0.92 0.94' '0.1 0.9 0.11 0.93' |
  runuser -u ferroscreen -- /usr/libexec/ferroscreen/ferroscreen-display calibrate
```

It fits the libinput matrix that moves each touch onto its target (least squares), puts it after the rotation and
writes the product as the touch `calibrationMatrix` in `rc.xml`; labwc reads it at the next session start. The
correction alone is saved as `calibration=` in the settings file, so a second run starts from the one in effect, and
`configure` keeps it while the rotation stays the same and drops it (with a note) when it changes.
`ferroscreen-display calibrate reset` drops it and keeps the rotation.

Samples it can't use exit with status 65 and change nothing: fewer than three, all on one line, a target outside the
screen, anything but plain decimal numbers, touches that miss a straight-line fit by more than 5 % of the screen, or a
fit that would shrink or stretch touch more than five times. Samples come on stdin and never on a command line
(FS-SR-17), so the "touch the four corners" page (the rest of #21, after its UI criteria) can hand them over as data.

The matrix applies to every touch device labwc sees, not to one panel: a box with two touchscreens can't calibrate
them apart. A `LIBINPUT_CALIBRATION_MATRIX` udev rule could, but it needs root to write; see `docs/decisions.md`.

**How the files are written:** `configure` and `calibrate` write each file to a new `mktemp` name in the same
directory, then rename it over the old one, keeping its mode. They refuse an `rc.xml` or settings file that is a
symlink. The settings file is written first, and put back if `rc.xml` can't be.

## Browser lockdown

`chromium/ferroscreen.json` is a managed policy: Chromium reads it from `/etc/chromium/policies/managed/` at start and
the person at the screen can't change what it sets (FS-NFR-16, FS-SR-20 to 23). The flags stay in the launcher; the
policy is a file, never a flag.

| What | Policies |
|---|---|
| Only the helper's origin loads: `http://127.0.0.1:7391`. Every other URL typed, linked or opened is refused, including `file:`, `data:`, `chrome:` and `https:` | `URLBlocklist` `["*"]`, `URLAllowlist` |
| A new tab or window shows the screen, not Chromium's new-tab page (which the block list doesn't cover) | `NewTabPageLocation` |
| Nothing the browser or the page asks for leaves the box. Every request that isn't for `127.0.0.1:7391` goes to a proxy address where nothing listens, so it fails on the box: images, scripts and `fetch()` calls of the page as well as Chromium's own calls | `ProxySettings`, `QuicAllowed`, `WebRtcIPHandling` |
| No developer tools, no remote debugging | `DeveloperToolsAvailability` `2`, `RemoteDebuggingAllowed` |
| No extensions, pop-ups, private windows, guest or extra profiles | `ExtensionInstallBlocklist` `["*"]`, `DefaultPopupsSetting`, `IncognitoModeAvailability`, `BrowserGuestModeEnabled`, `BrowserAddPersonEnabled` |
| No downloads, file dialogs, file access from the page, or printing | `DownloadRestrictions` `3`, `AllowFileSelectionDialogs`, `DefaultFileSystem…GuardSetting`, `PrintingEnabled` |
| No translate, password manager, autofill, sign-in, sync, spellcheck, Safe Browsing lookups, metrics or background mode | `TranslateEnabled`, `PasswordManagerEnabled`, `Autofill…`, `BrowserSignin`, `SyncDisabled`, `Spellcheck…`, `SafeBrowsingProtectionLevel`, `MetricsReportingEnabled`, `BackgroundModeEnabled` |
| The other calls home: component updates, field trials, search and suggestions, error-page and time lookups, DNS over HTTPS, casting, feedback | the rest of the file |

**Why the proxy setting.** Chromium 156 from Debian Trixie, started by the launcher with every other policy here, still
opened connections to Google within the first minute: an update check (`update.googleapis.com`) and a sign-in cookie
check (`accounts.google.com`). None of the policies here or the launcher's flags turns those two off. The block list
doesn't help either: it covers pages, not what a page loads, so a hostile page could still fetch from anywhere. With
the proxy setting both kinds of request end at `127.0.0.1:9`. Port 9 is below 1024, so no program of the kiosk user
can listen there. `<-loopback>` in the bypass list removes Chromium's built-in exceptions (`localhost`, `[::1]`, the
rest of `127.0.0.0/8`, link-local addresses), which leaves the helper's `127.0.0.1:7391` as the only place reached
directly. The bypass names the port on purpose: bare `127.0.0.1` would let the page reach every service on loopback,
FerroSpot itself on a screen that runs on the hotspot, past the helper's gate (FS-SR-10, FS-SR-11).

**When the helper listens elsewhere.** The policy names `127.0.0.1:7391` three times: the allowlist, the new-tab page
and the bypass. If `listen` in `ferroscreen.toml` changes, change them with it, and `FERROSCREEN_KIOSK_URL`. The
helper-owned origin (FS-SR-15) needs both its own `URLAllowlist` entry and its own `ProxyBypassList` entry when it is
built; without the second, its requests go to the dead proxy.

**What isn't in the file.** No policy stops a page from opening a second window on a tap; the window could only show
the helper's origin. Keyboard shortcuts of the compositor are `labwc/rc.xml`'s job.

**Looking at it on a box.** `chrome://policy` is blocked like every other URL, so it can't be opened on a locked-down
screen. To see the list, start Chromium by hand in a session without the two `URL…list` lines. That was done in a
container with Chromium 156: every policy showed status *OK*, except the two older autofill policies, which showed
*Deprecated* (they stay for older Chromium versions; `AutofillSettings` replaces them).

## Outbound-connection check

`tests/outbound-check.sh` watches the kernel's socket table for a while and fails when the box holds a connection to
anything but loopback and the addresses given (FS-NFR-11, FS-SR-23). On an idle, paired screen, over SSH:

```sh
sudo session/tests/outbound-check.sh -d 600 192.168.1.20   # the upstream's IP; add DNS and NTP servers if used
```

It prints each destination that isn't allowed with the process that holds it (the process needs root), and exits 1.
A connection that came in to a listening port, such as the SSH login, is left out. It looks once a second, so a
connection shorter than that can slip through: run `tcpdump` beside it for the full proof. The script's own header
has the details.

## Getting out of the kiosk

There is no way out at the screen's own keyboard: no terminal, no menu, no VT switch. That is the point of `rc.xml` and
`environment`. To work on the box, log in over SSH, or stop the session from there with `systemctl stop greetd`, which
leaves the login prompt on tty1.

If labwc itself ever exits, greetd shows a text login on VT 7 and the kiosk comes back at the next boot.

## What is checked where

**In CI (bats, shellcheck):** the launcher's flags, its URL and wait checks, the exit-state reset, and the properties of
the config files (no default bindings, no exit actions, both units started by `autostart`, no `[Install]`). For #16:
the policy's values one by one; that the launcher passes exactly its eight flags and none that drops the sandbox, web
security or opens a debugging port; that the kiosk unit adds no flags or environment; that none of those switches
appears in any session file (FS-SR-21); and the outbound check against canned `ss` output.

**By hand in a container, Chromium 156.0.8078.159 from Debian Trixie under labwc (headless backend), started by the
launcher** (through a stand-in that added `--no-sandbox`, which a root user in a container needs, and a net log):

- With the policy, 10 minutes idle: `outbound-check.sh` passed; without it, it failed within a minute.
- With the policy, a page that loads images from `1.1.1.1`, `[::1]`, `127.0.0.2`, `127.0.0.1:7401` and a link-local
  address and fetches an outside site and `127.0.0.1:7401`: nothing left the box and no other loopback listener was
  reached, while its own origin and an `EventSource` on it loaded. Without the proxy setting, `1.1.1.1`, the outside
  site and both other loopback addresses were reached; with the bypass as bare `127.0.0.1`, `127.0.0.1:7401` was.
- `--remote-debugging-port=9222` added by hand: refused ("disallowed by the system admin"), nothing listened.
- Headless, which only starts without the developer-tools policy, so with the rest of the file:
  `http://127.0.0.1:7392`, `http://localhost:7391`, `file:`, `data:` and `https:` URLs were blocked by the policy
  (`ERR_BLOCKED_BY_ADMINISTRATOR`); `chrome:`, `view-source:` and `javascript:` URLs given at start brought up the
  screen instead; `window.open` without a tap returned nothing.

Not checked: a URL typed or a link followed in a running kiosk (it has no address bar to type in), `window.open` on
a tap, and anything with the sandbox on.

**By hand in a container, labwc 0.8.3 from Debian Trixie, headless:** labwc reads `rc.xml` without loading its default
key or mouse bindings, runs `autostart` with `WAYLAND_DISPLAY` set, and takes `XKB_DEFAULT_OPTIONS` from `environment`.
`systemd-analyze verify --user` accepts both units.

**Still to check on hardware** (a Pi 4 or Pi 5 with Trixie Lite; the test beds ran labwc 0.20.2 and Chromium 156):

1. Power on: auto-login, then `/screen` or the helper's fallback page full screen, with no desktop, bar or prompt.
2. `pkill chromium` as the kiosk user: the page is back within 10 s (FS-NFR-4).
3. After a power cut or a `kill -9`, no "Restore pages?" bubble.
4. No yellow warning bar with this flag set. The test beds ran it without the two `--disable-...` flags and `--app`.
5. Ctrl+Alt+F1 does nothing, and neither do Super+Return, Alt+Tab or a right-click on the bare background while the
   browser restarts.
6. The cursor hides 3 s after the mouse stops and returns when it moves (`hideCursor` needs a recent labwc).
7. Touch lands under the finger on the 7" DSI panel with no `mapToOutput` set.
8. `systemctl --user show-environment` lists `WAYLAND_DISPLAY`, and both units are active.
9. For each of `configure 90`, `180` and `270` on a touch panel, then a new session: the page fills the turned screen,
   and touch lands under the finger in all four corners (#21). Untested so far: if a rotation turns the wrong way,
   the matrices for 90 and 270 swap.
10. On the touch-only panel the cursor is gone 3 s after the session starts and never comes back on a tap.
11. On a resistive panel (or a capacitive one with deliberately skewed samples): after `calibrate` and a new session,
    touch lands on the four targets; after `calibrate reset`, it is back where it was.
12. With the policy installed (#16): `/screen` loads and updates live as before (event stream included), with no
    "managed by your organization" notice or other bar on the screen.
13. `outbound-check.sh -d 600` with the upstream's address passes on an idle, paired screen, with `tcpdump` beside it.
14. Ctrl+Shift+I, F12, Ctrl+N, Ctrl+T, Ctrl+O, Ctrl+P, Ctrl+S and Ctrl+L do nothing useful: no dev tools, no dialog,
    no address bar, and any new window shows the screen.
15. The sandbox is on: the launcher runs unchanged as the `ferroscreen` user (the container runs used `--no-sandbox`).
