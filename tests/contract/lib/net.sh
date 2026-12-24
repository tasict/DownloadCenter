#!/bin/sh
# Joins the two sides: the NAS (this namespace) and the world (a new one),
# and makes the certificates. $1: folder for the certificates
set -e
P=$1; HERE=$(dirname "$0")
mkdir -p "$P"; cd "$P"
ca() { openssl req -x509 -newkey rsa:2048 -nodes -keyout "$1.key" -out "$1.crt" -subj "/CN=$2" -days 3650 -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign,cRLSign; }
leaf() { # name, issuer, subject alternative names, extra lines, dates
	openssl req -new -newkey rsa:2048 -nodes -keyout "$1.key" -out "$1.csr" -subj "/CN=$1"
	{ echo "subjectAltName=$3"; [ -z "$4" ] || echo "$4"; } > "$1.ext"
	# shellcheck disable=SC2086
	openssl x509 -req -in "$1.csr" -CA "$2.crt" -CAkey "$2.key" -CAcreateserial -out "$1.crt" -extfile "$1.ext" $5
}
{
ca ca "Contract test authority"
leaf good ca "DNS:www.example.com,DNS:files.example.com,DNS:api.telegram.org,DNS:api.line.me,DNS:ntfy.sh,DNS:api.day.app,DNS:tasict.github.io,DNS:github.com,DNS:archive.org,DNS:archlinux.org,DNS:ifconfig.co,DNS:api.ipify.org,DNS:1fichier.com,DNS:api.1fichier.com,DNS:rapidgator.net,DNS:api.real-debrid.com,DNS:api.alldebrid.com,DNS:drive.google.com,DNS:drive.usercontent.google.com" "" "-days 3650"
leaf expired ca "DNS:expired.example.com" "" "-not_before 20250101000000Z -not_after 20250201000000Z"
openssl req -x509 -newkey rsa:2048 -nodes -keyout selfsigned.key -out selfsigned.crt -subj "/CN=selfsigned.example.com" -days 3650 -addext subjectAltName=DNS:selfsigned.example.com
leaf middle ca "DNS:middle" "basicConstraints=critical,CA:TRUE" "-days 3650"
leaf leaf middle "DNS:chain.example.com" "authorityInfoAccess=caIssuers;URI:http://www.example.com/s/middle.der" "-days 3650"
openssl x509 -in middle.crt -outform DER -out middle.der
} > openssl.log 2>&1 || { cat openssl.log; exit 1; }

rm -f /run/world.ready
unshare -n sh -c "echo \$\$ > /run/world.pid; while ! ip link show veth1 >/dev/null 2>&1; do sleep 0.05; done
ip link set lo up; ip addr add 10.77.0.2/24 dev veth1; ip addr add 11.22.33.44/32 dev veth1; ip link set veth1 up
exec node $HERE/world.js $P" > /run/world.log 2>&1 &
while [ ! -s /run/world.pid ]; do sleep 0.05; done
ip link add veth0 type veth peer name veth1
ip link set veth1 netns "$(cat /run/world.pid)"
ip addr add 10.77.0.1/24 dev veth0; ip link set veth0 up; ip link set lo up
ip route add default via 10.77.0.2
echo "nameserver 10.77.0.2" > /etc/resolv.conf
i=0; while [ ! -e /run/world.ready ]; do i=$((i+1)); [ $i -lt 100 ] || { cat /run/world.log; exit 1; }; sleep 0.05; done
