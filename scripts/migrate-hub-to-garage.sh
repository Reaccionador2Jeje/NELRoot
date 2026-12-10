#!/usr/bin/env bash
# Copy every published image from an existing NELRoot Hub into a new
# Garage-backed Hub. Run this against a staging target before switching DNS.
set -Eeuo pipefail

SOURCE_HUB="${NELROOT_HUB_SOURCE_URL:-https://nelroot-image-hub-production.up.railway.app}"
TARGET_HUB="${NELROOT_HUB_TARGET_URL:-}"
: "${NELROOT_HUB_PUBLISH_TOKEN:?Set NELROOT_HUB_PUBLISH_TOKEN for the target Hub}"
if [[ -z "$TARGET_HUB" ]]; then
  echo "Set NELROOT_HUB_TARGET_URL to the new Garage-backed Hub URL." >&2
  exit 2
fi
for cmd in curl python3 sha256sum stat nelroot; do
  command -v "$cmd" >/dev/null || { echo "Missing command: $cmd" >&2; exit 1; }
done
[[ "$SOURCE_HUB" == https://* && "$TARGET_HUB" == https://* ]] || {
  echo "Source and target Hub URLs must use HTTPS." >&2
  exit 2
}
[[ "$SOURCE_HUB" != "$TARGET_HUB" ]] || {
  echo "Source and target must differ. Migrate to a staging Hub before cutover." >&2
  exit 2
}

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/nelroot-garage-migration.XXXXXX")"
trap 'rm -rf "$WORK_DIR"' EXIT
curl --fail --silent --show-error --retry 3 --proto '=https' --proto-redir '=https' \
  "$SOURCE_HUB/v1/catalog" -o "$WORK_DIR/catalog.json"
curl --fail --silent --show-error --retry 3 --proto '=https' --proto-redir '=https' \
  "$TARGET_HUB/v1/catalog" -o "$WORK_DIR/target-catalog.json"

python3 - "$WORK_DIR/catalog.json" > "$WORK_DIR/entries.tsv" <<'PY'
import json
import sys

catalog = json.load(open(sys.argv[1], encoding="utf-8"))
if catalog.get("schema_version") != 1 or not isinstance(catalog.get("images"), list):
    raise SystemExit("Unsupported or invalid source Hub catalog")
for entry in catalog["images"]:
    fields = (entry.get("id"), entry.get("architecture"), entry.get("manifest_url"))
    if not all(isinstance(value, str) and value for value in fields):
        raise SystemExit("Catalog contains an entry with missing migration metadata")
    if not fields[2].startswith("https://"):
        raise SystemExit(f"Refusing non-HTTPS manifest URL for {fields[0]}")
    print("\t".join(fields))
PY

TOTAL="$(wc -l < "$WORK_DIR/entries.tsv" | tr -d ' ')"
if [[ "$TOTAL" == "0" ]]; then
  echo "The source Hub catalog is empty; nothing to migrate."
  exit 0
fi

echo "Migrating $TOTAL published image variants:"
PUBLISHED=0
while IFS=$'\t' read -r IMAGE_ID ARCH MANIFEST_URL; do
  [[ -n "$IMAGE_ID" ]] || continue
  echo "==> $IMAGE_ID ($ARCH)"
  if python3 - "$WORK_DIR/target-catalog.json" "$IMAGE_ID" "$ARCH" <<'PY'
import json
import sys
catalog = json.load(open(sys.argv[1], encoding="utf-8"))
exists = any(item.get("id") == sys.argv[2] and item.get("architecture") == sys.argv[3]
             for item in catalog.get("images", []))
raise SystemExit(0 if exists else 1)
PY
  then
    echo "    already present in target catalog; skipping"
    continue
  fi
  INDEX="$PUBLISHED"
  MANIFEST="$WORK_DIR/manifest-$INDEX.json"
  ARCHIVE="$WORK_DIR/rootfs-$INDEX.tar.gz"

  curl --fail --silent --show-error --retry 3 --proto '=https' --proto-redir '=https' \
    "$MANIFEST_URL" -o "$MANIFEST"
  nelroot image hub-manifest-validate "$MANIFEST"

  readarray -t ROOTFS_META < <(python3 - "$MANIFEST" <<'PY'
import json
import sys

manifest = json.load(open(sys.argv[1], encoding="utf-8"))
rootfs = manifest["image"]["rootfs"]
url, digest, size = rootfs.get("download_url"), rootfs.get("sha256"), rootfs.get("size_bytes")
if not isinstance(url, str) or not url.startswith("https://"):
    raise SystemExit("Refusing non-HTTPS rootfs URL")
if not isinstance(digest, str) or len(digest) != 64:
    raise SystemExit("Manifest has an invalid SHA-256")
if not isinstance(size, int) or size <= 0:
    raise SystemExit("Manifest has an invalid rootfs size")
print(url)
print(digest)
print(size)
PY
)
  ROOTFS_URL="${ROOTFS_META[0]}"
  EXPECTED_SHA="${ROOTFS_META[1]}"
  EXPECTED_SIZE="${ROOTFS_META[2]}"

  curl --fail --location --silent --show-error --retry 3 \
    --proto '=https' --proto-redir '=https' "$ROOTFS_URL" -o "$ARCHIVE"
  ACTUAL_SHA="$(sha256sum "$ARCHIVE" | awk '{print $1}')"
  ACTUAL_SIZE="$(stat -c '%s' "$ARCHIVE")"
  [[ "$ACTUAL_SHA" == "$EXPECTED_SHA" ]] || {
    echo "SHA-256 mismatch while migrating $IMAGE_ID ($ARCH)." >&2
    exit 1
  }
  [[ "$ACTUAL_SIZE" == "$EXPECTED_SIZE" ]] || {
    echo "Size mismatch while migrating $IMAGE_ID ($ARCH)." >&2
    exit 1
  }

  NELROOT_HUB_PUBLISH_TOKEN="$NELROOT_HUB_PUBLISH_TOKEN" \
    nelroot image hub-publish "$MANIFEST" "$ARCHIVE" --hub "$TARGET_HUB"
  curl --fail --silent --show-error --retry 3 --proto '=https' --proto-redir '=https' \
    "$TARGET_HUB/v1/catalog" -o "$WORK_DIR/target-catalog.json"
  PUBLISHED=$((PUBLISHED + 1))
done < "$WORK_DIR/entries.tsv"

echo "Migration complete: $PUBLISHED image variants copied to $TARGET_HUB."
echo "Keep the old Hub available until the new catalog and sample image pulls are verified."
