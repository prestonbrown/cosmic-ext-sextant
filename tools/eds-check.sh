#!/bin/bash
# Checks the Evolution Data Server client end to end against a PRIVATE EDS: a
# fresh D-Bus session whose HOME and XDG directories sit in a new temp
# directory, with its own source registry, a local address book and a local
# calendar loaded with fixtures. It never reads or contacts the real session's
# data. The example binary lists what the client finds; the output is compared
# with what the fixtures contain.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT=$PWD
WORK=$(mktemp -d "${TMPDIR:-/tmp}/eds-check-XXXXXX")
FAILS=0

say() { echo "$(date +%H:%M:%S.%3N) $*"; }
ok() { say "ok    $*"; }
bad() { say "FAIL  $*"; FAILS=$((FAILS + 1)); }

cleanup() {
    case "$WORK" in
        */eds-check-??????) rm -rf -- "$WORK" ;;
    esac
}
trap cleanup EXIT

cargo build --release --example eds-check >/dev/null
BIN=$ROOT/target/release/examples/eds-check

mkdir -p "$WORK/events"
python3 -I "$ROOT/tools/eds-fixtures/make-events.py" "$WORK/events" "$WORK/expected-events.txt"
cp "$ROOT"/tools/eds-fixtures/*.vcf "$WORK/events/"

cat >"$WORK/expected-contacts.txt" <<'EOF'
contact Ada Lovelace-Byron of the Analytical Engines Society | ada@home.example,ada@work.example | +1 555 0142,+1 555 0143 | Analytical Engines, Ltd., R&D
contact Grace Brewster Hopper | grace@navy.example | 555-0199 | 
contact José Müller 李雷 | jose@exemplo.example |  | 
contact Smith, Jo; Esq | jo@lawfirm.example |  | 
EOF

# Everything the private EDS touches lives under $WORK.
export HOME=$WORK/home XDG_CONFIG_HOME=$WORK/config XDG_DATA_HOME=$WORK/data
export XDG_CACHE_HOME=$WORK/cache XDG_RUNTIME_DIR=$WORK/run
mkdir -p "$HOME" "$XDG_DATA_HOME" "$XDG_CACHE_HOME" "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME/evolution/sources"
chmod 700 "$XDG_RUNTIME_DIR"
cat >"$XDG_CONFIG_HOME/evolution/sources/test-book.source" <<'EOF'
[Data Source]
DisplayName=Fixture Book
Enabled=true
Parent=local-stub

[Address Book]
BackendName=local
EOF
cat >"$XDG_CONFIG_HOME/evolution/sources/test-cal.source" <<'EOF'
[Data Source]
DisplayName=Fixture Calendar
Enabled=true
Parent=local-stub

[Calendar]
BackendName=local
EOF

export WORK BIN
say "starting a private Evolution Data Server"
dbus-run-session -- bash -c '
set -e
for p in evolution-source-registry evolution-addressbook-factory evolution-calendar-factory; do
    /usr/libexec/$p >"$WORK/$p.log" 2>&1 &
done
# Each name is first listed as activatable; wait until a process owns it.
for name in Sources5 AddressBook10 Calendar8; do
    for _ in $(seq 150); do
        if busctl --user list --no-legend | grep "dataserver.$name " | grep -qv activatable; then break; fi
        sleep 0.2
    done
done
# The mock accounts GOA activates on its own are private too.
TZ=America/New_York "$BIN" load "$WORK/events" 2>"$WORK/load.err" || { cat "$WORK/load.err"; exit 1; }
TZ=America/New_York "$BIN" list >"$WORK/listing.txt" 2>"$WORK/list.err" || { cat "$WORK/list.err"; exit 1; }
' 2>"$WORK/session.err" || { cat "$WORK/session.err"; bad "the private EDS session failed"; }

grep '^contact ' "$WORK/listing.txt" >"$WORK/got-contacts.txt" || true
grep '^event ' "$WORK/listing.txt" >"$WORK/got-events.txt" || true

if diff -u "$WORK/expected-contacts.txt" "$WORK/got-contacts.txt"; then
    ok "contacts: $(wc -l <"$WORK/got-contacts.txt") match the fixtures"
else
    bad "contacts differ"
fi
if diff -u "$WORK/expected-events.txt" "$WORK/got-events.txt"; then
    ok "events: $(wc -l <"$WORK/got-events.txt") occurrences match the fixtures"
else
    bad "events differ"
fi
grep -q 'Far future retreat' "$WORK/got-events.txt" && bad "an event past the window was listed"

if [ "$FAILS" -eq 0 ]; then say "eds-check: all passed"; else say "eds-check: $FAILS failed"; exit 1; fi
