//! Debian full-system backend. No Termux directories are exported to the VM.
use super::*;
#[path = "debian/catalog.rs"]
mod catalog;
#[path = "debian/disc.rs"]
mod disc;
use sha2::{Digest, Sha256};
use std::{io, os::unix::process::CommandExt, process::Stdio};

const IMAGE: &str = "https://cloud.debian.org/images/cloud/trixie/20261217-2695/debian-13-genericcloud-arm64-20261217-2695.qcow2";
const HASH: &str = "8027754de5a5838fbc511e142a4f9727e9477e77e61c531e52e29d6276c34ea9";
const QEMU: &str = "qemu-system-aarch64";
const USER_DATA: &str = include_str!("debian/user-data");

#[derive(Debug, Subcommand)]
pub(in crate::cli) enum Operation {
    /// Verify QEMU, user networking, xorriso and UEFI availability.
    Doctor,
    /// Show available ARM64 profiles and checksums.
    Catalog,
    /// List persistent VMs.
    List,
    /// Download selected Debian main packages and signed metadata on the host.
    Disc {
        output: PathBuf,
        /// Include all needed dependency names. APT checks signatures inside Debian.
        #[arg(required = true)]
        packages: Vec<String>,
    },
    /// Create a persistent ARM64 disk from a pinned cloud image.
    Create {
        name: String,
        #[arg(long, default_value = "debian")]
        distro: String,
        /// Use a local copy of the exact pinned qcow2 instead of downloading it.
        #[arg(long)]
        image: Option<PathBuf>,
        /// Sparse virtual disk size in GiB.
        #[arg(long,default_value_t=8,value_parser=clap::value_parser!(u32).range(4..=64))]
        disk_gb: u32,
    },
    /// Open the VM serial console. Run poweroff inside Debian to finish.
    Boot {
        name: String,
        #[arg(long,default_value_t=768,value_parser=clap::value_parser!(u32).range(512..=4096))]
        memory_mb: u32,
        #[arg(long,default_value_t=2,value_parser=clap::value_parser!(u32).range(1..=4))]
        cpus: u32,
        /// Disconnect the virtual network adapter.
        #[arg(long)]
        offline: bool,
        /// Attach a read-only ISO as /dev/vdc for offline Debian packages.
        #[arg(long)]
        packages_iso: Option<PathBuf>,
    },
    /// Show the VM path and virtual disk metadata.
    Info { name: String },
}

fn firmware() -> Result<PathBuf> {
    if let Some(p) = env::var_os("NELROOT_UEFI") {
        let p = PathBuf::from(p);
        if !p.is_file() {
            return Err("NELROOT_UEFI must point to an ARM64 UEFI firmware file".into());
        }
        return Ok(p.canonicalize()?);
    }
    let prefix = env::var_os("PREFIX")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/usr"));
    for suffix in [
        "share/qemu/edk2-aarch64-code.fd",
        "share/qemu-efi-aarch64/QEMU_EFI.fd",
        "share/AAVMF/AAVMF_CODE.fd",
    ] {
        let p = prefix.join(suffix);
        if p.is_file() {
            return Ok(p.canonicalize()?);
        }
    }
    Err("ARM64 firmware missing. Install qemu-common or set NELROOT_UEFI to your ARM64 QEMU firmware".into())
}

fn check(exe: &str, flag: &str) -> Result<String> {
    let out=Command::new(exe).arg(flag).output().map_err(|e|format!("cannot run {exe}: {e}. Termux: pkg install qemu-system-aarch64-headless qemu-utils xorriso"))?;
    if !out.status.success() {
        return Err(format!("{exe} {flag} failed").into());
    }
    Ok(format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    ))
}

fn doctor() -> Result<()> {
    for (exe, arg) in [
        (QEMU, "--version"),
        ("qemu-img", "--version"),
        ("xorriso", "-version"),
    ] {
        let out = check(exe, arg)?;
        println!("{}", out.lines().next().unwrap_or(exe));
    }
    if !Command::new(QEMU)
        .args(["-machine", "virt", "-netdev", "help"])
        .output()?
        .stdout
        .split(|b| b.is_ascii_whitespace())
        .any(|v| v == b"user")
    {
        return Err("QEMU user networking (libslirp) unavailable".into());
    }
    println!(
        "UEFI: {}\nDebian image: {IMAGE}\nSHA256: {HASH}",
        firmware()?.display()
    );
    Ok(())
}

