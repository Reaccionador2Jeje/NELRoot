#!/usr/bin/env bash
set -Eeuo pipefail
readonly HUB_URL="${NELROOT_HUB_URL:-https://nelroot-image-hub-production.up.railway.app}"
ALPINE_VERSION="${ALPINE_VERSION:-3.24.4}"
readonly UBUNTU_ID="atdev/ubuntu-24.04.5"
readonly ALPINE_ID="atdev/alpine-${ALPINE_VERSION}"
VOID_RELEASE_DATE="${VOID_RELEASE_DATE:-20250202}"
FEDORA_VERSION="${FEDORA_VERSION:-45}"
FEDORA_COMPOSE="${FEDORA_COMPOSE:-1.4}"
readonly WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/nelroot-publish-all.XXXXXX")"
trap 'rm -rf "$WORK_DIR"' EXIT
ONLY="all"
LIST=0
while (($#)); do
  case "$1" in
    --list) LIST=1; shift ;;
    --only) [[ $# -ge 2 ]] || { echo "ERROR: --only requires a distro name." >&2; exit 2; }; ONLY="$2"; shift 2 ;;
    *) echo "Usage: $0 [--list] [--only all|ubuntu|alpine|arch|void|fedora|debian|rocky|alma|opensuse|kali|others]" >&2; exit 2 ;;
  esac
done
case "$ONLY" in
  all|ubuntu|alpine|arch|void|fedora|debian|rocky|alma|opensuse|kali|others) ;;
  *) echo "ERROR: unknown distro selection: $ONLY" >&2; exit 2 ;;
esac
if (( LIST )); then
  cat <<EOF
Ubuntu Base 24.04.5: x86_64, aarch64, arm, ppc64le, riscv64, s390x
Alpine Mini Rootfs ${ALPINE_VERSION}: x86_64, aarch64, armv7, riscv64
Arch Linux Bootstrap (rolling): x86_64
Void Linux ROOTFS ${VOID_RELEASE_DATE} (glibc): x86_64, aarch64, armv7
Fedora Container Base ${FEDORA_VERSION}.${FEDORA_COMPOSE}: x86_64, aarch64, ppc64le, s390x
Debian GNU/Linux 13 slim OCI: x86_64, aarch64
Rocky Linux 10 minimal OCI: x86_64, aarch64
AlmaLinux 10 minimal OCI: x86_64, aarch64
openSUSE Leap 16.0 OCI: x86_64, aarch64
Kali Linux rolling OCI: x86_64, aarch64
EOF
  exit 0
