#!/bin/bash
# The launcher's surface and text input in the real cosmic-comp, nested inside a headless vdesk
# desktop. sway says nothing about either. Everything started here has runtime, config, data,
# state and home folders of its own, and is stopped by its process id. Never touches the live
# desktop or the real home folders.
#
#   cargo build --release && tools/nested-check.sh
#
# BIN=path tries another binary.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
bin=${BIN:-$here/../target/release/cosmic-ext-sextant}
comp=${COMP:-/usr/bin/cosmic-comp}
for f in "$bin" "$comp"; do
    [ -x "$f" ] || { echo "nested-check: no $f" >&2; exit 2; }
done
command -v vdesk > /dev/null || { echo "nested-check: vdesk is not installed" >&2; exit 2; }

export VDESK_NAME=${VDESK_NAME:-sextant-nest-$$}
work=$(mktemp -d "${TMPDIR:-/tmp}/sx-nest.XXXXXX") && [ -d "$work" ] || {
    echo "nested-check: no temporary folder" >&2
    exit 2
}
mkdir -p "$work"/{run,config,state,cache,data,home/.local/share}
chmod 700 "$work/run"
declare -a pids=()
comp_pid=
started_desktop=
cleanup() {
    [ -n "$comp_pid" ] && kill -CONT "$comp_pid" 2> /dev/null
    for pid in "${pids[@]}"; do kill -KILL "$pid" 2> /dev/null; done
    [ -n "$comp_pid" ] && kill "$comp_pid" 2> /dev/null
    sleep 0.5
    [ -n "$started_desktop" ] && vdesk stop > /dev/null 2>&1
    [ -n "${KEEP:-}" ] && cp "$work/a.log" "$KEEP"
    rm -rf "${work:?}"
}
trap cleanup EXIT

say() { echo "$(date +%H:%M:%S.%3N) $*"; }
fails=0
ok() { say "ok    $*"; }
bad() { say "FAIL  $*"; fails=$((fails + 1)); }

vdesk start 1400x900 > /dev/null || exit 2
started_desktop=1
outer=$(vdesk sh sh -c 'echo $XDG_RUNTIME_DIR/$WAYLAND_DISPLAY')
bus=$(vdesk sh sh -c 'echo $DBUS_SESSION_BUS_ADDRESS')
# Everything inside runs with this environment and nothing of the caller's.
base=(env -i HOME="$work/home" USER="$USER" PATH=/usr/bin:/bin LANG=en_US.UTF-8
    DBUS_SESSION_BUS_ADDRESS="$bus" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$work/none"
    XDG_CONFIG_HOME="$work/config" XDG_STATE_HOME="$work/state" XDG_CACHE_HOME="$work/cache"
    XDG_DATA_HOME="$work/data" XDG_RUNTIME_DIR="$work/run")
