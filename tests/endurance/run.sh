#!/bin/sh
# Runs a whole Download Center for days under a steady mixed load, and says at
# the end whether it held out: nothing crashed, every file is right, nothing
# was left behind and the memory did not grow. See main.js for what goes on.
#
#   sh tests/endurance/run.sh start <bundle> <new result folder> [hours=72]
#   sh tests/endurance/run.sh status <result folder>
#   sh tests/endurance/run.sh stop
#
# <bundle> is a folder with bin/ and shared/, as for tests/contract/run.sh;
# BEFORE is one of 1.5.1, whose torrent engine is the other client. Everything
# happens in the container dc-endurance, which has no network, and in its
# memory (2 GB at most); the programs are copied into it, so that later builds
# do not touch it. When it ends only the result folder is left: verdict.txt
# (its first line says RUNNING, PASS or FAIL), samples.csv, log.txt, dcd.log.
set -e
HERE=$(cd "$(dirname "$0")" && pwd)
D=${DOCKER:-docker} NAME=dc-endurance IMAGE=dc-contract:1
case "$1" in
start)
	[ -x "$2/bin/dcd" ] && [ -x "$BEFORE/bin/dc-bt" ] && [ -n "$3" ] || { sed -n '6,13p' "$0"; exit 2; }
	[ ! -e "$3" ] || { echo "$3 is there already: name a new folder"; exit 1; }
	mkdir -p "$3" && out=$(cd "$3" && pwd)
	"$D" image inspect "$IMAGE" >/dev/null 2>&1 || "$D" build -q -t "$IMAGE" "$HERE/../contract" >/dev/null
	"$D" create --rm --name "$NAME" --network none --cap-add SYS_ADMIN --cap-add NET_ADMIN --cap-add DAC_READ_SEARCH \
		--security-opt apparmor=unconfined --security-opt seccomp=unconfined --hostname nas-test --ulimit nofile=65536:65536 --cpus "${CPUS:-1.5}" \
		--tmpfs /share/CACHEDEV1_DATA:exec,mode=777,size=1g --tmpfs /share/CACHEDEV2_DATA:exec,mode=777,size=1g --tmpfs /run:mode=755 \
		-e "HOURS=${4:-72}" -e "EVERY=${EVERY:-3600}" -v "$out:/out" "$IMAGE" node --disable-warning=ExperimentalWarning /endurance/main.js >/dev/null
	"$D" cp "$HERE/../contract" "$NAME:/contract" && "$D" cp "$HERE" "$NAME:/endurance" && "$D" cp "$2/." "$NAME:/bundle" && "$D" cp "$BEFORE/." "$NAME:/before"
	export D NAME out
	setsid sh -c '"$D" start -a "$NAME"
		grep -q "^RUNNING" "$out/verdict.txt" && sed -i "1s/.*/FAIL: the container ended before its time/" "$out/verdict.txt"' >"$out/run.out" 2>&1 </dev/null &
	echo "started; the result will be in $out/verdict.txt"
	;;
status) cat "$2/verdict.txt"; tail -2 "$2/samples.csv" ;;
stop) "$D" stop -t 90 "$NAME" ;;
*) sed -n '2,17p' "$0"; exit 2 ;;
esac
