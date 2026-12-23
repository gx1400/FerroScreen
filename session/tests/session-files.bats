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
