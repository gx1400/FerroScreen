#!/usr/bin/env bats
# SPDX-License-Identifier: GPL-3.0-or-later
# Tests for session/bin/ferroscreen-kiosk (#14). A stub stands in for
# Chromium and records its arguments.

setup() {
  kiosk="$BATS_TEST_DIRNAME/../bin/ferroscreen-kiosk"
  export HOME="$BATS_TEST_TMPDIR/home"
  unset XDG_CONFIG_HOME
  mkdir -p "$HOME"
  export ARGS_FILE="$BATS_TEST_TMPDIR/args"
  export FERROSCREEN_CHROMIUM="$BATS_TEST_TMPDIR/chromium"
  cat > "$FERROSCREEN_CHROMIUM" <<'EOF'
#!/bin/sh
printf '%s\n' "$@" > "$ARGS_FILE"
EOF
  chmod +x "$FERROSCREEN_CHROMIUM"
  # No helper runs in most tests, so don't wait for one.
  export FERROSCREEN_KIOSK_WAIT=0
  unset FERROSCREEN_KIOSK_URL
}

teardown() {
  if [ -n "${listener_pid:-}" ]; then
    kill "$listener_pid" 2>/dev/null || true
  fi
}

@test "starts Chromium as a Wayland kiosk on the helper's /screen" {
  run "$kiosk"
  [ "$status" -eq 0 ]
  grep -qx -- '--kiosk' "$ARGS_FILE"
  grep -qx -- '--ozone-platform=wayland' "$ARGS_FILE"
  grep -qx -- '--no-first-run' "$ARGS_FILE"
  grep -qx -- '--noerrdialogs' "$ARGS_FILE"
  grep -qx -- '--password-store=basic' "$ARGS_FILE"
  grep -qx -- '--app=http://127.0.0.1:7391/screen' "$ARGS_FILE"
}

@test "turns off Chromium's own network traffic (FS-NFR-11)" {
  run "$kiosk"
  [ "$status" -eq 0 ]
  grep -qx -- '--disable-background-networking' "$ARGS_FILE"
  grep -qx -- '--disable-component-update' "$ARGS_FILE"
}

@test "passes no flag that Chromium answers with a warning bar" {
  run "$kiosk"
  [ "$status" -eq 0 ]
  ! grep -Eq -- '--(host-resolver-rules|no-sandbox|disable-web-security|ignore-certificate-errors|disable-infobars)' "$ARGS_FILE"
}

@test "keeps Chromium's sandbox and opens no debugging port (FS-SR-21)" {
  run "$kiosk"
  [ "$status" -eq 0 ]
  # A plain `! grep` only counts as the last line of a test, hence `run`.
  for flags in \
    'no-sandbox|disable-(setuid|seccomp-filter|namespace|gpu)-sandbox|disable-web-security' \
    'remote-debugging-(port|pipe|address)|remote-allow-origins|auto-open-devtools-for-tabs' \
    'disable-site-isolation-trials|allow-running-insecure-content|load-extension|enable-automation'; do
    run grep -E -- "--($flags)" "$ARGS_FILE"
    [ "$status" -eq 1 ]
  done
}

@test "passes exactly the flags listed here: a new one needs a look at FS-SR-21" {
  run "$kiosk"
  [ "$status" -eq 0 ]
  want='--kiosk
--ozone-platform=wayland
--no-first-run
--noerrdialogs
--password-store=basic
--disable-background-networking
--disable-component-update
--app=http://127.0.0.1:7391/screen'
  [ "$(cat "$ARGS_FILE")" = "$want" ]
}

@test "takes another loopback URL from FERROSCREEN_KIOSK_URL" {
  FERROSCREEN_KIOSK_URL='http://127.0.0.1:7400/screen' run "$kiosk"
  [ "$status" -eq 0 ]
  grep -qx -- '--app=http://127.0.0.1:7400/screen' "$ARGS_FILE"

  FERROSCREEN_KIOSK_URL='http://[::1]:7391/screen' run "$kiosk"
  [ "$status" -eq 0 ]
  grep -qxF -- '--app=http://[::1]:7391/screen' "$ARGS_FILE"
}

