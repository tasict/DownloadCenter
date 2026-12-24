#!/bin/sh
# Compares what the service script does with what the one of 1.5.1 did:
#
#   sh tests/fixtures/service/run.sh [<script>] [--record]
#
# <script> is shared/DownloadCenter.sh unless given. It runs in a container
# with a stand-in for dcd and for the QTS programs it calls; service.js has
# the steps, expected.txt what each printed, called and changed. --record
# writes expected.txt. Needs Docker (DOCKER names the program when it is not
# on the PATH) and the image of tests/contract.
set -e
here=$(cd "$(dirname "$0")" && pwd)
DOCKER=${DOCKER:-docker}
script=$here/../../../shared/DownloadCenter.sh record=
for a; do
	case "$a" in --record) record=1 ;; *) script=$a ;; esac
done
script=$(cd "$(dirname "$script")" && pwd)/$(basename "$script")
got=$(mktemp "${TMPDIR:-/tmp}/dc-service.XXXXXX")
trap 'rm -f "$got"' EXIT
trap 'exit 1' INT TERM
# --init: somebody has to take note of a dcd that ended, or it never goes away
$DOCKER run --rm --init --name "dc-service-$$" --network none --cpus=2 --hostname nas-test -e TZ=UTC-8 \
	-v "$here:/service:ro" -v "$script:/DownloadCenter.sh:ro" dc-contract:1 node /service/service.js > "$got"
if [ -n "$record" ]; then
	cat "$got" > "$here/expected.txt"
	echo "recorded $(grep -c '^## ' "$got") steps"
elif diff -u "$here/expected.txt" "$got"; then
	echo "the same in all $(grep -c '^## ' "$got") steps"
else
	exit 1
fi
