#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
arch="${1:-x86_64}"
case "$arch" in x86_64|aarch64) ;; *) exit 2;; esac
base="https://dl-cdn.alpinelinux.org/alpine/latest-stable/releases/$arch"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
name=$(curl -fsSL "$base/" | grep -oE "alpine-minirootfs-[0-9]+\.[0-9]+\.[0-9]+-$arch\.tar\.gz" | sort -Vu | tail -1)
test -n "$name"
curl -fSL "$base/$name" -o "$tmp/$name"
curl -fsSL "$base/$name.sha256" -o "$tmp/checksum"
hash=$(awk 'NR==1 {print $1}' "$tmp/checksum")
printf '%s  %s\n' "$hash" "$tmp/$name" | sha256sum -c -
python3 - "$tmp" "$name" "$arch" "$hash" <<'PY'
import sys,json,pathlib
d,n,a,h=sys.argv[1:]
p=pathlib.Path(d)
v=n.split("-")[2]
m={"schema_version":1,"image":{"id":"atdev/alpine-"+v,"name":"Alpine Linux Mini Root Filesystem","version":v,"distribution":"Alpine Linux","release":v,"architecture":a,"description":"Official Alpine minimal root filesystem","maintainer":"AtDev","license":"Mixed","tags":["alpine","linux","minimal",v],"rootfs":{"format":"tar.gz","size_bytes":(p/n).stat().st_size,"sha256":h,"download_url":"https://dl-cdn.alpinelinux.org/alpine/latest-stable/releases/"+a+"/"+n}}}
(p/"manifest.json").write_text(json.dumps(m))
PY
python3 publish.py "$tmp/manifest.json" "$tmp/$name"
