#!/bin/sh
#
# release.sh - build, sign and hand a release to GitHub.
#
# Usage (on the build NAS, from anywhere):  sh tools/release.sh <version>
#        sh tools/release.sh --rehearse <version>   everything up to the signature,
#                                                   made with a key of its own; what
#                                                   a release needs of git and GitHub
#                                                   is only reported
#        sh tools/release.sh --keygen               the release key, once
#
# 1. checks: the version matches qpkg.cfg and has a CHANGELOG.md section, the
#    working tree is clean, master is pushed, the tag is new, the list of
#    certificate authorities is there (refresh it before committing the
#    release: sh tools/update-cacert.sh);
# 2. the crates, the licence texts and the tests (tools/build-dcd.sh), then
#    build.sh for every architecture, which checks the executables;
# 3. SHA256SUMS of the four packages, signed with the release key;
# 4. a draft GitHub Release with the packages, SHA256SUMS and its signature;
# 5. the tag v<version>, pushed. Its push starts .github/workflows/release.yml,
#    which checks the draft again and publishes it.
#
# Local settings (never committed) go in .secret/: github_token (a
# fine-grained token for this repository with Contents read/write),
# release.key (made once with: sh tools/release.sh --keygen) and, optionally,
# release.env (sourced first; set GIT, DOCKER, PATH or TMPDIR there).
#

set -eu

REPO="tasict/DownloadCenter"
BRANCH="master"

cd "$(dirname "$0")/.."
ROOT=$(pwd)
SECRET="$ROOT/.secret"
TOKEN_FILE="$SECRET/github_token"
KEY_FILE="$SECRET/release.key"
PUB_FILE="$ROOT/tools/release-key.pub"
URL="https://github.com/$REPO.git"

die() { echo "release: $*" >&2; exit 1; }
step() { echo ""; echo "== $*"; }

[ -f "$SECRET/release.env" ] && . "$SECRET/release.env"
GIT="${GIT:-$(command -v git || true)}"

dctool() { "$ROOT/tools/cache/dctool" release "$@"; }

if [ "${1:-}" = "--keygen" ]; then
	sh tools/build-dcd.sh dctool
	mkdir -p "$SECRET" && chmod 700 "$SECRET"
	dctool keygen -key "$KEY_FILE" -pub "$PUB_FILE"
	echo "Commit tools/release-key.pub; keep $KEY_FILE (and a backup of it) private."
	exit 0
fi

REHEARSAL=
if [ "${1:-}" = "--rehearse" ]; then
	REHEARSAL=1
	shift
fi
V="${1:-}"
[ -n "$V" ] || die "usage: sh tools/release.sh [--rehearse] <version> | --keygen"
echo "$V" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$' || die "version must look like 1.2.3 or 1.2.3-beta.1"
TAG="v$V"

# What a rehearsal goes on without
need() { [ -n "$REHEARSAL" ] || die "$*"; echo "a release would end here: $*"; }

step "Release tool"
sh tools/build-dcd.sh dctool

step "Checks"
[ -n "$GIT" ] && [ -x "$GIT" ] || die "no git (set GIT in .secret/release.env)"
CFG=$(sed -n 's/^QPKG_VER="\(.*\)"/\1/p' qpkg.cfg)
[ "$CFG" = "$V" ] || die "qpkg.cfg has QPKG_VER=\"$CFG\"; set it to \"$V\", commit and push first"
[ -f "$TOKEN_FILE" ] || need "missing $TOKEN_FILE"
[ -f "$KEY_FILE" ] || need "missing $KEY_FILE (sh tools/release.sh --keygen)"
[ -f "$PUB_FILE" ] || die "missing tools/release-key.pub"
dctool notes -version "$V" -changelog "$ROOT/CHANGELOG.md" >/dev/null
[ -s shared/certs/cacert.pem ] || die "missing shared/certs/cacert.pem (sh tools/update-cacert.sh)"
echo "certificate authorities: Mozilla data as of $(sed -n 's/^## Certificate data from Mozilla as of: //p' shared/certs/cacert.pem)"

[ "$("$GIT" rev-parse --abbrev-ref HEAD)" = "$BRANCH" ] || need "not on $BRANCH"
[ -z "$("$GIT" status --porcelain)" ] || need "the working tree has uncommitted changes"

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
trap 'exit 1' INT TERM
if [ -n "$REHEARSAL" ]; then
	KEY_FILE="$WORK/release.key" PUB_FILE="$WORK/release-key.pub"
	dctool keygen -key "$KEY_FILE" -pub "$PUB_FILE"
else

# git asks this helper for credentials: the token never appears in a command line or URL
ASKPASS="$WORK/askpass"
cat > "$ASKPASS" <<EOF
#!/bin/sh
case "\$1" in
	Username*) echo x-access-token ;;
	*) tr -d '\r\n' < "$TOKEN_FILE" ;;
esac
EOF
chmod 700 "$ASKPASS"
export GIT_ASKPASS="$ASKPASS" GIT_TERMINAL_PROMPT=0

"$GIT" fetch -q "$URL" "$BRANCH"
HEAD=$("$GIT" rev-parse HEAD)
[ "$HEAD" = "$("$GIT" rev-parse FETCH_HEAD)" ] || die "local $BRANCH is not what GitHub has; push (or pull) first"
[ -z "$("$GIT" tag -l "$TAG")" ] || die "tag $TAG already exists here"
[ -z "$("$GIT" ls-remote --tags "$URL" "refs/tags/$TAG")" ] || die "tag $TAG already exists on GitHub"
echo "version $V, commit $HEAD"

fi

step "Crates, licences and tests"
sh tools/build-dcd.sh deps check-notices
sh tools/build-dcd.sh test

step "Build"
sh build.sh
for a in x86_64 arm_64 arm-x41 arm-x31; do
	[ -f "build/DownloadCenter_${V}_$a.qpkg" ] || die "build/DownloadCenter_${V}_$a.qpkg was not built"
done

step "Sign"
dctool sums -version "$V" -dir "$ROOT/build"
dctool sign -key "$KEY_FILE" -dir "$ROOT/build"
dctool check -version "$V" -dir "$ROOT/build" -pub "$PUB_FILE"
if [ -n "$REHEARSAL" ]; then
	# Signed with a key nobody trusts: not to be mistaken for a release
	rm -f build/SHA256SUMS build/SHA256SUMS.sig build/release.json
	echo ""
	echo "Rehearsed. The packages are in build/; nothing was sent or tagged."
	exit 0
fi

step "Draft release"
dctool draft -repo "$REPO" -token-file "$TOKEN_FILE" -version "$V" -commit "$HEAD" -dir "$ROOT/build" -changelog "$ROOT/CHANGELOG.md"

step "Tag"
"$GIT" tag -a "$TAG" -m "Download Center $V" "$HEAD"
"$GIT" push -q "$URL" "refs/tags/$TAG"

echo ""
echo "Done. GitHub Actions now checks the draft and publishes it:"
echo "  https://github.com/$REPO/actions"
