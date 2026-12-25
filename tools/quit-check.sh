#!/bin/bash
# Checks "quit", "kill" and ">" end to end with stand-in programs, in a private cosmic-comp
# inside a vdesk desktop. It builds Sextant with the check-guard feature, which sees and
# signals nothing but the processes this script started, so no real program is listed or
# touched. Never touches the live desktop or the real home folders.
#
#   tools/quit-check.sh
#
# Screenshots land in target/shots/, dark then light.
set -uo pipefail

cd "$(dirname "$0")/.." || exit 2
for tool in vdesk cosmic-comp wtype python3; do
    command -v "$tool" >/dev/null || { echo "quit-check: $tool is not installed" >&2; exit 2; }
done
python3 -I -c 'import gi; gi.require_version("Gtk", "4.0"); from gi.repository import Gtk' ||
    { echo "quit-check: python3 cannot load GTK 4" >&2; exit 2; }
cargo build --release --features check-guard || exit 2
WORK=$(mktemp -d) && [ -d "$WORK" ] || { echo "quit-check: no temporary folder" >&2; exit 2; }
BIN=$WORK/cosmic-ext-sextant
cp "${CARGO_TARGET_DIR:-target}/release/cosmic-ext-sextant" "$BIN" || exit 2
# The check build sees only this script's processes: leave the ordinary one behind.
cargo build --release || exit 2
SHOTS=$PWD/target/shots
mkdir -p "$SHOTS"
export VDESK_NAME=${VDESK_NAME:-sextant-quit-$$}
FAILS=0
CHECKS=0

say() { echo "$(date +%H:%M:%S.%3N) $*"; }
ok() { CHECKS=$((CHECKS + 1)); say "ok    $*"; }
# The first failure keeps what the service had said, before a restart writes over it.
bad() {
    CHECKS=$((CHECKS + 1))
    say "FAIL  $*"
    FAILS=$((FAILS + 1))
    [ "$FAILS" -gt 1 ] && return
    cp "$WORK/sock.log" "$SHOTS/../quit-check-first-failure.log" 2>/dev/null
    running "$SERVICE" || say "      the service is no longer running"
}
check() { local what=$1; shift; if "$@"; then ok "$what"; else bad "$what"; fi; }
# A process that has ended but is not yet reaped is not running.
running() { [ -r "/proc/$1/stat" ] && ! grep -q ') [ZX] ' "/proc/$1/stat"; }
gone() { for _ in $(seq 100); do running "$1" || return 0; sleep 0.1; done; return 1; }
alive() { for pid in "$@"; do running "$pid" || return 1; done; }
logged() { for _ in $(seq 100); do grep -qF -- "$1" "$2" 2>/dev/null && return 0; sleep 0.1; done; return 1; }

declare -a STARTED=()
STARTED_DESKTOP=
cleanup() {
    for pid in "${STARTED[@]}"; do kill -KILL "$pid" 2>/dev/null; done
    [ -n "$STARTED_DESKTOP" ] && vdesk stop >/dev/null 2>&1
    cp "$WORK/sock.log" "$SHOTS/../quit-check-service.log" 2>/dev/null
    rm -rf "${WORK:?}"
}
trap cleanup EXIT

mkdir -p "$WORK"/{bin,run,config,state,cache,data/applications,home}
chmod 700 "$WORK/run"

# A program with a window, which closes when asked or keeps it, as one with unsaved work does.
cat > "$WORK/bin/zzeditor" <<'PY'
#!/usr/bin/env python3
import os, sys
import gi
gi.require_version("Gtk", "4.0")
from gi.repository import Gtk

name = os.path.basename(sys.argv[0])
# zzclassed's windows carry an ID that only its desktop entry's StartupWMClass names, and
# zzstray's one that nothing names.
app_id = {"zzclassed": "zz.classed.window", "zzstray": "zz.unknown.thing"}.get(name, "zz.standin." + name)
def activate(app):
    window = Gtk.ApplicationWindow(application=app, title=name + " stand-in")
    window.set_default_size(360, 200)
    if name in ("zzkeeper", "zzclassed"):
        window.connect("close-request", lambda w: True)
    window.present()
