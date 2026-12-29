#![cfg(target_os = "linux")]
use std::{fs, net::TcpListener, path::PathBuf, process::Command};

struct Home(PathBuf);
impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
impl Home {
    fn new(test: &str) -> Self {
        let path = std::env::temp_dir().join(format!("nelroot-{test}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let h = Home(path);
        let d = h.env();
        fs::create_dir_all(d.join("images/system/etc")).unwrap();
        fs::write(d.join("origin"), "test\nlocal\n").unwrap();
        h
    }
    fn env(&self) -> PathBuf {
        self.0.join("environments/demo")
    }
    fn run(&self, args: &[&str], ok: bool) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_nelroot"))
            .env("NELROOT_HOME", &self.0)
            .arg("env")
            .args(args)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.status.success(), ok, "{args:?} {text}");
        text
    }
}

#[test]
fn port_override_inheritance_and_conflict() {
    let h = Home::new("ports");
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    h.run(&["config", "demo", "--network", "nat"], true);
    h.run(&["ports", "demo", "--add", "8080:80/tcp"], true);
    h.run(
        &[
            "ports",
            "demo",
            "--session",
            "web",
            "--clear",
            "--add",
            &format!("{port}:8000/tcp"),
        ],
        true,
    );
    assert!(h.run(&["ports", "demo"], true).contains("8080 -> 80/tcp"));
    let failure = h.run(&["start", "demo", "web", "/bin/true"], false);
    assert!(
        failure.contains(&format!("cannot publish 127.0.0.1:{port}")),
        "{failure}"
    );
    assert!(
        h.run(&["ports", "demo", "--session", "web", "--inherit"], true)
            .contains("8080 -> 80/tcp")
    );
    h.run(&["ports", "demo", "--session", "../bad"], false);
}

#[test]
fn cleanup_preserves_history_and_skips_locked_sessions() {
    use std::os::fd::AsRawFd;
    let h = Home::new("cleanup");
    let d = h.env().join("sessions/web");
    fs::create_dir_all(&d).unwrap();
    for key in [
        "command",
        "autostart",
        "output.log",
        "guest.pid",
        "supervisor.pid",
        "stop",
    ] {
        fs::write(d.join(key), "fixture").unwrap();
    }
    fs::write(d.join("state"), "running").unwrap();
    let lock = fs::File::create(d.join("lock")).unwrap();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    h.run(&["cleanup", "demo"], true);
    assert!(d.join("guest.pid").exists());
    drop(lock);
    h.run(&["cleanup", "demo"], true);
    assert_eq!(fs::read_to_string(d.join("state")).unwrap(), "interrupted");
    for key in ["guest.pid", "supervisor.pid", "stop"] {
        assert!(!d.join(key).exists());
    }
    for key in ["command", "autostart", "output.log"] {
        assert_eq!(fs::read_to_string(d.join(key)).unwrap(), "fixture");
    }
    h.run(&["stop-all", "demo"], true);
}
