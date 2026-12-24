#!/bin/sh
# Makes the data sets again: data directories, and the shared folders around
# them, as old versions leave them.
#
#   sh tests/fixtures/data/build.sh <work folder> <bundle of 1.5.1> [<set> ...]
#
# The sets are 0.9.1, 1.3.0, 1.4.5, 1.5.1 and official (an installation of
# Download Station without Download Center). Each dcd is built from its tag,
# dc-dl and dc-bt come out of the package published for it (downloaded into
# the work folder unless they are there); they run in the container of
# tests/contract only. A set made again differs from the one stored here
# (times, ids, keys): record the golden files again as well (run.sh).
#
# Needs Go, git, curl and Docker; GO, GIT and DOCKER name them when they are
# not on the PATH.
set -e
here=$(cd "$(dirname "$0")" && pwd)
[ -d "$1" ] && [ -x "$2/bin/dcd" ] || { sed -n '2,17p' "$0"; exit 2; }
work=$(cd "$1" && pwd); target=$(cd "$2" && pwd); shift 2
GO=${GO:-go} GIT=${GIT:-git} DOCKER=${DOCKER:-docker}
[ $# -gt 0 ] || set -- 0.9.1 1.3.0 1.4.5 1.5.1 official
url=https://github.com/tasict/DownloadCenter/releases/download
in_container() {
	"$DOCKER" run --rm --init --name "dc-data-$$" --network none --cpus=2 --cap-add SYS_ADMIN --cap-add NET_ADMIN --cap-add DAC_READ_SEARCH \
		--security-opt apparmor=unconfined --hostname nas-test -e TZ=UTC-8 \
		--tmpfs /share/CACHEDEV1_DATA:exec,mode=777,size=512m --tmpfs /share/CACHEDEV2_DATA:exec,mode=777,size=512m --tmpfs /run:mode=755 \
		-v "$here/../..:/tests:ro" -v "$bundle:/bundle:ro" -v "$target:/target:ro" -v "$work:/out" dc-contract:1 \
		node --disable-warning=ExperimentalWarning "$@"
}
for v; do
	if [ "$v" = official ]; then bundle=$target; else bundle=$work/bundles/$v; fi
	if [ "$v" != official ] && [ ! -e "$bundle/bin/dc-bt" ]; then
		p=DownloadCenter_${v}_x86_64.qpkg
		mkdir -p "$work/pkg/$v" "$work/src" "$bundle/bin"
		for f in $p SHA256SUMS; do [ -e "$work/pkg/$v/$f" ] || curl -fsSL -o "$work/pkg/$v/$f" "$url/v$v/$f"; done
		(cd "$work/pkg/$v" && grep "$p" SHA256SUMS | sha256sum -c)
		rm -rf "$work/src/$v" && mkdir "$work/src/$v"
		"$GIT" -C "$here/../../.." archive "v$v" daemon | tar -xm -C "$work/src/$v"
		(cd "$work/src/$v/daemon" && CGO_ENABLED=0 GOOS=linux GOARCH=amd64 "$GO" build -trimpath -ldflags "-s -w -X main.Version=$v" -o "$bundle/bin/dcd" ./cmd/dcd)
		in_container /tests/fixtures/data/bundle.js "/out/pkg/$v/$p" "/out/bundles/$v" bin/dcd
	fi
	in_container /tests/fixtures/data/build.js "$v" /bundle /target "/out/data-$v.tar.gz"
	cat "$work/data-$v.tar.gz" > "$here/data-$v.tar.gz"
	ls -l "$here/data-$v.tar.gz"
done
