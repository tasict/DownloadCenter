#!/bin/sh
# update-cacert.sh - refresh the list of trusted certificate authorities that
# ships with Download Center (shared/certs/cacert.pem, installed as
# <QPKG_ROOT>/certs/cacert.pem). Old firmware keeps an outdated system store;
# dcd, dc-bt and dc-dl trust this list together with the system's.
#
# Usage: sh tools/update-cacert.sh      (run before every release)
#
# The list is curl.se's extract of Mozilla's root store (certdata.txt). It
# must match the SHA-256 curl.se publishes beside it, hold PEM certificates,
# and still come from the source and licence recorded in
# THIRD-PARTY-NOTICES.txt. A hash from the same server only shows that the
# download is intact, so every certificate is also looked up in the
# certdata.txt Mozilla itself serves, where it has to be trusted for servers.
# Otherwise nothing is replaced.

set -e
cd "$(dirname "$(readlink -f "$0")")/.."
URL=https://curl.se/ca/cacert.pem
MOZILLA=https://hg.mozilla.org/releases/mozilla-release/raw-file/default/security/nss/lib/ckfw/builtins/certdata.txt
OUT=shared/certs/cacert.pem

tmp=$(mktemp -d "${TMPDIR:-/tmp}/cacert.XXXXXX")
trap 'rm -rf "$tmp"' EXIT INT TERM

curl -fsSL -o "$tmp/cacert.pem" "$URL"
curl -fsSL -o "$tmp/cacert.pem.sha256" "$URL.sha256"
want=$(cut -d' ' -f1 <"$tmp/cacert.pem.sha256")
got=$(sha256sum "$tmp/cacert.pem" | cut -d' ' -f1)
if [ -z "$want" ] || [ "$got" != "$want" ]; then
	echo "SHA-256 mismatch: $got (curl.se publishes $want)"
	exit 1
fi

# The header is the lines starting with ##
sed -n '/^##/p;/^-----BEGIN/q' "$tmp/cacert.pem" >"$tmp/header"
cat "$tmp/header"
if ! grep -q "certdata.txt" "$tmp/header"; then
	echo "The header no longer names Mozilla's certdata.txt as its source"
	exit 1
fi
# A licence named in the header must be the one in THIRD-PARTY-NOTICES.txt
if grep -qi "licen[cs]e" "$tmp/header" && ! grep -qi "Mozilla Public License.*2\.0\|MPL[- ]2\.0\|MPL 2" "$tmp/header"; then
	echo "The header names another licence than the Mozilla Public License 2.0"
	exit 1
fi
if ! grep -q "Mozilla Public License Version 2.0" THIRD-PARTY-NOTICES.txt; then
	echo "THIRD-PARTY-NOTICES.txt lacks the Mozilla Public License 2.0"
	exit 1
fi

n=$(grep -c "BEGIN CERTIFICATE" "$tmp/cacert.pem")
if [ "$n" -lt 100 ]; then
	echo "Only $n certificates in the download"
	exit 1
fi

# Mozilla's own file: "C <octal DER>" for every certificate and "T <SHA-1>"
# for every one trusted for servers, then the SHA-256 of the certificates
# that are both
curl -fsSL -o "$tmp/certdata.txt" "$MOZILLA"
awk '
	function hex(octal,   i, n, b, out) {
		n = split(octal, b, "\\")
		for (i = 2; i <= n; i++)
			out = out sprintf("%02x", substr(b[i], 1, 1) * 64 + substr(b[i], 2, 1) * 8 + substr(b[i], 3, 1))
		return out
	}
	/^CKA_CLASS / { class = $3; sha1 = "" }
	/ MULTILINE_OCTAL/ { key = $1; octal = ""; next }
	key != "" && /^END/ {
		if (key == "CKA_VALUE" && class == "CKO_CERTIFICATE") { gsub(/\\/, "\\0", octal); print "C", octal }
		if (key == "CKA_CERT_SHA1_HASH") sha1 = hex(octal)
		key = ""
		next
	}
	key != "" { octal = octal $0; next }
	/^CKA_TRUST_SERVER_AUTH / && $3 == "CKT_NSS_TRUSTED_DELEGATOR" { print "T", sha1 }
' "$tmp/certdata.txt" >"$tmp/objects"
sed -n 's/^T //p' "$tmp/objects" >"$tmp/trusted.sha1"
while read -r kind octal; do
	[ "$kind" = C ] || continue
	printf '%b' "$octal" >"$tmp/der"
	if grep -qx "$(sha1sum "$tmp/der" | cut -d' ' -f1)" "$tmp/trusted.sha1"; then
		sha256sum "$tmp/der" | cut -d' ' -f1
	fi
done <"$tmp/objects" >"$tmp/trusted.sha256"
awk '/^-----BEGIN CERT/ { b = ""; next } /^-----END CERT/ { print b; next } { b = b $0 }' "$tmp/cacert.pem" >"$tmp/base64"
while read -r b; do
	h=$(printf '%s' "$b" | base64 -d | sha256sum | cut -d' ' -f1)
	if ! grep -qx "$h" "$tmp/trusted.sha256"; then
		echo "Certificate $h is not one Mozilla trusts for servers"
		exit 1
	fi
done <"$tmp/base64"
echo "All $n certificates are in Mozilla's certdata.txt and trusted for servers"

# What changes, for the eye before the commit
names() { awk '/^=+$/ { print last } { last = $0 }' "$1" | sort; }
if [ -f "$OUT" ]; then
	names "$OUT" >"$tmp/old"
	names "$tmp/cacert.pem" >"$tmp/new"
	grep -vxFf "$tmp/new" "$tmp/old" | sed 's/^/  removed: /' || true
	grep -vxFf "$tmp/old" "$tmp/new" | sed 's/^/  added: /' || true
fi

mkdir -p "$(dirname "$OUT")"
cp "$tmp/cacert.pem" "$OUT.tmp"
chmod 644 "$OUT.tmp"
mv "$OUT.tmp" "$OUT"
echo "$OUT: $n certificates, SHA-256 $got"
