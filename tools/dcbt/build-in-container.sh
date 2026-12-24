#!/bin/sh
# Runs inside the builder container: builds OpenSSL, libtorrent and dc-bt for
# one target, statically against musl.
#   /work/src    pinned source archives and toolchains (read-only)
#   /work/dcbt   dc-bt source (read-only)
#   /work/build  build tree (kept between runs)
#   /work/out    result: dc-bt-<target>
# Usage: build-in-container.sh x86_64|arm_64|arm-x41
set -e
T="$1"
. /work/tools/dcbt/target.sh

LINKRULE=""
if [ -n "$PIE_HEAD" ]; then
	LINKRULE="<CMAKE_CXX_COMPILER> <FLAGS> <CMAKE_CXX_LINK_FLAGS> $PIE_HEAD <OBJECTS> -o <TARGET> <LINK_LIBRARIES> $PIE_TAIL"
fi

# Boost: headers only (libtorrent needs no compiled Boost library)
BOOST=/work/build/boost_$VER_BOOST
if [ ! -d "$BOOST" ]; then
	rm -rf "$BOOST.tmp"
	mkdir "$BOOST.tmp"
	tar -xzf "/work/src/boost_$VER_BOOST.tar.gz" -C "$BOOST.tmp" "boost_$VER_BOOST/boost"
	mkdir "$BOOST.tmp/boost_$VER_BOOST/stage"
	mv "$BOOST.tmp/boost_$VER_BOOST" "$BOOST"
	rmdir "$BOOST.tmp"
fi

build_openssl

# libtorrent (static), each version in a prefix of its own
LP=$B/libtorrent-$VER_LT
CMAKE_COMMON="-G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_SYSTEM_NAME=Linux -DCMAKE_SYSTEM_PROCESSOR=$CPU \
	-DCMAKE_FIND_ROOT_PATH_MODE_PACKAGE=BOTH -DCMAKE_FIND_ROOT_PATH_MODE_INCLUDE=BOTH -DCMAKE_FIND_ROOT_PATH_MODE_LIBRARY=BOTH \
	-DBOOST_ROOT=$BOOST -DBoost_NO_SYSTEM_PATHS=ON -DBoost_NO_BOOST_CMAKE=ON \
	-DOPENSSL_ROOT_DIR=$P -DOPENSSL_USE_STATIC_LIBS=TRUE"
LT_OPTIONS="-DCMAKE_POSITION_INDEPENDENT_CODE=ON -DBUILD_SHARED_LIBS=OFF -Dstatic_runtime=ON \
	-Ddeprecated-functions=OFF -Dencryption=ON -Di2p=OFF"
S=$(stamp "libtorrent-$VER_LT" "$VER_SSL-$VER_BOOST" "$LT_OPTIONS")
if [ ! -f "$S" ]; then
	unstamp "libtorrent-$VER_LT"
	rm -rf "$B/lt-$VER_LT" "$B/libtorrent-rasterbar-$VER_LT" "$LP"
	tar -xzf "/work/src/libtorrent-rasterbar-$VER_LT.tar.gz" -C "$B"
	mkdir -p "$B/lt-$VER_LT"
	cd "$B/lt-$VER_LT"
	cmake $CMAKE_COMMON $LT_OPTIONS -DCMAKE_INSTALL_PREFIX="$LP" \
		-DCMAKE_C_COMPILER="$CC" -DCMAKE_CXX_COMPILER="$CXX" \
		-DCMAKE_C_FLAGS="$ARCHFLAGS $HARDEN" -DCMAKE_CXX_FLAGS="$ARCHFLAGS $HARDEN" \
		-DCMAKE_FIND_ROOT_PATH="$P" "$B/libtorrent-rasterbar-$VER_LT" >/dev/null
	ninja -j"$JOBS"
	ninja install >/dev/null
	touch "$S"
fi

# dc-bt (its CMakeLists links a static PIE with full RELRO)
rm -rf "$B/dcbt-$VER_LT"
mkdir -p "$B/dcbt-$VER_LT"
cd "$B/dcbt-$VER_LT"
cmake $CMAKE_COMMON -DCMAKE_CXX_COMPILER="$CXX" -DCMAKE_CXX_FLAGS="$ARCHFLAGS $HARDEN" \
	-DCMAKE_PREFIX_PATH="$LP;$P" -DCMAKE_FIND_ROOT_PATH="$LP;$P" \
	-DJSON_INCLUDE_DIR=/work/src ${LINKRULE:+"-DCMAKE_CXX_LINK_EXECUTABLE=$LINKRULE"} /work/dcbt >/dev/null
ninja
finish "$B/dcbt-$VER_LT/dc-bt" "dc-bt-$T"
