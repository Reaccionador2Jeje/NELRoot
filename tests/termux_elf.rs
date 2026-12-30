// Use host-native binaries in a throwaway image. Never execute a downloaded rootfs in CI.
#![cfg(all(
    target_os = "linux",
    target_env = "gnu",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
impl Fixture {
    fn new(test: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("nelroot-elf-{test}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let h = Self(dir);
        fs::create_dir_all(h.root().join("bin")).unwrap();
        fs::write(h.0.join("environments/demo/origin"), "fixture\nlocal\n").unwrap();
        h
    }
    fn root(&self) -> PathBuf {
        self.0.join("environments/demo/images/system")
    }
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_nelroot"))
            .env("NELROOT_HOME", &self.0)
            .args(["env", "termux", "demo"])
            .args(args)
            .output()
            .unwrap()
    }
    fn copy(&self, src: &Path, dest: &str) {
        let file = self.root().join(dest.trim_start_matches('/'));
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::copy(src, file).unwrap();
    }
}

#[test]
fn rejects_untrusted_and_escaping_paths() {
    let h = Fixture::new("paths");
    let out = h.run(&[]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--trust"));
    symlink("../../../../bin/sh", h.root().join("bin/sh")).unwrap();
    assert!(!h.run(&["--check"]).status.success());
    symlink("loop", h.root().join("bin/loop")).unwrap();
    assert!(!h.run(&["--check", "--", "/bin/loop"]).status.success());
    assert!(!h.run(&["--check", "--trust"]).status.success());
}

#[test]
fn launch_shell_and_dispatch_preserve_argv_status_and_home() {
    let h = Fixture::new("shell");
    let interp = nelroot::core::elf::inspect_file(Path::new("/bin/sh"))
        .unwrap()
        .interpreter
        .unwrap();
    h.copy(Path::new(&interp), &interp);
    h.copy(Path::new("/bin/sh"), "bin/real-sh");
    // Use a second dynamic executable from the same fixture. Some hosts
    // implement cat with a multicall binary that rejects direct ld.so invocation.
    h.copy(Path::new("/bin/sh"), "bin/read-sample");
    symlink("/bin/real-sh", h.root().join("bin/sh")).unwrap();
    let arch = std::env::consts::ARCH;
    for folder in [
        format!("/lib/{arch}-linux-gnu"),
        "/lib64".to_owned(),
        "/lib".to_owned(),
    ] {
        let libc = Path::new(&folder).join("libc.so.6");
        if libc.exists() {
            h.copy(&libc, "lib/libc.so.6");
            break;
        }
    }
    fs::write(h.root().join("sample file"), "hello\n").unwrap();
    assert!(h.run(&["--check"]).status.success());
    let out = h.run(&[
        "--trust",
        "--",
        "sh",
        "-c",
        r#"read-sample -c 'IFS= read -r line < "$1" && echo "$line"' sample "@/sample file" > "$HOME/persist" && exit 37"#,
    ]);
    assert_eq!(out.status.code(), Some(37), "{out:?}");
    let out = h.run(&[
        "--trust",
        "--",
        "sh",
        "-c",
        r#"read-sample -c 'IFS= read -r line < "$1" && printf %s "$line"' sample "$HOME/persist""#,
    ]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"hello");
    assert!(
        !fs::read_dir(h.0.join("environments/demo"))
            .unwrap()
            .any(|f| f
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".dispatch-"))
    );
}