"${base[@]}" WAYLAND_DISPLAY="$outer" COSMIC_BACKEND=winit "$comp" > "$work/comp.log" 2>&1 < /dev/null &
comp_pid=$!
wl=
for _ in $(seq 100); do
    for s in "$work"/run/wayland-[0-9]; do [ -S "$s" ] && wl=${s##*/}; done
    [ -n "$wl" ] && break
    sleep 0.1
done
[ -n "$wl" ] || { echo "nested-check: cosmic-comp did not start" >&2; tail "$work/comp.log" >&2; exit 2; }
sleep 2
inner=("${base[@]}" WAYLAND_DISPLAY="$wl" XDG_CURRENT_DESKTOP=COSMIC SEXTANT_NO_START=1
    SEXTANT_NO_IMPORT=1 SEXTANT_NO_ACCOUNTS=1 SEXTANT_NO_NOTIFY=1)

# Before the first command: what the started service really has must all be in the work folder.
confirm_own() {
    local pid=$1 sock=$2 got name
    for name in XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_STATE_HOME XDG_CACHE_HOME XDG_DATA_HOME HOME SEXTANT_SOCKET; do
        got=$(tr '\0' '\n' < "/proc/$pid/environ" | sed -n "s/^$name=//p")
        case "$(realpath -m -- "${got:-/}")/" in
            "$(realpath -m -- "$work")"/*) ;;
            *) echo "nested-check: refused, process $pid has $name='$got'" >&2; exit 2 ;;
        esac
    done
    [ "$got" = "$sock" ] || { echo "nested-check: refused, wrong socket '$got'" >&2; exit 2; }
}

# serve NAME: a service of its own on $work/NAME.sock, its log in $work/NAME.log.
serve() {
    # Without a terminal the service writes to the log beside its socket.
    local sock=$work/$1.sock
    "${inner[@]}" SEXTANT_SOCKET="$sock" WAYLAND_DEBUG=client "$bin" serve > "$work/$1.out" 2>&1 < /dev/null &
    pids+=($!)
    for _ in $(seq 100); do [ -S "$sock" ] && break; sleep 0.05; done
    [ -S "$sock" ] || { echo "nested-check: the service did not start" >&2; exit 2; }
    confirm_own "${pids[-1]}" "$sock"
    for _ in $(seq 200); do grep -q 'loaded .* apps' "$work/$1.log" && break; sleep 0.05; done
}
ctl() { "${inner[@]}" SEXTANT_SOCKET="$work/$1.sock" timeout 10 "$bin" "$2"; }
running() { [ -r "/proc/$1/stat" ] && ! grep -q ') [ZX] ' "/proc/$1/stat"; }

# A compositor sends text input "enter" only while something is the input method.
hold_input_method() {
    "${inner[@]}" python3 -I "$here/hold-input-method.py" "$work/run/$wl" > "$work/method.out" 2>&1 < /dev/null &
    method=$!
    pids+=("$method")
    for _ in $(seq 100); do grep -q holding "$work/method.out" && return; sleep 0.05; done
    echo "nested-check: no input method" >&2
    cat "$work/method.out" >&2
    exit 2
}
hold_input_method

# 1. The content grows while the compositor has not answered for the new surface yet.
# Without the offer to take the Super key, the first show has no row until the files arrive.
mkdir -p "$work/state/cosmic-ext-sextant"
echo 5 > "$work/state/cosmic-ext-sextant/super-key-offers"
serve a
service=${pids[-1]}
# Written once the service is up, so the first show has nothing saved of them.
# Recent files, which a show reads on a worker: their rows arrive after the surface is asked for.
list="<xbel>"
for n in $(seq 10 25); do
    : > "$work/home/note-$n.txt"
    list+="<bookmark href=\"file://$work/home/note-$n.txt\" modified=\"2026-01-${n}T00:00:00Z\"/>"
done
echo "$list</xbel>" | tee "$work/data/recently-used.xbel" > "$work/home/.local/share/recently-used.xbel"
kill -STOP "$comp_pid"
ctl a show
sleep 2
kill -CONT "$comp_pid"
sleep 2
if running "$service" && ctl a hide; then
    ok "rows that arrive before the surface is configured: the service lives"
else
    bad "rows that arrive before the surface is configured ended the service"
    grep -iE 'protocol|error|panic' "$work/a.log" | tail -5
    echo "nested-check: $fails failed"
    exit 1
fi
# The compositor must have been told of the taller panel: less empty space under it than before.
heights=$(sed -n 's/.*-> cosmic_corner_radius_layer_v1[#@][0-9]*\.set_padding(40, 40, \([0-9]*\), 40).*/\1/p' "$work/a.log" | sort -u | wc -l)
if [ "$heights" -ge 2 ]; then
    ok "the late rows' height was told after the configure"
else
    bad "the compositor was never told of the late rows' height"
fi

# 2. Another surface takes the keyboard and gives it back: the search box turns text input on again.
ctl a show
sleep 1
serve b
ctl b show
sleep 1.5
ctl b hide
sleep 1.5
ctl a hide
# Each time the keyboard comes to service a's surface: enable and commit before it leaves.
# Text input "enter" is what asks for them; without any, nothing here is being tested.
verdict=$(python3 -I - "$work/a.log" <<'PY'
import re, sys
returns = good = enters = 0
state = None
for line in open(sys.argv[1], errors="replace"):
    m = re.search(r"(wl_keyboard|zwp_text_input_v3)[#@]\d+\.(\w+)\(", line)
    if not m:
        continue
    interface, name, request = m.group(1), m.group(2), "->" in line
    if interface == "wl_keyboard":
        # Every keyboard object hears it; the first one counts.
        if name == "enter" and state is None:
            returns += 1
            state = "entered"
        elif name == "leave":
            state = None
    elif not request and name == "enter":
        enters += 1
    elif request and name == "enable" and state == "entered":
        state = "enabled"
    elif request and name == "commit" and state == "enabled":
        good += 1
        state = "done"
print(returns, good, enters)
PY
)
read -r returns good enters <<< "$verdict"
say "text input: the keyboard came $returns times, $good followed by enable and commit ($enters enters)"
if [ "$returns" -ge 3 ] && [ "$returns" = "$good" ] && [ "$enters" -ge 3 ]; then
    ok "text input is turned on again each time the keyboard comes back"
else
    bad "the keyboard came back without enable and commit, or too little happened ($verdict)"
fi

# 3. An input method appears while the launcher has the keyboard: "enter" comes alone.
kill "$method"
sleep 1
ctl a show
sleep 1
mark=$(wc -l < "$work/a.log")
hold_input_method
sleep 1.5
if tail -n "+$((mark + 1))" "$work/a.log" | awk '
    /zwp_text_input_v3[#@][0-9]+\.enter\(/ && !/->/ { entered = 1 }
    entered && /-> zwp_text_input_v3[#@][0-9]+\.enable\(/ { on = 1 }
    END { exit !on }'; then
    ok "text input is turned on for an input method that appears under the launcher"
else
    bad "an input method appeared under the launcher and text input stayed off"
fi
ctl a hide

if [ "$fails" = 0 ]; then echo "nested-check: all passed"; else echo "nested-check: $fails failed"; exit 1; fi
