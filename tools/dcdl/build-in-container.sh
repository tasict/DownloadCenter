#!/bin/sh
# Runs inside the builder container: builds nghttp2, libssh2, libcurl and
# dc-dl for one target, statically against musl. OpenSSL is shared with dc-bt
# (built here when missing). There is no zlib: dc-dl never asks for a
# compressed answer and SSH compression is off.
#   /work/src    pinned source archives and toolchains (read-only)
#   /work/dcdl, /work/dccommon   dc-dl source (read-only)
#   /work/build  build tree shared with dc-bt (kept between runs)
#   /work/out    result: dc-dl-<target>
# Usage: build-in-container.sh x86_64|arm_64|arm-x41
set -e
T="$1"
. /work/tools/dcbt/target.sh
export CC CXX AR RANLIB
export CFLAGS="-O2 $ARCHFLAGS $HARDEN"
# Only the prefix's libraries, never the build container's
export PKG_CONFIG_LIBDIR="$P/lib/pkgconfig"
export PKG_CONFIG_PATH=""

build_openssl

# nghttp2 (library only)
S=$(stamp nghttp2 "$VER_NGHTTP2" "")
if [ ! -f "$S" ]; then
	unstamp nghttp2
	rm -rf "$B/nghttp2-$VER_NGHTTP2"
	tar -xJf "/work/src/nghttp2-$VER_NGHTTP2.tar.xz" -C "$B"
	cd "$B/nghttp2-$VER_NGHTTP2"
	./configure $HOSTOPT --prefix="$P" --libdir="$P/lib" --enable-lib-only --disable-shared --enable-static >/dev/null
	make -j"$JOBS" >/dev/null
	make install >/dev/null
	touch "$S"
fi

# libssh2 (OpenSSL crypto), with the fixes made since its last release
SSH2_OPTIONS="--with-crypto=openssl --without-libz --disable-examples-build --disable-docker-tests"
SSH2_FIXES=/work/tools/dcdl/libssh2-$VER_SSH2.patch
[ -f "$SSH2_FIXES" ] || SSH2_FIXES=/dev/null
SSH2_HOW="$SSH2_OPTIONS $(sha256sum < "$SSH2_FIXES")"
S=$(stamp libssh2 "$VER_SSH2" "$VER_SSL $SSH2_HOW")
if [ ! -f "$S" ]; then
	unstamp libssh2
	rm -rf "$B/libssh2-$VER_SSH2"
	tar -xJf "/work/src/libssh2-$VER_SSH2.tar.xz" -C "$B"
	cd "$B/libssh2-$VER_SSH2"
	patch -p1 < "$SSH2_FIXES"
	./configure $HOSTOPT --prefix="$P" --libdir="$P/lib" --disable-shared --enable-static \
		--with-libssl-prefix="$P" $SSH2_OPTIONS >/dev/null
	make -j"$JOBS" >/dev/null
	make install >/dev/null
	touch "$S"
fi

# libcurl: only the protocols Download Center offers, without the features dc-dl
# never uses (it signs in with Basic only, and dcd sends every header itself).
# The patch ends the places where one server could hold up every transfer.
CURL_OPTIONS="--without-zlib --without-libpsl --without-brotli --without-zstd --without-libidn2 --without-libgsasl \
	--without-ca-bundle --without-ca-path \
	--disable-ldap --disable-ldaps --disable-rtsp --disable-dict --disable-telnet --disable-tftp \
	--disable-pop3 --disable-imap --disable-smtp --disable-gopher --disable-mqtt \
	--disable-file --disable-ipfs --disable-websockets --disable-manual --disable-docs \
	--disable-negotiate-auth --disable-kerberos-auth --disable-digest-auth --disable-bearer-auth \
	--disable-aws --disable-netrc --disable-doh --disable-alt-svc --disable-hsts --disable-cookies \
	--disable-mime --disable-form-api --disable-headers-api --disable-progress-meter \
	--enable-ipv6 --enable-threaded-resolver"
CURL_FIXES=/work/tools/dcdl/curl-$VER_CURL.patch
[ -f "$CURL_FIXES" ] || CURL_FIXES=/dev/null
CURL_HOW="$CURL_OPTIONS $(sha256sum < "$CURL_FIXES")"
S=$(stamp curl "$VER_CURL" "$VER_SSL $VER_NGHTTP2 $VER_SSH2 $CURL_HOW")
if [ ! -f "$S" ]; then
	unstamp curl
	rm -rf "$B/curl-$VER_CURL"
	tar -xJf "/work/src/curl-$VER_CURL.tar.xz" -C "$B"
	cd "$B/curl-$VER_CURL"
	patch -p1 < "$CURL_FIXES"
	./configure $HOSTOPT --prefix="$P" --libdir="$P/lib" --disable-shared --enable-static \
		--with-openssl="$P" --with-nghttp2="$P" --with-libssh2="$P" $CURL_OPTIONS >/dev/null
	make -j"$JOBS" -C lib >/dev/null
	make -C lib install >/dev/null
	make -C include install >/dev/null
	make install-pkgconfigDATA >/dev/null
	touch "$S"
fi

# dc-dl: a static PIE with full RELRO. libcurl's call for the file of known SSH
# hosts goes to a function of dc-dl, which has the keys from dcd
rm -rf "$B/dcdl"
mkdir -p "$B/dcdl"
cd "$B/dcdl"
LIBS=$(pkg-config --static --libs libcurl)
$CXX -std=c++17 -O2 $ARCHFLAGS $HARDEN -Wall -I"$P/include" -I/work/src -I/work/dccommon -DCURL_STATICLIB -c /work/dcdl/dc-dl.cpp -o dc-dl.o
$CXX $ARCHFLAGS $PIE_HEAD dc-dl.o -o dc-dl -Wl,--wrap=libssh2_knownhost_readfile -L"$P/lib" $LIBS -pthread $PIE_TAIL
finish "$B/dcdl/dc-dl" "dc-dl-$T"
