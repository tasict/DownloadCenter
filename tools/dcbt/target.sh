# Shared by the two build-in-container.sh scripts, which source it with the
# target in $T: compiler, flags, OpenSSL and the check of the result.
#   /work/src    pinned source archives and toolchains (read-only)
#   /work/build  build tree (kept between runs, shared by dc-dl and dc-bt)

. /work/tools/dcbt/versions.sh
B=/work/build/f$FLAGS_V/$T
P=$B/prefix
mkdir -p "$B" "$P"
JOBS=${JOBS:-2}

case "$T" in
	x86_64)
		CROSS=""
		SSL_TARGET=linux-x86_64
		CPU=x86_64
		ARCHFLAGS="-fcf-protection"
		;;
	arm_64)
		CROSS=aarch64-linux-musl
		SSL_TARGET=linux-aarch64
		CPU=aarch64
		ARCHFLAGS="-mbranch-protection=standard"
		;;
	arm-x41)
		CROSS=armv7l-linux-musleabihf
		SSL_TARGET=linux-armv4
		CPU=armv7
		ARCHFLAGS="-march=armv7-a -mfpu=vfpv3-d16 -mfloat-abi=hard"
		;;
	*) echo "unknown target $T"; exit 2 ;;
esac
HOSTOPT=""
TOOL=""
if [ -n "$CROSS" ]; then
	[ -d "/work/build/tc/$CROSS-cross" ] || { mkdir -p /work/build/tc && tar -xzf "/work/src/$CROSS-cross.tgz" -C /work/build/tc; }
	TOOL=/work/build/tc/$CROSS-cross/bin/$CROSS-
	HOSTOPT="--host=$CROSS"
fi
CC=${TOOL}gcc
CXX=${TOOL}g++
AR=${TOOL}ar
RANLIB=${TOOL}ranlib
STRIP=${TOOL}strip
READELF=${TOOL}readelf

# Hardening for every object: position independent (the executables are
# static PIEs), stack protector, stack clash protection, fortified libc calls,
# checked access to std containers. Checked indirect branches and signed
# return addresses are per architecture, in ARCHFLAGS above; processors
# without them ignore those instructions. musl has no fortify of its own:
# Alpine's fortify-headers provide it (the native compiler adds them by
# itself, the cross compilers get them here).
HARDEN="-fPIE -fstack-protector-strong -fstack-clash-protection -D_FORTIFY_SOURCE=2 -D_GLIBCXX_ASSERTIONS"
[ -n "$TOOL" ] && HARDEN="$HARDEN -isystem /usr/include/fortify"

# The 32-bit ARM cross compiler (gcc 11) takes -static-pie but links a
# dynamic executable: there the static PIE is spelled out (musl's
# self-relocating start file, no dynamic linker, no text relocations).
# PIE_HEAD goes before the objects, PIE_TAIL after the libraries.
PIE_HEAD=""
PIE_TAIL="-static-pie -Wl,-z,relro,-z,now"
if [ "$T" = arm-x41 ]; then
	L=$(dirname "$($CXX -print-file-name=rcrt1.o)")
	PIE_HEAD="-nostartfiles $L/rcrt1.o $L/crti.o $($CXX -print-file-name=crtbeginS.o)"
	PIE_TAIL="-static -pie -Wl,--no-dynamic-linker -Wl,-z,text -Wl,-z,relro,-z,now $($CXX -print-file-name=crtendS.o) $L/crtn.o"
fi

# stamp <library> <version> <how it is built>: the file that says the prefix
# holds the library built exactly this way. Another version or other options
# build it again.
stamp() {
	echo "$P/.built-$1-$2-$(echo "$3" | sha256sum | cut -c1-8)"
}

# unstamp <library>: before a library is built into the prefix
unstamp() {
	rm -f "$P/.built-$1-"*
}

# OpenSSL (libcrypto + libssl, static)
SSL_OPTIONS="no-shared no-tests no-docs no-apps no-module no-dso no-engine no-legacy"
build_openssl() {
	S=$(stamp openssl "$VER_SSL" "$SSL_OPTIONS")
	[ ! -f "$S" ] || return 0
	unstamp openssl
	rm -rf "$B/openssl-$VER_SSL"
	tar -xzf "/work/src/openssl-$VER_SSL.tar.gz" -C "$B"
	cd "$B/openssl-$VER_SSL"
	CC="$CC" AR="$AR" RANLIB="$RANLIB" CFLAGS="-O2 $ARCHFLAGS $HARDEN" ./Configure "$SSL_TARGET" $SSL_OPTIONS \
		--prefix="$P" --libdir=lib --openssldir=/etc/ssl
	make -j"$JOBS" build_libs >/dev/null
	make install_dev >/dev/null
	touch "$S"
}

# check_elf <file>: a static PIE with full RELRO, no text relocations and no
# executable stack; anything else is not shipped
check_elf() {
	h=$($READELF -h "$1") l=$($READELF -lW "$1") d=$($READELF -dW "$1")
	e=""
	echo "$h" | grep -q 'Type: *DYN' || e="$e not-PIE"
	echo "$l" | grep -q 'INTERP' && e="$e dynamic-linker"
	echo "$d" | grep -q '(NEEDED)' && e="$e shared-libraries"
	echo "$d" | grep -q '(TEXTREL)' && e="$e text-relocations"
	echo "$l" | grep -q 'GNU_RELRO' || e="$e no-RELRO"
	echo "$d" | grep -Eq 'BIND_NOW|FLAGS_1.*NOW' || e="$e lazy-binding"
	echo "$l" | grep 'GNU_STACK' | grep -q 'RW ' || e="$e executable-stack"
	[ -z "$e" ] || { echo "$1:$e"; exit 1; }
}

# check_copy: the memmove that takes the place of the library's (dccommon/copy.h).
# Only x86_64 has one, and only that runs here
check_copy() {
	[ "$T" = x86_64 ] || return 0
	$CXX -std=c++17 -O2 $ARCHFLAGS $HARDEN -Wall -Wextra -I/work/dccommon /work/tools/dcbt/copy-test.cpp -o "$B/copy-test" $PIE_TAIL
	"$B/copy-test"
}

# finish <unstripped> <name>: the stripped copy is the result, the
# unstripped one stays in the build tree
finish() {
	check_copy
	$STRIP -o "/work/out/$2.new" "$1"
	check_elf "/work/out/$2.new"
	mv "/work/out/$2.new" "/work/out/$2"
	echo "built /work/out/$2 (unstripped: $1)"
}
