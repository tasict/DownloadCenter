#!/bin/sh
# build-dcbt.sh - build dc-bt (libtorrent torrent engine) for the QDK
# architectures as static musl binaries, in a Docker container.
#
# Usage: sh tools/build-dcbt.sh [x86_64|arm_64|arm-x41 ...]   (default: all)
# Output: tools/cache/dc-bt-<arch> (or $DC_OUT/...: a folder inside the
# repository, to build without replacing the binaries in tools/cache);
# build.sh copies them into <arch>/bin/. tools/dcbt/host.sh lists the other
# variables.
#
# Needs Docker (Container Station). Only needed when a library or dc-bt
# itself changes; then build all architectures and record them for build.sh
# (sh tools/engines.sh record). Pieces (versions in
# tools/dcbt/versions.sh, archives pinned in tools/sources.sha256):
#   - libtorrent-rasterbar, static, deprecated API off
#   - Boost, headers only (libtorrent links no Boost library)
#   - OpenSSL LTS, static
#   - nlohmann/json (single header)
#   - x86_64 is built natively with Alpine's gcc (musl; image and packages
#     pinned in tools/dcbt/Dockerfile); aarch64 and armv7 (hard float) use
#     the musl.cc cross toolchains (gcc 11, musl), so no qemu/binfmt is
#     needed. QNAP's GitHub downloads are slow, so the large archives come
#     from archives.boost.io and musl.cc.
#   - Everything is compiled position independent with the stack protector
#     and fortified libc calls, and dc-bt is linked as a static PIE with full
#     RELRO (tools/dcbt/target.sh, which checks the result).
#   - The QTS 5.10 kernel answers fchmodat2 with EFAULT instead of ENOSYS,
#     which breaks tar/install in current musl and glibc userlands; the
#     container runs with tools/dcbt/seccomp.json: Docker 27.1's default
#     profile, except that fchmodat2 answers ENOSYS.

set -e
cd "$(dirname "$(readlink -f "$0")")/.."
. tools/dcbt/host.sh

TARGETS="$*"
[ -n "$TARGETS" ] || TARGETS="x86_64 arm_64 arm-x41"
fetch "libtorrent-rasterbar-$VER_LT.tar.gz" "boost_$VER_BOOST.tar.gz" "openssl-$VER_SSL.tar.gz" json.hpp \
	aarch64-linux-musl-cross.tgz armv7l-linux-musleabihf-cross.tgz
builder
for t in $TARGETS; do
	echo "Building dc-bt for $t..."
	in_builder "dcbt-build-$t" dcbt/build-in-container.sh "$t" -v "$ROOT/dcbt:/work/dcbt:ro" -v "$ROOT/dccommon:/work/dccommon:ro"
	sh tools/engines.sh stamp dc-bt "$OUT/dc-bt-$t"
	ls -l "$OUT/dc-bt-$t"
done
