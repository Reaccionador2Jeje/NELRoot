# NELRoot distribution catalog

NELRoot publishes root filesystem images to its first-party Image Hub. These
are command-line environments, not bootable installation ISOs or desktop
installations. A publisher being implemented does not mean its image has
already been uploaded to the live catalog.

## Official image families

| Family | Image ID | Upstream source | Architectures |
|---|---|---|---|
| Ubuntu | atdev/ubuntu-24.04.5 | Ubuntu Base | x86_64, aarch64, arm, ppc64le, riscv64, s390x |
| Alpine | atdev/alpine-3.24.4 | Alpine Mini Rootfs | x86_64, aarch64, armv7, riscv64 |
| Arch | atdev/archlinux-bootstrap | Arch bootstrap | x86_64 |
| Void | atdev/void-20250202-glibc | Void ROOTFS | x86_64, aarch64, armv7 |
| Fedora | atdev/fedora-45 | Fedora Container Base | x86_64, aarch64, ppc64le, s390x |
| Debian | atdev/debian-13 | Official Debian OCI image | x86_64, aarch64 |
| Rocky Linux | atdev/rocky-linux-10 | Official Rocky Linux OCI image | x86_64, aarch64 |
| AlmaLinux | atdev/almalinux-10 | Official AlmaLinux OCI image | x86_64, aarch64 |
| openSUSE Leap | atdev/opensuse-leap-16.0 | Official openSUSE OCI image | x86_64, aarch64 |
| Kali Linux | atdev/kali-rolling | Official Kali OCI image | x86_64, aarch64 |

## Publishing OCI-based distributions

The generic OCI publisher uses Skopeo to copy an upstream image into a local
OCI layout, then umoci to unpack its filesystem. NELRoot normalizes that
filesystem into a gzip tar archive, creates a schema-v1 manifest, validates
the manifest, and publishes it through the existing Hub upload path.

Supported OCI publisher families are Debian, Rocky Linux, AlmaLinux,
openSUSE Leap and Kali Linux. For example:

    export NELROOT_HUB_PUBLISH_TOKEN='...'
    bash scripts/publish-oci-distro.sh debian x86_64
    bash scripts/publish-oci-distro.sh debian aarch64
    unset NELROOT_HUB_PUBLISH_TOKEN

Run the publish-distros GitHub Actions workflow to publish a selected family
or the complete configured catalog. Existing image/architecture pairs are
checked against the live catalog and skipped.

## Runtime compatibility

Publishing a root filesystem does not imply that every binary in it can run on
every host. Native execution requires a compatible CPU architecture, ABI,
dynamic loader, kernel interfaces and available host-kernel features. NELRoot's
current native chroot path uses the host Linux kernel; namespace availability
and isolation guarantees vary by host. The image registry is not a substitute
for runtime capability checks or a security boundary.
