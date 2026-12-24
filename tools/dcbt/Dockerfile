# Build environment for dc-bt and dc-dl (musl, static). Cross toolchains for
# ARM are mounted from tools/cache/src. The base image is pinned by digest
# and every package named here by its full version, so a rebuild uses the same
# compiler or fails: when Alpine has replaced a version, take the new one
# deliberately. The image is named after this file's contents
# (tools/dcbt/host.sh).
FROM alpine:3.25.1@sha256:deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e
RUN apk add --no-cache build-base=0.5-r4 gcc=15.2.0-r9 g++=15.2.0-r9 \
	musl-dev=1.2.6-r7 binutils=2.45.1-r1 make=4.4.1-r4 fortify-headers=3.0.2-r0 linux-headers=7.2.1-r0 \
	cmake=4.3.4-r0 samurai=1.3-r0 perl=5.44.0-r0 xz=5.8.5-r0 tar=1.35-r5 pkgconf=3.0.11-r0
