#!/usr/bin/env bash
# Publish an already verified NELRoot rootfs archive directly to the Image Hub.
# The Hub stores artifacts and metadata in its configured Garage bucket.
set -Eeuo pipefail

nelroot_publish_github_release_artifact() {
  local manifest_path="$1"
  local archive_path="$2"
  local hub_url="$3"

  : "${NELROOT_HUB_PUBLISH_TOKEN:?Set NELROOT_HUB_PUBLISH_TOKEN}"
  command -v nelroot >/dev/null || { echo "Missing command: nelroot" >&2; return 1; }

  # hub-publish verifies the archive's size and SHA-256, uploads the immutable
  # artifact to the Hub (Garage-backed in production), then publishes metadata.
  nelroot image hub-publish "$manifest_path" "$archive_path" --hub "$hub_url"
}
