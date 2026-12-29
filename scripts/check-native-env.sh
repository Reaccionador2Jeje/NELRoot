#!/usr/bin/env bash
set -euo pipefail
name=$1
image=$2
nelroot env create "$name" "$image"
nelroot env info "$name" | grep -F "$image"
nelroot env exec "$name" /bin/sh -ec '
  test -c /dev/null
  test -r /proc/self/status
  echo native-ok > /root/state
  echo tmp-ok > /tmp/state
'
nelroot env exec "$name" /bin/sh -ec '
  read x < /root/state; test "$x" = native-ok
  read x < /tmp/state; test "$x" = tmp-ok
'
printf 'read x < /root/state; echo "$x"; exit\n' | timeout 20 nelroot env shell "$name" | grep -F native-ok
echo "PASS $image $(uname -m)"
