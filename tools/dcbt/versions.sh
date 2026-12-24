# The library versions dc-dl and dc-bt are built with (sourced by the build
# scripts on both sides of the container). Each archive needs its line in
# tools/sources.sha256.
VER_SSL=3.5.10
VER_SSH2=1.11.1
VER_NGHTTP2=1.72.0
VER_CURL=8.24.0
VER_BOOST=1_93_0
VER_LT=2.0.16
# Version of the compiler flags in target.sh. Raising it builds every library
# again into a new tree; the trees of earlier flags stay as they are.
FLAGS_V=3
