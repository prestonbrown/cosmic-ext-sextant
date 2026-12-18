#!/bin/bash
# Checks clipboard history end to end in the vdesk test desktop (headless sway,
# which offers wlr data control only): copies are recorded, a restore reaches
# wl-paste and stays after the restoring call returns, and the store on disk is
# private. Never touches the live desktop: every wl-copy/wl-paste runs through
# `vdesk sh`.
#
# Not covered here: a password-manager hint (wl-copy offers one MIME type, so it
# cannot offer a hint beside text); the unit tests cover that policy.
set -euo pipefail

cd "$(dirname "$0")/.."
export VDESK_NAME=clip-$$
WORK=$(mktemp -d)
FAILS=0

say() { echo "$(date +%H:%M:%S.%3N) $*"; }
ok() { say "ok    $*"; }
bad() { say "FAIL  $*"; FAILS=$((FAILS + 1)); }
check() { # check DESCRIPTION EXPECTED ACTUAL
    if [ "$2" == "$3" ]; then ok "$1"; else bad "$1: expected [$2] got [$3]"; fi
}

cleanup() {
    exec 3>&- 2>/dev/null || true
    vdesk stop >/dev/null 2>&1 || true
    rm -rf "$WORK"
}
trap cleanup EXIT

cargo build --release --example clipboard-check >/dev/null
BIN=$PWD/target/release/examples/clipboard-check

# A 3x2 red PNG.
python3 - "$WORK/tiny.png" <<'PY'
import struct, sys, zlib
def chunk(t, d):
    c = struct.pack('>I', len(d)) + t + d
    return c + struct.pack('>I', zlib.crc32(t + d) & 0xffffffff)
raw = b''.join(b'\x00' + bytes([255, 0, 0] * 3) for _ in range(2))
open(sys.argv[1], 'wb').write(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', 3, 2, 8, 2, 0, 0, 0)) + chunk(b'IDAT', zlib.compress(raw)) + chunk(b'IEND', b''))
PY

vdesk start >/dev/null
say "vdesk $VDESK_NAME up"
mkfifo "$WORK/in"
STORE=$WORK/data/cosmic-ext-sextant/clipboard
vdesk run sh -c "exec '$BIN' '$STORE' < '$WORK/in' >> '$WORK/out' 2> '$WORK/err'"
exec 3>"$WORK/in"
for _ in $(seq 50); do grep -aq '^ready' "$WORK/out" 2>/dev/null && break; sleep 0.1; done
grep -aq '^ready' "$WORK/out" || { bad "the watcher did not start"; cat "$WORK/err"; exit 1; }

ask() { # ask COMMAND: prints the reply up to its "end" line
    : >"$WORK/out"
    echo "$1" >&3
    for _ in $(seq 50); do grep -aq '^end$' "$WORK/out" && break; sleep 0.1; done
    grep -av '^end$' "$WORK/out" || true
}

vdesk sh wl-copy alpha; sleep 0.4
vdesk sh wl-copy beta; sleep 0.4
vdesk sh sh -c "wl-copy --type image/png < '$WORK/tiny.png'"; sleep 0.4
vdesk sh wl-copy "   "; sleep 0.4   # whitespace only: not recorded

LIST=$(ask list)
echo "$LIST" | sed 's/^/        /'
check "three entries recorded" 3 "$(echo "$LIST" | grep -c .)"
check "newest first" "image beta alpha" "$(echo "$LIST" | awk '{print ($2=="image")?"image":$NF}' | tr '\n' ' ' | sed 's/ $//')"
check "the image's size is read from the PNG" "Image 3×2" "$(echo "$LIST" | head -1 | cut -d' ' -f6-)"

ask "restore alpha" >/dev/null; sleep 0.5
check "wl-paste returns the restored text" "alpha" "$(vdesk sh wl-paste --no-newline)"
sleep 1
check "and it is still there a second later" "alpha" "$(vdesk sh wl-paste --no-newline)"
TYPES=$(vdesk sh wl-paste --list-types | LC_ALL=C sort | tr '\n' ' ')
check "the restore offers the text aliases" "STRING UTF8_STRING application/x-cosmic-ext-sextant-clip text/plain text/plain;charset=utf-8 " "$TYPES"

LIST=$(ask list)
check "restoring did not add an entry" 3 "$(echo "$LIST" | grep -c .)"
check "the restored entry is now first" "alpha" "$(echo "$LIST" | head -1 | awk '{print $NF}')"

ask "restore Image 3×2" >/dev/null; sleep 0.5
vdesk sh sh -c "wl-paste --type image/png > '$WORK/back.png'"
if cmp -s "$WORK/tiny.png" "$WORK/back.png"; then ok "the restored image is byte-identical"; else bad "the restored image differs"; fi

LIST=$(ask list)
check "still three entries after an image restore" 3 "$(echo "$LIST" | grep -c .)"

echo quit >&3; sleep 0.5
check "the store directory is 0700" 700 "$(stat -c %a "$STORE")"
check "every file in it is 0600" "" "$(find "$STORE" -type f ! -perm 600 | tr '\n' ' ')"
check "the index lists three entries" 3 "$(grep -vc '^sextant-clipboard-index' "$STORE/index.tsv")"
check "three blobs on disk" 3 "$(ls "$STORE"/*.blob | wc -l)"

if [ "$FAILS" -eq 0 ]; then say "all checks passed"; else say "$FAILS check(s) failed"; echo "--- watcher log"; cat "$WORK/err"; exit 1; fi