fi
if [[ -z "${NELROOT_HUB_PUBLISH_TOKEN:-}" || ${#NELROOT_HUB_PUBLISH_TOKEN} -lt 32 ]]; then
  echo "ERROR: export NELROOT_HUB_PUBLISH_TOKEN (32+ characters)." >&2; exit 1
fi
for cmd in curl python3 nelroot; do command -v "$cmd" >/dev/null 2>&1 || { echo "ERROR: required command not found: $cmd" >&2; exit 1; }; done
already_published() {
  local image_id="$1" architecture="$2" catalog_file="$WORK_DIR/catalog.json" result
  curl --fail --location --silent --show-error --retry 3 --proto '=https' --proto-redir '=https' "$HUB_URL/v1/catalog" -o "$catalog_file" || return 2
  result="$(python3 - "$catalog_file" "$image_id" "$architecture" <<'PY'
import json, sys
with open(sys.argv[1], encoding="utf-8") as stream:
    catalog = json.load(stream)
print("yes" if any(isinstance(item, dict) and item.get("id") == sys.argv[2] and item.get("architecture") == sys.argv[3] for item in catalog.get("images", [])) else "no")
PY
)" || return 2
  [[ "$result" == yes ]] && return 0
  return 1
}
published=0 skipped=0 failed=0
publish_one() {
  local family="$1" image_id="$2" arch="$3" publisher="$4" publisher_arch="$5"
  if [[ "$ONLY" != all && "$ONLY" != "$family" ]] && ! { [[ "$ONLY" == others ]] && [[ "$family" != ubuntu ]]; }; then return 0; fi
  echo
  echo "===== $image_id [$arch] ====="
  local status=0
  if already_published "$image_id" "$arch"; then echo "SKIP: already present in public catalog."; ((skipped+=1)); return 0; else status=$?; fi
  if (( status != 1 )); then echo "ERROR: catalog could not be checked safely; refusing to publish." >&2; ((failed+=1)); return 0; fi
  if [[ "$family" == ubuntu ]]; then
    if bash "$publisher" "$publisher_arch"; then ((published+=1)); else ((failed+=1)); fi
  else
    local publish_status=0
    case "$family" in
      alpine) ALPINE_VERSION="$ALPINE_VERSION" bash "$publisher" "$publisher_arch" || publish_status=$? ;;
      arch) bash "$publisher" || publish_status=$? ;;
      void) VOID_RELEASE_DATE="$VOID_RELEASE_DATE" VOID_LIBC=glibc bash "$publisher" "$publisher_arch" || publish_status=$? ;;
      fedora) FEDORA_VERSION="$FEDORA_VERSION" FEDORA_COMPOSE="$FEDORA_COMPOSE" bash "$publisher" "$publisher_arch" || publish_status=$? ;;
      debian|rocky|alma|opensuse|kali) bash "$publisher" "$family" "$publisher_arch" || publish_status=$? ;;
      *) echo "ERROR: unknown publisher family: $family" >&2; publish_status=2 ;;
    esac
    if (( publish_status == 0 )); then ((published+=1)); else ((failed+=1)); fi
  fi
}
echo "NELRoot Image Hub: $HUB_URL"
echo "Selected family: $ONLY"
echo "Existing catalog entries are skipped; publishing is sequential."
publish_one ubuntu "$UBUNTU_ID" x86_64 scripts/publish-ubuntu-base.sh amd64
publish_one ubuntu "$UBUNTU_ID" aarch64 scripts/publish-ubuntu-base.sh arm64
publish_one ubuntu "$UBUNTU_ID" arm scripts/publish-ubuntu-base.sh armhf
publish_one ubuntu "$UBUNTU_ID" ppc64le scripts/publish-ubuntu-base.sh ppc64el
publish_one ubuntu "$UBUNTU_ID" riscv64 scripts/publish-ubuntu-base.sh riscv64
publish_one ubuntu "$UBUNTU_ID" s390x scripts/publish-ubuntu-base.sh s390x
publish_one alpine "$ALPINE_ID" x86_64 scripts/publish-alpine-minirootfs.sh x86_64
publish_one alpine "$ALPINE_ID" aarch64 scripts/publish-alpine-minirootfs.sh aarch64
publish_one alpine "$ALPINE_ID" armv7 scripts/publish-alpine-minirootfs.sh armv7
publish_one alpine "$ALPINE_ID" riscv64 scripts/publish-alpine-minirootfs.sh riscv64
publish_one arch atdev/archlinux-bootstrap x86_64 scripts/publish-archlinux-bootstrap.sh ""
publish_one void "atdev/void-${VOID_RELEASE_DATE}-glibc" x86_64 scripts/publish-void-rootfs.sh x86_64
publish_one void "atdev/void-${VOID_RELEASE_DATE}-glibc" aarch64 scripts/publish-void-rootfs.sh aarch64
publish_one void "atdev/void-${VOID_RELEASE_DATE}-glibc" armv7 scripts/publish-void-rootfs.sh armv7l
publish_one fedora "atdev/fedora-${FEDORA_VERSION}" x86_64 scripts/publish-fedora-container.sh x86_64
publish_one fedora "atdev/fedora-${FEDORA_VERSION}" aarch64 scripts/publish-fedora-container.sh aarch64
publish_one fedora "atdev/fedora-${FEDORA_VERSION}" ppc64le scripts/publish-fedora-container.sh ppc64le
publish_one fedora "atdev/fedora-${FEDORA_VERSION}" s390x scripts/publish-fedora-container.sh s390x
for family in debian rocky alma opensuse; do
  case "$family" in
    debian) id=atdev/debian-13 ;;
    rocky) id=atdev/rocky-linux-10 ;;
    alma) id=atdev/almalinux-10 ;;
    opensuse) id=atdev/opensuse-leap-16.0 ;;
    kali) id=atdev/kali-rolling ;;
  esac
  publish_one "$family" "$id" x86_64 scripts/publish-oci-distro.sh x86_64
  publish_one "$family" "$id" aarch64 scripts/publish-oci-distro.sh aarch64
done
if [[ "$ONLY" == kali ]]; then
  publish_one kali atdev/kali-rolling x86_64 scripts/publish-oci-distro.sh x86_64
  publish_one kali atdev/kali-rolling aarch64 scripts/publish-oci-distro.sh aarch64
fi
echo
echo "================ NELRoot Image Hub summary ================"
echo "Published: $published"
echo "Skipped:   $skipped"
echo "Failed:    $failed"
echo "==========================================================="
(( failed == 0 )) || exit 1
echo "All selected NELRoot image variants are present in the Hub catalog."
echo "Search: nelroot image hub-remote-search linux --hub $HUB_URL"
