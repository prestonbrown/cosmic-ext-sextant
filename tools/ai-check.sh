#!/bin/bash
# Checks Ask AI end to end in the vdesk test desktop with stand-in programs: a
# known tool (`qwen`), a program with a namesake signature (`grok`), a written
# command, and a fake Ollama on 127.0.0.1:11434. No account or paid service is
# used; the stand-ins record the arguments they get. Screenshots land in
# target/shots/. Never touches the live desktop or the real home folders.
#
#   tools/ai-check.sh [BINARY]
set -euo pipefail

cd "$(dirname "$0")/.."
BIN=${1:-$PWD/target/release/cosmic-ext-sextant}
[ -x "$BIN" ] || { echo "ai-check: no binary at $BIN (cargo build --release)" >&2; exit 2; }
if (exec 3<>/dev/tcp/127.0.0.1/11434) 2>/dev/null; then
    echo "ai-check: something already listens on 127.0.0.1:11434" >&2
    exit 2
fi
export VDESK_NAME=${VDESK_NAME:-ai-check-$$}
WORK=$(mktemp -d)
SHOTS=$PWD/target/shots
mkdir -p "$SHOTS"
FAILS=0
APP_ID=io.github.prestonbrown.cosmic-ext-sextant
SOCK=$WORK/sock

say() { echo "$(date +%H:%M:%S.%3N) $*"; }
ok() { say "ok    $*"; }
bad() { say "FAIL  $*"; FAILS=$((FAILS + 1)); }
contains() { # contains DESCRIPTION FILE TEXT
    if grep -qxF -- "$3" "$2" 2>/dev/null; then ok "$1"; else bad "$1: no line [$3] in $2"; if [ -f "$2" ]; then sed "s/^/        /" "$2"; fi; fi
}

cleanup() {
    vdesk stop >/dev/null 2>&1 || true
    [ -n "${OLLAMA_PID:-}" ] && kill "$OLLAMA_PID" 2>/dev/null || true
    rm -rf "$WORK"
}
trap cleanup EXIT

