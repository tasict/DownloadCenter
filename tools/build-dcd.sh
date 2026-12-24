#!/bin/sh
# build-dcd.sh - build dcd (the control daemon, Rust) for the QDK architectures
# as static musl binaries, in a Docker container.
#
# Usage: sh tools/build-dcd.sh [x86_64|arm_64|arm-x41 ...]   (default: all)
#        sh tools/build-dcd.sh dctool          build the release and translation tool
#                                              for this machine
#        sh tools/build-dcd.sh deps            check the crates (dcd/deny.toml)
#        sh tools/build-dcd.sh notices         write the licence texts of what is
#                                              linked into dcd to dcd-notices.txt
#        sh tools/build-dcd.sh check-notices   are they in THIRD-PARTY-NOTICES.txt?
#        sh tools/build-dcd.sh test [<cargo test arguments>]
#                                              run the tests, as static executables
#                                              like dcd's own; with the engines of
#                                              this machine from $DC_OUT, if they are
#                                              there
# Output: tools/cache/dcd-<arch>, tools/cache/dctool, tools/cache/dcd-notices.txt (or $DC_OUT/...:
# a folder inside the repository, to build without replacing the binaries in
# tools/cache).
#
# From the environment:
#   DC_OUT         folder for the binaries, inside the repository
#   DC_RUST_BUILD  cargo's registry and build output, kept between runs, inside
#                  the repository (default tools/cache/dcd-build)
#   DC_CPUS        processors a build may use (default 2: it runs on a NAS that
#                  has other work)
#   DOCKER         the docker program
#   DC_ANALYTICS_ID, DC_ANALYTICS_SECRET
#                  where usage statistics go; without both this dcd never sends
#                  any. They are in the executable, and nowhere on a command line
#
# Needs Docker (Container Station). Nothing is taken that is not pinned:
#   - Rust: tools/rust/Dockerfile (image by digest, standard library by
#     SHA-256), the version is that of dcd/rust-toolchain.toml
#   - the crates: dcd/Cargo.lock (--locked). They are fetched first; the build
#     itself runs without a network
#   - the C compilers for SQLite and ring: tools/rust/sources.sha256
# The executables are static PIEs linked for full RELRO
# (tools/rust/ld-static-pie); one that does not pass tools/check-elf.sh does
# not become the output. The version is QPKG_VER of qpkg.cfg.

set -e
cd "$(dirname "$(readlink -f "$0")")/.."
ROOT=$(pwd)
SRC=tools/cache/src
TC=tools/cache/dcbt-build/tc
OUT=${DC_OUT:-tools/cache}
BUILD=${DC_RUST_BUILD:-tools/cache/dcd-build}
CPUS=${DC_CPUS:-2}
IMAGE=dc-rust-builder:1
mkdir -p "$SRC" "$TC" "$OUT" "$BUILD"

TARGETS="$*" TESTS=
[ -n "$TARGETS" ] || TARGETS="x86_64 arm_64 arm-x41"
if [ "$1" = test ]; then
	shift
	TARGETS=test TESTS="$*"
fi
FILES=fortify-headers-1.1-r3.apk
for t in $TARGETS; do
	case "$t" in
		deps) FILES="$FILES cargo-deny-0.22.3-x86_64-unknown-linux-musl.tar.gz" ;;
		notices | check-notices) ;;
		dctool | test | x86_64) FILES="$FILES x86_64-linux-musl-cross.tgz" ;;
		arm_64) FILES="$FILES aarch64-linux-musl-cross.tgz" ;;
		arm-x41) FILES="$FILES armv7l-linux-musleabihf-cross.tgz" ;;
		*) echo "unknown architecture $t"; exit 2 ;;
	esac
done

