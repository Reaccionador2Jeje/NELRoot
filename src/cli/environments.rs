use clap::Subcommand;
use nelroot::core::config;
use std::{
    env, fs,
    os::unix::{fs::DirBuilderExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
};

const HUB: &str = "https://nelroot-hub.cristopheriguaran-7.workers.dev";
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Subcommand)]
pub(super) enum Action {
    /// Download and verify a native image into a new private directory.
    Create {
        name: String,
        image: String,
        #[arg(long)]
        hub: Option<String>,
    },
    /// Open Bash or sh in a persistent environment.
    Shell { name: String },
    /// Execute a program inside an environment, preserving its exit code.
    Exec {
        name: String,
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// List local environments without contacting the Hub.
    List,
    /// Print the image, Hub and writable filesystem path.
    Info { name: String },
}

fn valid(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 48
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}
fn location(base: &Path, name: &str) -> Result<PathBuf> {
    if !valid(name) {
        return Err("invalid name: use 1-48 letters, digits, underscores or hyphens starting with a letter or digit".into());
    }
    let dir = base.join(name);
    if dir.is_symlink() {
        return Err("environment directory cannot be a symlink".into());
    }
    Ok(dir)
}
fn create(base: &Path, name: &str, image: &str, hub: Option<String>) -> Result<()> {
    let dir = location(base, name)?;
    let hub = hub
        .or_else(|| env::var("NELROOT_HUB_URL").ok())
        .unwrap_or_else(|| HUB.into());
    if !image.starts_with("atdev/")
        || image.contains(['\n', '\r'])
        || hub.contains(['\n', '\r'])
        || !hub.starts_with("https://")
    {
        return Err("expected atdev/IMAGE and an HTTPS Hub URL".into());
    }
    fs::create_dir_all(base)?;
    let exe = env::current_exe()?;
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|e| format!("cannot create {name}: {e}"))?;
    // Isolate the image catalog in a child process without changing global environment variables.
    let import = || -> Result<()> {
        let status = Command::new(exe)
            .env("NELROOT_HOME", &dir)
            .args([
                "image", "hub-pull", image, "--hub", &hub, "--name", "system",
            ])
            .status()?;
        if !status.success() {
            return Err("Hub import failed".into());
        }
        fs::write(dir.join("origin.tmp"), format!("{image}\n{hub}\n"))?;
        fs::rename(dir.join("origin.tmp"), dir.join("origin"))?;
        Ok(())
    };
    if let Err(e) = import() {
        if let Err(cleanup) = fs::remove_dir_all(&dir) {
            eprintln!("Could not clean up {}: {cleanup}", dir.display())
        }
        return Err(e);
    }
    println!("nelroot env shell {name}");
    Ok(())
}
fn open(base: &Path, name: &str) -> Result<(PathBuf, String)> {
    let dir = location(base, name)?;
    let origin = fs::read_to_string(dir.join("origin"))
        .map_err(|e| format!("cannot open environment {name}: {e}"))?;
    let root = dir.join("images/system");
    if !root.is_dir() || root.is_symlink() || dir.join("images").is_symlink() {
        return Err("invalid environment filesystem".into());
    }
    Ok((root.canonicalize()?, origin))
}
fn launch(root: &Path, args: &[String]) -> Result<()> {
    let term = env::var("TERM").unwrap_or_else(|_| "xterm".into());
    let path = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
    let backend = env::var("NELROOT_BACKEND").unwrap_or_else(|_| "proot".into());
    let mut cmd = match backend.as_str() {
        "auto" | "proot" => {
            eprintln!(
                "PRoot: use trusted guests only. Changes persist in {}",
                root.display()
            );
            let mut cmd = Command::new("proot");
            cmd.args(["-0", "-r"]).arg(root).args([
                "-w",
                "/",
                "-b",
                "/dev/null",
                "-b",
                "/dev/urandom",
            ]);
            if Path::new("/etc/resolv.conf").is_file() {
                cmd.args(["-b", "/etc/resolv.conf"]);
            }
            cmd.env_clear()
                .env("PROOT_NO_SECCOMP", "1")
                .env("TERM", &term)
                .env("HOME", "/root")
                .env("USER", "root")
                .env("LANG", "C")
                .env("PATH", path);
            cmd
        }
        "bwrap" => {
            let mut cmd = Command::new("bwrap");
            cmd.args([
                "--unshare-user",
                "--uid",
                "0",
                "--gid",
                "0",
                "--unshare-pid",
                "--unshare-ipc",
                "--unshare-uts",
                "--die-with-parent",
                "--bind",
            ])
            .arg(root)
            .args([
                "/",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--chdir",
                "/",
                "--clearenv",
                "--setenv",
                "HOME",
                "/root",
                "--setenv",
                "USER",
                "root",
                "--setenv",
                "TERM",
                &term,
                "--setenv",
                "PATH",
                path,
                "--",
            ]);
            cmd
        }
        _ => return Err("NELROOT_BACKEND must be proot or bwrap".into()),
    };
    let error = cmd.args(args).exec();
    Err(format!(
        "cannot start {}: {error}. Install proot or bubblewrap on the host.",
        cmd.get_program().to_string_lossy()
    )
    .into())
}
pub(super) fn run(action: Action) -> Result<()> {
    let base = config::data_dir().join("environments");
    match action{
 Action::Create{name,image,hub}=>create(&base,&name,&image,hub),
 Action::List=>{
 if !base.try_exists()?{return Ok(())}
 let mut names=Vec::new();
 for item in fs::read_dir(&base)?{let name=item?.file_name().to_string_lossy().into_owned();if let Ok((_,origin))=open(&base,&name){names.push(format!("{name}\t{}",origin.lines().next().unwrap_or_default()))}}
 names.sort();for line in names{println!("{line}")}
 Ok(())
 }
 Action::Info{name}=>{let(root,origin)=open(&base,&name)?;let mut lines=origin.lines();println!("Name: {name}\nImage: {}\nHub: {}\nRoot: {}",lines.next().unwrap_or_default(),lines.next().unwrap_or_default(),root.display());Ok(())}
 Action::Shell{name}=>launch(&open(&base,&name)?.0,&["/bin/sh".into(),"-c".into(),"cd /root || cd /; if [ -x /bin/bash ]; then exec /bin/bash -i; fi; exec /bin/sh -i".into()]),
 Action::Exec{name,command}=>launch(&open(&base,&name)?.0,&command),
 }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_are_single_components() {
        for n in [
            "",
            ".",
            "..",
            "../home",
            "/tmp",
            "a/b",
            "-x",
            "a b",
            &"a".repeat(49),
        ] {
            assert!(!valid(n))
        }
        assert!(valid("debian_13-dev"));
    }
    #[test]
    fn parse_guest_options() {
        use clap::Parser;
        assert!(
            super::super::Cli::try_parse_from([
                "nelroot", "env", "exec", "demo", "/bin/sh", "-c", "exit 3"
            ])
            .is_ok()
        );
    }
}
