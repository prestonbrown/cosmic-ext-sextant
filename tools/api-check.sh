#!/bin/bash
# Checks Ask AI through a web API end to end in the vdesk test desktop: a fake
# API server on a loopback port that speaks both the OpenAI-compatible and the
# Anthropic streaming formats, and a private Secret Service keyring on a bus of
# its own (never the user's keyring, bus or document portal). No real key or
# service is used. Screenshots land in target/shots/api/.
#
#   tools/api-check.sh [BINARY]
set -euo pipefail

cd "$(dirname "$0")/.."
BIN=${1:-$PWD/target/release/cosmic-ext-sextant}
[ -x "$BIN" ] || { echo "api-check: no binary at $BIN (cargo build --release)" >&2; exit 2; }
for tool in dbus-daemon gnome-keyring-daemon vdesk python3; do
    command -v "$tool" >/dev/null || { echo "api-check: $tool is needed" >&2; exit 2; }
done
python3 -I -c "import secretstorage" 2>/dev/null || { echo "api-check: python3 secretstorage is needed" >&2; exit 2; }
unset WAYLAND_DISPLAY DISPLAY DBUS_SESSION_BUS_ADDRESS SWAYSOCK
export VDESK_NAME=${VDESK_NAME:-api-check-$$}
WORK=$(mktemp -d)
SHOTS=$PWD/target/shots/api
mkdir -p "$SHOTS"
FAILS=0
APP_ID=io.github.prestonbrown.cosmic-ext-sextant
SOCK=$WORK/sock
KEY=sk-test-fake-key

say() { echo "$(date +%H:%M:%S.%3N) $*"; }
ok() { say "ok    $*"; }
bad() { say "FAIL  $*"; FAILS=$((FAILS + 1)); }
has() { # has DESCRIPTION FILE REGEX
    if grep -qE -- "$3" "$2" 2>/dev/null; then ok "$1"; else bad "$1: no line matching [$3] in $2"; [ -f "$2" ] && sed "s/^/        /" "$2"; fi
}
lacks() { # lacks DESCRIPTION FILE TEXT
    if grep -qF -- "$3" "$2" 2>/dev/null; then bad "$1: [$3] is in $2"; else ok "$1"; fi
}

PIDS=()
cleanup() {
    vdesk stop >/dev/null 2>&1 || true
    for p in "${PIDS[@]:-}"; do [ -n "$p" ] && kill "$p" 2>/dev/null || true; done
    rm -rf "$WORK"
}
trap cleanup EXIT

# A private bus. With $1 = keyring, a Secret Service on it (login keyring
# unlocked with a throwaway password) in a folder of its own.
start_bus() { # start_bus NAME [keyring]
    local d=$WORK/$1
    mkdir -p "$d/home/data"; mkdir -m 700 "$d/keyring"
    cat > "$d/bus.conf" <<CONF
<busconfig><type>session</type><listen>unix:path=$d/bus.sock</listen><auth>EXTERNAL</auth><policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>
CONF
    env -i dbus-daemon --config-file="$d/bus.conf" --nofork --print-address=1 > "$d/addr" 2> "$d/bus.err" &
    PIDS+=($!)
    for _ in $(seq 50); do [ -s "$d/addr" ] && break; sleep 0.1; done
    BUS_ADDR=$(head -1 "$d/addr")
    if [ "${2:-}" = keyring ]; then
        (printf 'pw\n' | env -i HOME="$d/home" XDG_DATA_HOME="$d/home/data" XDG_RUNTIME_DIR="$d" \
            DBUS_SESSION_BUS_ADDRESS="$BUS_ADDR" gnome-keyring-daemon --foreground --components=secrets --unlock \
            > "$d/keyring.log" 2>&1) &
        PIDS+=($!)
        for _ in $(seq 100); do
            env -i DBUS_SESSION_BUS_ADDRESS="$BUS_ADDR" busctl --user --no-pager list 2>/dev/null | grep -q org.freedesktop.secrets && return
            sleep 0.1
        done
        echo "api-check: the private keyring did not start" >&2; exit 2
    fi
}

