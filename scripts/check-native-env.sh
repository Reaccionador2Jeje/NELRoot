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
# Package downloads explicitly opt into the host network; offline smoke tests above remain isolated.
export NELROOT_ENV_NETWORK=host
nelroot env exec "$name" /bin/sh -ec '
  export DEBIAN_FRONTEND=noninteractive
  if command -v apt-get >/dev/null; then
    apt-get update
    apt-get install -y nano
  elif command -v apk >/dev/null; then
    apk add --no-cache nano
  elif command -v pacman >/dev/null; then
    install -d -m 700 /etc/pacman.d/gnupg
    pacman-key --init
    pacman-key --populate
    pacman -Syu --noconfirm nano
  elif command -v dnf >/dev/null; then
    dnf -y install nano
  elif command -v microdnf >/dev/null; then
    microdnf -y install nano
  elif command -v xbps-install >/dev/null; then
    xbps-install -Sy nano
  elif command -v zypper >/dev/null; then
    zypper --non-interactive refresh
    zypper --non-interactive install nano
  elif command -v emerge >/dev/null; then
    emerge --sync
    emerge --oneshot --jobs=2 app-editors/nano
  elif command -v yum >/dev/null; then
    yum -y install nano
  else
    echo "Unsupported package manager" >&2
    exit 1
  fi
  nano --version
'
nelroot env exec "$name" /bin/sh -ec 'nano --version'
echo "PASS $image $(uname -m) — package installation and persistence"
