# Termux ARM64 preview

This opt-in launcher runs trusted native ELF programs as the current user. The image can read and modify files accessible to Termux and use its network. There is no sandbox, UID emulation, chroot, guest network, session supervisor or guest resource enforcement. Keep your existing distro installation. Never use this runner to test untrusted software.

## Check the build

Extract the package into the private Termux home directory. From the extracted nelroot-arm64 directory, run the following once.

```sh
sha256sum -c SHA256SUMS
install -m755 nelroot "$PREFIX/bin/nelroot-preview"
nelroot-preview env import armtest probe.tar.gz
nelroot-preview env termux armtest --check -- probe
nelroot-preview env termux armtest --trust -- probe
```

The bundled static test app prints a greeting with your real UID. It checks basic execution separately from the Hub and dynamic Linux libraries. It is not a distro. To repeat the test, skip import.

## Run a trusted image

Use a matching ARM64 image. Replace the example if the Hub has no matching entry. A local gzip tar archive can also be imported with env import.

```sh
nelroot-preview env create debtest atdev/debian-13
nelroot-preview env termux debtest --check
nelroot-preview env termux debtest --trust -- cat @/etc/os-release
nelroot-preview env termux debtest --trust
```

The check verifies the selected ELF and its interpreter, without executing either. It cannot guarantee all shared libraries or kernel features are present. Default shell is /bin/sh -i. Only use --trust after verifying the source. Use exit to leave the shell.

The launcher selects static ELF directly or calls the image loader with library directories and --argv0. Use a recent glibc (2.33+) or compatible musl loader. The temporary PATH forwards bare command names through NELRoot using the same loader. Start in the image root, use relative paths or "$NELROOT_ROOT/etc/os-release". Existing arguments beginning with @/ are resolved against the image by the launcher. Shell builtins, redirects, hardcoded absolute paths and direct exec calls still use the host filesystem. The persistent HOME is stored alongside the image in termux-home. Commands can access other files outside the image. Avoid apt, system installation, privileged programs and background jobs. The temporary dispatch directory disappears when the foreground command exits.

Android restrictions, filesystem execution policy, loader compatibility and device page size may prevent execution. Use private Termux storage. Keep the standard Linux env shell and env exec commands for Linux namespaces.
