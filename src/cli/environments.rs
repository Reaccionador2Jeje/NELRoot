#[path = "debian.rs"]
mod debian;
#[path = "native_sessions.rs"]
mod native_sessions;
#[path = "termux.rs"]
mod termux;

use clap::Subcommand;
use nelroot::core::config;
use std::{
    env, fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Command,
};

const HUB: &str = "https://nelroot-hub.cristopheriguaran-7.workers.dev";
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Subcommand)]
pub(super) enum Action {
    /// ARM64 cloud VMs with private disks and a guest root console.
    #[command(name = "vm", visible_alias = "debian")]
    Debian {
        #[command(subcommand)]
        operation: debian::Operation,
    },
    /// Inspect or launch trusted native ELF programs with the app's own permissions (no sandbox).
    Termux {
        name: String,
        /// Inspect dependencies without executing image code.
        #[arg(long, conflicts_with = "trust")]
        check: bool,
        /// Allow the image to access Termux files and network as your user.
        #[arg(long)]
        trust: bool,
        #[arg(long, hide = true, requires = "trust")]
        child: bool,
        /// Program and arguments after --. The default is an interactive shell.
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// Stop all supervised sessions of one environment.
    StopAll {
        name: String,
    },
    /// Clear stale PID and stop markers in inactive sessions. Preserve logs and commands.
    Cleanup {
        name: String,
    },
    /// Configure localhost port forwarding for NAT sessions.
    Ports {
        name: String,
        /// Override environment defaults for just this session.
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        add: Option<String>,
        /// Start with an empty list. Can be combined with --add.
        #[arg(long)]
        clear: bool,
        /// Remove the override and use environment defaults again.
        #[arg(long,requires="session",conflicts_with_all=["add","clear"])]
        inherit: bool,
    },
    Start {
        name: String,
        session: String,
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    Stop {
        name: String,
        session: String,
    },
    Restart {
        name: String,
        session: String,
    },
    Status {
        name: String,
        session: String,
    },
    Sessions {
        name: String,
    },
    Logs {
        name: String,
        session: String,
        #[arg(short, long)]
        follow: bool,
    },
    Autostart {
        name: String,
        session: String,
        #[arg(value_parser = ["on", "off"])]
        enabled: String,
    },
    Recover,
    AutostartList,
    #[command(hide = true)]
    Supervise {
        name: String,
        session: String,
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },

    /// Import a local Linux root filesystem archive.
    Import {
        name: String,
        archive: PathBuf,
    },

    /// Download and verify a native image into a new private directory.
    Create {
        name: String,
        image: String,
        #[arg(long)]
        hub: Option<String>,
    },
    /// Open Bash or sh in a persistent environment.
    Shell {
        name: String,
    },
    /// Execute a program inside an environment, preserving its exit code.
    Exec {
        name: String,
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// List local environments without contacting the Hub.
    List,
    /// Print the image, Hub and writable filesystem path.
    Info {
        name: String,
    },
    /// Update packages using the guest package manager.
    Update {
        name: String,
    },
    /// Install packages using the guest package manager.
    Install {
        name: String,
        #[arg(required = true)]
        packages: Vec<String>,
    },
    /// Inspect guest networking and resource limits.
    Doctor {
        name: String,
    },
    /// Display guest filesystem and memory statistics.
    Stats {
        name: String,
    },
    /// Rename a stopped environment.
    Rename {
        name: String,
        new_name: String,
    },
    /// Remove a stopped environment permanently.
    Remove {
        name: String,
        #[arg(long)]
        yes: bool,
    },
    /// Display the current environment network configuration.
    Config {
        name: String,
        #[arg(long, value_parser = ["host", "isolated", "nat"])]
        network: Option<String>,
        #[arg(long, value_parser = clap::value_parser!(u64).range(128..=65536))]
        memory_mb: Option<u64>,
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..=86400))]
        cpu_seconds: Option<u64>,
        #[arg(long, value_parser = clap::value_parser!(u64).range(64..=65536))]
        open_files: Option<u64>,
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..=65536))]
        file_mb: Option<u64>,
    },
    /// Copy a stopped environment to a new name.
    Clone {
        name: String,
        new_name: String,
    },
    /// List processes visible inside a new guest PID namespace.
    Processes {
        name: String,
    },
    /// Export the guest filesystem to a new tar archive.
    Export {
        name: String,
        output: PathBuf,
    },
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
    if cfg!(target_os = "android") {
        println!("nelroot env termux {name} --check");
    } else {
        println!("nelroot env shell {name}");
    }
    Ok(())
}

