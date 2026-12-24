#!/bin/sh
# check-elf.sh - check that binaries are what the package needs: static,
# position independent and hardened, for the right processor.
#
# Usage: sh tools/check-elf.sh <x86_64|arm_64|arm-x41|arm-x31> <binary>...
# Exit status: 0 when every binary passes, 1 when one fails, 2 on wrong usage.
#
# A linker can leave any of this out without a word (for ARM, rustc links a
# fixed-address executable even when asked for a position independent one), so
# the build scripts look at the result instead of trusting the options. Each
# binary must have:
#   - the right class, byte order and machine
#   - type ET_DYN without PT_INTERP and without needed libraries: a static PIE
#   - no text relocations
#   - PT_GNU_RELRO together with BIND_NOW (full RELRO)
#   - PT_GNU_STACK without the execute flag (a missing one means executable)
#   - no segment that is both writable and executable
#   - on ARM, segments aligned to 64 KiB that share no 64 KiB page: some
#     models run a kernel with 32 KiB pages
# What it cannot see:
#   - whether the start file relocates the executable (a static PIE linked with
#     crt1.o instead of rcrt1.o passes and crashes at once): that takes a run,
#     see tools/rust/smoke.sh
#   - whether RELRO is applied: the headers only ask for it. musl makes that
#     region read-only for shared libraries and dynamic executables, not for
#     static ones, which would have to call mprotect themselves
#
# Works with BusyBox (the NAS has no readelf and no od) and on macOS. Only the
# headers are read, not the whole file.

usage() {
	echo "Usage: sh tools/check-elf.sh <x86_64|arm_64|arm-x41|arm-x31> <binary>..." >&2
	exit 2
}

[ $# -ge 2 ] || usage
ARCH="$1"
shift
case "$ARCH" in
	x86_64) CLASS=2; MACHINE=62; PAGE=4096 ;;
	arm_64) CLASS=2; MACHINE=183; PAGE=65536 ;;
	arm-x41 | arm-x31) CLASS=1; MACHINE=40; PAGE=65536 ;;
	*) usage ;;
esac

# bytes <file> <offset> <length>: one decimal number per line
if command -v hexdump >/dev/null 2>&1; then
	bytes() { hexdump -v -s "$2" -n "$3" -e '/1 "%u\n"' "$1"; }
elif command -v od >/dev/null 2>&1; then
	bytes() { od -An -v -tu1 -j "$2" -N "$3" "$1" | tr -s ' ' '\n' | sed '/^$/d'; }
else
	echo "Neither hexdump nor od found" >&2
	exit 2
fi

# Little-endian number of n bytes at position p of b[]. 64-bit values above
# 2^53 lose their low bits; nothing compared here is that large
LE='function le(p, n,  v) { v = 0; while (n-- > 0) v = v * 256 + b[p + n]; return v }
	function bit(v, m) { return int(v / m) % 2 }
	{ b[NR - 1] = $1 + 0 }'

