#!/bin/sh
# Stands in for QTS's getcfg: section, key, -d default, -f file. The values
# lie in files named after section and key. Without one it prints the default
# and fails, as QTS's does.
at=${0%/sbin/*}/state
echo "getcfg $*" >> "$at/calls"
while [ -e "$at/wait" ]; do sleep 0.02; done
if [ -e "$at/cfg.$1.$2" ]; then cat "$at/cfg.$1.$2"; exit 0; fi
echo "$4"
exit 250
