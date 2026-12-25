#!/bin/bash
# Records the panel while its height changes, in the real cosmic-comp nested inside a headless
# vdesk desktop at scale 2, and fails when a frame shows it squeezed or stretched. The panel's
# top edge is at one place on the screen however tall the panel is; in a frame scaled to another
# height it is not. It also fails when bits of a name stay in the preview pane after another row
# is selected. Everything started here has runtime, config, data, state and home folders of
# its own, and is stopped by its process id. Never touches the live desktop or the real home.
#
#   cargo build --release && tools/resize-check.sh
#
# BIN=path tries another binary. KEEP=DIR keeps the frames, their report and the Wayland trace.
# Needs vdesk, cosmic-comp, cosmic-randr, swaybg, grim and ImageMagick.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
bin=$(realpath "${BIN:-$here/../target/release/cosmic-ext-sextant}")
comp=${COMP:-/usr/bin/cosmic-comp}
stop() { echo "resize-check: $*" >&2; exit 2; }
for f in "$bin" "$comp"; do [ -x "$f" ] || stop "no $f"; done
for tool in vdesk cosmic-randr swaybg grim magick python3; do
    command -v "$tool" > /dev/null || stop "$tool is not installed"
done

export VDESK_NAME=${VDESK_NAME:-sextant-resize-$$}
work=$(mktemp -d "${TMPDIR:-/tmp}/sx-resize.XXXXXX") && [ -d "$work" ] || stop "no temporary folder"
mkdir -p "$work"/{run,config,state,cache,data,home/Documents,frames}
chmod 700 "$work/run"
declare -a pids=()
started_desktop=
cleanup() {
    for pid in "${pids[@]}"; do kill "$pid" 2> /dev/null; done
    sleep 0.5
    [ -n "$started_desktop" ] && vdesk stop > /dev/null 2>&1
    if [ -n "${KEEP:-}" ]; then
        mkdir -p "$KEEP"
        # The service writes to the log beside its socket, and the Wayland trace with it.
        cp "$work/run/sextant.log" "$KEEP/trace.log" 2> /dev/null
        cp -r "$work/frames" "$work"/*.log "$work"/*.txt "$work"/*.ppm "$KEEP" 2> /dev/null
    fi
    rm -rf "${work:?}"
}
trap cleanup EXIT

scale=2 width=1280 height=800
vdesk start "$((width * scale))x$((height * scale))" > /dev/null || exit 2
started_desktop=1
outer=$(vdesk sh sh -c 'echo $XDG_RUNTIME_DIR/$WAYLAND_DISPLAY')
bus=$(vdesk sh sh -c 'echo $DBUS_SESSION_BUS_ADDRESS')
base=(env -i HOME="$work/home" USER=someone PATH=/usr/bin:/bin LANG=en_US.UTF-8
    DBUS_SESSION_BUS_ADDRESS="$bus" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$work/none"
    XDG_CONFIG_HOME="$work/config" XDG_STATE_HOME="$work/state" XDG_CACHE_HOME="$work/cache"
    XDG_DATA_HOME="$work/data" XDG_RUNTIME_DIR="$work/run")
"${base[@]}" WAYLAND_DISPLAY="$outer" COSMIC_BACKEND=winit "$comp" > "$work/comp.log" 2>&1 < /dev/null &
pids+=($!)
wl=
for _ in $(seq 100); do
    for s in "$work"/run/wayland-[0-9]; do [ -S "$s" ] && wl=${s##*/}; done
    [ -n "$wl" ] && break
    sleep 0.1
done
[ -n "$wl" ] || { tail "$work/comp.log" >&2; stop "cosmic-comp did not start"; }
sleep 2
sock=$work/run/sextant.sock
inner=("${base[@]}" WAYLAND_DISPLAY="$wl" XDG_CURRENT_DESKTOP=COSMIC SEXTANT_SOCKET="$sock"
    SEXTANT_NO_START=1 SEXTANT_NO_IMPORT=1 SEXTANT_NO_ACCOUNTS=1 SEXTANT_NO_NOTIFY=1)
output=$("${inner[@]}" cosmic-randr list --kdl | sed -n 's/^output "\([^"]*\)".*/\1/p' | head -1)
"${inner[@]}" cosmic-randr mode --scale "$scale" "$output" "$((width * scale))" "$((height * scale))" ||
    stop "the scale could not be set"
"${inner[@]}" swaybg -c '#c0d0e0' > /dev/null 2>&1 < /dev/null &
pids+=($!)

# Files whose rows arrive from a worker after the first rows of a query are drawn.
for n in $(seq 10 40); do echo "made-up file" > "$work/home/Documents/lake $n.txt"; done
# The last letter of the second name (.pdf) reaches past the width the toolkit measures for it.
echo "made-up file" > "$work/home/Documents/zq.txt"
magick -size 595x842 'xc:#406080' "$work/home/Documents/Field Report 2026.pdf" || stop "no picture was made"
echo "<xbel><bookmark href=\"file://$work/home/Documents/Field%20Report%202026.pdf\" modified=\"2026-12-10T09:00:00Z\"/></xbel>" \
    > "$work/data/recently-used.xbel"