mkdir -p "$WORK/bin" "$WORK/rec" "$WORK/home" "$WORK/state" "$WORK/data"
# Stand-ins: each records its arguments, one per line, its standard input and its
# working folder, and prints an answer.
cat > "$WORK/bin/qwen" <<EOF
#!/bin/sh
printf '%s\n' "\$@" > "$WORK/rec/qwen.args"
cat > "$WORK/rec/qwen.stdin"
pwd > "$WORK/rec/qwen.pwd"; ls -A | wc -l > "$WORK/rec/qwen.count"; stat -c %a . > "$WORK/rec/qwen.mode"
echo "Qwen stand-in answer"
EOF
cat > "$WORK/bin/grok" <<EOF
#!/bin/sh
if [ "\$1" = "--help" ]; then echo "Usage: grok [-p, --single <PROMPT>]"; exit 0; fi
printf '%s\n' "\$@" > "$WORK/rec/grok.args"
for a in "\$@"; do case "\$a" in --prompt-file=*) cat "\${a#--prompt-file=}" > "$WORK/rec/grok.prompt";; esac; done
echo "Grok stand-in answer"
EOF
# A tool that starts a helper of its own and waits for it, as wrapper programs do.
cat > "$WORK/bin/helper-wrapper" <<EOF
#!/bin/sh
sleep 300 &
echo \$! > "$WORK/rec/wrapper.pid"
echo "Wrapper stand-in is thinking"
wait
EOF
cat > "$WORK/bin/helper" <<EOF
#!/bin/sh
printf '%s\n' "\$@" > "$WORK/rec/helper.args"
cat > "$WORK/rec/helper.stdin" < /dev/null
echo "Helper stand-in answer"
EOF
cat > "$WORK/bin/helper-stdin" <<EOF
#!/bin/sh
printf '%s\n' "\$@" > "$WORK/rec/helper-stdin.args"
cat > "$WORK/rec/helper-stdin.stdin"
echo "Stdin stand-in answer"
EOF
chmod +x "$WORK/bin"/*

# A fake Ollama: two models, a streamed answer, and a log of each request.
cat > "$WORK/ollama.py" <<'PY'
import http.server, json, sys
LOG = sys.argv[1]
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        open(LOG, 'a').write('GET ' + self.path + '\n')
        body = json.dumps({"models": [{"name": "gemma4:cloud", "remote_model": "gemma4", "remote_host": "https://ollama.com:443"}, {"name": "llama3.2:latest"}, {"name": "qwen2.5:7b"}]}).encode()
        self.send_response(200); self.send_header('Content-Length', str(len(body))); self.end_headers(); self.wfile.write(body)
    def do_POST(self):
        n = int(self.headers.get('Content-Length', 0))
        req = json.loads(self.rfile.read(n))
        open(LOG, 'a').write('POST ' + self.path + ' model=' + req['model'] + ' user=' + req['messages'][-1]['content'] + '\n')
        self.send_response(200); self.send_header('Content-Type', 'application/x-ndjson'); self.send_header('Transfer-Encoding', 'chunked'); self.end_headers()
        for part, done in [("Local ", False), ("model answer", False), ("", True)]:
            line = json.dumps({"message": {"role": "assistant", "content": part}, "done": done}).encode() + b'\n'
            self.wfile.write(b'%x\r\n' % len(line) + line + b'\r\n'); self.wfile.flush()
        self.wfile.write(b'0\r\n\r\n')
http.server.ThreadingHTTPServer(('127.0.0.1', 11434), H).serve_forever()
PY
python3 -I "$WORK/ollama.py" "$WORK/rec/ollama.log" &
OLLAMA_PID=$!
for _ in $(seq 50); do (exec 3<>/dev/tcp/127.0.0.1/11434) 2>/dev/null && break; sleep 0.1; done

vdesk start 1280x800 >/dev/null
say "vdesk $VDESK_NAME up"
CFG=$WORK/config/cosmic/$APP_ID/v1
mkdir -p "$CFG"
# The environment every Sextant process here runs in: only the stand-ins and
# system programs on PATH, scratch folders, no accounts, imports or prompts.
sextant() {
    vdesk sh env PATH="$WORK/bin:/usr/bin:/bin" HOME="$WORK/home" SEXTANT_SOCKET="$SOCK" \
        XDG_CONFIG_HOME="$WORK/config" XDG_STATE_HOME="$WORK/state" XDG_DATA_HOME="$WORK/data" \
        SEXTANT_NO_IMPORT=1 SEXTANT_NO_ACCOUNTS=1 SEXTANT_NO_NOTIFY=1 SEXTANT_NO_START=1 "$BIN" "$@"
}
# Each scenario gets a fresh desktop: keyboard focus does not follow a second
# service into the same sway session.
start_service() {
    vdesk stop >/dev/null 2>&1 || true
    vdesk start 1280x800 >/dev/null
    vdesk sh env PATH="$WORK/bin:/usr/bin:/bin" HOME="$WORK/home" SEXTANT_SOCKET="$SOCK" \
        XDG_CONFIG_HOME="$WORK/config" XDG_STATE_HOME="$WORK/state" XDG_DATA_HOME="$WORK/data" \
        SEXTANT_NO_IMPORT=1 SEXTANT_NO_ACCOUNTS=1 SEXTANT_NO_NOTIFY=1 \
        bash -c "'$BIN' serve > '$WORK/service.log' 2>&1 &"
    for _ in $(seq 100); do [ -S "$SOCK" ] && break; sleep 0.05; done
    for _ in $(seq 100); do grep -q 'loaded .* apps' "$WORK/service.log" && break; sleep 0.05; done
    sleep 1   # the background lookups (Ollama, namesake check) finish
}
stop_service() {
    sextant quit >/dev/null 2>&1 || true
    for _ in $(seq 50); do [ -S "$SOCK" ] || break; sleep 0.1; done
}
setting() { printf '%s' "$2" > "$CFG/$1"; }
ask_question() { # ask_question NAME QUESTION: opens the launcher, types, presses Enter, waits
    sextant show; sleep 1.5
    vdesk type "$2"; sleep 0.8
    vdesk shot "$SHOTS/ai-$1-row.png"
    vdesk key Up; sleep 0.2
    vdesk key Return; sleep 1.5
    vdesk shot "$SHOTS/ai-$1-answer.png"
    sextant hide; sleep 0.3
}
Q="zqxv blorp wumble"

say "--- Qwen Code, chosen in settings"
setting ai_tool 'Tool("qwen")'
start_service
ask_question qwen "$Q"
contains "qwen runs in plan mode" "$WORK/rec/qwen.args" "--approval-mode=plan"
contains "qwen has the write tools removed" "$WORK/rec/qwen.args" "--exclude-tools=shell,write,edit"
contains "qwen gets no tool calls" "$WORK/rec/qwen.args" "--max-tool-calls"
if grep -qF -- "$Q" "$WORK/rec/qwen.args"; then bad "the question is on qwen's command line"; else ok "the question is not on the command line"; fi
[ "$(tail -n 1 "$WORK/rec/qwen.stdin")" = "$Q" ] && ok "the question ends qwen's standard input" || bad "qwen standard input"
case "$(cat "$WORK/rec/qwen.pwd")" in */cosmic-ext-sextant-ask/*) ok "qwen ran in the question's own folder";; *) bad "qwen working folder: $(cat "$WORK/rec/qwen.pwd")";; esac
[ "$(cat "$WORK/rec/qwen.count")" = 0 ] && [ "$(cat "$WORK/rec/qwen.mode")" = 700 ] && ok "that folder was empty and mode 700" || bad "folder not empty or not 700"
stop_service

say "--- Grok, confirmed by its --single flag"
setting ai_tool 'Tool("grok")'
start_service
ask_question grok "--help me please"
[ "$(tail -n 1 "$WORK/rec/grok.prompt")" = "--help me please" ] && ok "a question starting with - reaches grok in a file" || bad "grok prompt file"
if grep -qF -- "--help me please" "$WORK/rec/grok.args"; then bad "the question is on grok's command line"; else ok "grok's command line has no question"; fi
contains "grok has only the file reader" "$WORK/rec/grok.args" "--tools=read_file"
contains "grok has every tool denied" "$WORK/rec/grok.args" "--deny=*"
stop_service

say "--- A tool's helper process ends when the answer is dismissed"
setting ai_tool 'Custom'
setting ai_custom_name '"Wrapper"'
setting ai_custom_command '"helper-wrapper {prompt}"'
start_service
sextant show; sleep 1.5
vdesk type "$Q"; sleep 0.8
vdesk key Up; sleep 0.2
vdesk key Return; sleep 1.5
WPID=$(cat "$WORK/rec/wrapper.pid" 2>/dev/null || echo 0)
kill -0 "$WPID" 2>/dev/null && ok "the helper runs while the answer is open" || bad "the helper did not start"
vdesk key Escape; sleep 1.5
if kill -0 "$WPID" 2>/dev/null; then bad "the helper still runs after Escape"; kill "$WPID" 2>/dev/null || true; else ok "the helper ended with the answer"; fi
sextant hide; sleep 0.3
stop_service

say "--- Ollama on this computer"
setting ai_tool 'Ollama'
setting ai_ollama_model '"qwen2.5:7b"'
start_service
ask_question ollama "$Q"
grep -q "^POST /api/chat model=qwen2.5:7b user=$Q\$" "$WORK/rec/ollama.log" && ok "the chosen model got the question" || { bad "ollama request"; cat "$WORK/rec/ollama.log"; }
stop_service

say "--- Ollama with no model chosen: the first local model, never the cloud one"
setting ai_ollama_model '""'
: > "$WORK/rec/ollama.log"
start_service
ask_question ollama-default "$Q"
grep -q "^POST /api/chat model=llama3.2:latest user=$Q\$" "$WORK/rec/ollama.log" && ok "the first local model answered" || { bad "ollama default model"; cat "$WORK/rec/ollama.log"; }
stop_service

say "--- Another command, question as one argument"
setting ai_tool 'Custom'
setting ai_custom_name '"Helper"'
setting ai_custom_command '"helper --ask {prompt} --model={model}"'
start_service
ask_question custom "say \"hi\" -- now"
contains "the quoted question is one argument" "$WORK/rec/helper.args" 'say "hi" -- now'
contains "no model, no model flag" "$WORK/rec/helper.args" "--ask"
if grep -q -- "--model" "$WORK/rec/helper.args"; then bad "a --model argument was left behind"; else ok "no --model argument without a model"; fi
stop_service

say "--- Another command, question on standard input"
setting ai_custom_command '"helper-stdin --quiet"'
start_service
ask_question stdin "$Q"
contains "the question reached standard input" "$WORK/rec/helper-stdin.stdin" "$Q"
stop_service

say "--- Settings window"
for choice in 'Auto' 'Tool("qwen")' 'Ollama' 'Custom'; do
    setting ai_tool "$choice"
    name=$(echo "$choice" | tr -dc 'A-Za-z')
    sextant settings >/dev/null 2>&1 &
    SP=$!
    sleep 4
    vdesk shot "$SHOTS/ai-settings-$name.png"
    pkill -f "$BIN settings" || true
    kill "$SP" 2>/dev/null || true
    sleep 0.5
done

say "$FAILS failure(s)"
[ "$FAILS" -eq 0 ]
