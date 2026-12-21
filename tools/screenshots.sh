#!/bin/bash
# Takes the README screenshots (launcher, convert, clipboard, settings as .png) and the
# manual's pictures (one .webp each) in a headless vdesk desktop, from a scratch home with
# made-up apps, files, recent files, clipboard entries, exchange rates and a stand-in AI
# command. Never touches the live desktop or the real home, and never starts a real AI tool.
#
#   tools/screenshots.sh OUT_DIR [BINARY]
#
# Needs vdesk, ImageMagick (magick, with WebP) and wl-copy. Not pictured, because vdesk's
# compositor lacks what they need: open windows (COSMIC's toplevel protocols) and contacts
# and calendar (Evolution Data Server).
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

# Made-up apps; the icons are the theme's own generic names. A MimeType makes an app a
# candidate in "Open with".
apps=(
  "Fireside Browser|web-browser|x-scheme-handler/https;text/html;"
  "Firewall Manager|security-high|"
  "Fieldnotes|accessories-text-editor|text/plain;text/markdown;"
  "Terminal|utilities-terminal|"
  "Calculator|accessories-calculator|"
  "Calendar|x-office-calendar|"
  "Music Player|multimedia-audio-player|"
  "Photo Viewer|image-x-generic|image/png;image/jpeg;"
  "Video Player|video-x-generic|"
  "Files|system-file-manager|inode/directory;"
  "Settings|preferences-system|"
  "Text Editor|text-editor|text/plain;text/markdown;"
  "Plain Pad|accessories-text-editor|text/plain;"
)
mkdir -p "$work/share/applications" "$work/config" "$work/bin" \
  "$home/Documents/Reports" "$home/Pictures" "$home/Downloads"
for entry in "${apps[@]}"; do
  IFS='|' read -r name icon mime <<< "$entry"
  printf '[Desktop Entry]\nType=Application\nName=%s\nIcon=%s\nExec=true %%f\nCategories=Utility;\n' \
    "$name" "$icon" > "$work/share/applications/${name// /-}.desktop"
  [ -z "$mime" ] || echo "MimeType=$mime" >> "$work/share/applications/${name// /-}.desktop"
done
update-desktop-database "$work/share/applications" 2> /dev/null || true
printf '[Default Applications]\ntext/plain=Text-Editor.desktop\n' > "$work/config/mimeapps.list"
ln -s /usr/share/icons "$work/share/icons"
ln -s /usr/share/mime "$work/share/mime"

printf '%s\n' "Fieldwork summary" "" "Sites visited: 14" "Ferns catalogued: 212" \
  "Open questions: spore counts at the north ridge" > "$home/Documents/Reports/Fieldwork Summary.txt"
printf '%s\n' "# Field notes" "" "- Check the trail map before Thursday" "- Order new sample jars" \
  > "$home/Documents/notes.md"
for f in "Field Report 2026.pdf" "Fiscal Plan.ods" "Reports/Budget Draft.ods"; do
  echo "made-up file" > "$home/Documents/$f"
done
magick -size 640x400 gradient:'#3a6ea5-#e8b04a' "$home/Pictures/Fireworks.png"
magick -size 640x400 gradient:'#2f6b4f-#d8e6c3' "$home/Pictures/Fern Meadow.png"
echo "made-up download" > "$home/Downloads/firmware-update.zip"
# Old enough that the pane does not say "just now".
find "$home" -type f -exec touch -d '2026-12-03 14:20' {} +
# The launcher stops offering the Super key after five empty-box offers.
mkdir -p "$work/state/cosmic-ext-sextant"
echo 5 > "$work/state/cosmic-ext-sextant/super-key-offers"

# The recent files list (the freedesktop recently-used.xbel), newest last.
mkdir -p "$work/data"
{
  day=10
  echo '<?xml version="1.0" encoding="UTF-8"?><xbel version="1.0" xmlns:bookmark="http://www.freedesktop.org/standards/desktop-bookmarks">'
  for f in "Documents/Fiscal Plan.ods" "Downloads/firmware-update.zip" "Pictures/Fern Meadow.png" \
           "Documents/Reports/Budget Draft.ods" "Documents/notes.md" "Documents/Reports/Fieldwork Summary.txt" \
           "Pictures/Fireworks.png" "Documents/Field Report 2026.pdf"; do
    uri="file://$(python3 -I -c 'import sys,urllib.parse;print(urllib.parse.quote(sys.argv[1]))' "$home/$f")"
    echo "<bookmark href=\"$uri\" modified=\"2026-12-${day}T09:00:00Z\"><info/></bookmark>"
    day=$((day + 1))
  done
  echo '</xbel>'
} > "$work/data/recently-used.xbel"

