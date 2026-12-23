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
  [ -z "$(find "$FERROSCREEN_LABWC_DIR" -name '.ferroscreen-display.*')" ]
}

@test "configure refuses an rc.xml or settings file that is a symlink" {
  mv "$rc" "$BATS_TEST_TMPDIR/real-rc.xml"
  ln -s "$BATS_TEST_TMPDIR/real-rc.xml" "$rc"
  run "$display" configure 90 DSI-1
  [ "$status" -eq 78 ]
  [[ "$output" == *symlink* ]]
  [ ! -e "$settings" ]
  rm "$rc"
  mv "$BATS_TEST_TMPDIR/real-rc.xml" "$rc"

  : > "$BATS_TEST_TMPDIR/elsewhere"
  ln -s "$BATS_TEST_TMPDIR/elsewhere" "$settings"
  cp "$rc" "$BATS_TEST_TMPDIR/before"
  run "$display" configure 90 DSI-1
  [ "$status" -eq 78 ]
  [ ! -s "$BATS_TEST_TMPDIR/elsewhere" ]
  cmp "$rc" "$BATS_TEST_TMPDIR/before"
  [ -z "$(find "$FERROSCREEN_LABWC_DIR" -name '.ferroscreen-display.*')" ]
}

# Samples for calibrate: the four targets at 10 % from each edge, and where a
# touch lands on a panel whose touch reads 0.9 times the distance from the
# top left, plus 0.05: the one that needs "0.9 0 0.05 0 0.9 0.05".
skewed_samples() {
  printf '%s\n' '0.1 0.1 0.0555556 0.0555556' '0.9 0.1 0.9444444 0.0555556' \
    '0.9 0.9 0.9444444 0.9444444' '0.1 0.9 0.0555556 0.9444444'
}

# The same targets on a panel that needs C = "0.9 0 0.02 0 0.8 0.1": scaled
# differently on each axis and off centre, so C doesn't commute with a
# rotation and the order of a product shows in the numbers.
asymmetric_samples() {
  printf '%s\n' '0.1 0.1 0.0888889 0' '0.9 0.1 0.9777778 0' \
    '0.9 0.9 0.9777778 1' '0.1 0.9 0.0888889 1'
}

# With C in effect, touch still misses by D = "1.05 0.05 -0.03 0 0.95 0.04"
# (a shear, so D and C don't commute either).
asymmetric_again_samples() {
  printf '%s\n' '0.1 0.1 0.1208020 0.0631579' '0.9 0.1 0.8827068 0.0631579' \
    '0.9 0.9 0.8426065 0.9052632' '0.1 0.9 0.0807018 0.9052632'
}

# Touch lands exactly on the targets.
exact_samples() {
  printf '%s\n' '0.1 0.1 0.1 0.1' '0.9 0.1 0.9 0.1' '0.9 0.9 0.9 0.9' '0.1 0.9 0.1 0.9'
}

calibration() {
  sed -n 's/^calibration=//p' "$settings"
}

@test "calibrate fits the matrix and writes it to rc.xml" {
  run "$display" calibrate < <(skewed_samples)
  [ "$status" -eq 0 ]
  [ "$(calibration)" = '0.900000 0.000000 0.050000 0.000000 0.900000 0.050000' ]
  [[ "$(touch_block)" == *'<calibrationMatrix>0.900000 0.000000 0.050000 0.000000 0.900000 0.050000</calibrationMatrix>'* ]]
  [ "$(sed -n 1,2p "$settings")" = $'rotate=0\noutput=' ]
  well_formed
}

@test "calibrate puts the calibration after the rotation" {
  "$display" configure 90 DSI-1
  run "$display" calibrate < <(skewed_samples)
  [ "$status" -eq 0 ]
  # C x R(90) with R(90) = 0 -1 1 / 1 0 0.
  [[ "$(touch_block)" == *'<calibrationMatrix>0.000000 -0.900000 0.950000 0.900000 0.000000 0.050000</calibrationMatrix>'* ]]
  [[ "$(touch_block)" == *'mapToOutput="DSI-1"'* ]]
  [ "$(grep -c '<calibrationMatrix>' "$rc")" -eq 1 ]
  well_formed
}

