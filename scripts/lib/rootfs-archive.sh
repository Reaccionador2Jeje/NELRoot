#!/usr/bin/env bash
# Shared privileged extraction/packaging for official distro root filesystems.
# Distro archives may contain mode-000 files/directories, root ownership, ACLs,
# SELinux labels and xattrs that an unprivileged runner cannot restore/read.

NELROOT_PRIVILEGE=()

nelroot_require_rootfs_privilege() {
    if (( EUID == 0 )); then
        NELROOT_PRIVILEGE=()
        return 0
    fi

    if command -v sudo >/dev/null 2>&1 && sudo -n true >/dev/null 2>&1; then
        NELROOT_PRIVILEGE=(sudo)
        return 0
    fi

    echo "ERROR: rootfs extraction needs root privileges (run as root or configure passwordless sudo)." >&2
    return 1
}

nelroot_privileged() {
    "${NELROOT_PRIVILEGE[@]}" "$@"
}

nelroot_extract_rootfs() {
    local archive="$1"
    local destination="$2"
    local format="$3"
    local options=(
        --no-same-owner
        --no-same-permissions
        --no-acls
        --no-xattrs
        --no-selinux
        --warning=no-unknown-keyword
        --delay-directory-restore
    )

    case "$format" in
        tar)
            nelroot_privileged tar "${options[@]}" -xf "$archive" -C "$destination"
            ;;
        gz)
            nelroot_privileged tar "${options[@]}" -xzf "$archive" -C "$destination"
            ;;
        xz)
            nelroot_privileged tar "${options[@]}" -xJf "$archive" -C "$destination"
            ;;
        zstd)
            nelroot_privileged tar --zstd "${options[@]}" -xf "$archive" -C "$destination"
            ;;
        *)
            echo "ERROR: unsupported rootfs archive format: $format" >&2
            return 2
            ;;
    esac
}

nelroot_pack_rootfs() {
    local root="$1"
    local output="$2"
    nelroot_privileged tar --numeric-owner --owner=0 --group=0 -czf "$output" -C "$root" .
}

nelroot_remove_rootfs_tree() {
    local path="$1"
    [[ -n "$path" && "$path" != "/" && -d "$path" ]] || return 0
    nelroot_privileged rm -rf -- "$path"
}
