#!/usr/bin/env bats
# SPDX-License-Identifier: GPL-3.0-or-later
# Tests for session/tests/outbound-check.sh (#16, FS-SR-23). A stub stands in
# for `ss`: it prints $SS_DIR/listen for the listener query, and for the Nth
# socket query $SS_DIR/sockets.N, or $SS_DIR/sockets when that file is absent.

setup() {
  check="$BATS_TEST_DIRNAME/outbound-check.sh"
  export SS_DIR="$BATS_TEST_TMPDIR/ss"
  mkdir -p "$SS_DIR" "$BATS_TEST_TMPDIR/bin"
  cat > "$BATS_TEST_TMPDIR/bin/ss" <<'EOF'
#!/bin/sh
case "$1" in
  -Htuln) cat "$SS_DIR/listen" ;;
  -Htunp)
    n=$(($(cat "$SS_DIR/count" 2>/dev/null || echo 0) + 1))
    echo "$n" > "$SS_DIR/count"
    if [ -e "$SS_DIR/sockets.$n" ]; then cat "$SS_DIR/sockets.$n"; else cat "$SS_DIR/sockets"; fi
    ;;
  *) echo "unexpected ss arguments: $*" >&2; exit 2 ;;
esac
EOF
  chmod +x "$BATS_TEST_TMPDIR/bin/ss"
  PATH="$BATS_TEST_TMPDIR/bin:$PATH"
  # What a paired screen looks like: sshd and the helper listen, Chromium
  # talks to the helper, the helper talks to the upstream at 192.168.1.20.
  cat > "$SS_DIR/listen" <<'EOF'
udp   UNCONN 0      0            0.0.0.0:5353       0.0.0.0:*
tcp   LISTEN 0      128          0.0.0.0:22         0.0.0.0:*
tcp   LISTEN 0      1024       127.0.0.1:7391       0.0.0.0:*
tcp   LISTEN 0      128             [::]:22            [::]:*
EOF
  cat > "$SS_DIR/sockets" <<'EOF'
tcp   ESTAB  0      0          127.0.0.1:7391     127.0.0.1:40112 users:(("ferroscreend",pid=612,fd=11))
tcp   ESTAB  0      0          127.0.0.1:40112    127.0.0.1:7391  users:(("chromium",pid=701,fd=30))
tcp   ESTAB  0      0       192.168.1.50:51822 192.168.1.20:8080  users:(("ferroscreend",pid=612,fd=12))
tcp   ESTAB  0      0       192.168.1.50:22     192.168.1.9:50044
EOF
}

@test "passes when the box talks only to loopback and the upstream" {
  run "$check" -d 0 192.168.1.20
  [ "$status" -eq 0 ]
  [[ "$output" == *"allowed: tcp 192.168.1.20"* ]]
  [[ "$output" == *"PASS"* ]]
  [[ "$output" != *"NOT ALLOWED"* ]]
}

@test "fails on the upstream too when no address is allowed" {
  run "$check" -d 0
  [ "$status" -eq 1 ]
  [[ "$output" == *"NOT ALLOWED: tcp 192.168.1.20:8080"* ]]
  [[ "$output" == *"FAIL: 1 destination"* ]]
}

@test "fails on a connection of Chromium's own and names the process" {
  echo 'tcp   ESTAB  0      0       192.168.1.50:40500 142.250.72.14:443 users:(("chromium",pid=701,fd=41))' \
    >> "$SS_DIR/sockets"
  run "$check" -d 0 192.168.1.20
  [ "$status" -eq 1 ]
  [[ "$output" == *'NOT ALLOWED: tcp 142.250.72.14:443 users:(("chromium",pid=701,fd=41))'* ]]
}

@test "leaves out a connection that came in to a listening port" {
  # The SSH login from 192.168.1.9 is in every sample and never reported.
  run "$check" -d 0 192.168.1.20
  [ "$status" -eq 0 ]
  [[ "$output" != *"192.168.1.9"* ]]
}

@test "sees connected UDP sockets, such as a DNS lookup" {
  echo 'udp   ESTAB  0      0  192.168.1.50%eth0:43210  192.168.1.1:53' >> "$SS_DIR/sockets"
  run "$check" -d 0 192.168.1.20
  [ "$status" -eq 1 ]
  [[ "$output" == *"NOT ALLOWED: udp 192.168.1.1:53"* ]]
  run "$check" -d 0 192.168.1.20 192.168.1.1
  [ "$status" -eq 0 ]
}

@test "reads IPv6, IPv4-mapped and interface-scoped addresses" {
  cat >> "$SS_DIR/sockets" <<'EOF'
tcp   ESTAB  0      0      [::1]:7391             [::1]:40200
tcp   ESTAB  0      0      [::ffff:127.0.0.1]:7391 [::ffff:127.0.0.1]:40300
tcp   ESTAB  0      0      [fe80::1%eth0]:40400   [fe80::2%eth0]:8080
tcp   ESTAB  0      0      [2001:db8::50]:40600   [2001:db8::99]:443
tcp   ESTAB  0      0      [::ffff:192.168.1.50]:40700 [::ffff:192.168.1.20]:8080
EOF
  run "$check" -d 0 192.168.1.20 FE80::2
  [ "$status" -eq 1 ]
  [[ "$output" == *"NOT ALLOWED: tcp [2001:db8::99]:443"* ]]
  [[ "$output" == *"FAIL: 1 destination"* ]]
  [[ "$output" == *"allowed: tcp fe80::2"* ]]
}

@test "keeps a destination that shows up in one look only" {
  cp "$SS_DIR/sockets" "$SS_DIR/sockets.2"
  echo 'tcp   ESTAB  0      0       192.168.1.50:40500 203.0.113.7:443' >> "$SS_DIR/sockets.2"
  # -d counts whole seconds, so 2 gives at least one full second of looks.
  run "$check" -d 2 -i 0.2 192.168.1.20
  [ "$status" -eq 1 ]
  [[ "$output" == *"NOT ALLOWED: tcp 203.0.113.7:443"* ]]
  [ "$(cat "$SS_DIR/count")" -ge 3 ]
}

@test "refuses settings it can't use" {
  run "$check" -d soon
  [ "$status" -eq 64 ]
  run "$check" -i 0
  [ "$status" -eq 64 ]
  run "$check" -x
  [ "$status" -eq 64 ]
  run "$check" -d 0 ferrospot.local
  [ "$status" -eq 64 ]
  [[ "$output" == *"not an IP address"* ]]
  [ ! -e "$SS_DIR/count" ]
}

@test "stops when ss fails" {
  rm "$SS_DIR/sockets"
  run "$check" -d 0
  [ "$status" -eq 69 ]
  [[ "$output" != *"PASS"* ]]
}