@test "calibrate multiplies C x R, not R x C" {
  "$display" configure 90 DSI-1
  run "$display" calibrate < <(asymmetric_samples)
  [ "$status" -eq 0 ]
  [ "$(calibration)" = '0.900000 0.000000 0.020000 0.000000 0.800000 0.100000' ]
  # C x R(90). R x C would give 0 -0.8 0.9 / 0.9 0 0.02.
  [[ "$(touch_block)" == *'<calibrationMatrix>0.000000 -0.900000 0.920000 0.800000 0.000000 0.100000</calibrationMatrix>'* ]]
}

@test "calibrate again multiplies D x C, not C x D" {
  "$display" calibrate < <(asymmetric_samples)
  run "$display" calibrate < <(asymmetric_again_samples)
  [ "$status" -eq 0 ]
  # C x D would give 0.945 0.045 -0.007 / 0 0.76 0.132.
  [ "$(calibration)" = '0.945000 0.040000 -0.004000 0.000000 0.760000 0.135000' ]
  [[ "$(touch_block)" == *'<calibrationMatrix>0.945000 0.040000 -0.004000 0.000000 0.760000 0.135000</calibrationMatrix>'* ]]
}

@test "calibrate fits a panel with a mirrored axis" {
  printf '%s\n' '0.1 0.1 0.9 0.1' '0.9 0.1 0.1 0.1' '0.9 0.9 0.1 0.9' '0.1 0.9 0.9 0.9' |
    "$display" calibrate
  [ "$(calibration)" = '-1.000000 0.000000 1.000000 0.000000 1.000000 0.000000' ]
}

@test "calibrate again starts from the calibration in effect" {
  "$display" calibrate < <(skewed_samples)
  # With the first calibration in effect touch lands on target, so a second
  # run must keep it, not reset to the identity.
  run "$display" calibrate < <(exact_samples)
  [ "$status" -eq 0 ]
  [ "$(calibration)" = '0.900000 0.000000 0.050000 0.000000 0.900000 0.050000' ]
}

@test "configure keeps the calibration for the same rotation and drops it for another" {
  "$display" configure 180 DSI-1
  "$display" calibrate < <(skewed_samples)
  run "$display" configure 180 DSI-1
  [ "$status" -eq 0 ]
  [ -n "$(calibration)" ]
  run "$display" configure 90 DSI-1
  [ "$status" -eq 0 ]
  [[ "$output" == *"calibrate again"* ]]
  [ -z "$(calibration)" ]
  [[ "$(touch_block)" == *'<calibrationMatrix>0 -1 1 1 0 0</calibrationMatrix>'* ]]
}

@test "calibrate reset keeps the rotation only" {
  "$display" configure 270 HDMI-A-1
  "$display" calibrate < <(skewed_samples)
  run "$display" calibrate reset
  [ "$status" -eq 0 ]
  [ "$(cat "$settings")" = $'rotate=270\noutput=HDMI-A-1' ]
  [[ "$(touch_block)" == *'<calibrationMatrix>0 1 0 -1 0 1</calibrationMatrix>'* ]]
}

@test "calibrate refuses samples it can't use, and changes nothing" {
  "$display" configure 90 DSI-1
  cp "$rc" "$BATS_TEST_TMPDIR/before"
  cp "$settings" "$BATS_TEST_TMPDIR/settings-before"
  bad=(
    $'0.1 0.1 0.1 0.1\n0.9 0.9 0.9 0.9'                                  # too few
    $'0.1 0.1 0.1 0.1\n0.5 0.5 0.5 0.5\n0.9 0.9 0.9 0.9\n0.2 0.2 0.2 0.2' # one line
    $'0.1 0.1 0.1 0.1\n0.9 0.1 0.9 0.1\n0.9 0.9 0.9 0.9\n0.1 0.9 0.5 0.5' # no straight fit
    $'0.1 0.1 1e1 0.1\n0.9 0.1 0.9 0.1\n0.9 0.9 0.9 0.9'                 # not plain
    $'0.1 0.1 0.1 0.1"/><x\n0.9 0.1 0.9 0.1\n0.9 0.9 0.9 0.9'            # markup
    $'1.5 0.1 0.1 0.1\n0.9 0.1 0.9 0.1\n0.9 0.9 0.9 0.9'                 # target off screen
    $'0.1 0.1 9 0.1\n0.9 0.1 0.9 0.1\n0.9 0.9 0.9 0.9'                   # touch far off
    $'0.1 0.1 0.45 0.45\n0.9 0.1 0.55 0.45\n0.9 0.9 0.55 0.55\n0.1 0.9 0.45 0.55' # stretch too far
    ''
  )
  for samples in "${bad[@]}"; do
    run "$display" calibrate <<< "$samples"
    [ "$status" -eq 65 ]
    cmp "$rc" "$BATS_TEST_TMPDIR/before"
    cmp "$settings" "$BATS_TEST_TMPDIR/settings-before"
  done
  [ -z "$(find "$FERROSCREEN_LABWC_DIR" -name '.ferroscreen-display.*')" ]
}

