#!/bin/sh
# Kills Download Center and its engines while they download, take over what is
# there already and deliver, and looks each time whether everything ends as if
# nothing had happened. See main.js for what goes on.
#
#   sh tests/interruptions/run.sh <bundle> [rounds=20]
#
# <bundle> is a folder with bin/ and shared/, as for tests/contract/run.sh;
# BEFORE is one of 1.5.1, whose torrent engine is the other client. SEED repeats
# the choices of a run (not its timing). ACL=1 gives the shared folders lists that
# everything in them inherits, as with the advanced permissions of QTS; ACL=2 the
# same, but the permission bits say that others may do everything. Linux means
# that, the kernel of QTS does not. Everything happens in a container that has no
# network, and in its memory. OUT names a folder for the logs of a run that failed.
set -e
HERE=$(cd "$(dirname "$0")" && pwd)
D=${DOCKER:-docker} IMAGE=dc-contract:1
[ -x "$1/bin/dcd" ] && [ -x "$BEFORE/bin/dc-bt" ] || { sed -n '2,15p' "$0"; exit 2; }
BUNDLE=$(cd "$1" && pwd) BEFORE=$(cd "$BEFORE" && pwd)
if [ -n "$OUT" ]; then mkdir -p "$OUT"; OUT=$(cd "$OUT" && pwd); fi
"$D" image inspect "$IMAGE" >/dev/null 2>&1 || "$D" build -q -t "$IMAGE" "$HERE/../contract" >/dev/null
exec "$D" run --rm --name "dc-interruptions-$$" --network none --cap-add SYS_ADMIN --cap-add NET_ADMIN --cap-add DAC_READ_SEARCH \
	--security-opt apparmor=unconfined --security-opt seccomp=unconfined --ulimit nofile=65536:65536 --hostname nas-test --cpus "${CPUS:-2}" \
	--tmpfs /share/CACHEDEV1_DATA:exec,mode=777,size=1g --tmpfs /share/CACHEDEV2_DATA:exec,mode=777,size=1g --tmpfs /run:mode=755 \
	-e "ROUNDS=${2:-20}" ${SEED:+-e "SEED=$SEED"} ${ACL:+-e "ACL=$ACL"} ${OUT:+-v "$OUT:/out"} -v "$HERE/../contract:/contract:ro" -v "$HERE:/interruptions:ro" \
	-v "$BUNDLE:/bundle:ro" -v "$BEFORE:/before:ro" "$IMAGE" node --disable-warning=ExperimentalWarning /interruptions/main.js
