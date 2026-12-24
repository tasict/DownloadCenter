#!/bin/sh
# check-deps.sh - check the crates dcd is made of against dcd/deny.toml:
# licences, where they come from, known weaknesses (RustSec), and which of our
# own crates may use which.
#
# Usage: sh tools/rust/check-deps.sh [workspace]     (default: dcd)
#   on a Mac after ". tools/rust/env-macos.sh"; on the NAS it runs in the
#   container through "sh tools/build-dcd.sh deps".
#
# Needs the network for the list of known weaknesses: without a fresh list it
# fails. cargo-deny is pinned in tools/rust/sources.sha256; CARGO_DENY names a
# program that is there already.

set -e
cd "$(dirname "$0")/../.."
WS=${1:-dcd}
command -v cargo >/dev/null || { echo "check-deps.sh: no cargo (. tools/rust/env-macos.sh)" >&2; exit 1; }

if [ -z "$CARGO_DENY" ]; then
	DIR=${DC_RUST_DIR:?source tools/rust/env-macos.sh first}/tools
	LINE=$(grep '  cargo-deny-[^ ]*-aarch64-apple-darwin.tar.gz  ' tools/rust/sources.sha256)
	WANT=${LINE%% *}
	NAME=$(basename "${LINE##* }" .tar.gz)
	CARGO_DENY=$DIR/$NAME/cargo-deny
	if [ ! -x "$CARGO_DENY" ]; then
		mkdir -p "$DIR"
		curl -fsSL -o "$DIR/$NAME.tar.gz" "${LINE##* }"
		GOT=$(shasum -a 256 "$DIR/$NAME.tar.gz" | cut -d' ' -f1)
		[ "$GOT" = "$WANT" ] || { echo "check-deps.sh: SHA-256 mismatch for $NAME: $GOT (expected $WANT)" >&2; rm -f "$DIR/$NAME.tar.gz"; exit 1; }
		tar -xzf "$DIR/$NAME.tar.gz" -C "$DIR"
		rm -f "$DIR/$NAME.tar.gz"
	fi
fi

"$CARGO_DENY" --version
"$CARGO_DENY" --locked --manifest-path "$WS/Cargo.toml" --workspace check advisories bans licenses sources
