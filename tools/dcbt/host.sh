# Shared by tools/build-dcbt.sh and tools/build-dcdl.sh, which source it from
# the repository root: where things are, the checked source archives and the
# builder image.
#
# From the environment:
#   DC_OUT         folder for the binaries (default tools/cache)
#   DC_BUILD       build tree (default tools/cache/dcbt-build)
#   DC_CPUS        processors a build may use (default 2: it runs on a NAS
#                  that has other work)
#   DOCKER         the docker program
# DC_OUT and DC_BUILD are folders inside the repository.

. tools/dcbt/versions.sh
ROOT=$(pwd)
SRC=tools/cache/src
OUT=${DC_OUT:-tools/cache}
BUILD=${DC_BUILD:-tools/cache/dcbt-build}
CPUS=${DC_CPUS:-2}
mkdir -p "$SRC" "$OUT" "$BUILD"

CS=$(/sbin/getcfg container-station Install_Path -f /etc/config/qpkg.conf 2>/dev/null || true)
DOCKER=${DOCKER:-$CS/bin/docker}
[ -x "$DOCKER" ] || DOCKER=$(command -v docker || true)
[ -n "$DOCKER" ] || { echo "docker not found"; exit 1; }
export DOCKER_HOST=${DOCKER_HOST:-unix:///var/run/docker.sock}

# fetch <file>...: every archive present and as listed in sources.sha256.
# Kept archives are checked again on every build.
fetch() {
	echo "Checking the pinned sources..."
	for f; do
		line=$(awk -v f="$f" '$1 !~ /^#/ && $2 == f { print $1, $3; exit }' tools/sources.sha256)
		sum=${line%% *} url=${line#* }
		if [ -z "$line" ] || [ ${#sum} -ne 64 ]; then
			echo "$f is not in tools/sources.sha256"
			exit 1
		fi
		if [ ! -f "$SRC/$f" ]; then
			echo "  downloading $f"
			curl -fsSL -o "$SRC/$f.part" "$url"
			mv "$SRC/$f.part" "$SRC/$f"
		fi
		got=$(sha256sum "$SRC/$f" | cut -d' ' -f1)
		if [ "$got" != "$sum" ]; then
			echo "SHA-256 mismatch for $f: $got (expected $sum)"
			exit 1
		fi
		echo "  OK: $f"
	done
}

# builder makes sure the builder image exists. It is named after the contents
# of its Dockerfile, so a changed Dockerfile never builds with an old image.
builder() {
	IMAGE=dcbt-builder:$(sha256sum tools/dcbt/Dockerfile | cut -c1-12)
	if ! "$DOCKER" image inspect "$IMAGE" >/dev/null 2>&1; then
		echo "Building the image $IMAGE..."
		"$DOCKER" build -t "$IMAGE" tools/dcbt
	fi
	echo "Builder: $IMAGE, $("$DOCKER" image inspect -f '{{.Id}}' "$IMAGE")"
}

# in_builder <name> <script> <target> [docker options]: runs a script of
# tools/ in the builder
in_builder() {
	name=$1 script=$2 target=$3
	shift 3
	"$DOCKER" rm -f "$name" >/dev/null 2>&1 || true
	"$DOCKER" run --rm --name "$name" --network none --cpus "$CPUS" -e "JOBS=$CPUS" \
		--security-opt "seccomp=$ROOT/tools/dcbt/seccomp.json" \
		-v "$ROOT/$SRC:/work/src:ro" \
		-v "$ROOT/tools/dcbt:/work/tools/dcbt:ro" \
		-v "$ROOT/tools/dcdl:/work/tools/dcdl:ro" \
		-v "$ROOT/$BUILD:/work/build" \
		-v "$ROOT/$OUT:/work/out" \
		"$@" "$IMAGE" sh "/work/tools/$script" "$target"
}
