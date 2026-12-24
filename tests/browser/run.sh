#!/bin/sh
# Opens the web interface in Chromium, Firefox and WebKit (what Safari is made
# of), signs in, goes to every page, presses every button and every button of
# the windows these open, and adds downloads with the widget for Deskpane. Fails
# when a script fails, something breaks the page's Content Security Policy or
# Trusted Types, or a page stays empty. See main.js.
#
#   sh tests/browser/run.sh <bundle>
#
# <bundle> is a folder with bin/ and shared/, as for tests/contract/run.sh.
# BROWSERS names some of chromium, firefox, webkit; OUT a folder for pictures of
# every page (light and dark, wide and narrow). Everything happens in a
# container that has no network. The image is large (about 2 GB).
set -e
HERE=$(cd "$(dirname "$0")" && pwd)
D=${DOCKER:-docker} IMAGE=dc-browser:1
[ -x "$1/bin/dcd" ] || { sed -n '2,14p' "$0"; exit 2; }
BUNDLE=$(cd "$1" && pwd)
if [ -n "$OUT" ]; then mkdir -p "$OUT"; OUT=$(cd "$OUT" && pwd); fi
"$D" image inspect "$IMAGE" >/dev/null 2>&1 || "$D" build -q -t "$IMAGE" "$HERE" >/dev/null
exec "$D" run --rm --name "dc-browser-$$" --network none --cap-add SYS_ADMIN --cap-add DAC_READ_SEARCH --security-opt apparmor=unconfined --security-opt seccomp=unconfined --hostname nas-test --ulimit nofile=65536:65536 --cpus "${CPUS:-2}" --shm-size 1g \
	--tmpfs /share/CACHEDEV1_DATA:exec,mode=777,size=1g --tmpfs /share/CACHEDEV2_DATA:exec,mode=777,size=1g --tmpfs /run:mode=755 \
	-e HOME=/root ${BROWSERS:+-e "BROWSERS=$BROWSERS"} ${OUT:+-v "$OUT:/out"} \
	-v "$HERE/../contract:/contract:ro" -v "$HERE:/browser:ro" -v "$BUNDLE:/bundle:ro" "$IMAGE" node /browser/main.js
