# env-macos.sh - environment for building dcd for the NAS on a Mac. To be read
# by a shell (sh, bash or zsh) at the root of the repository:
#
#   . tools/rust/env-macos.sh
#   cd dcd && cargo build --locked --release --target aarch64-unknown-linux-musl
#
# For development and tests. The binaries of a release are built on the NAS by
# tools/build-dcd.sh, with a compiler that also has the fortified libc calls.
#
# DC_RUST_DIR   folder for the toolchain, the headers and the build output, by
#               default in ~/Library/Caches. Keep it on a local disk
# DC_TOOLCHAIN  a Rust toolchain that is already there, in place of
#               $DC_RUST_DIR/rustup/toolchains/<version>-<host>
#
# The first run downloads musl's headers (pinned by SHA-256) for the C parts,
# SQLite and ring. Those are compiled with the clang of the Command Line Tools.

dc_env() {
	dc_channel=$(sed -n 's/^channel = "\(.*\)"/\1/p' dcd/rust-toolchain.toml 2>/dev/null)
	[ -n "$dc_channel" ] || { echo "env-macos.sh: run this at the root of the repository" >&2; return 1; }
	DC_RUST_DIR=${DC_RUST_DIR:-$HOME/Library/Caches/cargo-tmp/downloadcenter-dcd}
	case "$(uname -m)" in
		arm64) dc_host=aarch64-apple-darwin ;;
		*) dc_host=x86_64-apple-darwin ;;
	esac
	dc_tc=${DC_TOOLCHAIN:-$DC_RUST_DIR/rustup/toolchains/$dc_channel-$dc_host}
	dc_targets="x86_64-unknown-linux-musl,aarch64-unknown-linux-musl,armv7-unknown-linux-musleabihf"
	dc_have=$("$dc_tc/bin/rustc" --version 2>/dev/null)
	case "$dc_have" in
		"rustc $dc_channel "*) ;;
		*)
			echo "env-macos.sh: no Rust $dc_channel in $dc_tc${dc_have:+ (it has $dc_have)}. To install it there:" >&2
			echo "  RUSTUP_HOME=\"$DC_RUST_DIR/rustup\" rustup toolchain install $dc_channel --profile minimal -c rustfmt,clippy,llvm-tools -t $dc_targets" >&2
			return 1
			;;
	esac
	dc_ar=$dc_tc/lib/rustlib/$dc_host/bin/llvm-ar
	[ -x "$dc_ar" ] || { echo "env-macos.sh: $dc_tc lacks the component llvm-tools" >&2; return 1; }

	dc_headers x86_64 && dc_headers aarch64 && dc_headers armv7 || return 1

	# git does not record that the wrapper is executable
	mkdir -p "$DC_RUST_DIR/bin" &&
		cp tools/rust/ld-static-pie "$DC_RUST_DIR/bin/dc-static-pie-ld" &&
		chmod 755 "$DC_RUST_DIR/bin/dc-static-pie-ld" || return 1

	# The toolchain itself, not the rustup commands in front of it: those would
	# install one of their own for rust-toolchain.toml
	export DC_RUST_DIR
	export PATH="$DC_RUST_DIR/bin:$dc_tc/bin:$PATH"
	export DC_RUST_LLD="$dc_tc/lib/rustlib/$dc_host/bin/rust-lld"
	export CARGO_TARGET_DIR="$DC_RUST_DIR/target"
	unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS

	dc_flags="-fPIE -fstack-protector-strong -nostdlibinc"
	export CC_x86_64_unknown_linux_musl=clang AR_x86_64_unknown_linux_musl="$dc_ar"
	export CFLAGS_x86_64_unknown_linux_musl="--target=x86_64-linux-musl $dc_flags -isystem $DC_RUST_DIR/musl/x86_64/usr/include"
	export CC_aarch64_unknown_linux_musl=clang AR_aarch64_unknown_linux_musl="$dc_ar"
	export CFLAGS_aarch64_unknown_linux_musl="--target=aarch64-linux-musl $dc_flags -isystem $DC_RUST_DIR/musl/aarch64/usr/include"
	export CC_armv7_unknown_linux_musleabihf=clang AR_armv7_unknown_linux_musleabihf="$dc_ar"
	export CFLAGS_armv7_unknown_linux_musleabihf="--target=armv7-linux-musleabihf -march=armv7-a -mfpu=vfpv3-d16 -mfloat-abi=hard $dc_flags -isystem $DC_RUST_DIR/musl/armv7/usr/include"
}

# dc_headers <processor>: Alpine's musl-dev, of the musl version that comes
# with Rust
dc_headers() {
	dc_dir=$DC_RUST_DIR/musl/$1
	dc_line=$(grep "  musl-dev-[^ ]*-$1.apk  " tools/rust/sources.sha256)
	dc_want=${dc_line%% *}
	[ ${#dc_want} -eq 64 ] || { echo "env-macos.sh: no musl-dev for $1 in tools/rust/sources.sha256" >&2; return 1; }
	[ -f "$dc_dir/.sha256-$dc_want" ] && return 0
	rm -rf "$dc_dir" && mkdir -p "$dc_dir" || return 1
	curl -fsSL -o "$dc_dir/musl-dev.apk" "${dc_line##* }" || return 1
	dc_sum=$(shasum -a 256 "$dc_dir/musl-dev.apk" | cut -d' ' -f1)
	[ "$dc_sum" = "$dc_want" ] || { echo "env-macos.sh: SHA-256 mismatch for musl-dev ($1): $dc_sum (expected $dc_want)" >&2; return 1; }
	tar -xzf "$dc_dir/musl-dev.apk" -C "$dc_dir" usr/include 2>/dev/null
	[ -f "$dc_dir/usr/include/stdio.h" ] || { echo "env-macos.sh: no headers in musl-dev ($1)" >&2; return 1; }
	touch "$dc_dir/.sha256-$dc_want"
}

if [ "$(uname -s)" = Darwin ]; then
	dc_env && echo "Rust $dc_channel, output in $CARGO_TARGET_DIR"
else
	echo "env-macos.sh: for macOS; on Linux use tools/build-dcd.sh" >&2
	false
fi
