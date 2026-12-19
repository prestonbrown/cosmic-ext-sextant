#!/usr/bin/env bash
# Installs a .deb with apt in a fresh container, runs it, then removes it and checks that
# nothing is left. Usage: tools/check-deb.sh <file.deb> <image>   (image: ubuntu:24.04,
# debian:13). DOCKER_CPUS limits the container's cores.
set -euo pipefail

deb=$(realpath "${1:?usage: check-deb.sh file.deb image}")
image=${2:?usage: check-deb.sh file.deb image}
cpus=()
[ -z "${DOCKER_CPUS:-}" ] || cpus=(--cpus "$DOCKER_CPUS")

docker run --rm "${cpus[@]}" -v "$deb":/pkg.deb:ro "$image" bash -euo pipefail -c '
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y --no-install-recommends /pkg.deb

echo "--- version"
cosmic-ext-sextant --version

echo "--- files"
dpkg -L cosmic-ext-sextant | sort > /tmp/files
for f in /usr/bin/cosmic-ext-sextant \
    /usr/share/applications/io.github.prestonbrown.cosmic-ext-sextant.desktop \
    /etc/xdg/autostart/io.github.prestonbrown.cosmic-ext-sextant.desktop \
    /usr/share/icons/hicolor/scalable/apps/io.github.prestonbrown.cosmic-ext-sextant.svg \
    /usr/share/doc/cosmic-ext-sextant/copyright; do
    test -e "$f" || { echo "missing $f"; exit 1; }
done
ls /usr/share/doc/cosmic-ext-sextant/

echo "--- dependencies"
dpkg -s cosmic-ext-sextant | grep -E "^(Depends|Recommends|Suggests):"
missing=$(ldd /usr/bin/cosmic-ext-sextant | grep "not found" || true)
test -z "$missing" || { echo "unresolved libraries:"; echo "$missing"; exit 1; }

echo "--- remove"
apt-get remove -y cosmic-ext-sextant
left=0
while read -r f; do
    if [ -f "$f" ] || [ -L "$f" ]; then echo "left behind: $f"; left=1; fi
done < /tmp/files
test "$left" = 0
command -v cosmic-ext-sextant && { echo "still on PATH"; exit 1; }
dpkg -L cosmic-ext-sextant 2>&1 | head -1
apt-get purge -y cosmic-ext-sextant >/dev/null
test -z "$(dpkg -l | grep cosmic-ext-sextant || true)"
echo "OK $(cat /etc/os-release | sed -n "s/^PRETTY_NAME=//p")"
'
