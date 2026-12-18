#!/bin/bash
# Speed gate: runs the release build in a headless vdesk instance, shows the
# launcher 20 times and types 32 keys, then checks p95 latencies against the
# budgets in docs/PLAN.md. Never touches the live desktop.
#
#   tools/speed-gate.sh [BINARY]
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
bin=${1:-$here/../target/release/cosmic-ext-sextant}
[ -x "$bin" ] || { echo "speed-gate: no binary at $bin (cargo build --release)" >&2; exit 2; }
command -v vdesk > /dev/null || { echo "speed-gate: vdesk not installed" >&2; exit 2; }

export VDESK_NAME=sextant-gate-$$
work=$(mktemp -d "${TMPDIR:-/tmp}/sextant-gate.XXXXXX")
sock=$work/sock
log=$work/serve.log
cleanup() { vdesk stop > /dev/null 2>&1 || true; }
trap cleanup EXIT

ts() { date '+%H:%M:%S'; }
echo "$(ts) speed-gate: vdesk $VDESK_NAME, log $log"
vdesk start 1920x1080 > /dev/null
vdesk sh env SEXTANT_SOCKET="$sock" SEXTANT_TRACE=1 WAYLAND_DEBUG=1 bash -c "'$bin' serve > '$log' 2>&1 &"
for _ in $(seq 100); do [ -S "$sock" ] && break; sleep 0.05; done
[ -S "$sock" ] || { echo "speed-gate: service did not start; see $log" >&2; exit 2; }
ctl() { vdesk sh env SEXTANT_SOCKET="$sock" "$bin" "$1"; }

for _ in $(seq 20); do
  ctl show; sleep 0.3
  ctl hide; sleep 0.2
done

ctl show; sleep 0.4
for c in s e x t a n t l a u n c h e r f i n d s m y f i l e s q u i; do
  vdesk type "$c"; sleep 0.06
done
sleep 0.3
ctl hide

status=0
python3 -I "$here/speed-parse.py" "$log" --show-budget 50 --key-budget 25 || status=$?
if [ $status -eq 0 ]; then rm -rf "$work"; else echo "$(ts) speed-gate: log kept at $log"; fi
exit $status
