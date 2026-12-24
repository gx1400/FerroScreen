#!/usr/bin/env bats
# SPDX-License-Identifier: GPL-3.0-or-later
# Checks on the session's config files (#14): the properties the kiosk
# depends on, so that a later edit can't quietly drop one.

setup() {
  session="$BATS_TEST_DIRNAME/.."
}

# Prints a file without its comments. $1 = file, $2 = xml | hash.
uncommented() {
  if [ "$2" = xml ]; then
    python3 - "$1" <<'EOF'
import re, sys
print(re.sub(r"<!--.*?-->", "", open(sys.argv[1], encoding="utf-8").read(), flags=re.S))
EOF
  else
    grep -Ev '^[[:space:]]*(#|$)' "$1"
  fi
}

@test "rc.xml is well-formed XML" {
  run python3 - "$session/labwc/rc.xml" <<'EOF'
import sys, xml.dom.minidom
doc = xml.dom.minidom.parse(sys.argv[1])
assert doc.documentElement.tagName == "labwc_config", doc.documentElement.tagName
EOF
  [ "$status" -eq 0 ]
}

@test "rc.xml drops labwc's default key and mouse bindings" {
  rc=$(uncommented "$session/labwc/rc.xml" xml)
  # Defaults stay away only if a bind exists and <default /> does not.
  [[ "$rc" != *"<default"* ]]
  [[ "$rc" == *"<keybind "* ]]
  [[ "$rc" == *"<mousebind "* ]]
}

@test "rc.xml has no action that leaves the kiosk" {
  rc=$(uncommented "$session/labwc/rc.xml" xml)
  for action in Exit Execute ShowMenu Reconfigure Kill Close ToggleFullscreen ToggleDecorations; do
    [[ "$rc" != *"name=\"$action\""* ]]
  done
  # Every action in the file is one of these three.
  others=$(printf '%s\n' "$rc" | grep -o '<action name="[^"]*"' | sort -u |
    grep -Ev '"(None|Focus|Raise)"$' || true)
  [ -z "$others" ]
}

@test "rc.xml hides the idle cursor and turns decorations off" {
  rc=$(uncommented "$session/labwc/rc.xml" xml)
  [[ "$rc" == *"<hideCursor>yes</hideCursor>"* ]]
  [[ "$rc" == *'<windowRule identifier="*" serverDecoration="no" />'* ]]
}

@test "the labwc environment takes the VT-switch keys away" {
  run uncommented "$session/labwc/environment" hash
  [ "$status" -eq 0 ]
  [ "$output" = "XKB_DEFAULT_OPTIONS=srvrkeys:none" ]
}

@test "autostart hands over WAYLAND_DISPLAY, then starts both units" {
  bin="$BATS_TEST_TMPDIR/bin"
  mkdir -p "$bin"
  export CALLS="$BATS_TEST_TMPDIR/calls"
  cat > "$bin/systemctl" <<'EOF'
#!/bin/sh
printf '%s\n' "$*" >> "$CALLS"
EOF
  chmod +x "$bin/systemctl"
  # labwc runs the file with sh.
  PATH="$bin:$PATH" run sh "$session/labwc/autostart"
  [ "$status" -eq 0 ]
  [ "$(sed -n 1p "$CALLS")" = "--user import-environment WAYLAND_DISPLAY" ]
  [ "$(sed -n 2p "$CALLS")" = "--user --no-block start ferroscreend.service ferroscreen-kiosk.service" ]
  [ "$(wc -l < "$CALLS")" -eq 2 ]
}

@test "autostart applies the rotation before it starts the browser (#21)" {
  body=$(uncommented "$session/labwc/autostart" hash)
  apply=$(printf '%s\n' "$body" | grep -n '^/usr/libexec/ferroscreen/ferroscreen-display apply$' | cut -d: -f1)
  start=$(printf '%s\n' "$body" | grep -n 'start ferroscreend.service ferroscreen-kiosk.service' | cut -d: -f1)
  [ -n "$apply" ]
  [ "$apply" -lt "$start" ]
}

@test "the cursor hides on its own and touch never moves it (FS-FR-13)" {
  rc=$(uncommented "$session/labwc/rc.xml" xml)
  # labwc hides the cursor when touch starts and after hideCursorDelay
  # without pointer input, so a touch-only box never shows it once the
  # first delay is over. Mouse emulation would move the pointer on touch.
  delay=$(printf '%s\n' "$rc" | sed -n 's/.*<hideCursorDelay>\([0-9]*\)<\/hideCursorDelay>.*/\1/p')
  [ -n "$delay" ]
  [ "$delay" -ge 1000 ]
  [ "$delay" -le 5000 ]
  [[ "$rc" != *'mouseEmulation="yes"'* ]]
}

@test "greetd logs in the ferroscreen user, never root, into labwc" {
  cfg=$(uncommented "$session/greetd/config.toml" hash)
  initial=$(printf '%s\n' "$cfg" | sed -n '/^\[initial_session\]/,/^\[default_session\]/p')
  [[ "$initial" == *'user = "ferroscreen"'* ]]
  [[ "$initial" == *'command = "labwc"'* ]]
  [[ "$cfg" != *'"root"'* ]]
}

@test "the kiosk unit restarts the browser and is started only by the session" {
  unit=$(uncommented "$session/systemd/ferroscreen-kiosk.service" hash)
  [[ "$unit" == *$'\nRestart=always\n'* ]]
  [[ "$unit" == *$'\nRestartSec=2\n'* ]]
  [[ "$unit" == *$'\nStartLimitIntervalSec=0\n'* ]]
  [[ "$unit" == *$'\nAfter=ferroscreend.service\n'* ]]
  [[ "$unit" == *$'\nExecStart=/usr/libexec/ferroscreen/ferroscreen-kiosk\n'* ]]
  [[ "$unit" != *"[Install]"* ]]
}

@test "the kiosk unit adds no flags or environment of its own (FS-SR-21)" {
  unit=$(uncommented "$session/systemd/ferroscreen-kiosk.service" hash)
  # One command, the launcher, with no arguments; its flags are tested in
  # kiosk.bats. Nothing in the unit reaches Chromium another way.
  [ "$(printf '%s\n' "$unit" | grep -c '^Exec')" -eq 1 ]
  [[ "$unit" != *"Environment"* ]]
}

@test "no session file drops the sandbox or opens a debugging port (FS-SR-21)" {
  # Every file the installer copies, comments included: the launcher, the
  # units, the compositor and greeter config and Chromium's policy.
  run grep -rniE 'no-sandbox|disable-[a-z-]*sandbox|disable-web-security|remote-debugging|remote-allow-origins' \
    "$session/bin" "$session/systemd" "$session/labwc" "$session/greetd" "$session/chromium"
  [ "$status" -eq 1 ]
}

@test "ferroscreend's unit is started only by the session too" {
  unit=$(uncommented "$session/systemd/ferroscreend.service" hash)
  [[ "$unit" != *"[Install]"* ]]
  [[ "$unit" != *"WantedBy="* ]]
}

@test "no unit or config file runs anything as root or with sudo" {
  run grep -rnE '(^|[^[:alnum:]_])(sudo|pkexec|User=root)([^[:alnum:]_]|$)' \
    "$session/labwc" "$session/systemd" "$session/greetd" "$session/bin"
  [ "$status" -eq 1 ]
}
