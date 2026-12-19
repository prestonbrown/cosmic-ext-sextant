#!/bin/bash
# Takes the README screenshots in a headless vdesk desktop, from a scratch home with made-up
# apps, files and clipboard entries. Never touches the live desktop or the real home.
#
#   tools/screenshots.sh OUT_DIR [BINARY]
#
# VDESK_NAME picks the vdesk instance (default sextant-shots-<pid>).
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
out=$(realpath -m "${1:?usage: screenshots.sh OUT_DIR [BINARY]}")
bin=$(realpath "${2:-$here/../target/release/cosmic-ext-sextant}")
command -v vdesk > /dev/null || { echo "screenshots: vdesk not installed" >&2; exit 2; }
mkdir -p "$out"

export VDESK_NAME=${VDESK_NAME:-sextant-shots-$$}
work=$(mktemp -d "${TMPDIR:-/tmp}/sextant-shots.XXXXXX")
home=$work/home
sock=$work/sock
cleanup() { vdesk stop > /dev/null 2>&1 || true; rm -rf "$work"; }
trap cleanup EXIT

# Made-up apps; the icons are the theme's own generic names.
apps=(
  "Fireside Browser|web-browser" "Firewall Manager|security-high"
  "Fieldnotes|accessories-text-editor" "Terminal|utilities-terminal"
  "Calculator|accessories-calculator" "Calendar|x-office-calendar"
  "Music Player|multimedia-audio-player" "Photo Viewer|image-x-generic"
  "Video Player|video-x-generic" "Files|system-file-manager"
  "Settings|preferences-system" "Text Editor|text-editor"
)
mkdir -p "$work/share/applications" "$home/Documents/Reports" "$home/Pictures" "$home/Downloads"
for entry in "${apps[@]}"; do
  name=${entry%|*}
  printf '[Desktop Entry]\nType=Application\nName=%s\nIcon=%s\nExec=true\nCategories=Utility;\n' \
    "$name" "${entry#*|}" > "$work/share/applications/${name// /-}.desktop"
done
ln -s /usr/share/icons "$work/share/icons"
for f in "Field Report 2026.pdf" "Fiscal Plan.ods" "Reports/Fieldwork Summary.txt" \
         "Reports/Budget Draft.ods"; do
  echo "made-up file" > "$home/Documents/$f"
done
echo "made-up picture" > "$home/Pictures/Fireworks.png"
echo "made-up download" > "$home/Downloads/firmware-update.zip"

sx() {
  vdesk sh env HOME="$home" XDG_CONFIG_HOME="$work/config" XDG_STATE_HOME="$work/state" \
    XDG_DATA_HOME="$work/data" XDG_CACHE_HOME="$work/cache" XDG_DATA_DIRS="$work/share" \
    SEXTANT_SOCKET="$sock" SEXTANT_NO_START=1 SEXTANT_NO_IMPORT=1 SEXTANT_NO_ACCOUNTS=1 \
    SEXTANT_NO_NOTIFY=1 "$@"
}

vdesk start "${SHOT_SIZE:-1280x800}" > /dev/null
sx bash -c "'$bin' serve > '$work/log' 2>&1 &"
for _ in $(seq 100); do [ -S "$sock" ] && break; sleep 0.05; done
[ -S "$sock" ] || { echo "screenshots: service did not start; see $work/log" >&2; exit 2; }
for _ in $(seq 100); do grep -q 'loaded .* apps' "$work/log" && break; sleep 0.05; done

# The file index builds a few seconds after the service starts.
for _ in $(seq 200); do grep -q 'indexed .* files' "$work/log" && break; sleep 0.1; done

# Made-up clipboard entries, oldest first.
for text in "Meeting moved to Thursday at 10:30, room 4B" \
            "https://example.org/field-guide/ferns" \
            "Order #48213 shipped on December 14" \
            "ferns, mosses and liverworts: a field guide"; do
  sx wl-copy "$text"
  sleep 0.5
done

shot() { # name query [keys...]
  local name=$1 query=$2
  shift 2
  sx "$bin" show
  sleep 0.4
  [ -z "$query" ] || vdesk type "$query"
  sleep 1.0
  for k in "$@"; do vdesk key "$k"; sleep 0.3; done
  vdesk shot "$work/$name.png"
  sx "$bin" hide
  sleep 0.3
}

shot launcher "fi"
shot convert "5 miles in km"
shot clipboard "kind:clipboard "
sx "$bin" settings > /dev/null 2>&1 &
sleep 2
vdesk shot "$work/settings.png"
vdesk key ctrl+q > /dev/null 2>&1 || true

# The panel sits in the middle of the desktop; keep it and a small margin.
for name in launcher convert clipboard; do
  magick "$work/$name.png" -crop 940x570+170+120 +repage "$out/$name.png"
done
cp "$work/settings.png" "$out/settings.png"
echo "wrote $(ls "$out")"