CS=$(/sbin/getcfg container-station Install_Path -f /etc/config/qpkg.conf 2>/dev/null || true)
DOCKER=${DOCKER:-$CS/bin/docker}
[ -x "$DOCKER" ] || DOCKER=$(command -v docker || true)
[ -n "$DOCKER" ] || { echo "docker not found"; exit 1; }
export DOCKER_HOST=${DOCKER_HOST:-unix:///var/run/docker.sock}

echo "Checking the pinned files..."
for f in $FILES; do
	set -- $(awk -v f="$f" '$1 !~ /^#/ && $2 == f { print $1, $3 }' tools/rust/sources.sha256)
	[ $# -eq 2 ] || { echo "$f is not in tools/rust/sources.sha256"; exit 1; }
	if [ ! -f "$SRC/$f" ]; then
		echo "  downloading $f"
		curl -fsSL -o "$SRC/$f.part" "$2"
		mv "$SRC/$f.part" "$SRC/$f"
	fi
	got=$(sha256sum "$SRC/$f" | cut -d' ' -f1)
	if [ "$got" != "$1" ]; then
		echo "SHA-256 mismatch for $f: $got (expected $1)"
		exit 1
	fi
	echo "  OK: $f"
done

# The image carries the sum of its Dockerfile: after a change it is built again
SUM=$(sha256sum tools/rust/Dockerfile | cut -c1-16)
if [ "$("$DOCKER" image inspect -f '{{index .Config.Labels "dockerfile"}}' "$IMAGE" 2>/dev/null)" != "$SUM" ]; then
	echo "Building the image $IMAGE..."
	OLD=$("$DOCKER" image inspect -f '{{.Id}}' "$IMAGE" 2>/dev/null || true)
	"$DOCKER" build --label "dockerfile=$SUM" -t "$IMAGE" tools/rust
	# The one it replaces would stay without a name
	[ -z "$OLD" ] || "$DOCKER" rmi "$OLD" >/dev/null || true
fi

# in_builder <container> <network> <argument> [<more arguments for docker>]
in_builder() {
	"$DOCKER" rm -f "$1" >/dev/null 2>&1 || true
	"$DOCKER" run --rm --name "$1" --network "$2" --cpus "$CPUS" -e "JOBS=$CPUS" \
		-e DC_ANALYTICS_ID -e DC_ANALYTICS_SECRET \
		-v "$ROOT/dcd:/work/dcd:ro" \
		-v "$ROOT/i18n:/work/i18n:ro" \
		-v "$ROOT/qpkg.cfg:/work/qpkg.cfg:ro" \
		-v "$ROOT/THIRD-PARTY-NOTICES.txt:/work/THIRD-PARTY-NOTICES.txt:ro" \
		-v "$ROOT/tools/check-elf.sh:/work/tools/check-elf.sh:ro" \
		-v "$ROOT/tools/rust:/work/tools/rust:ro" \
		-v "$ROOT/$SRC:/work/src:ro" \
		-v "$ROOT/$TC:/work/tc" \
		-v "$ROOT/$BUILD:/work/build" \
		-v "$ROOT/$OUT:/work/out" \
		$4 "$IMAGE" sh /work/tools/rust/build-in-container.sh "$3" $TESTS
}

# The tests of files get the volumes of a few small NAS of their own, and those
# of the engines the programs, when they were built
tests() {
	# An engine gets a root of its own, which docker allows nobody
	awk '{ print } /"mount",$/ { sub(/"mount"/, "\"pivot_root\""); print }' tools/dcbt/seccomp.json > "$BUILD/seccomp.json"
	MORE="-e DC_TEST_NAS=1 --init --cap-add SYS_ADMIN --security-opt apparmor=unconfined --security-opt seccomp=$BUILD/seccomp.json"
	for n in 0 1 2 3; do
		MORE="$MORE --tmpfs /share/T${n}A_DATA:mode=755 --tmpfs /share/T${n}B_DATA:mode=755 --tmpfs /share/T${n}S_DATA:mode=755,size=2m"
	done
	for v in CACHEDEV1_DATA CACHEDEV2_DATA external/DEV3301_1; do MORE="$MORE --tmpfs /share/$v:mode=755"; done
	for d in tests shared docs site CHANGELOG.md tools/release-key.pub; do MORE="$MORE -v $ROOT/$d:/work/$d:ro"; done
	[ ! -x "$OUT/dc-dl-x86_64" ] || MORE="$MORE -e DC_DL=/work/out/dc-dl-x86_64"
	[ ! -x "$OUT/dc-bt-x86_64" ] || MORE="$MORE -e DC_BT=/work/out/dc-bt-x86_64"
	in_builder dcd-build-test none test "$MORE"
}

echo "Fetching the crates..."
in_builder dcd-build-fetch bridge fetch
for t in $TARGETS; do
	case "$t" in
		# The list of known weaknesses is fetched anew
		deps) in_builder dcd-build-deps bridge deps ;;
		notices | check-notices) in_builder dcd-build-notices none "$t" ;;
		dctool) in_builder dcd-build-dctool none dctool ;;
		test) tests ;;
		*)
			echo "Building dcd for $t..."
			in_builder "dcd-build-$t" none "$t"
			ls -l "$OUT/dcd-$t"
			;;
	esac
done
