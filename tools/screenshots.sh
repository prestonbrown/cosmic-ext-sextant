#!/bin/bash
# Takes the pictures for the README and the website: the released look of Sextant in the real
# cosmic-comp, nested inside a headless vdesk desktop. Everything in them is made up: apps,
# windows, files, photos (tools/shot-pictures.py), clipboard entries, and a
# stand-in program for Ask AI. Never touches the live desktop or the real home, and starts no
# AI tool. Runtime, config, data, state, cache and home folders are all its own.
#
#   tools/screenshots.sh OUT_DIR [BINARY]
#
# OUT_DIR gets the README pictures (launcher, convert, clipboard, settings) as .png, and in
# site/ the website's as .webp, twice as large as they are shown.
#
# Needs vdesk, cosmic-comp, cosmic-randr, swaybg, wl-copy, ImageMagick with WebP, numpy
# and GTK 4 for Python. KEEP=DIR keeps the uncut pictures and the logs there.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
out=$(realpath -m "${1:?usage: screenshots.sh OUT_DIR [BINARY]}")
bin=$(realpath "${2:-$here/../target/release/cosmic-ext-sextant}")
for tool in vdesk cosmic-comp cosmic-randr swaybg wl-copy magick python3; do
  command -v "$tool" > /dev/null || { echo "screenshots: $tool is not installed" >&2; exit 2; }
done
[ -x "$bin" ] || { echo "screenshots: no $bin" >&2; exit 2; }
mkdir -p "$out/site"
# "quit" lists running programs, so it is pictured only with a build made with
# "--features check-guard", which sees nothing but the programs this script started.
guarded=
! grep -q SEXTANT_CHECK_ROOT "$bin" || guarded=1