fn import_local(base: &Path, name: &str, archive: &Path) -> Result<()> {
    let dir = location(base, name)?;
    let archive = archive.canonicalize()?;

    if !archive.is_file() {
        return Err("expected a regular archive file".into());
    }

    fs::create_dir_all(base)?;

    let exe = env::current_exe()?;

    fs::DirBuilder::new().mode(0o700).create(&dir)?;

    let result = (|| -> Result<()> {
        let status = Command::new(&exe)
            .env("NELROOT_HOME", &dir)
            .args(["image", "import", "system"])
            .arg(&archive)
            .status()?;

        if !status.success() {
            return Err("local image import failed".into());
        }

        let root = dir.join("images/system");

        if !root.is_dir() || root.is_symlink() {
            return Err("invalid imported filesystem".into());
        }

        fs::write(dir.join("origin.tmp"), "local/rootfs\nlocal\n")?;

        fs::rename(dir.join("origin.tmp"), dir.join("origin"))?;

        Ok(())
    })();

    if let Err(error) = result {
        if let Err(cleanup) = fs::remove_dir_all(&dir) {
            eprintln!("Cleanup failed: {cleanup}");
        }
        return Err(error);
    }

    println!("Imported environment: {name}");
    if cfg!(target_os = "android") {
        println!("nelroot env termux {name} --check");
    } else {
        println!("nelroot env shell {name}");
    }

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
#[cfg(target_os = "linux")]
fn launch(root: &Path, args: &[String]) -> Result<()> {
    use std::os::unix::process::ExitStatusExt;
    if let Some(dir) = root.parent().and_then(Path::parent) {
        for (file, key) in [
            ("memory_mb", "NELROOT_ENV_MEMORY_MB"),
            ("cpu_seconds", "NELROOT_ENV_CPU_SECONDS"),
            ("open_files", "NELROOT_ENV_OPEN_FILES"),
            ("file_mb", "NELROOT_ENV_FILE_MB"),
        ] {
            let path = dir.join(file);
            if path.exists() {
                let value = fs::read_to_string(path)?;
                let number = value.trim().parse::<u64>()?;
                unsafe { env::set_var(key, number.to_string()) };
            }
        }
        let path = dir.join("network");
        if path.exists() {
            let network = fs::read_to_string(path)?;
            match network.trim() {
                "host" | "isolated" | "nat" => {
                    // This CLI process launches only one environment.
                    unsafe { env::set_var("NELROOT_ENV_NETWORK", network.trim()) };
                }
                _ => return Err("invalid saved network configuration".into()),
            }
        }
    }
    let cmd = args.first().ok_or("missing command")?;
    let status=if cmd.starts_with('/') {
 nelroot::core::runtime::run_environment(root,cmd,&args[1..])
 }else{
 let mut argv=vec!["-c".into(),r#"exec "$@""#.into(),"nelroot".into()];
 argv.extend_from_slice(args);
 nelroot::core::runtime::run_environment(root,"/bin/sh",&argv)
 }.map_err(|e|format!("native rootless launch failed: {e}. Check nelroot doctor and Linux user namespace permissions."))?;
    if !status.success() {
        std::process::exit(
            status
                .code()
                .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)),
        )
    }
    Ok(())
}
#[cfg(not(target_os = "linux"))]
fn launch(_: &Path, _: &[String]) -> Result<()> {
    Err("Native environment execution requires Linux user namespaces. On Android use env termux NAME --check for the unisolated ELF runner.".into())
}
const PACKAGE_SCRIPT: &str = r#"
mode=$1
shift
if command -v apt-get >/dev/null; then
    apt-get update || exit
    if [ "$mode" = update ]; then exec apt-get upgrade -y; fi
    exec apt-get install -y -- "$@"
