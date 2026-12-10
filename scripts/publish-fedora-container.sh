#!/usr/bin/env bash
set -Eeuo pipefail
# Official Fedora Container Base OCI archive publisher.
# Optional: FEDORA_VERSION, FEDORA_COMPOSE.
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib/rootfs-archive.sh"
source "$SCRIPT_DIR/lib/github-release-artifacts.sh"
nelroot_require_rootfs_privilege

HUB_URL="${NELROOT_HUB_URL:-https://nelroot-image-hub-production.up.railway.app}"
VERSION="${FEDORA_VERSION:-45}"
IMAGE_ID="atdev/fedora-$VERSION"
COMPOSE="${FEDORA_COMPOSE:-1.4}"
if [[ -z "${NELROOT_HUB_PUBLISH_TOKEN:-}" || ${#NELROOT_HUB_PUBLISH_TOKEN} -lt 32 ]]; then echo "Set NELROOT_HUB_PUBLISH_TOKEN (32+ chars)." >&2; exit 1; fi
[[ "$VERSION" =~ ^[0-9]+$ && "$COMPOSE" =~ ^[0-9]+([.][0-9]+)*$ ]] || { echo "Invalid Fedora version/compose" >&2; exit 2; }
case "${1:-x86_64}" in
 x86_64|amd64) ARCH=x86_64; NARCH=x86_64; TREE="fedora/linux/releases" ;;
 aarch64|arm64) ARCH=aarch64; NARCH=aarch64; TREE="fedora/linux/releases" ;;
 ppc64le) ARCH=ppc64le; NARCH=ppc64le; TREE="fedora-secondary/releases" ;;
 s390x) ARCH=s390x; NARCH=s390x; TREE="fedora-secondary/releases" ;;
 *) echo "Usage: $0 [x86_64|aarch64|ppc64le|s390x]" >&2; exit 2 ;;
esac
BASE="https://dl.fedoraproject.org/pub/$TREE/$VERSION/Container/$ARCH/images"
CHECKSUM="Fedora-Container-$VERSION-$COMPOSE-$ARCH-CHECKSUM"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/nelroot-fedora.XXXXXX")"
trap 'nelroot_remove_rootfs_tree "$WORK" 2>/dev/null || true' EXIT
for cmd in curl sha256sum awk tar xz python3 umoci nelroot; do command -v "$cmd" >/dev/null || { echo "Missing command: $cmd" >&2; exit 1; }; done
mkdir -p "$WORK/rootfs"
curl -fsSL --retry 3 "$BASE/$CHECKSUM" -o "$WORK/$CHECKSUM"

# Fedora's signed CHECKSUM file uses "SHA256 (filename) = digest".
# Parse the filename and digest independently so harmless whitespace or
# checksum-file formatting changes do not make the publisher miss the image.
readarray -t CHECKSUM_ENTRY < <(python3 - "$WORK/$CHECKSUM" <<'PY'
import re
import sys

for line in open(sys.argv[1], encoding="utf-8"):
    if "Fedora-Container-Base-Generic-" not in line or ".oci.tar.xz" not in line:
        continue
    filename = re.search(r"(Fedora-Container-Base-Generic-[^ )]+\.oci\.tar\.xz)", line)
    digest = re.search(r"\b([a-fA-F0-9]{64})\b", line)
    if filename and digest:
        print(filename.group(1))
        print(digest.group(1).lower())
        break
PY
)
NAME="${CHECKSUM_ENTRY[0]:-}"
HASH="${CHECKSUM_ENTRY[1]:-}"
[[ -n "$NAME" && "$HASH" =~ ^[[:xdigit:]]{64}$ ]] || {
  echo "Fedora CHECKSUM has no parseable Container Base OCI archive entry for $ARCH." >&2
  grep -E 'Fedora-Container-Base-Generic-.*oci\.tar\.xz' "$WORK/$CHECKSUM" >&2 || true
  exit 1
}
URL="$BASE/$NAME"
curl -fL --retry 3 "$URL" -o "$WORK/$NAME"
printf '%s  %s\n' "$HASH" "$WORK/$NAME" | sha256sum -c --status
# Fedora distributes an OCI image archive, not a plain rootfs tarball.
mkdir -p "$WORK/oci"
nelroot_extract_rootfs "$WORK/$NAME" "$WORK/oci" xz
# Fedora's OCI archive does not guarantee a "latest" tag. Discover the
# reference embedded in index.json and unpack the first available image tag.
readarray -t OCI_TAGS < <(umoci ls --layout "$WORK/oci")
OCI_TAG="${OCI_TAGS[0]:-}"
[[ -n "$OCI_TAG" ]] || {
  echo "Fedora OCI archive contains no image tags." >&2
  exit 1
}
echo "Unpacking Fedora OCI tag: $OCI_TAG"
# Extract the image layers directly into a rootfs directory. Fedora's archive
# only needs the filesystem; creating a full OCI runtime bundle is unnecessary.
# "umoci raw unpack" writes to the exact destination supplied here.
ROOTFS_DIR="$WORK/unpacked-rootfs"
nelroot_privileged umoci raw unpack --image "$WORK/oci:$OCI_TAG" "$ROOTFS_DIR"
[[ -d "$ROOTFS_DIR" ]] || {
  echo "umoci raw unpack did not create the rootfs at: $ROOTFS_DIR" >&2
  printf "OCI layout tags: %s\n" "${OCI_TAGS[*]}" >&2
  exit 1
}
nelroot_pack_rootfs "$ROOTFS_DIR" "$WORK/rootfs.tar.gz"
ROOT_HASH="$(sha256sum "$WORK/rootfs.tar.gz" | awk '{print $1}')"
export HUB_ARCHIVE_PATH="$WORK/rootfs.tar.gz" HUB_ARCHIVE_SHA256="$ROOT_HASH" HUB_ARCHIVE_URL="$URL" HUB_MANIFEST_PATH="$WORK/manifest.json"
export HUB_VERSION="$VERSION" HUB_COMPOSE="$COMPOSE" HUB_NARCH="$NARCH"
python3 - <<'PY'
import json, os
from pathlib import Path
p=Path(os.environ["HUB_ARCHIVE_PATH"]); v=os.environ["HUB_VERSION"]; c=os.environ["HUB_COMPOSE"]
m={"schema_version":1,"image":{"id":f"atdev/fedora-{v}","name":"Fedora Container Base","version":f"{v}.{c}","distribution":"Fedora Linux","release":v,"architecture":os.environ["HUB_NARCH"],"description":"Official Fedora Container Base OCI root filesystem normalized to tar.gz by NELRoot.","maintainer":"AtDev","license":"Mixed","tags":["fedora","linux","container-base",v,"minimal"],"rootfs":{"format":"tar.gz","size_bytes":p.stat().st_size,"sha256":os.environ["HUB_ARCHIVE_SHA256"],"download_url":os.environ["HUB_ARCHIVE_URL"]}}}
Path(os.environ["HUB_MANIFEST_PATH"]).write_text(json.dumps(m,indent=2)+"\n",encoding="utf-8")
PY
nelroot image hub-manifest-validate "$WORK/manifest.json"
nelroot_publish_github_release_artifact "$WORK/manifest.json" "$WORK/rootfs.tar.gz" "$HUB_URL" "$IMAGE_ID" "$NARCH" "$VERSION-$COMPOSE"
nelroot image hub-remote-search fedora --hub "$HUB_URL" --architecture "$NARCH"
echo "Pull: nelroot image hub-pull atdev/fedora-$VERSION --hub $HUB_URL --architecture $NARCH"