# Prints one line per problem, then "+" when the binary was read to the end:
# a reader that fails half way must not look like a binary without problems
problems() {
	header=$(bytes "$1" 0 64 | awk -v class=$CLASS -v machine=$MACHINE "$LE"'
		END {
			if (NR < 52 || b[0] != 127 || b[1] != 69 || b[2] != 76 || b[3] != 70) { print "! not an ELF file"; exit }
			if (b[4] != class) print "! wrong class: " (b[4] == 1 ? "32-bit" : b[4] == 2 ? "64-bit" : "unknown")
			if (b[5] != 1) { print "! not little-endian"; exit }
			if (le(18, 2) != machine) print "! wrong machine: " le(18, 2) " (expected " machine ")"
			if (le(16, 2) != 3) print "! not position independent: type " le(16, 2) " (expected 3, ET_DYN)"
			if (b[4] == 2) print "=", 64, le(32, 8), le(54, 2), le(56, 2)
			else print "=", 32, le(28, 4), le(42, 2), le(44, 2)
		}')
	printf '%s\n' "$header" | sed -n 's/^! //p'
	set -- "$1" $(printf '%s\n' "$header" | sed -n 's/^= //p')
	[ $# -eq 5 ] || return
	bits=$2; phoff=$3; phentsize=$4; phnum=$5
	if [ "$phentsize" -ne $((bits == 64 ? 56 : 32)) ] || [ "$phnum" -lt 1 ] || [ "$phnum" -gt 64 ]; then
		echo "no usable program headers"
		return
	fi

	segments=$(bytes "$1" "$phoff" $((phentsize * phnum)) | awk -v bits="$bits" -v num="$phnum" -v size="$phentsize" -v page=$PAGE "$LE"'
		END {
			if (NR != num * size) { print "! program headers are cut off"; exit }
			last = -1
			for (i = 0; i < num; i++) {
				p = i * size
				type = le(p, 4)
				if (bits == 64) { flags = le(p + 4, 4); off = le(p + 8, 8); addr = le(p + 16, 8); len = le(p + 32, 8); mem = le(p + 40, 8); align = le(p + 48, 8) }
				else { off = le(p + 4, 4); addr = le(p + 8, 4); len = le(p + 16, 4); mem = le(p + 20, 4); flags = le(p + 24, 4); align = le(p + 28, 4) }
				if (type == 1) {
					loads++
					if (bit(flags, 1) && bit(flags, 2)) print "! segment " i " is writable and executable"
					if (align < page || align % page) print "! segment " i " is aligned to " align " (expected a multiple of " page ")"
					else if ((addr - off) % page) print "! segment " i " cannot be mapped with pages of " page
					if (mem > 0) {
						if (int(addr / page) <= last) print "! segment " i " shares a page of " page " with the one before"
						last = int((addr + mem - 1) / page)
					}
				}
				if (type == 2) { dynamic++; print "=", off, len }
				if (type == 3) print "! has a dynamic loader (PT_INTERP)"
				if (type == 1685382481) { stack++; if (bit(flags, 1)) print "! executable stack" }
				if (type == 1685382482 && mem > 0) relro++
			}
			if (!loads) print "! nothing to load"
			if (!stack) print "! no PT_GNU_STACK: the stack would be executable"
			if (!relro) print "! no PT_GNU_RELRO"
			if (dynamic != 1) print "! no dynamic section: cannot be a static PIE"
		}')
	printf '%s\n' "$segments" | sed -n 's/^! //p'
	set -- "$1" $(printf '%s\n' "$segments" | sed -n 's/^= //p')
	[ $# -eq 3 ] || return
	if [ "$3" -lt 1 ] || [ "$3" -gt 65536 ]; then
		echo "no usable dynamic section"
		return
	fi

	bytes "$1" "$2" "$3" | awk -v bits="$bits" -v size="$3" "$LE"'
		END {
			if (NR != size) { print "the dynamic section is cut off"; exit }
			w = bits / 8
			for (p = 0; p + 2 * w <= NR; p += 2 * w) {
				tag = le(p, w); v = le(p + w, w)
				if (tag == 0) { end = 1; break }
				if (tag == 1) needed++
				if (tag == 22 || (tag == 30 && bit(v, 4))) textrel = 1
				if (tag == 24 || (tag == 30 && bit(v, 8)) || (tag == 1879048187 && bit(v, 1))) now = 1
			}
			if (!end) print "the dynamic section has no end"
			if (needed) print "needs " needed " shared libraries"
			if (textrel) print "has text relocations"
			if (!now) print "no BIND_NOW: RELRO is only partial"
			print "+"
		}'
}

FAILED=0
for f in "$@"; do
	if [ ! -f "$f" ] || [ ! -r "$f" ]; then
		echo "  FAIL: $f: cannot be read"
		FAILED=1
		continue
	fi
	P=$(problems "$f")
	if [ "$P" = "+" ]; then
		echo "  OK: $f ($ARCH)"
	else
		echo "  FAIL: $f ($ARCH)"
		printf '%s\n' "${P:-the headers could not be read}" | sed '/^+$/d; s/^/    /'
		FAILED=1
	fi
done
exit $FAILED