@test "calibrate takes samples on stdin only" {
  run "$display" calibrate 0.1 0.1 0.1 0.1
  [ "$status" -eq 64 ]
  [ ! -e "$settings" ]
}

@test "calibrate refuses to run as root, and changes nothing" {
  printf '#!/bin/sh\necho 0\n' > "$bin/id"
  chmod +x "$bin/id"
  cp "$rc" "$BATS_TEST_TMPDIR/before"
  run "$display" calibrate < <(skewed_samples)
  [ "$status" -eq 78 ]
  [[ "$output" == *"runuser -u ferroscreen -- /usr/libexec/ferroscreen/ferroscreen-display calibrate"* ]]
  cmp "$rc" "$BATS_TEST_TMPDIR/before"
  [ ! -e "$settings" ]
}

# Swap in an mv that fails only when it would replace rc.xml, so save()
# writes the settings file and then can't write rc.xml.
fail_rc_mv() {
  real_mv=$(command -v mv)
  # shellcheck disable=SC2016 # $last and $@ belong to the stub
  printf '#!/bin/sh\nfor last; do :; done\ncase $last in */rc.xml) exit 1 ;; esac\nexec %s "$@"\n' \
    "$real_mv" > "$bin/mv"
  chmod +x "$bin/mv"
}

@test "calibrate puts the old settings back when rc.xml can't be written" {
  "$display" configure 90 DSI-1
  cp "$rc" "$BATS_TEST_TMPDIR/before"
  cp "$settings" "$BATS_TEST_TMPDIR/settings-before"
  fail_rc_mv
  run "$display" calibrate < <(asymmetric_samples)
  [ "$status" -eq 78 ]
  [[ "$output" == *"can't rewrite"* ]]
  cmp "$rc" "$BATS_TEST_TMPDIR/before"
  cmp "$settings" "$BATS_TEST_TMPDIR/settings-before"
  [ -z "$(find "$FERROSCREEN_LABWC_DIR" -name '.ferroscreen-display.*')" ]
}

@test "a first configure leaves no settings file when rc.xml can't be written" {
  cp "$rc" "$BATS_TEST_TMPDIR/before"
  fail_rc_mv
  run "$display" configure 90 DSI-1
  [ "$status" -eq 78 ]
  cmp "$rc" "$BATS_TEST_TMPDIR/before"
  [ ! -e "$settings" ]
  [ -z "$(find "$FERROSCREEN_LABWC_DIR" -name '.ferroscreen-display.*')" ]
}

@test "apply reads a settings file with a calibration" {
  "$display" configure 90 DSI-1
  "$display" calibrate < <(skewed_samples)
  run "$display" apply
  [ "$status" -eq 0 ]
  [ "$(cat "$CALLS")" = "--output DSI-1 --transform 90" ]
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
  for bad in $'rotate=45\noutput=DSI-1' $'rotate=90\noutput=DSI-1;id' $'rotate=90\noutput=$(id)' \
    $'rotate=90\noutput=DSI-1\ncalibration=1 0 0 0 1' $'rotate=90\noutput=DSI-1\ncalibration=1 0 0 0 1 $(id)'; do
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
