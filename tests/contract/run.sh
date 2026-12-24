#!/bin/sh
# Compares a Download Center build with the recorded behaviour of 1.5.1, from
# outside: HTTP in, HTTP and files out. It does not matter what the build is
# written in.
#
#   sh tests/contract/run.sh <bundle> [--only a,b] [--record] [--all]
#
# <bundle> is a folder with bin/ (dcd, dc-dl, dc-bt, arch) and shared/ (web,
# certs, deskpane) for the machine this runs on. --record writes the golden
# files: only with the build that defines the behaviour. JOBS containers run
# side by side (default 3).
#
# BEFORE=<bundle of 1.5.1> makes the upgrade scenario start from that build's
# data and go back to it, and the downgrade scenario go on with it half way.
#
# Everything happens in containers without a network: a small QTS stands in
# for the NAS (accounts, shared folders, sign-in), a second network namespace
# for the rest of the world. Nothing of the machine is read or changed. Needs
# Docker (DOCKER names the program when it is not on the PATH).
set -e
HERE=$(cd "$(dirname "$0")" && pwd)
[ -x "$1/bin/dcd" ] || { sed -n '2,22p' "$0"; exit 2; }
BUNDLE=$(cd "$1" && pwd); shift
[ -z "$BEFORE" ] || BEFORE=$(cd "$BEFORE" && pwd)
DOCKER=${DOCKER:-docker}
IMAGE=dc-contract:1
JOBS=${JOBS:-3}
"$DOCKER" image inspect "$IMAGE" >/dev/null 2>&1 || "$DOCKER" build -q -t "$IMAGE" "$HERE" >/dev/null
# SYS_ADMIN and NET_ADMIN: the second namespace, and what the engines see of the
# files, for which docker's own filter has to be off. DAC_READ_SEARCH: dcd and
# dc-bt link files by descriptor, as they do on the NAS
one() {
	n=$1; shift
	"$DOCKER" run --rm --name "dc-contract-$$-$n" --network none --cap-add SYS_ADMIN --cap-add NET_ADMIN --cap-add DAC_READ_SEARCH \
		--security-opt apparmor=unconfined --security-opt seccomp=unconfined --hostname nas-test --ulimit nofile=65536:65536 \
		--tmpfs /share/CACHEDEV1_DATA:exec,mode=777,size=1g --tmpfs /share/CACHEDEV2_DATA:exec,mode=777,size=1g --tmpfs /run:mode=755 \
		${BEFORE:+-v "$BEFORE:/before:ro"} -v "$HERE:/contract" -v "$BUNDLE:/bundle:ro" "$IMAGE" node --disable-warning=ExperimentalWarning /contract/main.js /bundle "$@"
}
case " $* " in *" --only "*) one 1 "$@"; exit $? ;; esac
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
i=1; while [ "$i" -le "$JOBS" ]; do
	( if one "$i" --shard "$i/$JOBS" "$@" > "$T/$i" 2>&1; then echo 0; else echo 1; fi > "$T/$i.rc" ) &
	i=$((i+1))
done
wait
cat "$T"/[0-9] "$T"/[0-9][0-9] 2>/dev/null || true
! grep -qx 1 "$T"/*.rc
