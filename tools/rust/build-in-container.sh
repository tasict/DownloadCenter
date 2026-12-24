#!/bin/sh
# Runs inside the dc-rust-builder container (tools/build-dcd.sh starts it).
#   /work/dcd            the Rust workspace (read-only)
#   /work/qpkg.cfg       where the version comes from (read-only)
#   /work/tools          what is needed of tools/ (read-only)
#   /work/src            pinned archives (read-only)
#   /work/tc             the C cross compilers, unpacked (kept)
#   /work/build          cargo's registry and build output (kept)
#   /work/out            result: dcd-<architecture>, dctool
# Usage: build-in-container.sh fetch|deps|notices|check-notices
#        build-in-container.sh dctool|x86_64|arm_64|arm-x41
#        build-in-container.sh test [<cargo test arguments>]
set -e
export CARGO_HOME=/work/build/cargo CARGO_TARGET_DIR=/work/build/target
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS="${JOBS:-2}"

# The toolchain itself, not the rustup commands in front of it: those would try
# to download what rust-toolchain.toml lists for development
SYSROOT=$(cd / && rustc --print sysroot)
export PATH="$SYSROOT/bin:$PATH"
WANT=$(sed -n 's/^channel = "\(.*\)"/\1/p' /work/dcd/rust-toolchain.toml)
case "$(rustc --version)" in
	"rustc $WANT "*) ;;
	*) echo "The image has $(rustc --version), rust-toolchain.toml asks for $WANT"; exit 1 ;;
esac

cd /work/dcd
if [ "$1" = fetch ]; then
	# One target after another: --target fetches only what that one needs
	for t in x86_64-unknown-linux-gnu x86_64-unknown-linux-musl aarch64-unknown-linux-musl armv7-unknown-linux-musleabihf; do
		cargo fetch --locked --target "$t"
	done
	exit 0
fi

case "$1" in
	deps)
		tar -xzf /work/src/cargo-deny-*-x86_64-unknown-linux-musl.tar.gz -C /tmp
		export CARGO_DENY="$(echo /tmp/cargo-deny-*/cargo-deny)"
		exec sh /work/tools/rust/check-deps.sh
		;;
	notices)
		sh /work/tools/rust/notices.sh > /work/out/dcd-notices.txt.new
		mv /work/out/dcd-notices.txt.new /work/out/dcd-notices.txt
		exit 0
		;;
	check-notices) exec sh /work/tools/rust/notices.sh --check /work/THIRD-PARTY-NOTICES.txt ;;
esac

A="$1"
ARCHFLAGS=""
case "$A" in
	x86_64 | dctool | test) TARGET=x86_64-unknown-linux-musl; CROSS=x86_64-linux-musl ;;
	arm_64) TARGET=aarch64-unknown-linux-musl; CROSS=aarch64-linux-musl ;;
	arm-x41)
		TARGET=armv7-unknown-linux-musleabihf; CROSS=armv7l-linux-musleabihf
		ARCHFLAGS="-march=armv7-a -mfpu=vfpv3-d16 -mfloat-abi=hard"
		;;
	*) echo "unknown architecture $A"; exit 2 ;;
esac

# Unpacked aside and renamed: the folder is shared with the builds of dc-bt and
# dc-dl, which take it as complete when it exists
if [ ! -d "/work/tc/$CROSS-cross" ]; then
	rm -rf "/work/tc/.new-$A"
	mkdir "/work/tc/.new-$A"
	tar -xzf "/work/src/$CROSS-cross.tgz" -C "/work/tc/.new-$A"
	mv "/work/tc/.new-$A/$CROSS-cross" "/work/tc/$CROSS-cross"
	rmdir "/work/tc/.new-$A"
fi
mkdir -p /tmp/fortify
tar -xzf /work/src/fortify-headers-*.apk -C /tmp/fortify usr/include 2>/dev/null
[ -f /tmp/fortify/usr/include/fortify/string.h ] || { echo "no fortify-headers"; exit 1; }

# The C parts, SQLite and ring, get what dc-bt and dc-dl get: position
# independent, stack protector, fortified libc calls
TOOL=/work/tc/$CROSS-cross/bin/$CROSS-
V=$(echo "$TARGET" | tr - _)
export "CC_$V=${TOOL}gcc" "AR_$V=${TOOL}ar"
export "CFLAGS_$V=$ARCHFLAGS -fPIE -fstack-protector-strong -D_FORTIFY_SOURCE=2 -isystem /tmp/fortify/usr/include/fortify"

install -m 755 /work/tools/rust/ld-static-pie /usr/local/bin/dc-static-pie-ld
export DC_RUST_LLD="$SYSROOT/lib/rustlib/x86_64-unknown-linux-gnu/bin/rust-lld"

if [ "$A" = dctool ]; then
	cargo build --locked --offline --release --package dctool --target "$TARGET"
	cp "$CARGO_TARGET_DIR/$TARGET/release/dctool" /work/out/dctool.new
	mv /work/out/dctool.new /work/out/dctool
	exit 0
fi

if [ "$A" = test ]; then
	shift
	# Not the settings of a release, which would link every test for minutes.
	# What the tests write goes to a disk as on a NAS, not into the container
	export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_OPT_LEVEL=1
	# The examples in the documentation do not get the rustflags of
	# dcd/.cargo/config.toml, only its linker
	export RUSTDOCFLAGS="-Clinker-flavor=ld.lld -Clink-self-contained=yes -Crelocation-model=pie"
	export TMPDIR=/work/build/tmp
	rm -rf "$TMPDIR"
	mkdir "$TMPDIR"
	code=0
	cargo test --locked --offline --workspace --target "$TARGET" "$@" || code=$?
	rm -rf "$TMPDIR"
	exit $code
fi

# With this feature anybody can be made an administrator: for tests only
TREE=$(cargo tree --locked --offline --package dcd --target "$TARGET" -e normal,features)
case "$TREE" in *'feature "testing"'*) echo "dcd was to be built with the feature \"testing\""; exit 1 ;; esac

cargo build --locked --offline --release --package dcd --target "$TARGET"

# A misspelt variable above would go unnoticed: look for the trace the flags
# leave. (ring's second library holds helpers for its tests and is not linked)
for lib in sqlite3 ring_core; do
	found=0
	for f in $(find "$CARGO_TARGET_DIR/$TARGET/release" -name "lib${lib}*.a" ! -name '*_test.a'); do
		found=1
		"${TOOL}nm" "$f" 2>/dev/null | grep -q ' U __stack_chk_fail$' ||
			{ echo "$f was compiled without the stack protector"; exit 1; }
	done
	[ $found -eq 1 ] || { echo "lib$lib not found: where was it compiled?"; exit 1; }
done

cp "$CARGO_TARGET_DIR/$TARGET/release/dcd" "/work/out/dcd-$A.new"
sh /work/tools/check-elf.sh "$A" "/work/out/dcd-$A.new"
mv "/work/out/dcd-$A.new" "/work/out/dcd-$A"