elif command -v apk >/dev/null; then
    if [ "$mode" = update ]; then exec apk upgrade; fi
    exec apk add -- "$@"
elif command -v pacman >/dev/null; then
    if [ "$mode" = update ]; then exec pacman -Syu --noconfirm; fi
    exec pacman -Syu --noconfirm -- "$@"
elif command -v dnf >/dev/null; then
    if [ "$mode" = update ]; then exec dnf upgrade -y; fi
    exec dnf install -y -- "$@"
elif command -v xbps-install >/dev/null; then
    if [ "$mode" = update ]; then exec xbps-install -Suy; fi
    exec xbps-install -Sy -- "$@"
elif command -v zypper >/dev/null; then
    if [ "$mode" = update ]; then exec zypper --non-interactive update; fi
    exec zypper --non-interactive install -- "$@"
elif command -v emerge >/dev/null; then
    if [ "$mode" = update ]; then
        emerge --sync || exit
        exec emerge --update --deep @world
    fi
    exec emerge --oneshot -- "$@"
else
    echo "Unsupported package manager" >&2
    exit 1
fi
"#;

fn packages(root: &Path, mode: &str, names: &[String]) -> Result<()> {
    if names.iter().any(|n| n.is_empty() || n.starts_with('-')) {
        return Err("invalid package name".into());
    }
    let mut args = vec![
        "/bin/sh".into(),
        "-c".into(),
        PACKAGE_SCRIPT.into(),
        "nelroot".into(),
        mode.into(),
    ];
    args.extend_from_slice(names);
    launch(root, &args)
}

fn export_native(base: &Path, name: &str, output: &Path) -> Result<()> {
    open(base, name)?;

    let compressed = output.to_string_lossy().ends_with(".tar.gz");

    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)?;

    let status = Command::new(env::current_exe()?)
        .args(["env", "exec", name, "tar"])
        .args([
            "--exclude=./proc",
            "--exclude=./dev",
            "--exclude=./sys",
            "--exclude=./run",
            "-C",
            "/",
            if compressed { "-czf" } else { "-cf" },
            "-",
            ".",
        ])
        .stdout(std::process::Stdio::from(file))
        .status();

    if !matches!(status, Ok(status) if status.success()) {
        fs::remove_file(output)?;
        return Err("native export failed".into());
    }

    println!("Exported {}", output.display());
    Ok(())
}

fn clone_native(base: &Path, name: &str, new_name: &str) -> Result<()> {
    open(base, name)?;

    let destination = location(base, new_name)?;

    if destination.exists() {
        return Err("destination already exists".into());
    }

    let temporary = base.join(format!(".clone-{}-{}.tar.gz", new_name, std::process::id()));

    export_native(base, name, &temporary)?;

    let result = import_local(base, new_name, &temporary);

    let _ = fs::remove_file(&temporary);

    result?;

    let source = location(base, name)?;

    for key in [
        "network",
        "memory_mb",
        "cpu_seconds",
        "open_files",
        "file_mb",
    ] {
        let path = source.join(key);

        if path.is_file() {
            fs::copy(path, destination.join(key))?;
        }
    }

    println!("Cloned {name} to {new_name}");
    Ok(())
}

