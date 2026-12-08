#!/usr/bin/env bash
set -Eeuo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib/rootfs-archive.sh"
nelroot_require_rootfs_privilege

WORK="$(mktemp -d "${TMPDIR:-/tmp}/nelroot-rootfs-test.XXXXXX")"
cleanup() {
    nelroot_remove_rootfs_tree "$WORK" 2>/dev/null || true
}
trap cleanup EXIT

mkdir -p "$WORK/source/root/locked"
printf 'permission regression test\n' > "$WORK/source/root/locked/secret"
ln -s /usr/bin/env "$WORK/source/root/env"
chmod 000 "$WORK/source/root/locked/secret"
chmod 000 "$WORK/source/root/locked"
chmod 000 "$WORK/source/root"

# Build a fixture with restrictive metadata, then exercise the exact shared
# extraction/packing path used by Arch, Void and Fedora publishers.
nelroot_privileged tar -cf "$WORK/input.tar" -C "$WORK/source" root
mkdir "$WORK/extract"
nelroot_extract_rootfs "$WORK/input.tar" "$WORK/extract" tar

nelroot_privileged test -f "$WORK/extract/root/locked/secret"
nelroot_privileged test -L "$WORK/extract/root/env"
nelroot_pack_rootfs "$WORK/extract/root" "$WORK/normalized.tar.gz"
tar -tzf "$WORK/normalized.tar.gz" >/dev/null

echo "PASS: mode-000 files/directories and symlinks extract and normalize successfully."