fn checked(cmd: &mut Command) -> Result<()> {
    let status = cmd.status()?;
    if !status.success() {
        return Err(format!("{} failed: {status}", cmd.get_program().to_string_lossy()).into());
    }
    Ok(())
}

fn create(
    profile: &catalog::Profile,
    dir: &Path,
    name: &str,
    image: Option<PathBuf>,
    gb: u32,
) -> Result<()> {
    doctor()?;
    fs::create_dir_all(dir.parent().ok_or("missing VM directory")?)?;
    fs::DirBuilder::new()
        .mode(0o700)
        .create(dir)
        .map_err(|e| format!("cannot create VM {name}: {e}"))?;
    let result = (|| -> Result<()> {
        let disk = dir.join("disk.qcow2");
        profile.acquire(image, &disk)?;
        let out = Command::new("qemu-img")
            .current_dir(dir)
            .args(["info", "--output=json", "-f", "qcow2", "disk.qcow2"])
            .output()?;
        if !out.status.success() {
            return Err("invalid qcow2 disk".into());
        }
        let meta: serde_json::Value = serde_json::from_slice(&out.stdout)?;
        let size = meta["virtual-size"]
            .as_u64()
            .ok_or("missing virtual disk size")?;
        if size < u64::from(gb) << 30 {
            checked(Command::new("qemu-img").current_dir(dir).args([
                "resize",
                "-f",
                "qcow2",
                "disk.qcow2",
                &format!("{gb}G"),
            ]))?;
        }
        fs::write(dir.join("profile"), profile.id)?;
        fs::write(dir.join("user-data"), profile.seed())?;
        fs::write(
            dir.join("meta-data"),
            format!("instance-id: nelroot-{name}\nlocal-hostname: nelroot\n"),
        )?;
        checked(Command::new("xorriso").current_dir(dir).args([
            "-as",
            "mkisofs",
            "-quiet",
            "-V",
            "CIDATA",
            "-J",
            "-r",
            "-o",
            "seed.iso",
            "user-data",
            "meta-data",
        ]))?;
        fs::write(dir.join("ready"), profile.hash)?;
        Ok(())
    })();
    if let Err(e) = result {
        if let Err(err) = fs::remove_dir_all(dir) {
            eprintln!("Could not remove incomplete VM: {err}")
        }
        return Err(e);
    }
    println!("Run nelroot env vm boot {name}");
    Ok(())
}

fn verify(dir: &Path) -> Result<()> {
    for key in ["ready", "disk.qcow2", "seed.iso"] {
        if !fs::symlink_metadata(dir.join(key)).is_ok_and(|m| m.is_file() && m.len() > 0) {
            return Err(format!("missing or unsafe VM file: {key}").into());
        }
    }
    Ok(())
}

fn boot_command(
    dir: &Path,
    bios: &Path,
    ram: u32,
    cpus: u32,
    cpu: &str,
    offline: bool,
    iso: Option<&Path>,
) -> Result<Command> {
    let mut c = Command::new(QEMU);
    c.current_dir(dir)
        .args([
            "-no-user-config",
            "-nodefaults",
            "-machine",
            "virt",
            "-accel",
            "tcg",
            "-cpu",
            cpu,
            "-smp",
            &cpus.to_string(),
            "-m",
            &ram.to_string(),
            "-display",
            "none",
            "-monitor",
            "none",
            "-chardev",
            "stdio,id=console,signal=off",
            "-serial",
            "chardev:console",
            "-bios",
        ])
        .arg(bios)
        .args([
            "-drive",
            "if=none,id=os,format=qcow2,file=disk.qcow2",
            "-device",
            "virtio-blk-pci,drive=os",
            "-drive",
            "if=none,id=seed,format=raw,file=seed.iso,readonly=on",
            "-device",
            "virtio-blk-pci,drive=seed",
            "-device",
            "virtio-rng-pci",
            "-no-reboot",
        ]);
    if offline {
        c.args(["-nic", "none"]);
    } else {
        c.args([
            "-netdev",
            "user,id=net0",
            "-device",
            "virtio-net-pci,netdev=net0,romfile=",
        ]);
    }
    if let Some(path) = iso {
        let p = path.canonicalize()?;
        if !p.is_file() {
            return Err("expected a regular package ISO".into());
        }
        let path = p.to_str().ok_or("invalid ISO path")?;
        if path.contains(',') {
            return Err("commas are not supported in ISO paths".into());
        }
        c.args([
            "-drive",
            &format!("if=none,id=packages,format=raw,readonly=on,file={path}"),
            "-device",
            "virtio-blk-pci,drive=packages",
        ]);
    }
    Ok(c)
}