fn ports_file(dir: &Path, session: Option<&str>) -> Result<PathBuf> {
    match session {
        Some(id) if valid(id) => Ok(dir.join(format!("ports-{id}.json"))),
        Some(_) => Err("invalid session name".into()),
        None => Ok(dir.join("ports.json")),
    }
}
fn read_ports(dir: &Path, session: Option<&str>) -> Result<Vec<(String, u16, u16)>> {
    let mut path = ports_file(dir, session)?;
    if session.is_some() && !path.try_exists()? {
        path = ports_file(dir, None)?;
    }
    match fs::read(path) {
        Ok(data) => Ok(serde_json::from_slice(&data)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

#[cfg(target_os = "linux")]
fn spawn_session(
    root: &Path,
    session: &str,
    args: &[String],
) -> Result<nelroot::core::runtime::RootlessProcess> {
    if let Some(dir) = root.parent().and_then(Path::parent) {
        for (file, key) in [
            ("memory_mb", "NELROOT_ENV_MEMORY_MB"),
            ("cpu_seconds", "NELROOT_ENV_CPU_SECONDS"),
            ("open_files", "NELROOT_ENV_OPEN_FILES"),
            ("file_mb", "NELROOT_ENV_FILE_MB"),
        ] {
            let path = dir.join(file);
            if path.exists() {
                let value = fs::read_to_string(path)?;
                let number = value.trim().parse::<u64>()?;
                unsafe { env::set_var(key, number.to_string()) };
            }
        }
        let path = dir.join("network");
        if path.exists() {
            let network = fs::read_to_string(path)?;
            match network.trim() {
                "host" | "isolated" | "nat" => {
                    // This CLI process launches only one environment.
                    unsafe { env::set_var("NELROOT_ENV_NETWORK", network.trim()) };
                }
                _ => return Err("invalid saved network configuration".into()),
            }
        }
    }

    let dir = root
        .parent()
        .and_then(Path::parent)
        .ok_or("missing environment directory")?;
    let ports = serde_json::to_string(&read_ports(dir, Some(session))?)?;
    unsafe { env::set_var("NELROOT_ENV_PORTS", ports) };
    let cmd = args.first().ok_or("missing command")?;

    if cmd.starts_with('/') {
        nelroot::core::runtime::spawn_environment(root, cmd, &args[1..])
    } else {
        let mut argv = vec!["-c".into(), r#"exec "$@""#.into(), "nelroot".into()];
        argv.extend_from_slice(args);
        nelroot::core::runtime::spawn_environment(root, "/bin/sh", &argv)
    }
}

pub(super) fn run(action: Action) -> Result<()> {
    let base = config::data_dir().join("environments");
    match action {
        Action::Debian { operation } => debian::run(operation),
        Action::Termux { name, check, trust, child, command } => {
            let root = open(&base,&name)?.0;
            termux::run(&root,&name,check,trust,child,&command)
        }
        Action::StopAll { name } => native_sessions::session_batch(&base,&name,false),
        Action::Cleanup { name } => native_sessions::session_batch(&base,&name,true),
        Action::Ports { name,session,add,clear,inherit } => {
            open(&base,&name)?;
            let dir=location(&base,&name)?;
            let path=ports_file(&dir,session.as_deref())?;
            let change=clear || add.is_some() || inherit;
            if change {native_sessions::ensure_idle(&base,&name)?;}
            if inherit && path.try_exists()? {fs::remove_file(&path)?;}
            let mut ports=if clear {Vec::new()} else {read_ports(&dir,session.as_deref())?};

            if let Some(spec) = add {
                let (pair, proto) = spec.split_once('/').unwrap_or((&spec, "tcp"));
                let (host, guest) = pair.split_once(':').ok_or("expected HOST:GUEST/tcp or /udp")?;
                let (host, guest): (u16,u16) = (host.parse()?, guest.parse()?);
                if !matches!(proto,"tcp"|"udp") || host < 1024 || guest == 0 { return Err("invalid port mapping (host must be >=1024)".into()); }
                if ports.iter().any(|(p,h,_)| p == proto && *h == host) { return Err("duplicate host port".into()); }
                ports.push((proto.into(),host,guest));
            }
            if change && !inherit {
            let temp = path.with_extension(format!("tmp-{}",std::process::id()));
            fs::write(&temp, serde_json::to_vec_pretty(&ports)?)?; fs::rename(temp,path)?;
            }
            for (proto,host,guest) in ports { println!("127.0.0.1:{host} -> {guest}/{proto}"); }
            Ok(())
        },
        Action::Start { name, session, command } =>
            native_sessions::start(&base, &name, &session, &command),
        Action::Stop { name, session } =>
            native_sessions::stop(&base, &name, &session),
        Action::Restart { name, session } =>
            native_sessions::restart(&base, &name, &session),
        Action::Status { name, session } =>
            native_sessions::status(&base, &name, &session),
        Action::Sessions { name } =>
            native_sessions::list(&base, &name),
        Action::Logs { name, session, follow } =>
            native_sessions::logs(&base, &name, &session, follow),
        Action::Autostart { name, session, enabled } =>
            native_sessions::autostart(&base, &name, &session, enabled == "on"),
        Action::Recover =>
            native_sessions::recover(&base, false),
        Action::AutostartList =>
            native_sessions::recover(&base, true),
        Action::Supervise { name, session, command } =>
            native_sessions::supervise(&base, &name, &session, &command),

        Action::Import { name, archive } => {
            import_local(&base, &name, &archive)
        },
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
        Action::Update { name } => packages(&open(&base, &name)?.0, "update", &[]),
        Action::Install { name, packages: names } => packages(&open(&base, &name)?.0, "install", &names),
        Action::Doctor { name } => launch(&open(&base, &name)?.0, &[
            "/bin/sh".into(), "-c".into(),
            "id; cat /etc/os-release; cat /etc/resolv.conf; ulimit -a; cat /proc/net/route".into(),
        ]),
        Action::Processes { name } => launch(&open(&base, &name)?.0, &[
            "/bin/sh".into(), "-c".into(),
            "for p in /proc/[0-9]*; do [ -r \"$p/comm\" ] || continue; printf '%s ' \"${p##*/}\"; cat \"$p/comm\"; done".into(),
        ]),
        Action::Stats { name } => launch(&open(&base, &name)?.0, &[
            "/bin/sh".into(), "-c".into(),
            "df -h /; cat /proc/meminfo; ulimit -a".into(),
        ]),
        Action::Remove { name, yes } => {
 native_sessions::ensure_idle(&base, &name)?;
            if !yes {
                return Err("close all guest sessions first, then pass --yes to permanently remove the environment".into());
            }
            open(&base, &name)?;
            fs::remove_dir_all(location(&base, &name)?)?;
            println!("Removed {name}");
            Ok(())
        },
        Action::Config { name, network, memory_mb, cpu_seconds, open_files, file_mb } => {
            open(&base, &name)?;
            let dir = location(&base, &name)?;
            for (key, value, default) in [
                ("memory_mb", memory_mb, 4096),
                ("cpu_seconds", cpu_seconds, 1800),
                ("open_files", open_files, 4096),
                ("file_mb", file_mb, 2048),
            ] {
                let path = dir.join(key);
                if let Some(value) = value {
                    use std::io::Write;
                    let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
                    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
                    file.write_all(value.to_string().as_bytes())?;
                    fs::rename(temporary, &path)?;
                }
                let value = if path.exists() { fs::read_to_string(path)? } else { default.to_string() };
                println!("{key}: {}", value.trim());
            }
            let path = dir.join("network");
            if let Some(value) = network {
                let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
                use std::io::Write;
                let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
                file.write_all(value.as_bytes())?;
                fs::rename(temporary, &path)?;
            }
            let value = if path.exists() {
                fs::read_to_string(path)?
            } else {
                env::var("NELROOT_ENV_NETWORK").unwrap_or_else(|_| "isolated".into())
            };
            println!("Network: {}", value.trim());
            Ok(())
        },
        Action::Clone { name, new_name } => {
 native_sessions::ensure_idle(&base, &name)?; clone_native(&base, &name, &new_name) },
        Action::Export { name, output } => {
 native_sessions::ensure_idle(&base, &name)?; export_native(&base, &name, &output) },
        Action::Rename { name, new_name } => {
 native_sessions::ensure_idle(&base, &name)?;
            open(&base, &name)?;
            let source = location(&base, &name)?;
            let destination = location(&base, &new_name)?;
            if destination.exists() {
                return Err("destination already exists".into());
            }
            fs::rename(source, destination)?;
            println!("Renamed {name} to {new_name}");
            Ok(())
        },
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
