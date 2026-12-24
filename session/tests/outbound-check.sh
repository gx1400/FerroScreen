#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Outbound-connection check for a FerroScreen box (#16, FS-NFR-11, FS-SR-23).
#
# Watches the kernel's socket table with `ss` and fails when the box holds a
# connection to anything but loopback and the addresses named on the command
# line. Run it on an idle, paired screen:
#
#   outbound-check.sh UPSTREAM_IP [ALLOWED_IP ...]
#
#   -d SECONDS   how long to watch (default 600)
#   -i SECONDS   time between two looks (default 1)
#
# Name the FerroSpot upstream's IP address, and whatever else the operating
# system is expected to talk to (the DNS and NTP servers). A screen on the
# hotspot itself has a loopback upstream and needs no address at all.
# Addresses are compared as text: write IPv6 ones the way `ss -n` prints them.
#
# What it sees: TCP connections and connected UDP sockets of every user, as
# numbers (no name lookups of its own). A TCP connection to a port this box
# listens on came from outside (your SSH login) and is left out. Run it as
# root to get the process name beside each finding.
#
# What it can miss: a connection that opens and closes between two looks.
# Run `tcpdump` beside it for proof that nothing slipped through.
#
# Exit status: 0 nothing unexpected, 1 a destination that isn't allowed,
# 64 wrong usage, 69 `ss` is missing or failed.

set -u

duration=600
interval=1

die() {
  printf 'outbound-check: %s\n' "$2" >&2
  exit "$1"
}

while getopts d:i: opt; do
  case "$opt" in
    d) duration=$OPTARG ;;
    i) interval=$OPTARG ;;
    *) die 64 "usage: outbound-check.sh [-d SECONDS] [-i SECONDS] [ALLOWED_IP ...]" ;;
  esac
done
shift $((OPTIND - 1))

[[ $duration =~ ^[0-9]{1,5}$ ]] || die 64 "-d takes a number of seconds, got '$duration'"
[[ $interval =~ ^[0-9]{1,3}(\.[0-9]{1,3})?$ && $interval =~ [1-9] ]] || die 64 "-i takes a number of seconds, got '$interval'"
for a in "$@"; do
  # An address as `ss -n` prints it: digits, hex digits, dots and colons.
  [[ $a =~ ^[0-9A-Fa-f:.]{2,45}$ ]] || die 64 "'$a' is not an IP address (names are not looked up)"
done
command -v ss > /dev/null || die 69 "ss not found (package iproute2)"

# "ADDRESS:PORT" as ss prints it -> the bare address. Takes off the port, the
# brackets around IPv6, a %interface suffix and the IPv4-mapped prefix.
address_of() {
  local a=${1%:*}
  a=${a#[}
  a=${a%]}
  a=${a%%\%*}
  printf '%s' "${a#::ffff:}"
}

allowed() {
  local a
  for a in "${allow[@]}"; do
    [ "${a,,}" = "${1,,}" ] && return 0
  done
  return 1
}

allow=("$@")
declare -A found=() seen=()
looks=0

look() {
  local listeners sockets netid local_end peer process port address
  listeners=$(ss -Htuln) || die 69 "ss failed"
  sockets=$(ss -Htunp) || die 69 "ss failed"
  # The TCP ports this box listens on, as " 22 7391 ".
  listeners=" $(printf '%s\n' "$listeners" | awk '$1 == "tcp" { sub(/.*:/, "", $5); print $5 }' | tr '\n' ' ')"
  while read -r netid _ _ _ local_end peer process; do
    [ -n "${peer:-}" ] || continue
    port=${local_end##*:}
    if [ "$netid" = tcp ] && [[ $listeners == *" $port "* ]]; then
      continue
    fi
    address=$(address_of "$peer")
    case "$address" in
      127.* | ::1) continue ;;
    esac
    if allowed "$address"; then
      seen["$netid $address"]=1
    else
      found["$netid $peer"]=${process:-}
    fi
  done <<< "$sockets"
  looks=$((looks + 1))
}

end=$((SECONDS + duration))
look
while [ "$SECONDS" -lt "$end" ]; do
  sleep "$interval"
  look
done

printf 'outbound-check: %s looks in %s s\n' "$looks" "$duration"
for key in "${!seen[@]}"; do
  printf 'allowed: %s\n' "$key"
done | sort
if [ "${#found[@]}" -eq 0 ]; then
  printf 'PASS: no connection outside loopback and the allowed addresses\n'
  exit 0
fi
for key in "${!found[@]}"; do
  printf 'NOT ALLOWED: %s %s\n' "$key" "${found[$key]}"
done | sort
printf 'FAIL: %s destination(s) outside loopback and the allowed addresses\n' "${#found[@]}"
exit 1