pub(super) fn run(op: Operation) -> Result<()> {
    let base = config::data_dir().join("debian-vms");
    match op {
        Operation::Catalog => {
            for p in catalog::ALL {
                println!("{}  {}  {}  {}", p.id, p.manager, p.hash, p.url);
            }
            Ok(())
        }
        Operation::List => {
            if base.try_exists()? {
                for item in fs::read_dir(&base)? {
                    let item = item?;
                    if item.file_type()?.is_dir() && verify(&item.path()).is_ok() {
                        println!(
                            "{}  {}",
                            item.file_name().to_string_lossy(),
                            catalog::saved(&item.path())?.id
                        );
                    }
                }
            }
            Ok(())
        }
        Operation::Doctor => doctor(),
        Operation::Disc { output, packages } => disc::build(&output, &packages),
        Operation::Create {
            name,
            image,
            disk_gb,
            distro,
        } => create(
            catalog::get(&distro)?,
            &location(&base, &name)?,
            &name,
            image,
            disk_gb,
        ),
        Operation::Info { name } => {
            let dir = location(&base, &name)?;
            verify(&dir)?;
            println!("VM: {name}\nDirectory: {}", dir.display());
            checked(
                Command::new("qemu-img")
                    .current_dir(dir)
                    .args(["info", "-f", "qcow2", "disk.qcow2"])
                    .stdin(Stdio::null()),
            )
        }
        Operation::Boot {
            name,
            memory_mb,
            cpus,
            offline,
            packages_iso,
        } => {
            let dir = location(&base, &name)?;
            verify(&dir)?;
            let profile = catalog::saved(&dir)?;
            if profile.id != "debian" && packages_iso.is_some() {
                return Err("Debian package media requires a Debian VM".into());
            }
            let mut c = boot_command(
                &dir,
                &firmware()?,
                memory_mb,
                cpus,
                if profile.id == "centos" {
                    "max"
                } else {
                    "cortex-a72"
                },
                offline,
                packages_iso.as_deref(),
            )?;
            eprintln!(
                "Starting {} ARM64. First boot can take several minutes. Wait for root@nelroot and run poweroff to close.",
                profile.id
            );
            Err(c.exec().into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vm_has_no_host_shares_or_listeners() {
        for offline in [true, false] {
            let cmd = boot_command(
                Path::new("/tmp"),
                Path::new("/fw"),
                768,
                2,
                "cortex-a72",
                offline,
                None,
            )
            .unwrap();
            let args: Vec<_> = cmd.get_args().map(|v| v.to_str().unwrap()).collect();
            assert_eq!(args.contains(&"user,id=net0"), !offline);
            assert_eq!(args.contains(&"-nic"), offline);
            assert_eq!(args.iter().filter(|a| **a == "-drive").count(), 2);
            for flag in ["hostfwd", "virtfs", "fsdev", "socket", "9p", "smb="] {
                assert!(!args.iter().any(|arg| arg.contains(flag)));
            }
        }
    }
    #[test]
    fn unsafe_or_incomplete_disk_rejected() {
        assert!(verify(Path::new("/nonexistent/nelroot")).is_err());
        assert!(
            boot_command(
                Path::new("."),
                Path::new("fw"),
                768,
                1,
                "cortex-a72",
                true,
                Some(Path::new("/"))
            )
            .is_err()
        );
    }
}