# Keys in the private keyring, through the Python library, not Sextant.
keys() { # keys ACTION [HOST [KEY]] on the bus $BUS_ADDR
    DBUS_SESSION_BUS_ADDRESS="$BUS_ADDR" python3 -I - "$@" <<'PY'
import sys, secretstorage
action, host, key = (sys.argv[1:] + ["", ""])[:3]
conn = secretstorage.dbus_init()
col = secretstorage.get_default_collection(conn)
if action == "put":
    col.create_item("seed", {"application": "cosmic-ext-sextant", "service": "ai-api-key", "host": host}, key.encode(), replace=True)
elif action == "get":
    for item in col.search_items({"application": "cosmic-ext-sextant", "service": "ai-api-key", "host": host}):
        print(item.get_secret().decode())
elif action == "count":
    print(len(list(col.search_items({"application": "cosmic-ext-sextant"}))))
PY
}

# The fake API: both formats, key checked, one log line per request with the
# key replaced by ok/bad.
cat > "$WORK/api.py" <<'PY'
import http.server, json, sys, time
LOG, KEY = sys.argv[1], sys.argv[2]
class H(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def send_sse(self, parts):
        self.send_response(200); self.send_header("Content-Type", "text/event-stream"); self.send_header("Connection", "close"); self.end_headers()
        for p in parts:
            self.wfile.write(p.encode()); self.wfile.flush(); time.sleep(0.25)
    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))))
        if self.path.endswith("/chat/completions"):
            auth = "ok" if self.headers.get("Authorization") == "Bearer " + KEY else "bad"
            user = req["messages"][-1]["content"]; kind = "openai"
        elif self.path.endswith("/messages"):
            auth = "ok" if self.headers.get("x-api-key") == KEY and self.headers.get("anthropic-version") else "bad"
            user = req["messages"][-1]["content"]; kind = "anthropic"
        else:
            self.send_response(404); self.send_header("Content-Length", "0"); self.end_headers(); return
        open(LOG, "a").write("%s POST %s auth=%s model=%s stream=%s user=%s\n" % (kind, self.path, auth, req.get("model"), req.get("stream"), user))
        if auth != "ok":
            body = b'{"error":{"message":"bad key"}}'
            self.send_response(401); self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body); return
        if "ratelimit" in user:
            self.send_response(429); self.send_header("Content-Length", "0"); self.end_headers(); return
        if kind == "openai":
            def chunk(t): return "data: " + json.dumps({"choices": [{"delta": {"content": t}}]}) + "\n\n"
            self.send_sse([chunk("Fake "), chunk("OpenAI "), chunk("answer"), 'data: {"choices":[{"delta":{},"finish_reason":"stop"}]}\n\n', "data: [DONE]\n\n"])
        else:
            def ev(t): return "event: content_block_delta\ndata: " + json.dumps({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": t}}) + "\n\n"
            self.send_sse(["event: message_start\ndata: {\"type\":\"message_start\"}\n\n", ev("Fake "), ev("Anthropic "), ev("answer"), "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"])
srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
open(sys.argv[3], "w").write(str(srv.server_address[1]))
srv.serve_forever()
PY
mkdir -p "$WORK/rec"
python3 -I "$WORK/api.py" "$WORK/rec/api.log" "$KEY" "$WORK/port" &
PIDS+=($!)
for _ in $(seq 50); do [ -s "$WORK/port" ] && break; sleep 0.1; done
PORT=$(cat "$WORK/port")
HOSTPORT=127.0.0.1:$PORT
say "fake API on $HOSTPORT"

mkdir -p "$WORK/home" "$WORK/state" "$WORK/data"
CFG=$WORK/config/cosmic/$APP_ID/v1
mkdir -p "$CFG"
setting() { printf '%s' "$2" > "$CFG/$1"; }
sextant() {
    vdesk sh env PATH="/usr/bin:/bin" HOME="$WORK/home" SEXTANT_SOCKET="$SOCK" DBUS_SESSION_BUS_ADDRESS="$BUS_ADDR" \
        XDG_CONFIG_HOME="$WORK/config" XDG_STATE_HOME="$WORK/state" XDG_DATA_HOME="$WORK/data" \
        SEXTANT_NO_IMPORT=1 SEXTANT_NO_ACCOUNTS=1 SEXTANT_NO_NOTIFY=1 SEXTANT_NO_START=1 "$BIN" "$@"
}
start_service() {
    vdesk stop >/dev/null 2>&1 || true
    vdesk start 1280x800 >/dev/null
    vdesk sh env PATH="/usr/bin:/bin" HOME="$WORK/home" SEXTANT_SOCKET="$SOCK" DBUS_SESSION_BUS_ADDRESS="$BUS_ADDR" \
        XDG_CONFIG_HOME="$WORK/config" XDG_STATE_HOME="$WORK/state" XDG_DATA_HOME="$WORK/data" \
        SEXTANT_NO_IMPORT=1 SEXTANT_NO_ACCOUNTS=1 SEXTANT_NO_NOTIFY=1 \
        bash -c "'$BIN' serve > '$WORK/service.log' 2>&1 &"
    for _ in $(seq 100); do [ -S "$SOCK" ] && break; sleep 0.05; done
    for _ in $(seq 100); do grep -q 'loaded .* apps' "$WORK/service.log" && break; sleep 0.05; done
    sleep 1
}
stop_service() {
    sextant quit >/dev/null 2>&1 || true
    for _ in $(seq 50); do [ -S "$SOCK" ] || break; sleep 0.1; done
}
ask_question() { # ask_question NAME QUESTION WAIT: opens the launcher, types, Enter, waits, screenshots
    sextant show; sleep 1.5
    vdesk type "$2"; sleep 0.8
    vdesk shot "$SHOTS/$1-row.png"
    vdesk key Up; sleep 0.2
    vdesk key Return; sleep "${3:-2}"
    vdesk shot "$SHOTS/$1-answer.png"
    sextant hide; sleep 0.3
}
Q="zqxv blorp wumble"

start_bus kr keyring
KR_ADDR=$BUS_ADDR
setting ai_tool 'Api'
setting ai_api_kind '"openai"'
setting ai_api_address "\"http://$HOSTPORT/v1\""
setting ai_api_model '"fake-model-1"'

say "--- Settings: typing the key saves it in the keyring and nowhere else"
vdesk stop >/dev/null 2>&1 || true
vdesk start 1280x800 >/dev/null
sextant settings >/dev/null 2>&1 &
PIDS+=($!)
sleep 5
vdesk shot "$SHOTS/settings-empty.png"
for _ in 1 2 3 4 5 6; do vdesk key Tab; sleep 0.15; done   # Tool, API, Address, Model, Key
vdesk type "$KEY"; sleep 0.3
vdesk key Return; sleep 2
vdesk shot "$SHOTS/settings-saved.png"
[ "$(keys get "$HOSTPORT")" = "$KEY" ] && ok "the key is in the keyring under the address's host" || bad "the key is not in the keyring"
[ "$(keys count)" = 1 ] && ok "exactly one key was saved" || bad "key count: $(keys count)"
if grep -rqF -- "$KEY" "$WORK/config" "$WORK/state" "$WORK/data" "$WORK/home" 2>/dev/null; then bad "the key is in a settings, state or data file"; else ok "the key is in no settings, state or data file"; fi
pkill -f "$BIN settings" || true
sleep 0.5

say "--- OpenAI-compatible API"
start_service
ask_question openai "$Q" 3
has "the question reached the API with the right key, model and streaming" "$WORK/rec/api.log" "^openai POST /v1/chat/completions auth=ok model=fake-model-1 stream=True user=$Q\$"
lacks "the key is not in the service log" "$WORK/service.log" "$KEY"
stop_service

say "--- Anthropic API"
setting ai_api_kind '"anthropic"'
setting ai_api_address "\"http://$HOSTPORT\""
setting ai_api_model '"fake-claude-1"'
start_service
ask_question anthropic "$Q" 3
has "the Anthropic request carried the key and version header" "$WORK/rec/api.log" "^anthropic POST /v1/messages auth=ok model=fake-claude-1 stream=True user=$Q\$"
stop_service

say "--- Errors"
: > "$WORK/rec/api.log"
keys put "$HOSTPORT" "sk-test-wrong-key"
setting ai_api_kind '"openai"'
setting ai_api_address "\"http://$HOSTPORT/v1\""
start_service
ask_question bad-key "$Q" 2
has "a wrong key reached the server and was refused" "$WORK/rec/api.log" "auth=bad"
stop_service
keys put "$HOSTPORT" "$KEY"
start_service
ask_question rate-limit "ratelimit $Q" 2
stop_service
setting ai_api_address '"http://127.0.0.1:1/v1"'
keys put "127.0.0.1:1" "$KEY"
start_service
ask_question no-server "$Q" 2
stop_service

say "--- No key saved for the address"
BUS_ADDR=$KR_ADDR
setting ai_api_address "\"http://localhost:$PORT/v1\""
start_service
ask_question no-key "$Q" 2
stop_service

say "--- No keyring on the bus"
start_bus empty
setting ai_api_address "\"http://$HOSTPORT/v1\""
start_service
ask_question no-keyring "$Q" 2
stop_service

say "$FAILS failure(s)"
[ "$FAILS" -eq 0 ]
