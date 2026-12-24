# Build environment for dcd: the official Rust image and the standard library
# of the three targets. The image is pinned by digest, the libraries by the
# SHA-256 over their files, so it is the same environment whenever it is
# built. The compilers for the C parts are mounted (tools/build-dcd.sh).
#
# Debian with glibc rather than Alpine: the host then differs from every
# target, and what is meant for the targets (linker, hardening) can never reach
# the build scripts, which run in the container. Bookworm because the glibc of
# later releases uses fchmodat2, which the QTS 5.10 kernel answers wrongly.
#
# git is only for cargo-deny, which fetches the list of known weaknesses with it
# (tools/rust/check-deps.sh); nothing of it gets into dcd, so it is whatever
# version Debian has.
#
# Another Rust version: change dcd/rust-toolchain.toml, the image and the sum,
# which the failing build prints.
FROM rust:1.100.1-slim-bookworm@sha256:47145dcd375f5f2a29b245a79009b5a341c6001cf42e9bff5f5e5ab9f4abf16a
RUN apt-get update && apt-get install -y --no-install-recommends git && rm -rf /var/lib/apt/lists/*
ENV STD_SHA256=07a8ce5997c675e623a5d88bbbc3594beaeb9fe3acabc83b039463d9a0b9dc42
RUN set -e; T="x86_64-unknown-linux-musl aarch64-unknown-linux-musl armv7-unknown-linux-musleabihf"; \
	rustup target add $T; \
	cd "$(rustc --print sysroot)/lib/rustlib"; \
	got=$(find $T -type f | LC_ALL=C sort | xargs sha256sum | sha256sum | cut -d' ' -f1); \
	[ "$got" = "$STD_SHA256" ] || { echo "standard library: SHA-256 $got (expected $STD_SHA256)"; exit 1; }
