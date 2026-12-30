//! Opt-in userspace ELF launcher. No mount namespace, syscall translation or fake root.
use super::*;
use nelroot::core::elf;
use std::{
    collections::VecDeque,
    ffi::OsString,
    os::unix::{
        fs::{PermissionsExt, symlink},
        process::{CommandExt, ExitStatusExt},
    },
    path::Component,
};

const BIN: &[&str] = &["/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"];

// Absolute links in a rootfs (notably /lib/ld-linux-*) start at the image root.
// This resolves launcher inputs, not accesses issued by a running program.
fn resolve(root: &Path, path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err("expected an absolute image path".into());
    }
    let mut todo: VecDeque<OsString> = path.iter().map(OsString::from).collect();
    let mut out = root.to_owned();
    let mut links = 0;
    while let Some(part) = todo.pop_front() {
        match Path::new(&part).components().next() {
            Some(Component::RootDir) => out = root.to_owned(),
            Some(Component::ParentDir) => {
                if out == root {
                    return Err("image path escapes its root".into());
                }
                out.pop();
            }
            Some(Component::Normal(name)) => {
                out.push(name);
                if fs::symlink_metadata(&out)?.is_symlink() {
                    links += 1;
                    if links > 40 {
                        return Err("too many image symlinks".into());
                    }
                    let link = fs::read_link(&out)?;
                    out.pop();
                    for item in link.iter().rev() {
                        todo.push_front(item.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

fn executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

fn find(root: &Path, program: &str) -> Result<PathBuf> {
    if program.starts_with('/') {
        let exe = resolve(root, Path::new(program))?;
        if executable(&exe) {
            return Ok(exe);
        }
    } else if !program.contains('/') && !program.is_empty() {
        for dir in BIN {
            if let Ok(p) = resolve(root, &Path::new(dir).join(program))
                && executable(&p)
            {
                return Ok(p);
            }
        }
    }
    Err(
        format!("no executable {program:?} in the image (use a name or absolute image path)")
            .into(),
    )
}

fn inspect(path: &Path) -> Result<elf::ElfInfo> {
    let info = elf::inspect_file(path)
        .map_err(|e| format!("{}: {e}. Only ELF64 programs are supported", path.display()))?;
    let machine = match env::consts::ARCH {
        "aarch64" => 183,
        "x86_64" => 62,
        _ => return Err("requires ARM64 or x86_64".into()),
    };
    if info.machine != machine {
        return Err(format!(
            "{} image executable on {} device",
            info.architecture,
            env::consts::ARCH
        )
        .into());
    }
    if !matches!(info.file_type, 2 | 3)
        || !info
            .program_headers
            .iter()
            .any(|p| p.kind == 1 && p.flags & 1 != 0)
    {
        return Err("ELF has no executable load segment".into());
    }
    Ok(info)
}

fn prepare(root: &Path, program: &str) -> Result<Command> {
    let exe = find(root, program)?;
    let info = inspect(&exe)?;
    let argv0 = Path::new(program)
        .file_name()
        .ok_or("missing executable name")?;
    let Some(interp) = info.interpreter else {
        let mut cmd = Command::new(exe);
        cmd.arg0(argv0);
        return Ok(cmd);
    };
    let musl = interp.contains("ld-musl-");
    if !musl && !interp.contains("ld-linux-") {
        return Err(format!("unsupported ELF interpreter: {interp}").into());
    }
    let loader = find(root, &interp)?;
    if inspect(&loader)?.interpreter.is_some() {
        return Err("loader must be self-contained".into());
    }
    let multi = format!("{}-linux-gnu", env::consts::ARCH);
    let mut libs = vec![];
    for dir in [
        format!("/lib/{multi}"),
        format!("/usr/lib/{multi}"),
        "/lib".into(),
        "/usr/lib".into(),
        "/lib64".into(),
        "/usr/lib64".into(),
        "/usr/local/lib".into(),
    ] {
        if let Ok(p) = resolve(root, Path::new(&dir))
            && p.is_dir()
            && !libs.contains(&p)
        {
            libs.push(p);
        }
    }
    if libs.is_empty() {
        return Err("no library directories inside image".into());
    }
    let mut cmd = Command::new(loader);
    if !musl {
        cmd.arg("--inhibit-cache");
    }
    cmd.arg("--library-path")
        .arg(env::join_paths(libs)?)
        .arg("--argv0")
        .arg(argv0)
        .arg(exe);
    Ok(cmd)
}

struct Dispatch(PathBuf);
impl Drop for Dispatch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

fn dispatch(root: &Path, name: &str, base: &Path) -> Result<Dispatch> {
    use std::time::{SystemTime, UNIX_EPOCH};
    let dir = base.join(format!(
        ".dispatch-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ));
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    let holder = Dispatch(dir);
    let launcher = holder.0.join(".dispatch");
    let interpreter = if cfg!(target_os = "android") {
        "/system/bin/sh"
    } else {
        "/bin/sh"
    };
    let binary = env::current_exe()?;
    fs::write(
        &launcher,
        format!(
            "#!{interpreter}\nexec {} env termux {} --trust --child -- \"${{0##*/}}\" \"$@\"\n",
            quote(binary.to_str().ok_or("CLI path must be UTF-8")?),
            quote(name)
        ),
    )?;
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700))?;
    for folder in BIN {
        let Ok(folder) = resolve(root, Path::new(folder)) else {
            continue;
        };
        if !folder.is_dir() {
            continue;
        }
        for item in fs::read_dir(folder)? {
            let item = item?;
            let key = item.file_name();
            if key.as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let kind = item.file_type()?;
            if !(kind.is_symlink() || (kind.is_file() && executable(&item.path()))) {
                continue;
            }
            if let Err(e) = symlink(".dispatch", holder.0.join(key))
                && e.kind() != std::io::ErrorKind::AlreadyExists
            {
                return Err(e.into());
            }
        }
    }
    Ok(holder)
}

pub(super) fn run(
    root: &Path,
    name: &str,
    check: bool,
    trust: bool,
    child: bool,
    args: &[String],
) -> Result<()> {
    if !check && !trust {
        return Err("pass --check to inspect, or --trust to grant the image your user access (no isolation)".into());
    }
    let default = ["/bin/sh".to_owned(), "-i".to_owned()];
    let args = if args.is_empty() { &default[..] } else { args };
    let mut cmd = prepare(root, &args[0])?;
    for arg in &args[1..] {
        if let Some(path) = arg.strip_prefix('@').filter(|p| p.starts_with('/')) {
            cmd.arg(resolve(root, Path::new(path))?);
        } else {
            cmd.arg(arg);
        }
    }
    if check {
        println!(
            "Host: {}/{}\nImage: {}\nLauncher: {}\nELF and interpreter checked. No execution, isolation or root emulation.",
            env::consts::OS,
            env::consts::ARCH,
            root.display(),
            Path::new(cmd.get_program()).display()
        );
        return Ok(());
    }
    if child {
        return Err(cmd.exec().into());
    }
    eprintln!(
        "Trusted ELF mode: host UID, filesystem and network. No namespace isolation or guest resource limits."
    );
    let base = root
        .parent()
        .and_then(Path::parent)
        .ok_or("invalid environment path")?;
    let wrapper = dispatch(root, name, base)?;
    let home = base.join("termux-home");
    let tmp = base.join("termux-tmp");
    for dir in [&home, &tmp] {
        if !dir.try_exists()? {
            fs::DirBuilder::new().mode(0o700).create(dir)?;
        }
        if !fs::symlink_metadata(dir)?.is_dir() {
            return Err("unsafe Termux directory".into());
        }
    }
    cmd.env_clear()
        .current_dir(root)
        .env("NELROOT_HOME", config::data_dir().canonicalize()?)
        .env("NELROOT_ROOT", root)
        .env("PATH", &wrapper.0)
        .env("HOME", home)
        .env("TMPDIR", tmp)
        .env("LANG", "C")
        .env("TERM", env::var("TERM").unwrap_or_else(|_| "xterm".into()))
        .env("PS1", format!("nelroot({name})$ "));
    let status=cmd.status().map_err(|e|format!("cannot launch image ELF on this host: {e}. Check permissions and Android execution policy"))?;
    drop(wrapper);
    if !status.success() {
        std::process::exit(
            status
                .code()
                .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)),
        )
    }
    Ok(())
}