app = Gtk.Application(application_id=app_id)
app.connect("activate", activate)
sys.exit(app.run([]))
PY
for name in zzkeeper zzclassed zzstray; do cp "$WORK/bin/zzeditor" "$WORK/bin/$name"; done
# Programs without windows.
printf '#!/usr/bin/python3\nimport time\ntime.sleep(600)\n' > "$WORK/bin/zzdaemon"
cp "$WORK/bin/zzdaemon" "$WORK/bin/zzbystander"
cp "$WORK/bin/zzdaemon" "$WORK/bin/zzdaemon-too"
# An app that shows no window.
cp "$WORK/bin/zzdaemon" "$WORK/bin/zzresident"
# A background program that ignores being asked to quit.
printf '#!/bin/bash\ntrap "" TERM\nwhile :; do sleep 1; done\n' > "$WORK/bin/zzclinger"
# The desktop's settings app and its daemon, whose names the kernel cuts to the same.
cp "$WORK/bin/zzdaemon" "$WORK/bin/cosmic-settings"
cp "$WORK/bin/zzdaemon" "$WORK/bin/cosmic-settings-daemon"
# An app that starts another app.
cp "$WORK/bin/zzdaemon" "$WORK/bin/zzchild"
cat > "$WORK/bin/zzparent" <<PY
#!/usr/bin/python3
import subprocess, time
child = subprocess.Popen(["$WORK/bin/zzchild"])
open("$WORK/child.pid", "w").write(str(child.pid))
time.sleep(600)
PY
# A process that goes by the name of a tmux server, with something running under it.
cat > "$WORK/bin/zzmux" <<PY
#!/usr/bin/python3
import ctypes, subprocess, time
child = subprocess.Popen(["sleep", "600"])
open("$WORK/mux-child.pid", "w").write(str(child.pid))
ctypes.CDLL(None).prctl(15, b"tmux: server", 0, 0, 0)
time.sleep(600)
PY
# A terminal that records what it is given and runs it with no one at the keyboard.
cat > "$WORK/bin/zzterm" <<TERMINAL
#!/bin/sh
printf '%s\n' "\$@" > "$WORK/terminal.args"
shift
"\$@" > "$WORK/terminal.out" 2>&1 < /dev/null
TERMINAL
chmod +x "$WORK"/bin/*
echo "alias zzalias='echo from-the-alias'" > "$WORK/home/.bashrc"
for name in zzeditor:Zzeditor zzkeeper:Zzkeeper zzclassed:Zzclassed zzresident:Zzresident \
    zzparent:Zzparent zzchild:Zzchild; do
    printf '[Desktop Entry]\nType=Application\nName=%s\nIcon=accessories-text-editor\nExec=%s\n' \
        "${name#*:}" "$WORK/bin/${name%:*}" > "$WORK/data/applications/zz.standin.${name%:*}.desktop"
done
echo StartupWMClass=zz.classed.window >> "$WORK/data/applications/zz.standin.zzclassed.desktop"
terminal_setting() { # terminal_setting COMMAND
    local dir=$WORK/config/cosmic/com.system76.CosmicSettings.Shortcuts/v1
    mkdir -p "$dir"
    printf '{ Terminal: "%s" }' "$1" > "$dir/system_actions"
}
terminal_setting "$WORK/bin/zzterm"

# Records notifications. For the newest card with buttons, it picks the button while the
# file `choose` exists, and clicks the card's body once when the file `click` appears.
cat > "$WORK/notifications.py" <<'PY'
import os, sys
from gi.repository import Gio, GLib
work = sys.argv[1]
XML = """<node><interface name="org.freedesktop.Notifications">
<method name="Notify"><arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/>
<arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/>
<arg type="a{sv}" direction="in"/><arg type="i" direction="in"/><arg type="u" direction="out"/></method>
<method name="CloseNotification"><arg type="u" direction="in"/></method>
<signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
<signal name="NotificationClosed"><arg type="u"/><arg type="u"/></signal>
</interface></node>"""
count = [0]
card = [None]
def call(conn, sender, path, iface, method, params, invocation):
    if method == "CloseNotification":
        invocation.return_value(None)
        return
    args = params.unpack()
    count[0] += 1
    nid = count[0]
    with open(work + "/notifications.log", "a") as f:
        f.write("%s|%s|%s\n" % (args[3], args[4], ",".join(args[5])))
    invocation.return_value(GLib.Variant("(u)", (nid,)))
    if args[5]:
        card[0] = (conn, path, iface, nid)
def act():
    for name, action in (("choose", "do"), ("click", "default")):
        if card[0] and os.path.exists(work + "/" + name):
            conn, path, iface, nid = card[0]
            conn.emit_signal(None, path, iface, "ActionInvoked", GLib.Variant("(us)", (nid, action)))
            if name == "click":
                os.remove(work + "/click")
            else:
                card[0] = None
    return True
GLib.timeout_add(200, act)
def bus(conn, name):
    node = Gio.DBusNodeInfo.new_for_xml(XML)
    conn.register_object("/org/freedesktop/Notifications", node.interfaces[0], call, None, None)
def named(conn, name):
    open(work + "/notifications.ready", "w").close()
Gio.bus_own_name(Gio.BusType.SESSION, "org.freedesktop.Notifications", 0, bus, named, None)
GLib.MainLoop().run()
PY

vdesk start 1600x1000 >/dev/null || exit 2
STARTED_DESKTOP=1
OUTER=$(vdesk sh sh -c 'echo "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY"')
BUS=$(vdesk sh sh -c 'echo "$DBUS_SESSION_BUS_ADDRESS"')
# The system bus path does not exist, so nothing inside can reach real services.
private=(env -i HOME="$WORK/home" USER="$USER" SHELL=/bin/bash PATH="/usr/bin:/bin" LANG=en_US.UTF-8
    XDG_RUNTIME_DIR="$WORK/run" XDG_CONFIG_HOME="$WORK/config" XDG_STATE_HOME="$WORK/state"
    XDG_CACHE_HOME="$WORK/cache" XDG_DATA_HOME="$WORK/data" XDG_CURRENT_DESKTOP=COSMIC
    DBUS_SESSION_BUS_ADDRESS="$BUS" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$WORK/run/none"
    SEXTANT_SOCKET="$WORK/sock" SEXTANT_CHECK_ROOT=$$ SEXTANT_NO_IMPORT=1 SEXTANT_NO_ACCOUNTS=1
    SEXTANT_NO_NOTIFY=1 SEXTANT_NO_START=1)

"${private[@]}" WAYLAND_DISPLAY="$OUTER" COSMIC_BACKEND=winit cosmic-comp > "$WORK/comp.log" 2>&1 &
STARTED+=($!)
W=
for _ in $(seq 100); do
    W=$(ls "$WORK/run" | grep -E '^wayland-[0-9]+$' | head -1)
    [ -n "$W" ] && break
    sleep 0.1
done
[ -n "$W" ] || { echo "quit-check: cosmic-comp did not start" >&2; tail -5 "$WORK/comp.log" >&2; exit 2; }
private+=(WAYLAND_DISPLAY="$W")
sleep 1

"${private[@]}" python3 -I "$WORK/notifications.py" "$WORK" &
STARTED+=($!)
for _ in $(seq 100); do [ -e "$WORK/notifications.ready" ] && break; sleep 0.1; done

serve() {
    "${private[@]}" "$BIN" serve > "$WORK/sock.log" 2>&1 &
    SERVICE=$!
    STARTED+=("$SERVICE")
    for _ in $(seq 100); do [ -S "$WORK/sock" ] && break; sleep 0.05; done
    logged 'loaded ' "$WORK/sock.log" || { echo "quit-check: the service did not start" >&2; cat "$WORK/sock.log" >&2; exit 2; }
    sleep 1
}
ctl() { "${private[@]}" "$BIN" "$1"; }

stand_in() { # stand_in VARIABLE NAME [ARG]: starts one and puts its process id in VARIABLE
    local var=$1 name=$2
    shift 2
    "${private[@]}" "$WORK/bin/$name" "$@" > "$WORK/$name.log" 2>&1 &
    STARTED+=($!)
    printf -v "$var" %s "$!"
}

# Shows the launcher and types; rows that are read late get time to arrive.
# Keys are typed inside the nested desktop: it reads another compositor's virtual keyboard
# by key number, with the wrong layout.
keys() { "${private[@]}" wtype "$@"; }
# What the service has logged so far: waiting for one more outlasts a loaded machine.
count() { grep -c -- "$1" "$WORK/sock.log" 2>/dev/null; }
more() { for _ in $(seq 200); do [ "$(count "$1")" -gt "$2" ] && return 0; sleep 0.1; done; return 1; }
ask() {
    local read
    dismiss
    read=$(count 'read [0-9]* programs')
    ctl show
    sleep 1
    keys -d 5 -- "$1"
    case $1 in kill* | quit*) more 'read [0-9]* programs' "$read" ;; esac
    sleep 1.5
}
enter() { keys -k Return; sleep 0.5; }
# A modifier is held as a key: the nested desktop takes no modifier state from the typist.
held() { keys -M "$1" -P "$2" -s 100 -k "$3" -s 100 -p "$2" -m "$1"; sleep 0.5; }
quiet_enter() { held shift Shift_L Return; }
dismiss() { ctl hide; sleep 0.4; }

serve
stand_in EDITOR_PID zzeditor
stand_in KEEPER zzkeeper
stand_in DAEMON zzdaemon
stand_in CLINGER zzclinger
stand_in BYSTANDER zzbystander
stand_in CLASSED zzclassed
sleep 3
for pid in "$EDITOR_PID" "$KEEPER" "$DAEMON" "$CLINGER" "$BYSTANDER" "$CLASSED"; do
    running "$pid" || { echo "quit-check: a stand-in did not start: $pid" >&2; tail -n 3 "$WORK"/zz*.log >&2; exit 2; }
done

say "--- pictures, dark"
ask "kill "; vdesk shot "$SHOTS/kill-all-dark.png"; dismiss
ask "quit zz"; vdesk shot "$SHOTS/quit-name-dark.png"; dismiss
ask "kill"; vdesk shot "$SHOTS/kill-bare-dark.png"

say "--- the word alone does nothing on Enter"
enter; sleep 1
all_alive() { running "$EDITOR_PID" && running "$KEEPER" && running "$DAEMON" && running "$CLINGER" && running "$BYSTANDER"; }
check "Enter on 'kill' alone stopped nothing" all_alive
dismiss
for words in "kill " "quit "; do
    ask "$words"; enter; sleep 1
    check "Enter on '$words' and no name stopped nothing" all_alive
    dismiss
done

say "--- a window known by the startup class is closed, never signaled"
: > "$WORK/notifications.log"
ask "quit zzclassed"; enter
sleep 2
check "a program that keeps such a window still runs" running "$CLASSED"
check "and is said to be open" logged "Zzclassed is still open|It may be asking to save.|default,Show,do,Force quit" "$WORK/notifications.log"
: > "$WORK/click"
sleep 2
check "a click on the card forces nothing" running "$CLASSED"

say "--- quit closes a window"
ask "quit zzeditor"; enter
check "the program with a window ended" gone "$EDITOR_PID"

say "--- quit sends SIGTERM to a program without one"
ask "quit zzdaemon"; enter
check "the background program ended" gone "$DAEMON"

say "--- a program that keeps its window is offered to be forced"
: > "$WORK/notifications.log"
ask "quit zzkeeper"; enter
sleep 3
check "it still runs after 3 s" running "$KEEPER"
check "nothing is said before 5 s" test ! -s "$WORK/notifications.log"
check "then a notification offers to force it" logged "Zzkeeper is still open|It may be asking to save.|default,Show,do,Force quit" "$WORK/notifications.log"
sleep 2
check "left alone, it still runs" running "$KEEPER"

say "--- and is forced when its button is chosen"
: > "$WORK/choose"
check "choosing Force quit ended it" gone "$KEEPER"
rm -f "$WORK/choose"

say "--- quit leaves a program that ignores it, kill does not"
: > "$WORK/notifications.log"
ask "quit zzclinger"; enter
check "a notification says it is still running" logged "zzclinger is still running" "$WORK/notifications.log"
check "it still runs" running "$CLINGER"
stand_in SECOND zzclinger
sleep 1
: > "$WORK/choose"
check "the card forces the run it was about" gone "$CLINGER"
sleep 1
check "and not one started since" running "$SECOND"
rm -f "$WORK/choose"
ask "kill zzclinger"; enter
check "kill ended it" gone "$SECOND"
check "the bystander was never touched" running "$BYSTANDER"

say "--- with no window to show, a click on the card offers the force quit in the launcher"
stand_in HELD zzclinger
sleep 1
: > "$WORK/notifications.log"
ask "quit zzclinger"; enter
check "a notification says it is still running" logged "zzclinger is still running" "$WORK/notifications.log"
stand_in LATER zzclinger
frames=$(count 'first frame')
: > "$WORK/click"
check "the click shows the launcher" more 'first frame' "$frames"
sleep 2
vdesk shot "$SHOTS/force-offered-dark.png"
enter; sleep 1
check "the offered row is not chosen: Enter alone forces nothing" alive "$HELD" "$LATER"
keys -k Down; enter
check "after Down, Enter forces the run the card was about" gone "$HELD"
sleep 1
check "and not one started since the quit" running "$LATER"
dismiss
ask "kill zzclinger"; enter
check "kill ends the later one" gone "$LATER"

say "--- an app another app started is its own program"
with_child() { # starts zzparent; PARENT and CHILD hold the two process ids
    rm -f "$WORK/child.pid"
    stand_in PARENT zzparent
    sleep 2
    CHILD=$(cat "$WORK/child.pid") && STARTED+=("$CHILD")
}
with_child
ask "kill zzchild"; enter
check "the app it started has its own row" gone "$CHILD"
check "which leaves the first app running" running "$PARENT"
ask "kill zzparent"; enter
check "kill ends the first app" gone "$PARENT"
with_child
# Once its parent ends, the child is no longer this script's and is not listed.
ask "kill zzparent"; vdesk shot "$SHOTS/kill-parent-dark.png"; enter
check "kill ends the app" gone "$PARENT"
sleep 1
check "and leaves the app it started" running "$CHILD"
kill -KILL "$CHILD" 2>/dev/null

say "--- quit on a server that ends other programs waits"
stand_in MUX zzmux
sleep 2
MUXED=$(cat "$WORK/mux-child.pid") && STARTED+=("$MUXED")
ask "quit tmux"; vdesk shot "$SHOTS/quit-server-dark.png"; enter; sleep 1
check "Enter alone does not end the server" running "$MUX"
dismiss
ask "quit tmux"; keys -k Down; enter
check "chosen, it ends" gone "$MUX"

say "--- commands"
history=$WORK/state/cosmic-ext-sextant/commands.txt
ask "> zzalias"; enter
check "the command ran in the terminal, aliases and all" logged "from-the-alias" "$WORK/terminal.out"
check "the terminal was told to run it" grep -qxF -- "-e" "$WORK/terminal.args"
check "the window waits for Enter at the end" logged "Press Enter to close" "$WORK/terminal.out"
rm -f "$WORK/terminal.args"
ask ">  echo zzsecret"; enter
check "a command after two spaces still runs" logged "zzsecret" "$WORK/terminal.out"
check "no command line holds it" bash -c '! grep -q zzsecret "$1"' sh "$WORK/terminal.args"
ask "> echo kept"; enter
sleep 1
check "commands are kept" grep -qxF "echo kept" "$history"
check "one typed after two spaces is not" bash -c '! grep -q zzsecret "$1"' sh "$history"
check "nor is any command in the search history" bash -c '! grep -qsE "^ *(>|:|t:|run )|echo|zzalias|zzsecret" "$1"' sh "$WORK/state/cosmic-ext-sextant/history.txt"
check "the history is this user's only" test "$(stat -c %a "$history")" = 600

: > "$WORK/notifications.log"
rm -f "$WORK/terminal.args"
ask "> exit 3"; quiet_enter
check "Shift+Enter reports a failure with its code" logged "Command failed, exit 3|exit 3" "$WORK/notifications.log"
check "and opens no terminal" test ! -e "$WORK/terminal.args"
: > "$WORK/notifications.log"
ask "> touch $WORK/quiet-ran"; quiet_enter
sleep 2
check "a quiet command runs" test -e "$WORK/quiet-ran"
check "and says nothing when it succeeds" test ! -s "$WORK/notifications.log"

ask ">"; vdesk shot "$SHOTS/commands-dark.png"
rm -f "$WORK/terminal.args"
: > "$WORK/notifications.log"
enter; quiet_enter; sleep 1
check "Enter with nothing typed after '>' runs nothing" test ! -e "$WORK/terminal.args" -a ! -s "$WORK/notifications.log"
keys -k Down; enter
check "after a move it runs the earlier command" logged "-e" "$WORK/terminal.args"
dismiss
# Removing is checked further down, on the outer desktop: the nested one's typist cannot hold Ctrl.

say "--- with web search off, rows that wait are still not chosen"
ctl quit; sleep 1
setting=$WORK/config/cosmic/io.github.prestonbrown.cosmic-ext-sextant/v1
mkdir -p "$setting"
echo '["Web"]' > "$setting/providers_off"
serve
stand_in RESIDENT zzresident
stand_in STRAY zzstray
stand_in SETTINGS cosmic-settings
stand_in SETTINGSD cosmic-settings-daemon
stand_in LONER zzdaemon
stand_in SIGNALED zzdaemon-too
sleep 3
for words in "kill" "kill " "quit " "quit zzresident"; do
    ask "$words"; enter; sleep 1
    check "Enter on '$words' stopped nothing" alive "$RESIDENT" "$STRAY" "$BYSTANDER" "$CLASSED"
    dismiss
done
rm -f "$WORK/terminal.args"
ask ">"; enter; quiet_enter
check "Enter on '>' ran nothing" test ! -e "$WORK/terminal.args"
dismiss
ask "quit zzresident"; vdesk shot "$SHOTS/quit-unasked-dark.png"
keys -k Down; enter
check "chosen, an app that ends without asking ends" gone "$RESIDENT"

say "--- while a window has no owner, a program with no desktop entry waits too"
ask "quit zzdaemon"; enter; sleep 1
check "Enter alone did not end it" running "$LONER"
dismiss
for words in "kill -" "kill ." "kill (" "kill -9"; do
    ask "$words"; enter; sleep 1
    check "Enter on '$words' stopped nothing" alive "$LONER" "$SIGNALED" "$SETTINGS" "$BYSTANDER"
    dismiss
done
ask "kill -9 zzdaemon-too"; enter
check "a signal before the name is left out" gone "$SIGNALED"
check "and only the named one ends" running "$LONER"

say "--- the settings app is offered, its daemon never"
ask "kill cosmic-settings-daemon"; enter; sleep 1
check "the daemon is not offered" alive "$SETTINGSD" "$SETTINGS"
dismiss
ask "kill cosmic-settings"; vdesk shot "$SHOTS/kill-settings-dark.png"; keys -k Down; keys -k Up; enter
check "the settings app is" gone "$SETTINGS"
check "and the daemon stays" running "$SETTINGSD"
rm -f "$setting/providers_off"

say "--- a real terminal stays open"
terminal_setting "cosmic-term"
ask "> echo this stays on screen"; enter
sleep 4
vdesk shot "$SHOTS/command-terminal.png"

say "--- Ctrl+D removes an earlier command"
ctl quit; sleep 1
"${private[@]}" WAYLAND_DISPLAY="$OUTER" "$BIN" serve > /dev/null 2>&1 &
STARTED+=($!)
for _ in $(seq 100); do [ -S "$WORK/sock" ] && break; sleep 0.05; done
sleep 2
kept=$(wc -l < "$history")
second=$(tail -n 2 "$history" | head -n 1)
ctl show; sleep 1; vdesk type ">"; sleep 1
# With nothing chosen, the first Down chooses the newest and the next the one before it.
vdesk key Down; vdesk key Down; vdesk sh wtype -M ctrl -k d -m ctrl; sleep 1
vdesk shot "$SHOTS/command-removed.png"
check "a removed command is kept while Undo is offered" test "$(wc -l < "$history")" -eq "$kept"
# Closing the launcher ends the Undo and finishes the delete.
dismiss; sleep 1
say "history before had $kept lines, now: $(tr '\n' , < "$history")"
check "Ctrl+D takes one earlier command out" test "$(wc -l < "$history")" -eq $((kept - 1))
check "the selected one" bash -c '! grep -qxF -- "$2" "$1"' sh "$history" "$second"

say "--- pictures, light"
ctl quit; sleep 1
mkdir -p "$WORK/config/cosmic/com.system76.CosmicTheme.Mode/v1"
echo false > "$WORK/config/cosmic/com.system76.CosmicTheme.Mode/v1/is_dark"
serve
stand_in LIGHT_EDITOR zzeditor
stand_in LIGHT_KEEPER zzkeeper
stand_in LIGHT_DAEMON zzdaemon
sleep 3
ask "kill "; vdesk shot "$SHOTS/kill-all-light.png"; dismiss
ask "quit zz"; vdesk shot "$SHOTS/quit-name-light.png"; dismiss
ask ">"; vdesk shot "$SHOTS/commands-light.png"; dismiss

say "$CHECKS checks, $FAILS failure(s)"
if [ "$FAILS" -ne 0 ]; then
    tail -30 "$WORK/sock.log"
    exit 1
fi
