#!/usr/bin/env bats
# SPDX-License-Identifier: GPL-3.0-or-later
# Tests for session/bin/ferroscreen-display (#21): rotation and touch
# mapping. A stub stands in for wlr-randr and records its arguments.

setup() {
  display="$BATS_TEST_DIRNAME/../bin/ferroscreen-display"
  export FERROSCREEN_LABWC_DIR="$BATS_TEST_TMPDIR/labwc"
  mkdir -p "$FERROSCREEN_LABWC_DIR"
  cp "$BATS_TEST_DIRNAME/../labwc/rc.xml" "$FERROSCREEN_LABWC_DIR/rc.xml"
  rc="$FERROSCREEN_LABWC_DIR/rc.xml"
  settings="$FERROSCREEN_LABWC_DIR/ferroscreen-display"

  bin="$BATS_TEST_TMPDIR/bin"
  mkdir -p "$bin"
  export CALLS="$BATS_TEST_TMPDIR/calls"
  # Without arguments the stub lists outputs the way wlr-randr does: the
  # name first on an unindented line, details indented below it.
  export OUTPUTS="DSI-1"
  cat > "$bin/wlr-randr" <<'EOF'
#!/bin/sh
if [ $# -eq 0 ]; then
  for o in $OUTPUTS; do
    printf '%s "Some panel"\n  Enabled: yes\n  Modes:\n    800x480 px, 60.000000 Hz\n' "$o"
  done
  exit 0
fi
printf '%s\n' "$*" >> "$CALLS"
EOF
  chmod +x "$bin/wlr-randr"
  # configure refuses euid 0. An id stub makes every test run as a plain
  # user, whoever runs bats (a container runs it as root).
  printf '#!/bin/sh\necho 1000\n' > "$bin/id"
  chmod +x "$bin/id"
  PATH="$bin:$PATH"
}

# The touch block of rc.xml, markers excluded.
touch_block() {
  sed -n '/ferroscreen-display:begin/,/ferroscreen-display:end/p' "$rc" | sed '1d;$d'
}

well_formed() {
  python3 - "$rc" <<'EOF'
import sys, xml.dom.minidom
xml.dom.minidom.parse(sys.argv[1])
EOF
}

@test "the shipped rc.xml has one empty touch block" {
  [ "$(grep -c 'ferroscreen-display:begin' "$rc")" -eq 1 ]
  [ "$(grep -c 'ferroscreen-display:end' "$rc")" -eq 1 ]
  [ -z "$(touch_block)" ]
}

@test "configure 0 without an output leaves labwc's defaults" {
  run "$display" configure 0
  [ "$status" -eq 0 ]
  [ -z "$(touch_block)" ]
  [ "$(cat "$settings")" = $'rotate=0\noutput=' ]
  well_formed
}

@test "configure maps touch to the named output" {
  run "$display" configure 0 HDMI-A-1
  [ "$status" -eq 0 ]
  block=$(touch_block)
  [[ "$block" == *'<touch deviceName="" mapToOutput="HDMI-A-1" mouseEmulation="no" />'* ]]
  [[ "$block" != *calibrationMatrix* ]]
  well_formed
}

@test "configure writes labwc's matrix for each rotation" {
  for pair in '90:0 -1 1 1 0 0' '180:-1 0 1 0 -1 1' '270:0 1 0 -1 0 1'; do
    deg=${pair%%:*}
    matrix=${pair#*:}
    run "$display" configure "$deg" DSI-1
    [ "$status" -eq 0 ]
    block=$(touch_block)
    [[ "$block" == *'mapToOutput="DSI-1"'* ]]
    [[ "$block" == *'<device category="touch">'* ]]
    [[ "$block" == *"<calibrationMatrix>$matrix</calibrationMatrix>"* ]]
    [ "$(grep -c '<calibrationMatrix>' "$rc")" -eq 1 ]
    [ "$(cat "$settings")" = "rotate=$deg"$'\n'"output=DSI-1" ]
    well_formed
  done
}

@test "configure can be run again and back to 0" {
  "$display" configure 90 DSI-1
  run "$display" configure 0
  [ "$status" -eq 0 ]
  [ -z "$(touch_block)" ]
  # Everything outside the block is the shipped file, unchanged.
  diff <(sed '/ferroscreen-display:begin/,/ferroscreen-display:end/d' "$rc") \
    <(sed '/ferroscreen-display:begin/,/ferroscreen-display:end/d' "$BATS_TEST_DIRNAME/../labwc/rc.xml")
}

@test "configure keeps the file's mode" {
  chmod 0640 "$rc"
  run "$display" configure 180 DSI-1
  [ "$status" -eq 0 ]
  [ "$(stat -c %a "$rc")" = 640 ]
}

@test "configure refuses a rotation or output it can't use, and changes nothing" {
  cp "$rc" "$BATS_TEST_TMPDIR/before"
  for args in '45' '-90' '90x' '' '90 DSI-1"/><x' '90 ../x' '90 a b' '90 -DSI'; do
    # shellcheck disable=SC2086 # split on purpose: one test case per word list
    run "$display" configure $args
    [ "$status" -eq 78 ]
    cmp "$rc" "$BATS_TEST_TMPDIR/before"
    [ ! -e "$settings" ]
  done
}

@test "configure refuses an rc.xml without exactly one touch block" {
  sed -i '/ferroscreen-display:end/d' "$rc"
  run "$display" configure 90 DSI-1
  [ "$status" -eq 78 ]
  [[ "$output" == *"rc.xml"* ]]
  [ ! -e "$settings" ]
}

@test "configure refuses to run as root, and changes nothing" {
  # Swap the id stub for one that reports euid 0.
  printf '#!/bin/sh\necho 0\n' > "$bin/id"
  chmod +x "$bin/id"
  cp "$rc" "$BATS_TEST_TMPDIR/before"
  run "$display" configure 90 DSI-1
  [ "$status" -eq 78 ]
  [[ "$output" == *"runuser -u ferroscreen -- /usr/libexec/ferroscreen/ferroscreen-display configure 90 DSI-1"* ]]
  cmp "$rc" "$BATS_TEST_TMPDIR/before"
  [ ! -e "$settings" ]
  [ -z "$(find "$FERROSCREEN_LABWC_DIR" -name '*.new.*')" ]
}

@test "apply without settings does nothing" {
  run "$display" apply
  [ "$status" -eq 0 ]
  [ ! -e "$CALLS" ]
}

@test "apply at 0 degrees leaves the output alone" {
  "$display" configure 0 DSI-1
  run "$display" apply
  [ "$status" -eq 0 ]
  [ ! -e "$CALLS" ]
}

@test "apply rotates the named output" {
  "$display" configure 270 HDMI-A-1
  run "$display" apply
  [ "$status" -eq 0 ]
  [ "$(cat "$CALLS")" = "--output HDMI-A-1 --transform 270" ]
}

@test "apply finds the output when there is only one" {
  "$display" configure 90
  run "$display" apply
  [ "$status" -eq 0 ]
  [ "$(cat "$CALLS")" = "--output DSI-1 --transform 90" ]
}

@test "apply refuses to guess between two outputs" {
  export OUTPUTS="DSI-1 HDMI-A-1"
  "$display" configure 90
  run "$display" apply
  [ "$status" -eq 78 ]
  [[ "$output" == *"output="* ]]
  [ ! -e "$CALLS" ]
}

@test "apply refuses a settings file it didn't write" {
  for bad in $'rotate=45\noutput=DSI-1' $'rotate=90\noutput=DSI-1;id' $'rotate=90\noutput=$(id)'; do
    printf '%s\n' "$bad" > "$settings"
    run "$display" apply
    [ "$status" -eq 78 ]
    [ ! -e "$CALLS" ]
  done
}

@test "unknown commands get the usage line" {
  run "$display" rotate 90
  [ "$status" -eq 64 ]
  [[ "$output" == *"usage:"* ]]
}
