use super::*;
use std::{
    io, os::fd::AsRawFd, os::unix::process::CommandExt, process::Stdio, thread, time::Duration,
};

fn directory(base: &Path, name: &str, session: &str) -> Result<PathBuf> {
    open(base, name)?;
    if !valid(session) {
        return Err("invalid session name".into());
    }
    Ok(location(base, name)?.join("sessions").join(session))
}

fn lock(dir: &Path) -> Result<fs::File> {
    Ok(fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("lock"))?)
}

fn acquire(file: &fs::File) -> Result<bool> {
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(true);
    }

    let e = io::Error::last_os_error();
    if e.kind() == io::ErrorKind::WouldBlock {
        Ok(false)
    } else {
        Err(e.into())
    }
}

fn running(dir: &Path) -> Result<bool> {
    if !dir.is_dir() {
        return Ok(false);
    }
    Ok(!acquire(&lock(dir)?)?)
}

fn state(dir: &Path, value: &str) -> Result<()> {
    fs::write(dir.join("state.tmp"), value)?;
    fs::rename(dir.join("state.tmp"), dir.join("state"))?;
    Ok(())
}

fn current(dir: &Path) -> Result<String> {
    let saved = fs::read_to_string(dir.join("state")).unwrap_or_else(|_| "unknown".into());

    if !running(dir)? && matches!(saved.as_str(), "running" | "starting" | "stopping") {
        return Ok("interrupted".into());
    }
    Ok(saved)
}

fn saved_command(dir: &Path) -> Result<Vec<String>> {
    Ok(fs::read_to_string(dir.join("command"))?
        .split('\0')
        .map(String::from)
        .collect())
}

fn startup_log(dir: &Path, offset: u64) -> io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = fs::File::open(dir.join("output.log"))?;
    let end = file.metadata()?.len();
    file.seek(SeekFrom::Start(offset.max(end.saturating_sub(4096))))?;
    let mut buf = Vec::new();
    file.take(4096).read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf)
        .chars()
        .filter(|c| !c.is_control() || matches!(*c, '\n' | '\t'))
        .collect())
}

pub(super) fn start(base: &Path, name: &str, session: &str, args: &[String]) -> Result<()> {
    if args.is_empty() {
        return Err("missing command".into());
    }

    let dir = directory(base, name, session)?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;

    if running(&dir)? {
        return Err("session already running".into());
    }

    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("output.log"))?;

    let offset = log.metadata()?.len();
    let mut cmd = Command::new(env::current_exe()?);

    cmd.args(["env", "supervise", name, session])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));

    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut child = cmd.spawn()?;

    for _ in 0..600 {
        if let Some(status) = child.try_wait()? {
            let details = startup_log(&dir, offset).unwrap_or_default();
            if status.success() && current(&dir)? == "exited" {
                println!("{name}/{session} completed");
                return Ok(());
            }
            return Err(format!("{name}/{session}: supervisor exited: {status}\n{}\nnelroot env logs {name} {session}",details.trim()).into());
        }

        let pid = fs::read_to_string(dir.join("supervisor.pid")).unwrap_or_default();

        if pid.trim() == child.id().to_string() && current(&dir)? == "running" {
            println!("Started {name}/{session}");
            return Ok(());
        }

        thread::sleep(Duration::from_millis(50));
    }

    Err(format!(
        "startup still pending; check nelroot env status {name} {session}\n{}",
        startup_log(&dir, offset).unwrap_or_default()
    )
    .into())
}

#[cfg(not(target_os = "linux"))]
pub(super) fn supervise(_: &Path, _: &str, _: &str, _: &[String]) -> Result<()> {
    Err("Native sessions require Linux user namespaces".into())
}

#[cfg(target_os = "linux")]
pub(super) fn supervise(base: &Path, name: &str, session: &str, args: &[String]) -> Result<()> {
    let dir = directory(base, name, session)?;
    let guard = lock(&dir)?;

    if !acquire(&guard)? {
        return Err("session already supervised".into());
    }

    let _ = fs::remove_file(dir.join("stop"));
    let _ = fs::remove_file(dir.join("exit"));
    let _ = fs::remove_file(dir.join("guest.pid"));

    fs::write(dir.join("command"), args.join("\0"))?;
    state(&dir, "starting")?;
    fs::write(dir.join("supervisor.pid"), std::process::id().to_string())?;

    let root = open(base, name)?.0;

    let mut guest = match spawn_session(&root, session, args) {
        Ok(guest) => guest,
        Err(error) => {
            let _ = fs::remove_file(dir.join("supervisor.pid"));
            state(&dir, "failed")?;
            return Err(error);
        }
    };

    fs::write(dir.join("guest.pid"), guest.id().to_string())?;
    // Catch immediate bind/exec failures before acknowledging launch.
    thread::sleep(Duration::from_millis(250));
    if let Some(result) = guest.try_wait()? {
        fs::write(dir.join("exit"), result.to_string())?;
        if result.success() {
            state(&dir, "exited")?;
            return Ok(());
        }
        state(&dir, "failed")?;
        return Err(format!("guest exited during startup: {result}").into());
    }
    state(&dir, "running")?;

    loop {
        if dir.join("stop").exists() {
            state(&dir, "stopping")?;
            let result = guest.terminate_gracefully(Duration::from_secs(5))?;
            fs::write(dir.join("exit"), result.to_string())?;
            state(&dir, "stopped")?;
            break;
        }

        if let Some(result) = guest.try_wait()? {
            fs::write(dir.join("exit"), result.to_string())?;
            state(&dir, if result.success() { "exited" } else { "failed" })?;
            break;
        }

        thread::sleep(Duration::from_millis(200));
    }

    let _ = fs::remove_file(dir.join("stop"));
    Ok(())
}