# Made-up exchange rates in the ECB feed's format, fresh enough that nothing is fetched.
mkdir -p "$work/cache/cosmic-ext-sextant"
cat > "$work/cache/cosmic-ext-sextant/eurofxref-daily.xml" <<'XML'
<?xml version="1.0" encoding="UTF-8"?>
<gesmes:Envelope xmlns:gesmes="http://www.gesmes.org/xml/2002-08-01" xmlns="http://www.ecb.int/vocabulary/2002-08-01/eurofxref">
<Cube><Cube time='2026-12-18'>
<Cube currency='USD' rate='1.1000'/><Cube currency='JPY' rate='160.00'/><Cube currency='GBP' rate='0.8500'/>
</Cube></Cube></gesmes:Envelope>
XML

# The stand-in AI: prints a canned answer a few words at a time, then ends. It reads the
# question (the last argument) and ignores it.
cat > "$work/bin/stand-in-ai" <<'SH'
#!/bin/sh
for line in "The sky looks blue because air scatters" \
            "short wavelengths of sunlight more than long ones." \
            "Blue light is sent in every direction, so you" \
            "see it from wherever you look up."; do
  echo "$line"
  sleep 1.5
done
SH
chmod +x "$work/bin/stand-in-ai"
cfg=$work/config/cosmic/io.github.prestonbrown.cosmic-ext-sextant/v1
mkdir -p "$cfg"
printf '%s' 'Custom' > "$cfg/ai_tool"
printf '%s' '"Stand-in"' > "$cfg/ai_custom_name"
printf '%s' '"stand-in-ai {prompt}"' > "$cfg/ai_custom_command"

sx() {
  vdesk sh env PATH="$work/bin:/usr/bin:/bin" HOME="$home" XDG_CONFIG_HOME="$work/config" \
    XDG_STATE_HOME="$work/state" XDG_DATA_HOME="$work/data" XDG_CACHE_HOME="$work/cache" \
    XDG_DATA_DIRS="$work/share" SEXTANT_SOCKET="$sock" SEXTANT_NO_START=1 SEXTANT_NO_IMPORT=1 \
    SEXTANT_NO_ACCOUNTS=1 SEXTANT_NO_NOTIFY=1 "$@"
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
            "ferns, mosses and liverworts: a field guide" \
            "Trail notes: leave at 7:30, bring the sample jars, spare batteries and the field guide to ferns."; do
  sx wl-copy "$text"
  sleep 0.5
done

# press KEY: a wtype key name, or modifiers joined to a key with "+" (ctrl+shift+o).
press() {
  local mods=() args=() rest=$1 m
  while [[ $rest == *+* ]]; do
    m=${rest%%+*}
    rest=${rest#*+}
    args+=(-M "$m")
    mods=("$m" "${mods[@]}")
  done
  args+=(-k "$rest")
  for m in "${mods[@]}"; do args+=(-m "$m"); done
  vdesk sh wtype "${args[@]}"
}

# shot NAME QUERY [KEY...]: show the launcher, type QUERY, press the keys, take a picture.
# SHOT_WAIT is the seconds to wait after the keys.
shot() {
  local name=$1 query=$2
  shift 2
  sx "$bin" show
  sleep 0.4
  [ -z "$query" ] || vdesk type "$query"
  sleep 1.0
  for k in "$@"; do press "$k"; sleep 0.3; done
  sleep "${SHOT_WAIT:-0}"
  vdesk shot "$work/$name.png"
  sx "$bin" hide
  sleep 0.3
}

shot launcher "fi"
shot convert "5 miles in km"
shot clipboard "" ctrl+4
shot recent ""
shot super "super"
shot files "fieldwork"
shot openwith "fieldwork" ctrl+shift+o
shot path "~/Documents/Reports/Fieldwork Summary.txt"
shot answer "12*34"
shot currency "100 usd to eur"
shot timezone "3pm pst in london"
shot action "lock"
shot settingspage "bluetooth"
shot web "gh libcosmic"
shot narrow "fi" ctrl+2
SHOT_WAIT=3.2 shot ask "/ask why is the sky blue" Return
# Settings is taller than the launcher's desktop: restart it with room for every section.
vdesk stop > /dev/null 2>&1
vdesk start 1100x1300 > /dev/null
sx "$bin" settings > /dev/null 2>&1 &
sleep 3
vdesk shot "$work/settings.png"

# The README pictures keep the panel and a small margin.
for name in launcher convert clipboard; do
  magick "$work/$name.png" -crop 940x570+170+120 +repage "$out/$name.png"
done
cp "$work/settings.png" "$out/settings.png"

# The manual's pictures: cut to the panel (the desktop behind it is one flat color) plus a
# 14 px margin, as lossy WebP.
for name in launcher convert clipboard recent super files openwith path answer currency \
            timezone action settingspage web narrow ask settings; do
  magick "$work/$name.png" -fuzz 1% -trim +repage -bordercolor '#303030' -border 14 \
    -quality 82 "$out/$name.webp"
done
echo "wrote $(ls "$out")"
