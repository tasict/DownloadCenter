#!/bin/sh
# build-dcdl.sh - build dc-dl (libcurl transfer engine) for the QDK
# architectures as static musl binaries, in a Docker container.
#
# Usage: sh tools/build-dcdl.sh [x86_64|arm_64|arm-x41 ...]   (default: all)
# Output: tools/cache/dc-dl-<arch> (or $DC_OUT/...: a folder inside the
# repository, to build without replacing the binaries in tools/cache);
# build.sh copies them into <arch>/bin/. tools/dcbt/host.sh lists the other
# variables.
#
# Needs Docker (Container Station). Only needed when a library or dc-dl
# itself changes; then build all architectures and record them for build.sh
# (sh tools/engines.sh record). Pieces (versions in
# tools/dcbt/versions.sh, archives pinned in tools/sources.sha256):
#   - curl (libcurl, static; with tools/dcdl/curl-*.patch): http, https, ftp,
#     ftps, sftp, scp only
#   - nghttp2 (HTTP/2), libssh2 (SFTP/SCP; with tools/dcdl/libssh2-*.patch)
#   - OpenSSL, the toolchains, the compiler flags and the builder image are
#     shared with dc-bt (tools/dcbt/target.sh, tools/build-dcbt.sh)

set -e
cd "$(dirname "$(readlink -f "$0")")/.."
. tools/dcbt/host.sh

TARGETS="$*"
[ -n "$TARGETS" ] || TARGETS="x86_64 arm_64 arm-x41"
fetch "curl-$VER_CURL.tar.xz" "nghttp2-$VER_NGHTTP2.tar.xz" "libssh2-$VER_SSH2.tar.xz" \
	"openssl-$VER_SSL.tar.gz" json.hpp aarch64-linux-musl-cross.tgz armv7l-linux-musleabihf-cross.tgz
builder
for t in $TARGETS; do
	echo "Building dc-dl for $t..."
	in_builder "dcdl-build-$t" dcdl/build-in-container.sh "$t" -v "$ROOT/dcdl:/work/dcdl:ro" -v "$ROOT/dccommon:/work/dccommon:ro"
	sh tools/engines.sh stamp dc-dl "$OUT/dc-dl-$t"
	ls -l "$OUT/dc-dl-$t"
done