pub(super) fn stop(base: &Path, name: &str, session: &str) -> Result<()> {
    let dir = directory(base, name, session)?;

    if !running(&dir)? {
        println!("Session is not running");
        return Ok(());
    }

    fs::write(dir.join("stop"), "")?;

    for _ in 0..150 {
        if !running(&dir)? {
            println!("Stopped {name}/{session}");
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }

    Err("stop timed out".into())
}

pub(super) fn restart(base: &Path, name: &str, session: &str) -> Result<()> {
    let args = saved_command(&directory(base, name, session)?)?;
    stop(base, name, session)?;
    start(base, name, session, &args)
}

pub(super) fn status(base: &Path, name: &str, session: &str) -> Result<()> {
    let dir = directory(base, name, session)?;

    if !dir.is_dir() {
        return Err("session not found".into());
    }

    println!("Environment: {name}");
    println!("Session: {session}");
    println!("Status: {}", current(&dir)?);
    println!("Autostart: {}", dir.join("autostart").exists());

    for key in ["supervisor.pid", "guest.pid", "exit"] {
        if let Ok(value) = fs::read_to_string(dir.join(key)) {
            println!("{key}: {value}");
        }
    }

    Ok(())
}

pub(super) fn list(base: &Path, name: &str) -> Result<()> {
    open(base, name)?;
    let root = location(base, name)?.join("sessions");

    println!("SESSION\tSTATUS\tAUTOSTART");

    if root.is_dir() {
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                println!(
                    "{}\t{}\t{}",
                    entry.file_name().to_string_lossy(),
                    current(&entry.path())?,
                    entry.path().join("autostart").exists()
                );
            }
        }
    }
    Ok(())
}

pub(super) fn logs(base: &Path, name: &str, session: &str, follow: bool) -> Result<()> {
    let dir = directory(base, name, session)?;
    let mut cmd = Command::new("tail");
    cmd.args(["-n", "100"]);

    if follow {
        cmd.arg("-f");
    }

    if !cmd.arg(dir.join("output.log")).status()?.success() {
        return Err("cannot read logs".into());
    }
    Ok(())
}

pub(super) fn autostart(base: &Path, name: &str, session: &str, enabled: bool) -> Result<()> {
    let dir = directory(base, name, session)?;

    if !dir.join("command").is_file() {
        return Err("session not found".into());
    }

    let flag = dir.join("autostart");

    if enabled {
        fs::write(flag, "enabled\n")?;
    } else if flag.exists() {
        fs::remove_file(flag)?;
    }

    println!("{name}/{session}: autostart={enabled}");
    Ok(())
}

pub(super) fn recover(base: &Path, list_only: bool) -> Result<()> {
    if !base.is_dir() {
        return Ok(());
    }

    let mut failures = 0;

    for env_entry in fs::read_dir(base)? {
        let env_entry = env_entry?;

        if !env_entry.file_type()?.is_dir() {
            continue;
        }

        let name = env_entry.file_name().to_string_lossy().into_owned();

        if !valid(&name) || open(base, &name).is_err() {
            continue;
        }

        let sessions = env_entry.path().join("sessions");

        if !sessions.is_dir() || sessions.is_symlink() {
            continue;
        }

        for entry in fs::read_dir(sessions)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }

            let dir = entry.path();
            let session = entry.file_name().to_string_lossy().into_owned();

            if !valid(&session) || !dir.join("autostart").is_file() {
                continue;
            }

            if list_only {
                println!("{name}/{session}\t{}", current(&dir)?);
            } else if !running(&dir)? {
                let result =
                    saved_command(&dir).and_then(|args| start(base, &name, &session, &args));

                if let Err(error) = result {
                    failures += 1;
                    eprintln!("{name}/{session}: {error}");
                }
            }
        }
    }

    if failures > 0 {
        return Err("some sessions failed to recover".into());
    }
    Ok(())
}

pub(super) fn ensure_idle(base: &Path, name: &str) -> Result<()> {
    let root = location(base, name)?.join("sessions");

    if root.is_dir() {
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() && running(&entry.path())? {
                return Err("stop active sessions first".into());
            }
        }
    }
    Ok(())
}

pub(super) fn session_batch(base: &Path, name: &str, cleanup: bool) -> Result<()> {
    open(base, name)?;
    let root = location(base, name)?.join("sessions");
    if root.is_symlink() {
        return Err("unsafe sessions path".into());
    }
    if !root.try_exists()? {
        return Ok(());
    }
    let mut failed = false;
    for item in fs::read_dir(&root)? {
        let item = item?;
        if !item.file_type()?.is_dir() {
            continue;
        }
        let Some(id) = item.file_name().to_str().map(String::from) else {
            continue;
        };
        if !valid(&id) {
            continue;
        }
        let dir = item.path();
        if !cleanup {
            if let Err(e) = stop(base, name, &id) {
                eprintln!("{name}/{id}: {e}");
                failed = true;
            }
            continue;
        }
        let guard = lock(&dir)?;
        if !acquire(&guard)? {
            println!("{name}/{id}: active, skipped");
            continue;
        }
        // Never signal a saved PID. It could have been recycled.
        let saved = fs::read_to_string(dir.join("state")).unwrap_or_default();
        if matches!(saved.trim(), "running" | "starting" | "stopping") {
            state(&dir, "interrupted")?;
        }
        for file in ["supervisor.pid", "guest.pid", "stop"] {
            match fs::remove_file(dir.join(file)) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        println!("{name}/{id}: cleared stale markers");
    }
    if failed {
        return Err("one or more sessions failed to stop".into());
    }
    Ok(())
}
