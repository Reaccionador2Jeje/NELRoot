#!/usr/bin/env bash
# Run from the repository root with the NDK LLVM bin directory on PATH.
set -euo pipefail
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/probe/bin" "$tmp/nelroot-arm64" dist
out=$tmp/nelroot-arm64
llvm-strip -o "$out/nelroot" target/aarch64-linux-android/release/nelroot
chmod 755 "$out/nelroot"
aarch64-linux-android24-clang -x c - -static -Os -s -Wl,-z,max-page-size=16384 -o "$tmp/probe/bin/probe" <<'C'
#include <stdio.h>
#include <unistd.h>
int main(void) {
    printf("NELRoot ARM64 OK (uid=%u)\n", (unsigned)getuid());
    return 0;
}
C
tar -C "$tmp/probe" -czf "$out/probe.tar.gz" bin
cp docs/termux-elf.md "$out/README.md"
cp docs/debian-vm.md "$out/DEBIAN.md"
(cd "$out" && sha256sum nelroot probe.tar.gz > SHA256SUMS)
tar -C "$tmp" -czf dist/nelroot-termux-arm64.tar.gz nelroot-arm64
sha256sum dist/nelroot-termux-arm64.tar.gz
