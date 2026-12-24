#!/bin/sh
# Compares what a build makes of the data of older versions with what 1.5.1
# made of it.
#
#   sh tests/fixtures/data/run.sh <bundle> [--only a,b] [--record] [--log]
#
# <bundle> is a folder with bin/ (dcd, dc-dl, dc-bt, arch) and shared/ for the
# machine this runs on, as for tests/contract/run.sh. The sets are the
# data-<set>.tar.gz here, the results <set>.txt; --record writes those, only
# with the build that defines the behaviour. --log compares dcd's own log
# lines (<set>.log) as well. BEFORE=<bundle of 1.5.1> is where the other torrent
# client comes from, which a build since 2.0 cannot be. JOBS sets run side by side (default 2); a set
# takes about four minutes.
#
# Everything happens in containers without a network, see
# tests/contract/run.sh. Needs Docker (DOCKER names the program when it is
# not on the PATH) and the image of tests/contract.
set -e
here=$(cd "$(dirname "$0")" && pwd)
[ -x "$1/bin/dcd" ] || { sed -n '2,18p' "$0"; exit 2; }
bundle=$(cd "$1" && pwd); shift
[ -z "$BEFORE" ] || BEFORE=$(cd "$BEFORE" && pwd)
DOCKER=${DOCKER:-docker} JOBS=${JOBS:-2} record= log= sets=
while [ $# -gt 0 ]; do
	case "$1" in
	--record) record=1 ;;
	--log) log=1 ;;
	--only) sets=$(echo "$2" | tr , ' '); shift ;;
	*) echo "what is $1?"; exit 2 ;;
	esac
	shift
done
[ -n "$sets" ] || sets=$(cd "$here" && ls data-*.tar.gz | sed 's/^data-//; s/\.tar\.gz$//')
got=$(mktemp -d "${TMPDIR:-/tmp}/dc-data.XXXXXX")
trap 'rm -rf "$got"' EXIT
trap 'exit 1' INT TERM
one() {
	"$DOCKER" run --rm --init --name "dc-data-$$-$1" --network none --cpus=1 --cap-add SYS_ADMIN --cap-add NET_ADMIN --cap-add DAC_READ_SEARCH \
		--security-opt apparmor=unconfined --security-opt seccomp=unconfined --ulimit nofile=65536:65536 --hostname nas-test -e TZ=UTC-8 \
		--tmpfs /share/CACHEDEV1_DATA:exec,mode=777,size=512m --tmpfs /share/CACHEDEV2_DATA:exec,mode=777,size=512m --tmpfs /run:mode=755 \
		${BEFORE:+-v "$BEFORE:/before:ro"} -v "$here/../..:/tests:ro" -v "$bundle:/bundle:ro" -v "$got:/out" dc-contract:1 \
		node --disable-warning=ExperimentalWarning /tests/fixtures/data/run.js "$1" "/tests/fixtures/data/data-$1.tar.gz" /bundle "/out/$1.log" > "$got/$1.txt" 2> "$got/$1.err" || echo "$1" >> "$got/failed"
}
n=0
for s in $sets; do
	one "$s" &
	n=$((n+1)); [ $((n % JOBS)) -ne 0 ] || wait
done
wait
bad=0
for s in $sets; do
	if grep -qxF "$s" "$got/failed" 2>/dev/null; then echo "$s: did not finish"; cat "$got/$s.err"; bad=1; continue; fi
	if [ -n "$record" ]; then
		cat "$got/$s.txt" > "$here/$s.txt"; cat "$got/$s.log" > "$here/$s.log"
		echo "$s: recorded, $(wc -l < "$here/$s.txt") lines"
		continue
	fi
	ok=1
	diff -u "$here/$s.txt" "$got/$s.txt" || ok=
	[ -z "$log" ] || diff -u "$here/$s.log" "$got/$s.log" || ok=
	if [ -n "$ok" ]; then echo "$s: the same"; else echo "$s: DIFFERENT"; bad=1; fi
done
exit $bad
