#!/usr/bin/env bash
set -Eeuo pipefail
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib/rootfs-archive.sh"
source "$SCRIPT_DIR/lib/github-release-artifacts.sh"
nelroot_require_rootfs_privilege
FAMILY="${1:-}"
ARCH_INPUT="${2:-x86_64}"
HUB_URL="${NELROOT_HUB_URL:-https://nelroot-image-hub-production.up.railway.app}"
case "$ARCH_INPUT" in
  x86_64|amd64) OCI_ARCH=amd64; NELROOT_ARCH=x86_64 ;;
  aarch64|arm64) OCI_ARCH=arm64; NELROOT_ARCH=aarch64 ;;
  *) echo "Unsupported architecture: $ARCH_INPUT (supported: x86_64, aarch64)" >&2; exit 2 ;;
esac
case "$FAMILY" in
  debian) IMAGE="docker.io/library/debian:13-slim"; IMAGE_ID="atdev/debian-13"; NAME="Debian GNU/Linux 13"; VERSION="13"; DESCRIPTION="Official Debian 13 slim OCI root filesystem normalized by NELRoot." ;;
  rocky) IMAGE="docker.io/library/rockylinux:10-minimal"; IMAGE_ID="atdev/rocky-linux-10"; NAME="Rocky Linux 10 Minimal"; VERSION="10"; DESCRIPTION="Official Rocky Linux 10 minimal OCI root filesystem normalized by NELRoot." ;;
  alma) IMAGE="docker.io/library/almalinux:10-minimal"; IMAGE_ID="atdev/almalinux-10"; NAME="AlmaLinux 10 Minimal"; VERSION="10"; DESCRIPTION="Official AlmaLinux 10 minimal OCI root filesystem normalized by NELRoot." ;;
  opensuse) IMAGE="docker.io/opensuse/leap:16.0"; IMAGE_ID="atdev/opensuse-leap-16.0"; NAME="openSUSE Leap 16.0"; VERSION="16.0"; DESCRIPTION="Official openSUSE Leap 16.0 OCI root filesystem normalized by NELRoot." ;;
  kali) IMAGE="docker.io/kalilinux/kali-rolling:latest"; IMAGE_ID="atdev/kali-rolling"; NAME="Kali Linux Rolling"; VERSION="rolling"; DESCRIPTION="Official Kali Linux rolling OCI root filesystem for authorized security education and defensive lab environments." ;;
  *) echo "Unknown OCI distribution family: $FAMILY"; echo "Choose: debian, rocky, alma, opensuse, kali."; exit 2 ;;
esac
if [[ -z "${NELROOT_HUB_PUBLISH_TOKEN:-}" || ${#NELROOT_HUB_PUBLISH_TOKEN} -lt 32 ]]; then
  echo "Set NELROOT_HUB_PUBLISH_TOKEN (32+ characters)." >&2; exit 1
fi
for cmd in curl sha256sum python3 skopeo umoci tar nelroot; do
  command -v "$cmd" >/dev/null 2>&1 || { echo "Missing command: $cmd" >&2; exit 1; }
done
WORK="$(mktemp -d "${TMPDIR:-/tmp}/nelroot-oci-${FAMILY}.XXXXXX")"
trap 'nelroot_remove_rootfs_tree "$WORK" 2>/dev/null || rm -rf "$WORK"' EXIT
mkdir -p "$WORK/oci"
echo "==> Copying $IMAGE for $OCI_ARCH into a local OCI layout..."
skopeo copy --override-arch "$OCI_ARCH" "docker://$IMAGE" "oci:$WORK/oci:rootfs"
echo "==> Unpacking OCI filesystem layers..."
ROOTFS="$WORK/rootfs"
nelroot_privileged umoci raw unpack --image "$WORK/oci:rootfs" "$ROOTFS"
[[ -d "$ROOTFS" ]] || { echo "OCI unpack did not produce a rootfs." >&2; exit 1; }
nelroot_pack_rootfs "$ROOTFS" "$WORK/rootfs.tar.gz"
ARCHIVE_SHA="$(sha256sum "$WORK/rootfs.tar.gz" | awk '{print $1}')"
export HUB_ARCHIVE_PATH="$WORK/rootfs.tar.gz" HUB_ARCHIVE_SHA256="$ARCHIVE_SHA"
export HUB_ARCHIVE_URL="https://hub.docker.com/r/${IMAGE#docker.io/}"
export HUB_MANIFEST_PATH="$WORK/manifest.json" HUB_IMAGE_ID="$IMAGE_ID"
export HUB_IMAGE_NAME="$NAME" HUB_IMAGE_VERSION="$VERSION" HUB_IMAGE_FAMILY="$FAMILY"
export HUB_IMAGE_ARCH="$NELROOT_ARCH" HUB_IMAGE_DESCRIPTION="$DESCRIPTION"
python3 - <<'PY'
import json, os
from pathlib import Path
archive = Path(os.environ["HUB_ARCHIVE_PATH"])
family = os.environ["HUB_IMAGE_FAMILY"]
version = os.environ["HUB_IMAGE_VERSION"]
manifest = {
    "schema_version": 1,
    "image": {
        "id": os.environ["HUB_IMAGE_ID"],
        "name": os.environ["HUB_IMAGE_NAME"],
        "version": version,
        "distribution": os.environ["HUB_IMAGE_NAME"].split()[0],
        "release": version,
        "architecture": os.environ["HUB_IMAGE_ARCH"],
        "description": os.environ["HUB_IMAGE_DESCRIPTION"],
        "maintainer": "AtDev",
        "license": "Mixed",
        "tags": [family, "linux", "oci", "rootfs", version, "minimal"],
        "rootfs": {
            "format": "tar.gz",
            "size_bytes": archive.stat().st_size,
            "sha256": os.environ["HUB_ARCHIVE_SHA256"],
            "download_url": os.environ["HUB_ARCHIVE_URL"],
        },
    },
}
Path(os.environ["HUB_MANIFEST_PATH"]).write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
PY
nelroot image hub-manifest-validate "$WORK/manifest.json"
nelroot_publish_github_release_artifact "$WORK/manifest.json" "$WORK/rootfs.tar.gz" "$HUB_URL" "$IMAGE_ID" "$NELROOT_ARCH" "$VERSION"
nelroot image hub-remote-search "$FAMILY" --hub "$HUB_URL" --architecture "$NELROOT_ARCH"
echo "Pull: nelroot image hub-pull $IMAGE_ID --hub $HUB_URL --architecture $NELROOT_ARCH"
