use super::*;

pub(super) struct Profile {
    pub id: &'static str,
    pub url: &'static str,
    pub hash: &'static str,
    pub manager: &'static str,
}

pub(super) const ALL: &[Profile] = &[
    Profile {
        id: "debian",
        url: IMAGE,
        hash: HASH,
        manager: "apt",
    },
    Profile {
        id: "ubuntu",
        url: "https://cloud-images.ubuntu.com/noble/20261215/noble-server-cloudimg-arm64.img",
        hash: "988fa609ca9078ab9374d7574adb0c86ff108340a1afd24e1131018dcf9fb6c5",
        manager: "apt",
    },
    Profile {
        id: "fedora",
        url: "https://dl.fedoraproject.org/pub/fedora/linux/releases/45/Cloud/aarch64/images/Fedora-Cloud-Base-Generic-45-1.4.aarch64.qcow2",
        hash: "1632acc8bc14d45b6c9596a0acc71b070d3748d1abdcf1a519be5c983bb0286c",
        manager: "dnf",
    },
    Profile {
        id: "rocky",
        url: "https://download.rockylinux.org/pub/rocky/9/images/aarch64/Rocky-9-GenericCloud-Base-9.9-20261112.0.aarch64.qcow2",
        hash: "5fe11a8bb45c1e7e8b51f4dd9bb21c7b79aef29dffcfa61b52b9a82ac1cd1c38",
        manager: "dnf",
    },
    Profile {
        id: "centos",
        url: "https://cloud.centos.org/centos/10-stream/aarch64/images/CentOS-Stream-GenericCloud-10-20261215.0.aarch64.qcow2",
        hash: "e61113fa34640056a576675415ed0e0cd819d067d5b87e61fcb8eb72214badef",
        manager: "dnf",
    },
];

pub(super) fn get(id: &str) -> Result<&'static Profile> {
    ALL.iter()
        .find(|p| p.id == id)
        .ok_or_else(|| format!("unknown profile {id}. See env vm catalog").into())
}

pub(super) fn saved(dir: &Path) -> Result<&'static Profile> {
    match fs::read_to_string(dir.join("profile")) {
        Ok(id) => get(id.trim()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => get("debian"),
        Err(e) => Err(e.into()),
    }
}

impl Profile {
    pub fn seed(&self) -> String {
        if self.id == "debian" {
            return USER_DATA.into();
        }
        let (prefix, _) = USER_DATA
            .split_once("  - path: /etc/apt/")
            .expect("APT section");
        let (_, commands) = USER_DATA.split_once("runcmd:").expect("console commands");
        format!("{prefix}runcmd:{commands}")
    }
    pub fn acquire(&self, src: Option<PathBuf>, disk: &Path) -> Result<()> {
        if let Some(path) = src {
            if !path.is_file() {
                return Err("expected a local cloud image".into());
            }
            fs::copy(path, disk)?;
        } else if self.id == "debian" {
            nelroot::core::images::download_archive(self.url, disk, self.hash)?;
            return Ok(());
        } else {
            eprintln!("Fetching {} ARM64...", self.id);
            checked(
                Command::new("curl")
                    .args([
                        "-q",
                        "--proto",
                        "=https",
                        "--proto-redir",
                        "=https",
                        "--fail",
                        "--location",
                        "--retry",
                        "2",
                        "--max-filesize",
                        "2147483648",
                        "--output",
                    ])
                    .arg(disk)
                    .arg(self.url),
            )?;
        }
        let mut hash = Sha256::new();
        io::copy(&mut fs::File::open(disk)?, &mut hash)?;
        if format!("{:x}", hash.finalize()) != self.hash {
            return Err("cloud image SHA256 mismatch".into());
        }
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(disk, fs::Permissions::from_mode(0o600))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profiles_keep_serial_console_and_separate_package_managers() {
        for p in ALL {
            assert_eq!(p.hash.len(), 64);
            assert!(p.hash.bytes().all(|b| b.is_ascii_hexdigit()));
            assert!(p.url.starts_with("https://"));
            assert!(p.seed().contains("nelroot-console.service"));
            assert_eq!(
                p.seed().contains("debian-archive-keyring"),
                p.id == "debian"
            );
            assert_eq!(get(p.id).unwrap().hash, p.hash);
        }
        assert!(get("../bad").is_err());
    }
}
