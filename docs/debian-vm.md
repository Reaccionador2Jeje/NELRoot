# Debian 13 on Termux without PRoot

The Debian backend runs a real ARM64 Linux guest under QEMU TCG. UID 0 belongs to Debian only. Android stays unrooted. TCG is software emulation and booting can take minutes. For a 4 GB phone start with 768 MiB and two emulated cores. Keep Termux in the foreground. Leave several GB of free space for the OS and package upgrades.

## Install

Run in regular ARM64 Termux. Extract the ARM64 preview archive under your private home directory and install the enclosed CLI.

```sh
pkg install qemu-system-aarch64-headless qemu-utils xorriso
cd ~/nelroot-arm64
sha256sum -c SHA256SUMS
install -m755 nelroot "$PREFIX/bin/nelroot-preview"
nelroot-preview env debian doctor
nelroot-preview env debian create debian
nelroot-preview env debian boot debian
```

The pinned Debian 13 genericcloud download is about 324 MiB. Creation verifies SHA-256, expands the qcow2 disk to 8 GiB virtual size and creates a NoCloud ISO. The disk grows as data is written. Use --disk-gb at creation to choose 4–64 GiB. For offline import, pass --image PATH to create with the exact release printed by doctor. UEFI is normally supplied by qemu-common. NELROOT_UEFI overrides its location. Store NELROOT_HOME on a private Unix filesystem, never on shared Android storage.

Wait for the root@nelroot serial prompt. Initial cloud-init messages can appear after the prompt. A temporary login prompt and firmware graphics warnings may appear during startup. Do not log in manually. There is no default password. The local console automatically starts root Bash. Anyone with access to this terminal has guest root. No SSH port is forwarded.

## In Debian

```sh
id
cat /etc/os-release
df -h /
nelroot-apt hello
hello
apt install nano
poweroff
```

Use poweroff to close the VM cleanly. Exiting the shell restarts the local console. Reopen with env debian boot debian. Use env debian info debian while stopped. Never start two copies against the same disk. The initial image is pinned, so run apt update and apt upgrade before relying on it for regular work.

## Networking and package fallback

QEMU user networking provides outbound access, without incoming listeners. Use --offline to omit the network device, or --memory-mb 512 --cpus 1 for a smaller guest. If DHCP works but name resolution fails, inspect ip route and resolvectl status. The guest helper accepts nelroot-apt --dns IP_ADDRESS hello for an explicitly chosen DNS resolver on the active interface. This setting lasts until reboot or interface reset.

If only Termux has working downloads, shut down Debian and create a partial mirror in Termux.

```sh
cd ~
nelroot-preview env debian disc packages.iso hello
nelroot-preview env debian boot debian --packages-iso "$HOME/packages.iso"
```

Then run `nelroot-apt --disc hello` inside Debian. The helper mounts the read-only ISO, uses a temporary APT source, and checks Debian's signed InRelease metadata through the guest archive keyring. The host fetches the ARM64 trixie main index and checks SHA-256 for the requested packages. This command does not resolve dependencies automatically. Include additional missing package names when creating a new ISO. The partial mirror excludes updates and security suites, so use the normal online sources for upgrades. Only attach trusted ISOs.

## Boundaries

The guest sees a private disk, a read-only bootstrap ISO and optionally one explicit read-only package ISO. No host directories, USB passthrough or network forwards are configured. QEMU is a host process with Termux permissions. The VM is separate from native NELRoot environments, PRoot distributions and the unisolated env termux --trust launcher. It never mounts or migrates their files. Back up the stopped disk and seed together from NELROOT_HOME/debian-vms/NAME (default ~/.nelroot/debian-vms/NAME). No host root, KVM or Android modifications are needed.

## Experimental multi-distribution profiles

Install curl alongside the QEMU dependencies. The env debian alias and existing disks still work. Names are independent of the distribution. The default remains Debian 13.

```sh
pkg install curl
nelroot-preview env vm catalog
nelroot-preview env vm create work --distro ubuntu
nelroot-preview env vm list
nelroot-preview env vm boot work
```

Additional ARM64 profiles are ubuntu (24.04 LTS), fedora (45), rocky (9.9) and centos (Stream 10). Each uses its own verified qcow2 and a NoCloud serial console. New profiles require device boot validation. Use apt on Ubuntu and dnf on the RPM distributions. The nelroot-apt helper and partial Debian package discs are Debian only. A disk already larger than the requested capacity is never shrunk. If a dated URL expires, --image accepts the exact file matching the catalog hash.
