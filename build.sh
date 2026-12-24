#!/bin/sh
# build.sh - Build the DownloadCenter QPKG on a QNAP NAS
# Usage: sh build.sh [x86_64|arm_64|arm-x41|arm-x31]   (default: every architecture)
#
# Needs qbuild, Docker for dcd (tools/build-dcd.sh) and node for the syntax
# check of the web interface. The two engines are prebuilt into tools/cache:
# dc-dl (libcurl) by tools/build-dcdl.sh, dc-bt (libtorrent) by
# tools/build-dcbt.sh; they only need rebuilding when they change, and
# tools/engines.sha256 says which ones belong to this version of the
# repository. Every file of a package is checked or made here: a missing or
# another one ends the build.

set -e

export PATH="/usr/local/apache/bin:/usr/local/bin:/usr/bin:/bin:$PATH"

SCRIPT_DIR="$(dirname "$(readlink -f "$0")")"
cd "$SCRIPT_DIR"

VERSION=$(sed -n 's/^QPKG_VER="\(.*\)"/\1/p' qpkg.cfg)
ONLY="$1"
# The two 32-bit ARM packages have the same binaries
case "$ONLY" in
	"") ARCHS="x86_64 arm_64 arm-x41 arm-x31"; BINARIES="x86_64 arm_64 arm-x41" ;;
	x86_64 | arm_64 | arm-x41) ARCHS=$ONLY; BINARIES=$ONLY ;;
	arm-x31) ARCHS=arm-x31; BINARIES=arm-x41 ;;
	*) echo "unknown architecture $ONLY"; exit 2 ;;
esac
binaries_of() { [ "$1" = arm-x31 ] && echo arm-x41 || echo "$1"; }
# What is installed belongs to who packs it, and must be root's
[ "$(id -u)" = 0 ] || { echo "Run this as root. Aborting build."; exit 1; }

echo "=== DownloadCenter QPKG Build (version $VERSION) ==="
echo ""

echo "Cleaning macOS junk files..."
find . -name '.DS_Store' -delete 2>/dev/null || true
find . -name '._*' -delete 2>/dev/null || true
echo ""

# The package is installed on other NAS units: nothing from this machine.
echo "Checking the package is clean..."
CLEAN_ERR=0
if [ -d shared/data ]; then
	echo "  FAIL: shared/data exists (runtime data from a local test)."
	CLEAN_ERR=1
fi
LEFTOVERS=$(find shared icons \( -name '*.db' -o -name '*.db-*' -o -name '*.secret' -o -name '*.session' \
	-o -name '*.log' -o -name '*.torrent' -o -name '*.fastresume' -o -name '*.bak*' -o -name '*.tmp' \) -print)
if [ -n "$LEFTOVERS" ]; then
	echo "  FAIL: data or secret files:"
	echo "$LEFTOVERS" | sed 's/^/    /'
	CLEAN_ERR=1
fi
LOCAL_PATHS=$(find shared -type f ! -name '*.png' ! -name '*.gif' -print | xargs grep -l -e '/share/CACHEDEV' -e '/mnt/HDA_ROOT' 2>/dev/null || true)
if [ -n "$LOCAL_PATHS" ]; then
	echo "  FAIL: paths of this NAS in:"
	echo "$LOCAL_PATHS" | sed 's/^/    /'
	CLEAN_ERR=1
fi
if [ "$CLEAN_ERR" -eq 1 ]; then
	echo "Package is not clean. Aborting build."
	exit 1
fi
echo "  OK"
echo ""

echo "Checking shell syntax..."
for f in shared/DownloadCenter.sh package_routines; do
	sh -n "$f"
	echo "  OK: $f"
done
echo ""

# The license and the third-party notices go into the package (the binaries carry
# statically linked libraries whose licenses require their notices); the UI links
# them, the integration guide, the AI agent guide, the search plugin format and the
# agent skill (fetched by the install command on the 存取權杖 page) from the settings.
# The list of certificate authorities (Mozilla's, MPL 2.0, see the notices) is used
# by dcd and the sidecars together with the system's; qbuild installs shared/ as the
# package root, so it lands at <QPKG_ROOT>/certs/cacert.pem, and a copy is published
# next to the other licensed files
for f in LICENSE THIRD-PARTY-NOTICES.txt shared/certs/cacert.pem docs/INTEGRATION.md docs/AI-AGENT.md docs/SEARCH-PLUGINS.md docs/skill/SKILL.md; do
	[ -f "$f" ] || { echo "Missing $f. Aborting build."; exit 1; }