mkdir -p "$work/state/cosmic-ext-sextant"
echo 5 > "$work/state/cosmic-ext-sextant/super-key-offers"
"${inner[@]}" WAYLAND_DEBUG=client "$bin" serve > /dev/null 2>&1 < /dev/null &
pids+=($!)
for _ in $(seq 200); do [ -S "$sock" ] && break; sleep 0.05; done
[ -S "$sock" ] || stop "the service did not start"
log=${sock%.sock}.log
for _ in $(seq 400); do grep -q 'indexed .* files' "$log" && break; sleep 0.05; done
grep -q 'indexed .* files' "$log" || stop "the files were never indexed"
sleep 1

# A strip two units wide through the panel's list, top to bottom, as often as it can be had.
touch "$work/recording"
(
    while [ -e "$work/recording" ]; do
        WAYLAND_DISPLAY="$outer" grim -t ppm -g "1000,0 4x$((height * scale))" "$work/frames/$(date +%s%N).ppm" ||
            echo "$(date +%T.%N) no picture" >> "$work/grim.log"
    done
) &
recorder=$!
for _ in $(seq "${ROUNDS:-8}"); do
    "${inner[@]}" "$bin" show || stop "show failed"
    sleep 0.5
    # The clipboard is empty, so its mode has no rows; the letters bring rows in two steps.
    python3 -I "$here/shot-keys.py" "$outer" pace:150 text:lake wait:200 ctrl+4 wait:200 \
        ctrl+4 wait:200 BackSpace BackSpace BackSpace BackSpace wait:200 || stop "typing failed"
    "${inner[@]}" "$bin" hide || stop "hide failed"
    sleep 0.3
done
rm "$work/recording"
wait "$recorder"

python3 -I - "$work/frames" "$scale" << 'PY' | tee "$work/result.txt"
"""Finds the panel in each strip: the first and the last row darker than its shadow."""
import pathlib, sys
SCALE = int(sys.argv[2])
TOP, SLACK = 140 * SCALE, 3   # app.rs, PANEL_TOP
DARK = 75                     # the wallpaper under the darkest shadow is lighter than this
seen, bad, heights, gaps = 0, [], set(), []
frames = sorted(pathlib.Path(sys.argv[1]).glob("*.ppm"))
for before, after in zip(frames, frames[1:]):
    gaps.append((int(after.stem) - int(before.stem)) / 1e6)
for path in frames:
    magic, size, _, pixels = path.read_bytes().split(b"\n", 3)
    w, h = map(int, size.split())
    dark = [y for y in range(h) if sum(pixels[y * w * 3:y * w * 3 + 3]) < 3 * DARK]
    if not dark:
        continue
    seen += 1
    heights.add((dark[-1] - dark[0] + 1) // SCALE)
    if abs(dark[0] - TOP) > SLACK:
        bad.append((path.stem, dark[0], dark[-1]))
gaps.sort()
print(f"{seen} frames with the panel, one every {gaps[len(gaps) // 2]:.0f} ms, heights {sorted(heights)}")
for stem, top, bottom in bad[:10]:
    print(f"  {stem}: top edge at {top} instead of {TOP}, bottom at {bottom}")
print(f"{len(bad)} frames squeezed or stretched")
if seen < 100 or len(heights) < 2:
    print("too little was recorded to tell")
    sys.exit(2)
sys.exit(1 if bad else 0)
PY
result=${PIPESTATUS[0]}

# The box opens on the recent file, whose name ends at the right edge of a part of the pane that
# is empty for every row that "zq" lists. colors: how many are in that part.
colors() {
    WAYLAND_DISPLAY="$outer" grim -t ppm -g "$((895 * scale)),$((300 * scale)) $((80 * scale))x$((350 * scale))" "$work/$1.ppm" ||
        stop "no picture"
    python3 -I -c 'import sys; d = open(sys.argv[1], "rb").read().split(b"\n", 3)[3]
print(len({d[i:i + 3] for i in range(0, len(d), 3)}))' "$work/$1.ppm"
}
stained=0
for n in $(seq 12); do
    "${inner[@]}" "$bin" show || stop "show failed"
    sleep 0.6
    [ "$(colors name)" -gt 1 ] || stop "the recent file's name was not in the pane"
    python3 -I "$here/shot-keys.py" "$outer" text:zq wait:700 || stop "typing failed"
    [ "$(colors "left-$n")" = 1 ] || stained=$((stained + 1))
    "${inner[@]}" "$bin" hide || stop "hide failed"
    sleep 0.3
done
echo "$stained of 12 times bits of the last name stayed in the pane"
[ "$stained" = 0 ] || result=1
exit "$result"
