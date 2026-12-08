#!/usr/bin/env bash
# Publish a verified NELRoot rootfs archive as an official GitHub Release asset.
# The Image Hub receives metadata only; binaries are downloaded directly from GitHub.
set -Eeuo pipefail

nelroot_publish_github_release_artifact() {
  local manifest_path="$1"
  local archive_path="$2"
  local hub_url="$3"
  local image_id="$4"
  local architecture="$5"
  local version="$6"
  local repository="${NELROOT_GITHUB_REPOSITORY:-Reaccionador2Jeje/NELRoot}"

  : "${NELROOT_HUB_PUBLISH_TOKEN:?Set NELROOT_HUB_PUBLISH_TOKEN}"
  : "${GH_TOKEN:?Set GH_TOKEN or GITHUB_TOKEN for GitHub Release publishing}"
  command -v gh >/dev/null || { echo "Missing command: gh" >&2; return 1; }
  command -v curl >/dev/null || { echo "Missing command: curl" >&2; return 1; }
  command -v python3 >/dev/null || { echo "Missing command: python3" >&2; return 1; }

  local slug tag asset_name asset_url
  slug="$(printf '%s' "$image_id" | tr '[:upper:]' '[:lower:]' | sed -E 's/[^a-z0-9-]+/-/g; s/^-+|-+$//g')"
  tag="nelroot-image-${slug}-${architecture}-${version}"
  asset_name="${slug}-${architecture}-${version}.tar.gz"

  # Verify the release exists, creating a metadata-only release if necessary.
  if ! gh release view "$tag" --repo "$repository" >/dev/null 2>&1; then
    gh release create "$tag" --repo "$repository" \
      --title "NELRoot image: $image_id ($architecture)" \
      --notes "Official NELRoot root filesystem artifact. SHA-256 is recorded in the NELRoot Image Hub manifest."
  fi

  gh release upload "$tag" "$archive_path#$asset_name" \
    --repo "$repository" --clobber

  asset_url="https://github.com/$repository/releases/download/$tag/$asset_name"
  python3 - "$manifest_path" "$asset_url" <<'PY'
import json
import sys
from pathlib import Path

path = Path(sys.argv[1])
manifest = json.loads(path.read_text(encoding="utf-8"))
manifest["image"]["rootfs"]["download_url"] = sys.argv[2]
path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
PY

  curl --fail --silent --show-error \
    --retry 3 --proto '=https' --proto-redir '=https' \
    -X POST "$hub_url/v1/manifests" \
    -H "Authorization: Bearer $NELROOT_HUB_PUBLISH_TOKEN" \
    -H "Content-Type: application/json" \
    --data-binary "@$manifest_path"
}