@test "refuses a URL that is not the loopback helper" {
  for bad in \
    'http://192.168.1.10:7391/screen' \
    'https://127.0.0.1:7391/screen' \
    'http://127.0.0.1/screen' \
    'http://127.0.0.1.example.org:7391/screen' \
    'http://localhost:7391/screen' \
    'http://127.0.0.1:7391/screen --no-sandbox' \
    'file:///etc/passwd'; do
    FERROSCREEN_KIOSK_URL="$bad" run "$kiosk"
    [ "$status" -eq 78 ]
    [[ "$output" == *FERROSCREEN_KIOSK_URL* ]]
    [ ! -e "$ARGS_FILE" ]
  done
}

@test "refuses a wait time that is not a number" {
  FERROSCREEN_KIOSK_WAIT='soon' run "$kiosk"
  [ "$status" -eq 78 ]
  [[ "$output" == *FERROSCREEN_KIOSK_WAIT* ]]
  [ ! -e "$ARGS_FILE" ]
}

@test "resets Chromium's exit state so no restore bubble appears" {
  prefs="$HOME/.config/chromium/Default/Preferences"
  mkdir -p "$(dirname "$prefs")"
  printf '%s' '{"profile":{"exit_type":"Crashed","exited_cleanly":false,"name":"x"}}' > "$prefs"
  run "$kiosk"
  [ "$status" -eq 0 ]
  [ "$(cat "$prefs")" = '{"profile":{"exit_type":"Normal","exited_cleanly":true,"name":"x"}}' ]
}

@test "finds the profile under XDG_CONFIG_HOME" {
  export XDG_CONFIG_HOME="$BATS_TEST_TMPDIR/xdg"
  prefs="$XDG_CONFIG_HOME/chromium/Default/Preferences"
  mkdir -p "$(dirname "$prefs")"
  printf '%s' '{"exit_type": "SessionEnded", "exited_cleanly": false}' > "$prefs"
  run "$kiosk"
  [ "$status" -eq 0 ]
  [ "$(cat "$prefs")" = '{"exit_type":"Normal", "exited_cleanly":true}' ]
}

@test "starts without a profile (first boot)" {
  [ ! -e "$HOME/.config/chromium" ]
  run "$kiosk"
  [ "$status" -eq 0 ]
  [ -s "$ARGS_FILE" ]
}

@test "starts the browser anyway when the helper never listens" {
  # Port 1 on loopback: nothing listens there.
  start=$SECONDS
  FERROSCREEN_KIOSK_URL='http://127.0.0.1:1/screen' FERROSCREEN_KIOSK_WAIT=1 run "$kiosk"
  [ "$status" -eq 0 ]
  [[ "$output" == *"nothing listens on 127.0.0.1:1"* ]]
  [ -s "$ARGS_FILE" ]
  [ $((SECONDS - start)) -le 5 ]
}

@test "starts at once when the helper listens" {
  command -v python3 > /dev/null || skip "python3 is needed for the test listener"
  port=47391
  python3 -m http.server "$port" --bind 127.0.0.1 --directory "$BATS_TEST_TMPDIR" \
    > /dev/null 2>&1 3>&- &
  listener_pid=$!
  for _ in $(seq 1 50); do
    if (exec 9<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then break; fi
    sleep 0.1
  done
  start=$SECONDS
  FERROSCREEN_KIOSK_URL="http://127.0.0.1:$port/screen" FERROSCREEN_KIOSK_WAIT=20 run "$kiosk"
  [ "$status" -eq 0 ]
  [[ "$output" != *"nothing listens"* ]]
  [ -s "$ARGS_FILE" ]
  [ $((SECONDS - start)) -le 5 ]
}