export VDESK_NAME=${VDESK_NAME:-sextant-shots-$$}
work=$(mktemp -d "${TMPDIR:-/tmp}/sx-shots.XXXXXX")
home=$work/home
sock=$work/run/sextant.sock
raw=$work/raw
pids=()
cleanup() {
  local pid
  for pid in "${pids[@]}"; do kill "$pid" 2> /dev/null || true; done
  sleep 0.5
  vdesk stop > /dev/null 2>&1 || true
  [ -z "${KEEP:-}" ] || { mkdir -p "$KEEP" && cp "$raw"/* "$work"/*.log "$work"/run/*.log "$KEEP" || true; }
  rm -rf "${work:?}"
}
trap cleanup EXIT
mkdir -p "$raw" "$work"/{run,config,state/cosmic-ext-sextant,cache/cosmic-ext-sextant,data,bin,share/applications}
chmod 700 "$work/run"

# ---- The made-up world -------------------------------------------------------------------

# Apps: name, icon (the theme's own generic ones), file types. Their ids are org.example.*.
apps=(
  "Calculator|accessories-calculator|"
  "Calendar|x-office-calendar|"
  "Files|system-file-manager|inode/directory;"
  "Lakes and Trails|applications-internet|"
  "Mail|internet-mail|"
  "Music|multimedia-audio-player|audio/mpeg;"
  "Notes|accessories-text-editor|text/plain;text/markdown;"
  "Photos|multimedia-photo-viewer|image/png;image/jpeg;"
  "Terminal|utilities-terminal|"
  "Web Browser|web-browser|text/html;x-scheme-handler/https;"
)
app_id() { echo "org.example.${1// /}"; }
for entry in "${apps[@]}"; do
  IFS='|' read -r name icon mime <<< "$entry"
  file=$work/share/applications/$(app_id "$name").desktop
  # A program of its own for each app, so that Sextant can tell whose window is whose.
  program=${name// /-}
  program=${program,,}
  cp "$here/shot-window.py" "$work/bin/$program"
  printf '[Desktop Entry]\nType=Application\nName=%s\nIcon=%s\nExec=%s %%f\nCategories=Utility;\n' \
    "$name" "$icon" "$program" > "$file"
  [ -z "$mime" ] || echo "MimeType=$mime" >> "$file"
done
ln -s /usr/share/icons "$work/share/icons"
ln -s /usr/share/mime "$work/share/mime"
ln -s /usr/share/thumbnailers "$work/share/thumbnailers"
ln -s /usr/share/glycin-loaders "$work/share/glycin-loaders"

python3 -I "$here/shot-pictures.py" "$work/art"
mkdir -p "$home/Documents/Lake weekend" "$home/Pictures/Iceland" "$home/Downloads"
cp "$work/art/lake.jpg" "$home/Pictures/Lake at dawn.jpg"
cp "$work/art/aurora.jpg" "$home/Pictures/Iceland/Northern lights.jpg"
cp "$work/art/dunes.jpg" "$home/Pictures/Dunes.jpg"
echo "made-up file" > "$home/Documents/Lake weekend/Lake cabin booking.pdf"
echo "made-up file" > "$home/Documents/Lake weekend/Lake packing list.txt"
echo "made-up file" > "$home/Downloads/North lake loop.gpx"
echo "made-up file" > "$home/Documents/Household budget.ods"
echo "made-up file" > "$home/Downloads/Trail map.pdf"
# Old enough that the pane does not say "just now".
find "$home" -exec touch -d '2026-10-11 07:20' {} +
# The launcher stops offering the Super key after five empty-box offers.
echo 5 > "$work/state/cosmic-ext-sextant/super-key-offers"

printf '%s\n' "ping -c 3 example.org" "sudo apt upgrade" "df -h" > "$work/state/cosmic-ext-sextant/commands.txt"

# The ECB's own rates of one day, in its feed's format, new enough that nothing is fetched.
cat > "$work/cache/cosmic-ext-sextant/eurofxref-daily.xml" <<'XML'
<?xml version="1.0" encoding="UTF-8"?>
<gesmes:Envelope xmlns:gesmes="http://www.gesmes.org/xml/2002-08-01" xmlns="http://www.ecb.int/vocabulary/2002-08-01/eurofxref">
<Cube><Cube time='2026-12-24'>
<Cube currency='USD' rate='1.0695'/><Cube currency='JPY' rate='173.21'/><Cube currency='GBP' rate='0.83718'/>
</Cube></Cube></gesmes:Envelope>
XML

# The stand-in for an AI tool: prints a fixed answer and ignores the question. With the file
# "narrow" there, its lines are short enough for the left half of the panel.
cat > "$work/bin/stand-in" <<SH
#!/bin/sh
narrow=$work/narrow
SH
cat >> "$work/bin/stand-in" <<'SH'
{
  echo "Kittens push their paws against their mother to make the milk flow. Many cats keep the habit after they grow up."
  echo
  echo "They mostly do it when they are relaxed, on a blanket or on your lap. Cats also have scent glands in their paws, so kneading marks the spot as theirs."
} | if [ -e "$narrow" ]; then fold -s -w 62; else cat; fi
SH
chmod +x "$work/bin/stand-in"
settings=$work/config/cosmic/io.github.prestonbrown.cosmic-ext-sextant/v1
mkdir -p "$settings"
printf 'Custom' > "$settings/ai_tool"
printf '"my AI tool"' > "$settings/ai_custom_name"
printf '"stand-in {prompt}"' > "$settings/ai_custom_command"

# ---- The desktop -------------------------------------------------------------------------

scale=2 width=1280 height=800
vdesk start "$((width * scale))x$((height * scale))" > /dev/null
outer=$(vdesk sh sh -c 'echo $XDG_RUNTIME_DIR/$WAYLAND_DISPLAY')
bus=$(vdesk sh sh -c 'echo $DBUS_SESSION_BUS_ADDRESS')
# Everything inside runs with this environment and nothing of the caller's.
own=(env -i HOME="$home" USER=someone PATH="$work/bin:/usr/bin:/bin" LANG=en_US.UTF-8 TZ=America/New_York
  DBUS_SESSION_BUS_ADDRESS="$bus" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$work/none"
  XDG_CONFIG_HOME="$work/config" XDG_STATE_HOME="$work/state" XDG_CACHE_HOME="$work/cache"
  XDG_DATA_HOME="$work/data" XDG_RUNTIME_DIR="$work/run")
"${own[@]}" WAYLAND_DISPLAY="$outer" COSMIC_BACKEND=winit cosmic-comp > "$work/comp.log" 2>&1 < /dev/null &
pids+=($!)
wl=
for _ in $(seq 100); do
  for s in "$work"/run/wayland-[0-9]; do [ ! -S "$s" ] || wl=${s##*/}; done
  [ -z "$wl" ] || break
  sleep 0.1
done
[ -n "$wl" ] || { echo "screenshots: cosmic-comp did not start" >&2; tail "$work/comp.log" >&2; exit 2; }
sleep 2
in_desktop=("${own[@]}" WAYLAND_DISPLAY="$wl" XDG_CURRENT_DESKTOP=COSMIC XDG_DATA_DIRS="$work/share"
  SEXTANT_SOCKET="$sock" SEXTANT_CHECK_ROOT=$$ SEXTANT_NO_START=1 SEXTANT_NO_IMPORT=1 SEXTANT_NO_ACCOUNTS=1 SEXTANT_NO_NOTIFY=1)
output=$("${in_desktop[@]}" cosmic-randr list --kdl | sed -n 's/^output "\([^"]*\)".*/\1/p' | head -1)
"${in_desktop[@]}" cosmic-randr mode --scale "$scale" "$output" "$((width * scale))" "$((height * scale))"

start() { "${in_desktop[@]}" "$@" >> "$work/clients.log" 2>&1 < /dev/null & pids+=($!); }
start env XDG_DATA_DIRS=/usr/share swaybg -i "$work/art/lake.jpg" -m fill
# Open windows, minimized so that they do not show around the panel.
start notes "$(app_id Notes)" "Lake weekend: what to pack" 18
start web-browser "$(app_id "Web Browser")" "Cabins by the water" 394
start music "$(app_id Music)" "Evening playlist" 71
start photos "$(app_id Photos)" "Summer album" 152
sleep 2

start "$bin" serve
for _ in $(seq 200); do [ -S "$sock" ] && break; sleep 0.05; done
[ -S "$sock" ] || { echo "screenshots: the service did not start" >&2; exit 2; }
log=${sock%.sock}.log
logged() { for _ in $(seq 400); do ! grep -q "$1" "$log" || return 0; sleep 0.05; done; echo "screenshots: no '$1' in the log" >&2; exit 2; }
logged 'loaded .* apps'
logged 'indexed .* files'

# Copies, oldest first.
copy() { "${in_desktop[@]}" wl-copy "$@"; sleep 0.6; }
copy "Oat pancakes: 1 cup oats, 1 banana, 2 eggs, a pinch of salt"
copy "https://example.org/trails/north-shore-loop"
magick "$work/art/aurora.jpg" -resize 50% "$work/art/aurora.png"
copy -t image/png < "$work/art/aurora.png"
copy "Ferry leaves at 9:40, be at the dock by 9:15"

keys() { python3 -I "$here/shot-keys.py" "$outer" "$@"; }

# shot NAME STEP...: opens Sextant, types the steps (see shot-keys.py), takes a picture.
shot() {
  local name=$1
  shift
  "${in_desktop[@]}" "$bin" show
  sleep 0.6
  keys "$@"
  sleep 1.5
  vdesk shot "$raw/$name.png"
  "${in_desktop[@]}" "$bin" hide
  sleep 0.4
}

# Everything the website shows is cut from these: X,Y WIDTHxHEIGHT of the desktop, in its own
# units. The panel is 900 wide, its top left corner is at 190,140, and the list ends at 695.
desk="96,81 1088x660"

shot lake "text:lake" Down Down Down
shot clipboard ctrl+4 Down
shot miles "text:5 miles in km"
shot euros "text:100 usd to eur"
shot london "text:3pm pst in london"
shot percent "text:18% of 64.50"
shot ask "text:/ask why do cats knead" Return
touch "$work/narrow"
shot ask-small "text:/ask why do cats knead" Return
shot typo "text:calender"
shot dark "text:dark"
shot card "text:dawn"
if [ -n "$guarded" ]; then
  shot quit "text:quit " Down
  shot command "text:> " Down
fi
"${in_desktop[@]}" "$bin" settings >> "$work/clients.log" 2>&1 < /dev/null &
pids+=($!)
sleep 3
vdesk shot "$raw/settings.png"

# ---- Cutting -----------------------------------------------------------------------------

# cut NAME SHOT "X,Y WIDTHxHEIGHT": a part of a picture, at twice its size, for the website.
cut() {
  local at size
  read -r at size <<< "$3"
  magick "$raw/$2.png" -crop "$((${size%x*} * scale))x$((${size#*x} * scale))+$((${at%,*} * scale))+$((${at#*,} * scale))" \
    +repage -quality 84 -define webp:method=6 "$out/site/$1.webp"
}
cut find lake "$desk"
cut card card "174,118 372x209"
cut clipboard clipboard "150,100 980x578"
for name in miles euros london percent; do cut "answer-$name" "$name" "696,242 296x112"; done
# The left half of the panel, from the desktop's edge to the line beside the list. The -small
# ones stand in for the whole window on phones.
cut find-small lake "150,104 545x580"
cut clipboard-small clipboard "150,104 545x362"
cut ask-small ask-small "150,104 545x272"
cut settings dark "150,104 545x268"
if [ -n "$guarded" ]; then
  cut quit quit "150,104 545x368"
  cut command command "150,104 545x314"
fi
cut typo typo "150,104 545x342"
cut ask ask "150,104 980x246"

# The README pictures keep the panel and a small margin.
for name in lake miles clipboard; do
  magick "$raw/$name.png" -crop "$((980 * scale))x$((610 * scale))+$((150 * scale))+$((100 * scale))" +repage \
    -resize 60% "$raw/$name-readme.png"
done
mv "$raw/lake-readme.png" "$out/launcher.png"
mv "$raw/miles-readme.png" "$out/convert.png"
mv "$raw/clipboard-readme.png" "$out/clipboard.png"
magick "$raw/settings.png" -resize 50% "$out/settings.png"
echo "wrote $(ls "$out" "$out/site")"