done
mkdir -p shared/web/docs/skill
cp -f LICENSE THIRD-PARTY-NOTICES.txt shared/
cp -f LICENSE shared/web/docs/license.txt
cp -f THIRD-PARTY-NOTICES.txt shared/web/docs/third-party-notices.txt
cp -f shared/certs/cacert.pem shared/web/docs/cacert.pem
cp -f docs/INTEGRATION.md shared/web/docs/integration.txt
cp -f docs/AI-AGENT.md shared/web/docs/ai-agent.txt
cp -f docs/SEARCH-PLUGINS.md shared/web/docs/search-plugins.txt
cp -f docs/skill/SKILL.md shared/web/docs/skill/SKILL.md

echo "Generating UI dictionaries..."
sh tools/build-dcd.sh dctool
tools/cache/dctool lang js .
echo ""

echo "Checking JavaScript syntax..."
command -v node >/dev/null 2>&1 || { echo "No node in PATH. Aborting build."; exit 1; }
for f in shared/web/js/*.js shared/web/js/lang/*.js shared/web/widgets/*.js; do
	node --check "$f"
	echo "  OK: $f"
done
# The Deskpane widget manifest and dictionaries are read as JSON
for f in shared/deskpane/widgets.json shared/web/widgets/lang/*.json; do
	node -e "JSON.parse(require('fs').readFileSync(process.argv[1], 'utf8'))" "$f" || { echo "Invalid JSON: $f. Aborting build."; exit 1; }
done
echo "  OK: shared/deskpane/widgets.json and the widget dictionaries"
echo ""

echo "Checking the engines..."
sh tools/engines.sh check $BINARIES
echo ""

# Usage statistics: the GA4 measurement id and Measurement Protocol secret come from
# .secret/analytics.env (GA_MEASUREMENT_ID=..., GA_API_SECRET=...); without it dcd never sends.
# The secret is never printed.
DC_ANALYTICS_ID="" DC_ANALYTICS_SECRET=""
if [ -f .secret/analytics.env ]; then
	DC_ANALYTICS_ID=$(sed -n 's/^GA_MEASUREMENT_ID=//p' .secret/analytics.env | tr -d '\r\n "')
	DC_ANALYTICS_SECRET=$(sed -n 's/^GA_API_SECRET=//p' .secret/analytics.env | tr -d '\r\n "')
fi
if [ -n "$DC_ANALYTICS_ID" ] && [ -n "$DC_ANALYTICS_SECRET" ]; then
	echo "Usage statistics: on ($DC_ANALYTICS_ID)"
else
	echo "Usage statistics: off (no .secret/analytics.env)"
fi
export DC_ANALYTICS_ID DC_ANALYTICS_SECRET
# The licences of what is linked into dcd have to be in the package
sh tools/build-dcd.sh check-notices $BINARIES
unset DC_ANALYTICS_ID DC_ANALYTICS_SECRET
echo ""

echo "Collecting the binaries..."
for d in $ARCHS; do
	b=$(binaries_of "$d")
	# Whatever an earlier version left here would be packaged too
	rm -rf "$d/bin"
	mkdir -p "$d/bin"
	for p in dcd dc-dl dc-bt; do
		cp "tools/cache/$p-$b" "$d/bin/$p"
	done
	# The updater picks the package of this architecture by this
	echo "$d" > "$d/bin/arch"
	sh tools/check-elf.sh "$b" "$d/bin/dcd" "$d/bin/dc-dl" "$d/bin/dc-bt"
	chown -R 0:0 "$d"
	chmod 755 "$d" "$d/bin" "$d/bin/dcd" "$d/bin/dc-dl" "$d/bin/dc-bt"
	chmod 644 "$d/bin/arch"
done
if [ -x "$(uname -m)/bin/dcd" ]; then
	GOT=$("$(uname -m)/bin/dcd" version)
	[ "$GOT" = "$VERSION" ] || { echo "dcd says it is $GOT, not $VERSION. Aborting build."; exit 1; }
fi
chown -R 0:0 shared icons
find shared icons -type d -exec chmod 755 {} +
find shared icons -type f -exec chmod 644 {} +
echo ""

echo "Cleaning previous build output..."
rm -f build/*.qpkg build/*.md5 2>/dev/null
echo ""

echo "Running qbuild..."
if [ -n "$ONLY" ]; then
	qbuild --build-arch "$ONLY"
else
	qbuild
fi
echo ""

echo "=== Build Results ==="
for d in $ARCHS; do
	[ -s "build/DownloadCenter_${VERSION}_$d.qpkg" ] || { echo "build/DownloadCenter_${VERSION}_$d.qpkg was not built."; exit 1; }
done
ls -lh build/*.qpkg
echo ""
echo "Build successful!"
