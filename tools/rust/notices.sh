#!/bin/sh
# notices.sh - the licence texts of everything linked into dcd: the crates, the
# Rust runtime, musl and SQLite.
#
# Usage: sh tools/rust/notices.sh                  print them
#        sh tools/rust/notices.sh --check <file>   is this very text in the file?
#   on a Mac after ". tools/rust/env-macos.sh"; on the NAS it runs in the
#   container through "sh tools/build-dcd.sh notices" and "... check-notices".
#
# The crates are those cargo links for the three targets: nothing that is only
# used while building or testing. Their texts come from the crates themselves,
# as fetched for the build. What has no crate is kept by hand in dcd/licenses/.
# A crate without a text, or a runtime text of another Rust version, is an
# error.

set -e
export LC_ALL=C
cd "$(dirname "$0")/../.."
BEGIN="===== dcd: licences of the linked crates and libraries ====="
END="===== dcd: end of the licences ====="
RUST=$(sed -n 's/^channel = "\(.*\)"/\1/p' dcd/rust-toolchain.toml)
SRC=${CARGO_HOME:-$HOME/.cargo}/registry/src
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

fail() { echo "notices.sh: $*" >&2; exit 1; }

# crates: "name version|licence" of what is linked, without our own
crates() {
	for t in x86_64-unknown-linux-musl aarch64-unknown-linux-musl armv7-unknown-linux-musleabihf; do
		(cd dcd && cargo tree --locked --offline -p dcd --target "$t" -e normal,no-proc-macro \
			--prefix none --no-dedupe -f '{p}|{l}') > "$TMP/tree" || return 1
		grep -v '^dcd' "$TMP/tree" | sed 's/ v\([^ |]*\)[^|]*|/ \1|/' >> "$TMP/all"
	done
	sort -u "$TMP/all"
}

generate() {
	: > "$TMP/all"
	crates > "$TMP/crates" || fail "cargo tree failed (are the crates fetched?)"
	[ -s "$TMP/crates" ] || fail "no crates"
	mkdir -p "$TMP/text"
	while IFS='|' read -r pkg lic; do
		name=${pkg% *}
		ver=${pkg#* }
		dir=$(find "$SRC" -mindepth 2 -maxdepth 2 -type d -name "$name-$ver" | head -n 1)
		[ -n "$dir" ] || fail "$name $ver is not in $SRC"
		[ -n "$lic" ] || fail "$name $ver names no licence"
		(cd "$dir" && find . -type f | grep -iE '/(licen[sc]e|copying|copyright|notice)[^/]*$' | sort) > "$TMP/files"
		# Of a choice of licences MIT is used where it is offered; where
		# licences apply together every text is needed
		case "$lic" in
			*" AND "*) ;;
			*) if grep -qiE 'mit(\.[a-z]+)?$' "$TMP/files"; then
					grep -viE 'apache|0bsd|zlib|isc$|/copying$' "$TMP/files" > "$TMP/f" && mv "$TMP/f" "$TMP/files"
				fi ;;
		esac
		[ -s "$TMP/files" ] || fail "$name $ver ($lic) comes without a licence text"
		while read -r f; do
			sum=$(tr -d '\r' < "$dir/$f" | cksum | tr ' ' '-')
			[ -f "$TMP/text/$sum" ] || tr -d '\r' < "$dir/$f" > "$TMP/text/$sum"
			echo "$name $ver ($lic)" >> "$TMP/text/$sum.by"
		done < "$TMP/files"
		# Such a crate is put together from the work of others (ring), whose
		# names are only in the source files
		case "$lic" in
			*" AND "*)
				{
					echo "Copyright notices in the source files of $name $ver:"
					echo
					grep -rhoE 'Copyright (\([cC]\) )?(19|20)[0-9][0-9].*' "$dir" | tr -d '\r' | sed 's/[ */]*$//' | sort -u
				} > "$TMP/text/$name-$ver"
				echo "$name $ver ($lic)" > "$TMP/text/$name-$ver.by"
				;;
		esac
	done < "$TMP/crates"

	grep -q "^Rust standard library and runtime $RUST\$" dcd/licenses/rust.txt ||
		fail "dcd/licenses/rust.txt is not for Rust $RUST"

	echo "$BEGIN"
	echo
	for f in rust musl sqlite; do
		cat "dcd/licenses/$f.txt"
		printf '\n======================================================================\n'
	done
	# In the order of the first crate that uses a text
	for f in "$TMP"/text/*.by; do
		sort -u "$f" -o "$f"
		printf '%s|%s\n' "$(head -n 1 "$f")" "${f%.by}"
	done | sort > "$TMP/order"
	while IFS='|' read -r _ f; do
		cat "$f.by"
		echo
		cat "$f"
		printf '\n======================================================================\n'
	done < "$TMP/order"
	echo "$END"
}

generate > "$TMP/out"
case "$1" in
	"") cat "$TMP/out" ;;
	--check)
		[ -f "$2" ] || fail "no file $2"
		tr -d '\r' < "$2" | awk -v b="$BEGIN" -v e="$END" '$0 == b { on = 1 } on { print } $0 == e { on = 0 }' > "$TMP/have"
		[ -s "$TMP/have" ] || fail "$2 does not have the licences of dcd's crates"
		if ! cmp -s "$TMP/have" "$TMP/out"; then
			diff "$TMP/have" "$TMP/out" | head -n 20 >&2 || true
			fail "$2 is out of date: replace the part from \"$BEGIN\" to the end mark with the output of notices.sh"
		fi
		echo "$2 has the licences of all $(grep -c . "$TMP/crates") crates"
		;;
	*) fail "usage: notices.sh [--check <file>]" ;;
esac
