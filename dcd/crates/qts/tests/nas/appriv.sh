#!/bin/sh
# Stands in for QTS's appriv. Every call is a line in "calls"; the answers lie
# in files beside it. It waits as long as there is a file "wait", and is killed
# when there is a file "killed".
at=${0%/sbin/*}/state
echo "$*" >> "$at/calls"
while [ -e "$at/wait" ]; do sleep 0.02; done
[ ! -e "$at/killed" ] || kill -9 $$
case $1 in
--get_app)
	[ -e "$at/registered.$2" ] || exit 255
	;;
--register_app)
	: > "$at/registered.$2"
	;;
-C)
	if grep -qxF -- "$3" "$at/allowed"; then echo "Permission Allow"; exit 0; fi
	echo "Permission Deny"
	exit 254
	;;
-A)
	if grep -qxF -- "$3" "$at/refused"; then echo "cannot add $3" >&2; exit 3; fi
	;;
-l)
	[ ! -e "$at/unlisted" ] || exit 7
	echo "count = 1/1"
	echo "name:id:type:privilege"
	cat "$at/rows.$3.$7" 2>/dev/null
	;;
esac
exit 0
