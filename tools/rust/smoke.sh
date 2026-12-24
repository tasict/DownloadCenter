#!/bin/sh
# smoke.sh - start the built dcd of every architecture once and compare the
# version it prints with qpkg.cfg. Runs on the NAS: x86_64 as it is, the ARM
# builds under qemu's user mode, in an Alpine container that is removed again.
#
# Usage: sh tools/rust/smoke.sh [folder]     (default: tools/cache, dcd-<arch>)

set -e
cd "$(dirname "$(readlink -f "$0")")/../.."
DIR=$(readlink -f "${1:-tools/cache}")
VER=$(sed -n 's/^QPKG_VER="\{0,1\}\([^"]*\)"\{0,1\}.*/\1/p' qpkg.cfg)
[ -n "$VER" ] || { echo "no QPKG_VER in qpkg.cfg"; exit 1; }

CS=$(/sbin/getcfg container-station Install_Path -f /etc/config/qpkg.conf 2>/dev/null || true)
DOCKER=${DOCKER:-$CS/bin/docker}
[ -x "$DOCKER" ] || DOCKER=$(command -v docker || true)
[ -n "$DOCKER" ] || { echo "docker not found"; exit 1; }
export DOCKER_HOST=${DOCKER_HOST:-unix:///var/run/docker.sock}

"$DOCKER" run --rm --name dcd-smoke --cpus "${DC_CPUS:-2}" -e "VER=$VER" -v "$DIR:/dcd:ro" \
	alpine:3.20@sha256:d9e853e87e55526f6b2917df91a2115c36dd7c696a35be12163d44e6e2a4b6bc sh -c '
	apk add -q --no-progress qemu-aarch64 qemu-arm || exit 1
	bad=0
	for a in x86_64 arm_64 arm-x41; do
		case $a in x86_64) run= ;; arm_64) run=qemu-aarch64 ;; *) run=qemu-arm ;; esac
		got=$($run /dcd/dcd-$a version 2>&1) || got="exit $?: $got"
		if [ "$got" = "$VER" ]; then echo "  OK: dcd-$a ${run:+($run) }prints $got"
		else echo "  FAIL: dcd-$a ${run:+($run) }prints \"$got\" (expected $VER)"; bad=1; fi
	done
	exit $bad'
