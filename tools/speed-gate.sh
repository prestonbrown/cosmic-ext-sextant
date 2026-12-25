#!/bin/bash
# Speed gate: runs the release build in a headless vdesk instance, shows the
# launcher 20 times and types 52 keys (app names that fill the list with icons,
# a sum, and a power tower that is expensive to evaluate, each erased with
# Backspace), then checks p95 latencies against the budgets in docs/DESIGN.md.
# Every show and key must be measured. Never touches the live desktop.
#
#   tools/speed-gate.sh [BINARY]
#
# The log is deleted on a pass unless SEXTANT_GATE_KEEP=1. SEXTANT_GATE_SCALE=2 measures on
# a screen of that scale.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
bin=${1:-$here/../target/release/cosmic-ext-sextant}
[ -x "$bin" ] || { echo "speed-gate: no binary at $bin (cargo build --release)" >&2; exit 2; }
command -v vdesk > /dev/null || { echo "speed-gate: vdesk not installed" >&2; exit 2; }

scale=${SEXTANT_GATE_SCALE:-1}
export VDESK_NAME=sextant-gate-$$
work=$(mktemp -d "${TMPDIR:-/tmp}/sextant-gate.XXXXXX")
sock=$work/sock
# The service logs to the file beside its socket (main.rs).
log=$work/sock.log
cleanup() { vdesk stop > /dev/null 2>&1 || true; }
trap cleanup EXIT

ts() { date '+%H:%M:%S'; }
echo "$(ts) speed-gate: vdesk $VDESK_NAME, log $log"
vdesk start "$((1920 * scale))x$((1080 * scale))" > /dev/null
[ "$scale" = 1 ] || vdesk sh swaymsg output HEADLESS-1 scale "$scale" > /dev/null
vdesk sh env ${SEXTANT_GATE_HOME:+HOME="$SEXTANT_GATE_HOME"} SEXTANT_SOCKET="$sock" XDG_CONFIG_HOME="$work/config" XDG_STATE_HOME="$work/state" XDG_DATA_HOME="$work/data" SEXTANT_NO_IMPORT=1 SEXTANT_NO_ACCOUNTS=1 SEXTANT_NO_NOTIFY=1 SEXTANT_TRACE=1 WAYLAND_DEBUG=1 bash -c "'$bin' serve > '$log' 2>&1 &"
for _ in $(seq 100); do [ -S "$sock" ] && break; sleep 0.05; done
[ -S "$sock" ] || { echo "speed-gate: service did not start; see $log" >&2; exit 2; }
# Measure a warm service: the first icon lookups build libcosmic's icon-theme
# cache (about 300 ms), and a show during that waits for it.
for _ in $(seq 100); do grep -q 'loaded .* apps' "$log" && break; sleep 0.05; done
grep -q 'loaded .* apps' "$log" || { echo "speed-gate: apps never loaded; see $log" >&2; exit 2; }
# SEXTANT_NO_START: if the service under test died, fail rather than start a
# fresh one (which would run against the real home folders).
ctl() { vdesk sh env SEXTANT_NO_START=1 SEXTANT_SOCKET="$sock" "$bin" "$1"; }

for _ in $(seq 20); do
  ctl show; sleep 0.3
  ctl hide; sleep 0.2
done

ctl show; sleep 0.4
words=(fire term code libr '12*34' '9^9^9')
keys=0
for word in "${words[@]}"; do
  for ((i = 0; i < ${#word}; i++)); do vdesk type "${word:i:1}"; sleep 0.06; done
  for ((i = 0; i < ${#word}; i++)); do vdesk key BackSpace; sleep 0.06; done
  keys=$((keys + 2 * ${#word}))
done
sleep 0.3
ctl hide

# Rapid toggling (Super pressed twice quickly) must not crash the service:
# 150 shows each followed at once by a hide, in one write.
python3 -I - "$sock" <<'EOF'
import socket, sys, time
for _ in range(150):
    s = socket.socket(socket.AF_UNIX)
    s.connect(sys.argv[1])
    s.sendall(b"show 0\nhide\n")
    s.close()
    time.sleep(0.05)
EOF
sleep 0.5
if ! ctl hide 2> /dev/null; then
  echo "$(ts) speed-gate: FAIL service died during rapid show/hide; log kept at $log"
  exit 1
fi

status=0
python3 -I "$here/speed-parse.py" "$log" --show-budget 50 --key-budget 25 \
  --search-budget 5 --expect-shows 21 --expect-keys "$keys" || status=$?
if [ $status -eq 0 ] && [ -z "${SEXTANT_GATE_KEEP:-}" ]; then rm -rf "$work"; else echo "$(ts) speed-gate: log kept at $log"; fi
exit $status
