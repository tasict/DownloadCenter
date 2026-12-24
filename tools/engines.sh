#!/bin/sh
# engines.sh - keep the binaries of the two engines, dc-dl and dc-bt, to what
# is in the repository. They are built apart from the packages and kept in
# tools/cache, which git does not know: an old one, or one that somebody
# changed, would be packaged and signed without anybody noticing.
#
# Usage: sh tools/engines.sh record
#            write tools/engines.sha256 for what is in tools/cache, after all
#            architectures were built: commit it together with the sources
#        sh tools/engines.sh check [x86_64|arm_64|arm-x41 ...]
#            are these binaries (default: all) the recorded ones, and built
#            from the sources as they are now?
#        sh tools/engines.sh stamp <dc-dl|dc-bt> <binary>
#            for the build scripts: note beside a binary what it was built from
#
# A line of the list: SHA-256 of the binary, its name, its version, and a
# SHA-256 over everything it is built from.

set -e
cd "$(dirname "$(readlink -f "$0")")/.."
LIST=tools/engines.sha256
ARCHS="x86_64 arm_64 arm-x41"

die() { echo "engines: $*" >&2; exit 1; }

# sources <engine>: a sum over the program and what decides how it is built
sources() {
	case "$1" in
		dc-dl) set -- dcdl/dc-dl.cpp dccommon/*.h tools/dcdl/* ;;
		dc-bt) set -- dcbt/*.cpp dcbt/*.h dcbt/CMakeLists.txt dccommon/*.h ;;
		*) die "there is no engine $1" ;;
	esac
	sha256sum "$@" tools/dcbt/Dockerfile tools/dcbt/build-in-container.sh tools/dcbt/seccomp.json \
		tools/dcbt/target.sh tools/dcbt/versions.sh tools/sources.sha256 | sha256sum | cut -d' ' -f1
}

version() {
	v=$(sed -n 's/^static .*[ *]\(DCBT_\)\{0,1\}VERSION = "\([0-9.]*\)";.*/\2/p' "$1/$2.cpp")
	[ -n "$v" ] || die "no version in $1/$2.cpp"
	echo "$v"
}

# line <engine> <architecture>: what the list should say about a binary
line() {
	f=tools/cache/$1-$2
	[ -f "$f" ] || die "$f is missing (sh tools/build-$(echo "$1" | tr -d -).sh $2)"
	echo "$(sha256sum "$f" | cut -d' ' -f1) $1-$2 $(version "$(echo "$1" | tr -d -)" "$1") $(sources "$1")"
}

case "$1" in
	stamp)
		[ $# -eq 3 ] && [ -f "$3" ] || die "stamp <dc-dl|dc-bt> <binary>"
		echo "$(sha256sum "$3" | cut -d' ' -f1) $(sources "$2")" > "$3.from"
		;;
	record)
		trap 'rm -f "$LIST.new"' EXIT
		for e in dc-dl dc-bt; do
			for a in $ARCHS; do
				l=$(line "$e" "$a")
				set -- $l
				[ "$(cat "tools/cache/$e-$a.from" 2>/dev/null)" = "$1 $4" ] ||
					die "$e-$a was not built from the sources as they are now (sh tools/build-$(echo "$e" | tr -d -).sh $a)"
				sh tools/check-elf.sh "$a" "tools/cache/$e-$a" >&2
				echo "$l"
			done
		done > "$LIST.new"
		{
			echo "# The engines in the packages, written by: sh tools/engines.sh record"
			echo "# SHA-256, engine and architecture, version, SHA-256 of what it is built from"
			cat "$LIST.new"
		} > "$LIST"
		;;
	check)
		shift
		[ -f "$LIST" ] || die "$LIST is missing"
		for a in ${*:-$ARCHS}; do
			for e in dc-dl dc-bt; do
				want=$(grep "^[0-9a-f]* $e-$a " "$LIST") || die "$e-$a is not in $LIST"
				got=$(line "$e" "$a")
				if [ "$want" != "$got" ]; then
					set -- $want $got
					[ "$4" = "$8" ] || die "$e: the sources changed since $LIST was written; build all architectures and record them"
					die "tools/cache/$e-$a is not the recorded one"
				fi
				set -- $want
				# The others cannot run here
				if [ "$a" = "$(uname -m)" ]; then
					case "$("tools/cache/$e-$a" --version)" in
						"$e $3"[,\ ]*) ;;
						*) die "tools/cache/$e-$a does not say that it is version $3" ;;
					esac
				fi
				echo "  OK: $e-$a $3"
			done
		done
		;;
	*) sed -n '7,15s/^# \{0,1\}//p' "$0"; exit 2 ;;
esac
