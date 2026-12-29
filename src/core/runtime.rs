use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::ExitStatus,
};

#[cfg(target_os = "linux")]
use std::{ffi::CString, io, process::Command};

#[cfg(target_os = "linux")]
use crate::core::{images, process::SupervisedProcess};

/// Read-only diagnostics for Linux user-namespace prerequisites. This is a
/// capability hint, not proof that namespace creation will pass seccomp or LSM policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootlessNamespaceInfo {
    pub current_user_namespace_visible: bool,
    pub uid_map_readable: bool,
    pub gid_map_readable: bool,
    pub mount_namespace_visible: bool,
    pub pid_namespace_visible: bool,
    pub network_namespace_visible: bool,
    pub unprivileged_userns_clone: Option<bool>,
    pub max_user_namespaces: Option<u64>,
}

/// Owns the host-side supervisor for one isolated rootless guest process.
///
/// The guest has private user, mount, PID and network namespaces. The process
/// group is dedicated to this guest so termination can clean up its descendants.
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub struct RootlessProcess {
    pid: libc::pid_t,
    runtime_mount: PathBuf,
    running: bool,
    network: Option<NatHelper>,
}

#[cfg(target_os = "linux")]
impl RootlessProcess {
    pub fn id(&self) -> u32 {
        self.pid as u32
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        use std::os::unix::process::ExitStatusExt;

        if !self.running {
            return Ok(None);
        }
        let mut status = 0;
        loop {
            let result = unsafe { libc::waitpid(self.pid, &mut status, libc::WNOHANG) };
            if result == 0 {
                return Ok(None);
            }
            if result == self.pid {
                self.running = false;
                self.network.take();
                let _ = std::fs::remove_dir(&self.runtime_mount);
                return Ok(Some(ExitStatus::from_raw(status)));
            }
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
    }

    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        use std::os::unix::process::ExitStatusExt;

        if !self.running {
            return Err(io::Error::other(
                "rootless guest process was already reaped",
            ));
        }
        let status = wait_for_child(self.pid)?;
        self.running = false;
        self.network.take();
        let _ = std::fs::remove_dir(&self.runtime_mount);
        Ok(ExitStatus::from_raw(status))
    }

    /// Immediately terminate the isolated guest process group and reap its supervisor.
    pub fn terminate(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.try_wait()? {
            return Ok(status);
        }
        unsafe {
            // The child establishes this process group before entering namespaces.
            if libc::kill(-self.pid, libc::SIGKILL) != 0 {
                let group_error = io::Error::last_os_error();
                if group_error.raw_os_error() != Some(libc::ESRCH) {
                    return Err(group_error);
                }
                libc::kill(self.pid, libc::SIGKILL);
            }
        }
        self.wait()
    }

    /// Ask the guest process group to stop, then force termination after a bounded grace period.
    ///
    /// The supervisor remains owned and is always reaped before this method returns.
    pub fn terminate_gracefully(
        &mut self,
        grace_period: std::time::Duration,
    ) -> io::Result<ExitStatus> {
        if let Some(status) = self.try_wait()? {
            return Ok(status);
        }

        let signal_result = unsafe { libc::kill(-self.pid, libc::SIGTERM) };
        if signal_result != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
            if let Some(status) = self.try_wait()? {
                return Ok(status);
            }
        }

        let started = std::time::Instant::now();
        while started.elapsed() < grace_period {
            if let Some(status) = self.try_wait()? {
                return Ok(status);
            }
            let remaining = grace_period.saturating_sub(started.elapsed());
            std::thread::sleep(remaining.min(std::time::Duration::from_millis(25)));
        }

        // The grace period expired. Kill the complete guest process group and
        // reap the supervisor so no child is left owned by the daemon.
        let kill_result = unsafe { libc::kill(-self.pid, libc::SIGKILL) };
        if kill_result != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
        self.wait()
    }
}

#[cfg(target_os = "linux")]
impl Drop for RootlessProcess {
    fn drop(&mut self) {
        if self.running {
            unsafe {
                libc::kill(-self.pid, libc::SIGKILL);
                libc::kill(self.pid, libc::SIGKILL);
            }
            let _ = wait_for_child(self.pid);
            self.running = false;
        }
        let _ = std::fs::remove_dir(&self.runtime_mount);
    }
}

#[cfg(not(target_os = "linux"))]
#[derive(Debug)]
pub struct RootlessProcess;

/// Configurable resource limits for a rootless guest process.
#[derive(Debug, Clone, Copy)]
pub struct ResourceLimits {
    pub address_space_bytes: u64,
    pub cpu_seconds: u64,
    pub max_open_files: u64,
    pub max_file_size_bytes: u64,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            address_space_bytes: 512 * 1024 * 1024,
            cpu_seconds: 300,
            max_open_files: 256,
            max_file_size_bytes: 64 * 1024 * 1024,
        }
    }
}

impl RootlessNamespaceInfo {
    /// Whether kernel settings appear to permit an unprivileged user namespace.
    pub fn potentially_available(self) -> bool {
        self.current_user_namespace_visible
            && self.max_user_namespaces.is_none_or(|limit| limit > 0)
            && self.unprivileged_userns_clone != Some(false)
    }
}

fn parse_sysctl_bool(value: &str) -> Option<bool> {
    match value.trim() {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

fn parse_namespace_limit(value: &str) -> Option<u64> {
    value.trim().parse().ok()
}

/// Inspect user-namespace policy without changing host state or requiring root.
pub fn rootless_namespace_info() -> RootlessNamespaceInfo {
    #[cfg(target_os = "linux")]
    {
        let current_user_namespace_visible = Path::new("/proc/self/ns/user").exists();
        let uid_map_readable = std::fs::read_to_string("/proc/self/uid_map").is_ok();
        let gid_map_readable = std::fs::read_to_string("/proc/self/gid_map").is_ok();
        let mount_namespace_visible = Path::new("/proc/self/ns/mnt").exists();
        let pid_namespace_visible = Path::new("/proc/self/ns/pid").exists();
        let network_namespace_visible = Path::new("/proc/self/ns/net").exists();
        let unprivileged_userns_clone =
            std::fs::read_to_string("/proc/sys/kernel/unprivileged_userns_clone")
                .ok()
                .and_then(|value| parse_sysctl_bool(&value));
        let max_user_namespaces = std::fs::read_to_string("/proc/sys/user/max_user_namespaces")
            .ok()
            .and_then(|value| parse_namespace_limit(&value));

        RootlessNamespaceInfo {
            current_user_namespace_visible,
            uid_map_readable,
            gid_map_readable,
            mount_namespace_visible,
            pid_namespace_visible,
            network_namespace_visible,
            unprivileged_userns_clone,
            max_user_namespaces,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        RootlessNamespaceInfo {
            current_user_namespace_visible: false,
            uid_map_readable: false,
            gid_map_readable: false,
            mount_namespace_visible: false,
            pid_namespace_visible: false,
            network_namespace_visible: false,
            unprivileged_userns_clone: None,
            max_user_namespaces: None,
        }
    }
}

/// Attempt user-namespace creation in a disposable child process.
///
/// The parent process is never moved into a namespace. The child performs only
/// the unshare syscall, reads errno on failure, and exits immediately. This
/// verifies user-namespace creation only; it does not test UID/GID mapping,
/// mount namespaces, PID namespaces, or rootfs setup.
pub fn probe_user_namespace_creation() -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: the child branch below performs only async-signal-safe
        // operations before _exit; it never resumes normal Rust execution.
        let pid = unsafe { libc::fork() };
        if pid < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if pid == 0 {
            // SAFETY: after fork the child uses only unshare, a direct errno
            // read, and _exit; it does not touch inherited Rust runtime state.
            let result = unsafe { libc::unshare(libc::CLONE_NEWUSER) };
            if result == 0 {
                unsafe { libc::_exit(0) };
            }
            let errno = unsafe { *libc::__errno_location() };
            unsafe { libc::_exit(errno.clamp(1, 255)) };
        }

        let mut status = 0;
        loop {
            // SAFETY: status is a valid writable pointer and pid is the child
            // returned by fork; waitpid does not retain the pointer.
            let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
            if waited == pid {
                break;
            }
            if waited < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
        }

        if libc::WIFEXITED(status) {
            let code = libc::WEXITSTATUS(status);
            if code == 0 {
                Ok(())
            } else {
                Err(std::io::Error::from_raw_os_error(code))
            }
        } else {
            Err(std::io::Error::other(
                "user-namespace probe child did not exit normally",
            ))
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "user namespaces are only available on Linux",
        ))
    }
}

/// Exercise user mapping, private mount setup, and PID namespace creation.
///
/// A disposable child enters a user namespace and blocks on a pipe. The parent
/// installs its UID/GID maps, then releases it to create a private mount
/// namespace and PID namespace. A grandchild verifies that it becomes PID 1.
/// No host namespace or mount propagation is changed; no guest rootfs is mounted.
#[cfg(target_os = "linux")]
pub fn probe_rootless_user_mount_and_pid_namespaces() -> io::Result<UserNamespaceMapping> {
    let mut ready_pipe = [0; 2];
    let mut release_pipe = [0; 2];

    // SAFETY: pipe2 initializes the two descriptors in each valid array.
    if unsafe { libc::pipe2(ready_pipe.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::pipe2(release_pipe.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        let error = io::Error::last_os_error();
        unsafe {
            libc::close(ready_pipe[0]);
            libc::close(ready_pipe[1]);
        }
        return Err(error);
    }

    // SAFETY: the child performs only close/unshare/read/write/mount/_exit
    // syscalls after fork and never resumes normal Rust execution.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        let error = io::Error::last_os_error();
        unsafe {
            libc::close(ready_pipe[0]);
            libc::close(ready_pipe[1]);
            libc::close(release_pipe[0]);
            libc::close(release_pipe[1]);
        }
        return Err(error);
    }

    if pid == 0 {
        unsafe {
            // Give the guest supervisor and its descendants a dedicated host
            // process group so stop/drop can clean up the complete service tree.
            if libc::setpgid(0, 0) != 0 {
                libc::_exit(125);
            }
            libc::close(ready_pipe[0]);
            libc::close(release_pipe[1]);

            let namespace_result = libc::unshare(libc::CLONE_NEWUSER);
            let result_byte = if namespace_result == 0 {
                0_u8
            } else {
                (*libc::__errno_location()).clamp(1, 255) as u8
            };
            if libc::write(ready_pipe[1], (&result_byte as *const u8).cast(), 1) != 1 {
                libc::_exit(248);
            }
            if result_byte != 0 {
                libc::_exit(result_byte as i32);
            }

            let mut release = 0_u8;
            if libc::read(release_pipe[0], (&mut release as *mut u8).cast(), 1) != 1 || release != 1
            {
                libc::_exit(247);
            }

            if libc::unshare(libc::CLONE_NEWNS) != 0 {
                let errno = *libc::__errno_location();
                libc::_exit(errno.clamp(1, 255));
            }
            if libc::mount(
                std::ptr::null(),
                c"/".as_ptr(),
                std::ptr::null(),
                (libc::MS_REC | libc::MS_PRIVATE) as libc::c_ulong,
                std::ptr::null(),
            ) != 0
            {
                let errno = *libc::__errno_location();
                libc::_exit(errno.clamp(1, 255));
            }
            if libc::unshare(libc::CLONE_NEWPID) != 0 {
                let errno = *libc::__errno_location();
                libc::_exit(errno.clamp(1, 255));
            }
            let init_pid = libc::fork();
            if init_pid < 0 {
                let errno = *libc::__errno_location();
                libc::_exit(errno.clamp(1, 255));
            }
            if init_pid == 0 {
                libc::_exit(if libc::getpid() == 1 { 0 } else { 246 });
            }

            let mut init_status = 0;
            loop {
                let waited = libc::waitpid(init_pid, &mut init_status, 0);
                if waited == init_pid {
                    break;
                }
                if waited < 0 {
                    let errno = *libc::__errno_location();
                    if errno == libc::EINTR {
                        continue;
                    }
                    libc::_exit(errno.clamp(1, 255));
                }
            }
            if !libc::WIFEXITED(init_status) || libc::WEXITSTATUS(init_status) != 0 {
                libc::_exit(245);
            }
            libc::_exit(0);
        }
    }

    // Parent owns the opposite ends of both synchronization pipes.
    unsafe {
        libc::close(ready_pipe[1]);
        libc::close(release_pipe[0]);
    }

    let mut ready = 0_u8;
    // SAFETY: ready points to one writable byte and the pipe descriptor is open.
    let read_result = unsafe { libc::read(ready_pipe[0], (&mut ready as *mut u8).cast(), 1) };
    unsafe { libc::close(ready_pipe[0]) };
    if read_result != 1 || ready != 0 {
        unsafe {
            libc::close(release_pipe[1]);
            libc::kill(pid, libc::SIGKILL);
        }
        let status = wait_for_child(pid)?;
        let _ = status;
        return Err(if read_result == 1 {
            io::Error::from_raw_os_error(ready as i32)
        } else {
            io::Error::last_os_error()
        });
    }

    let mapping = match configure_user_namespace_mappings(pid) {
        Ok(mapping) => mapping,
        Err(error) => {
            unsafe {
                libc::close(release_pipe[1]);
                libc::kill(pid, libc::SIGKILL);
            }
            let _ = wait_for_child(pid);
            return Err(error);
        }
    };

    let release = 1_u8;
    // SAFETY: release points to one readable byte for the waiting child.
    let write_result = unsafe { libc::write(release_pipe[1], (&release as *const u8).cast(), 1) };
    unsafe { libc::close(release_pipe[1]) };
    if write_result != 1 {
        unsafe { libc::kill(pid, libc::SIGKILL) };
        let _ = wait_for_child(pid);
        return Err(io::Error::last_os_error());
    }

    let status = wait_for_child(pid)?;
    if libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0 {
        Ok(mapping)
    } else if libc::WIFEXITED(status) {
        Err(io::Error::from_raw_os_error(libc::WEXITSTATUS(status)))
    } else {
        Err(io::Error::other(
            "rootless namespace probe child did not exit normally",
        ))
    }
}

#[cfg(target_os = "linux")]
fn wait_for_child(pid: libc::pid_t) -> io::Result<libc::c_int> {
    let mut status = 0;
    loop {
        // SAFETY: status is a valid writable pointer and pid is our child.
        let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
        if waited == pid {
            return Ok(status);
        }
        if waited < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub fn probe_rootless_user_mount_and_pid_namespaces() -> std::io::Result<UserNamespaceMapping> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "rootless user, mount, and PID namespace probes are only available on Linux",
    ))
}

/// The single-ID mapping installed for a rootless user namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserNamespaceMapping {
    /// Namespace UID 0 maps to this unprivileged host UID.
    pub host_uid: u32,
    /// Namespace GID 0 maps to this unprivileged host GID.
    pub host_gid: u32,
}

#[cfg(target_os = "linux")]
fn format_id_map(host_id: u32) -> String {
    format!("0 {host_id} 1\n")
}

/// Configure a paused child that has already entered a new user namespace.
///
/// The caller must keep the child blocked until this function returns, then
/// release it to continue. This helper writes only the child's procfs mapping
/// files; it does not create namespaces, synchronize a child, or launch a guest.
#[cfg(target_os = "linux")]
pub fn configure_user_namespace_mappings(
    child_pid: libc::pid_t,
) -> io::Result<UserNamespaceMapping> {
    if child_pid <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "child PID must be a positive process ID",
        ));
    }

    // SAFETY: geteuid/getegid take no pointers and only read process credentials.
    let mapping = UserNamespaceMapping {
        host_uid: unsafe { libc::geteuid() },
        host_gid: unsafe { libc::getegid() },
    };
    let proc_child = Path::new("/proc").join(child_pid.to_string());

    // The kernel requires setgroups to be disabled before an unprivileged
    // process writes gid_map. Fail closed if this operation is unavailable.
    std::fs::write(proc_child.join("setgroups"), "deny\n")?;
    std::fs::write(proc_child.join("uid_map"), format_id_map(mapping.host_uid))?;
    std::fs::write(proc_child.join("gid_map"), format_id_map(mapping.host_gid))?;

    Ok(mapping)
}

// Use only ranges delegated to the invoking user by the host administrator.
#[cfg(target_os = "linux")]
fn delegated_range(path: &str, id: u32, username: &str) -> io::Result<u32> {
    let numeric = id.to_string();
    let data = std::fs::read_to_string(path)?;
    for line in data.lines() {
        let fields: Vec<_> = line.split(':').collect();
        if fields.len() != 3 || (fields[0] != username && fields[0] != numeric) {
            continue;
        }
        if let (Ok(start), Ok(count)) = (fields[1].parse::<u32>(), fields[2].parse::<u32>()) {
            if count >= 65535
                && start > 0
                && start.checked_add(65534).is_some()
                && !(start..=start + 65534).contains(&id)
            {
                return Ok(start);
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("NELRoot requires a delegated range of at least 65535 IDs in {path}"),
    ))
}

#[cfg(target_os = "linux")]
fn configure_package_namespace(pid: libc::pid_t) -> io::Result<UserNamespaceMapping> {
    let uid = unsafe { libc::geteuid() };
    let gid = unsafe { libc::getegid() };
    let passwd = std::fs::read_to_string("/etc/passwd")?;
    let uid_text = uid.to_string();
    let username = passwd
        .lines()
        .find_map(|line| {
            let fields: Vec<_> = line.split(':').collect();
            (fields.len() >= 3 && fields[2] == uid_text).then(|| fields[0])
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "host user not found"))?;
    let subuid = delegated_range("/etc/subuid", uid, username)?;
    let subgid = delegated_range("/etc/subgid", gid, username)?;
    for (helper, host, start) in [
        ("/usr/bin/newuidmap", uid, subuid),
        ("/usr/bin/newgidmap", gid, subgid),
    ] {
        let status = Command::new(helper)
            .args([
                pid.to_string(),
                "0".into(),
                host.to_string(),
                "1".into(),
                "1".into(),
                start.to_string(),
                "65535".into(),
            ])
            .env_clear()
            .status()?;
        if !status.success() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{helper} failed: {status}; check uidmap and subordinate IDs"),
            ));
        }
    }
    Ok(UserNamespaceMapping {
        host_uid: uid,
        host_gid: gid,
    })
}

/// Create a private mount namespace after user-namespace mappings are installed.
///
/// Call this inside the child after it has entered a user namespace and received
/// valid UID/GID maps. It creates a new mount namespace and makes propagation
/// recursively private. It does not mount a rootfs or launch a guest process.
#[cfg(target_os = "linux")]
pub fn prepare_private_mount_namespace() -> io::Result<()> {
    // SAFETY: unshare changes only the calling process's namespace membership.
    if unsafe { libc::unshare(libc::CLONE_NEWNS) } != 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: null source/filesystem/data are valid for a propagation change;
    // "/" is the mount target and MS_REC|MS_PRIVATE are mount flags.
    let result = unsafe {
        libc::mount(
            std::ptr::null(),
            c"/".as_ptr(),
            std::ptr::null(),
            (libc::MS_REC | libc::MS_PRIVATE) as libc::c_ulong,
            std::ptr::null(),
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }

    Ok(())
}

/// Validate a rootfs bind-mount destination without changing the filesystem.
#[cfg(target_os = "linux")]
fn validate_rootfs_mount_target(rootfs: &Path, target: &Path) -> io::Result<(CString, CString)> {
    let root = images::validate_rootfs(rootfs)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error.to_string()))?;
    let target_meta = std::fs::symlink_metadata(target)?;
    if target_meta.file_type().is_symlink() || !target_meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "rootfs mount target must be an existing real directory, not a symlink",
        ));
    }
    let target = target.canonicalize()?;
    if target == root || target.starts_with(&root) || root.starts_with(&target) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "rootfs and mount target must not contain one another",
        ));
    }
    if std::fs::read_dir(&target)?.next().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::DirectoryNotEmpty,
            "rootfs mount target must be empty",
        ));
    }

    Ok((
        CString::new(root.as_os_str().as_encoded_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "rootfs path contains NUL"))?,
        CString::new(target.as_os_str().as_encoded_bytes()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "mount target path contains NUL",
            )
        })?,
    ))
}

/// Bind-mount a validated rootfs read-only inside the caller's private mount namespace.
///
/// The destination must be an existing, empty directory outside the rootfs.
/// The caller is responsible for entering a mapped user namespace and making
/// mount propagation private first. On remount failure, the new bind mount is
/// detached before returning the original error. This does not pivot_root or
/// start a guest process.
#[cfg(target_os = "linux")]
pub fn bind_mount_rootfs_read_only(rootfs: &Path, target: &Path) -> io::Result<()> {
    let (root, target) = validate_rootfs_mount_target(rootfs, target)?;

    // SAFETY: both paths are canonicalized NUL-free C strings; bind mount is
    // confined to the caller's current mount namespace.
    if unsafe {
        libc::mount(
            root.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            libc::MS_BIND as libc::c_ulong,
            std::ptr::null(),
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }

    // Keep the imported image immutable by default. A later runtime stage can
    // provide explicit writable tmpfs mounts for /tmp and other guest paths.
    let remount_result = unsafe {
        libc::mount(
            std::ptr::null(),
            target.as_ptr(),
            std::ptr::null(),
            (libc::MS_BIND | libc::MS_REMOUNT | libc::MS_RDONLY | libc::MS_NOSUID | libc::MS_NODEV)
                as libc::c_ulong,
            std::ptr::null(),
        )
    };
    if remount_result != 0 {
        let error = io::Error::last_os_error();
        // SAFETY: target is the mount point created above.
        unsafe {
            libc::umount2(target.as_ptr(), libc::MNT_DETACH);
        }
        return Err(error);
    }

    Ok(())
}

/// Validate a mounted rootfs and its real /run and /tmp directories.
#[cfg(target_os = "linux")]
fn validate_pivot_root_target(
    rootfs_mount_target: &Path,
) -> io::Result<(std::path::PathBuf, std::path::PathBuf)> {
    let root_meta = std::fs::symlink_metadata(rootfs_mount_target)?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "pivot_root target must be an existing real directory, not a symlink",
        ));
    }
    let root = rootfs_mount_target.canonicalize()?;
    let put_old = root.join("run/lock");
    let put_old_meta = std::fs::symlink_metadata(&put_old).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "rootfs must contain an empty real /run/lock directory for pivot_root: {error}"
            ),
        )
    })?;
    if put_old_meta.file_type().is_symlink()
        || !put_old_meta.is_dir()
        || std::fs::read_dir(&put_old)?.next().is_some()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "rootfs /run/lock must be an existing empty real directory for pivot_root",
        ));
    }
    let tmp = root.join("tmp");
    let tmp_meta = std::fs::symlink_metadata(&tmp).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("rootfs must contain a real /tmp directory: {error}"),
        )
    })?;
    if tmp_meta.file_type().is_symlink() || !tmp_meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "rootfs /tmp must be an existing real directory, not a symlink",
        ));
    }
    Ok((root, tmp))
}

/// Enter a previously bind-mounted rootfs and detach the previous root.
///
/// Call only in the isolated child after UID/GID mapping and private mount
/// namespace setup. The empty /run/lock directory is used as pivot_root's put_old
/// on the same rootfs mount; after detaching the old root, a bounded tmpfs is
/// mounted over /tmp. The imported rootfs is never modified.
#[cfg(target_os = "linux")]
pub fn enter_rootfs_with_pivot(rootfs_mount_target: &Path) -> io::Result<()> {
    let (root, _tmp) = validate_pivot_root_target(rootfs_mount_target)?;
    let root_c = CString::new(root.as_os_str().as_encoded_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "rootfs path contains NUL"))?;
    if unsafe { libc::chdir(root_c.as_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::syscall(libc::SYS_pivot_root, c".".as_ptr(), c"run/lock".as_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::chdir(c"/".as_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::umount2(c"/run/lock".as_ptr(), libc::MNT_DETACH) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe {
        libc::mount(
            c"tmpfs".as_ptr(),
            c"/tmp".as_ptr(),
            c"tmpfs".as_ptr(),
            (libc::MS_NOSUID | libc::MS_NODEV) as libc::c_ulong,
            c"mode=1777,size=16m".as_ptr().cast::<libc::c_void>(),
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Clone, Copy)]
struct RootlessChildFailure {
    stage: i32,
    errno: i32,
}

#[cfg(target_os = "linux")]
fn validate_rootless_launch(
    rootfs: &Path,
    target: &Path,
    program: &str,
    guest_cwd: &Path,
) -> io::Result<()> {
    if unsafe { libc::geteuid() } == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "rootless launch must be started by an unprivileged host user, not host UID 0",
        ));
    }
    if !program.starts_with('/') || program.as_bytes().contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "guest executable must be an absolute path such as /bin/sh",
        ));
    }
    validate_guest_cwd(guest_cwd)
        .map_err(|message| io::Error::new(io::ErrorKind::InvalidInput, message))?;
    let tmp = rootfs.join("tmp");
    let metadata = std::fs::symlink_metadata(&tmp)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "rootfs must contain a real /tmp directory for the isolated writable tmpfs",
        ));
    }
    // The rootless backend uses /run as pivot_root's put_old directory.
    // It may contain guest runtime files; do not require it to be empty.
    let run = rootfs.join("run");
    let run_metadata = std::fs::symlink_metadata(&run)?;
    if run_metadata.file_type().is_symlink() || !run_metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "rootfs /run must be an existing real directory for pivot_root",
        ));
    }
    let root = rootfs.canonicalize()?;
    let target_meta = std::fs::symlink_metadata(target)?;
    if target_meta.file_type().is_symlink() || !target_meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "runtime mount target must be an existing real directory",
        ));
    }
    let target = target.canonicalize()?;
    if root == target || root.starts_with(&target) || target.starts_with(&root) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "runtime mount target and rootfs must not contain one another",
        ));
    }
    if std::fs::read_dir(&target)?.next().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::DirectoryNotEmpty,
            "runtime mount target must be empty",
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
unsafe fn rootless_child_fail(error_fd: libc::c_int, stage: i32) -> ! {
    let failure = RootlessChildFailure {
        stage,
        errno: unsafe { *libc::__errno_location() },
    };
    unsafe {
        libc::write(
            error_fd,
            (&failure as *const RootlessChildFailure).cast(),
            std::mem::size_of::<RootlessChildFailure>(),
        );
        libc::_exit(127);
    }
}

#[cfg(target_os = "linux")]
fn read_child_failure(fd: libc::c_int) -> io::Result<Option<RootlessChildFailure>> {
    let mut failure = std::mem::MaybeUninit::<RootlessChildFailure>::uninit();
    let mut received = 0_usize;
    while received < std::mem::size_of::<RootlessChildFailure>() {
        let result = unsafe {
            libc::read(
                fd,
                failure.as_mut_ptr().cast::<u8>().add(received).cast(),
                std::mem::size_of::<RootlessChildFailure>() - received,
            )
        };
        if result == 0 {
            break;
        }
        if result < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        received += result as usize;
    }
    if received == 0 {
        Ok(None)
    } else if received == std::mem::size_of::<RootlessChildFailure>() {
        Ok(Some(unsafe { failure.assume_init() }))
    } else {
        Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "rootless child returned a truncated setup error",
        ))
    }
}

/// Spawn a same-architecture program in an isolated rootless guest.
///
/// The parent installs single-ID UID/GID maps before releasing the child. The
/// guest receives private user, mount, PID and network namespaces, a read-only
/// image rootfs, bounded writable tmpfs mounts, resource limits and no_new_privs.
/// The image is not modified. The returned handle owns the host-side supervisor
/// and its dedicated process group; callers must retain it to keep the service
/// alive, and dropping it terminates and reaps the guest.
#[cfg(target_os = "linux")]
pub fn spawn_rootless_image_with_env(
    image_name: &str,
    program: &str,
    arguments: &[String],
    guest_cwd: &Path,
    environment: &BTreeMap<String, String>,
    limits: ResourceLimits,
) -> Result<RootlessProcess, Box<dyn std::error::Error>> {
    let catalog = images::load_catalog()?;
    let image = catalog
        .images
        .iter()
        .find(|image| image.name == image_name)
        .ok_or_else(|| format!("image '{image_name}' is not registered"))?;
    if !host_architecture_matches(&image.architecture) {
        return Err(format!("image architecture '{}' does not match host architecture '{}'; cross-architecture execution is not implemented",
            image.architecture, std::env::consts::ARCH).into());
    }
    let rootfs = images::validate_rootfs(Path::new(
        image
            .source
            .as_deref()
            .ok_or("registered image has no root filesystem path")?,
    ))?;

    spawn_rootfs(
        &rootfs,
        program,
        arguments,
        guest_cwd,
        environment,
        limits,
        false,
    )
}

/// Run a trusted, user-owned environment. Keep imported image and service launches read-only.
#[cfg(target_os = "linux")]
pub fn spawn_environment(
    rootfs: &Path,
    program: &str,
    arguments: &[String],
) -> Result<RootlessProcess, Box<dyn std::error::Error>> {
    use std::os::unix::fs::MetadataExt;
    let uid = unsafe { libc::geteuid() };
    let meta = std::fs::symlink_metadata(rootfs)?;
    if !meta.is_dir() || meta.uid() != uid || uid == 0 {
        return Err("expected a private root owned by the unprivileged caller".into());
    }
    for name in ["tmp", "run", "proc", "dev"] {
        let path = rootfs.join(name);
        if !path.try_exists()? {
            std::fs::create_dir(&path)?;
        }
        if !std::fs::symlink_metadata(path)?.is_dir() {
            return Err(format!("unsafe mount target /{name}").into());
        }
    }
    // Some enterprise images ship /root as 0550. Only make the guest
    // owner's home writable, using a directory fd that cannot follow links.
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let home = rootfs.join("root");
    if !home.try_exists()? {
        std::fs::create_dir(&home)?;
    }
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(home)?;
    let mode = handle.metadata()?.permissions().mode();
    if mode & 0o700 != 0o700 {
        handle.set_permissions(std::fs::Permissions::from_mode((mode & 0o777) | 0o700))?;
    }
    // Host networking needs the host resolver, not stale image DNS settings.
    if matches!(
        std::env::var("NELROOT_ENV_NETWORK").as_deref(),
        Ok("host" | "nat")
    ) {
        let etc = rootfs.join("etc");
        if !std::fs::symlink_metadata(&etc)?.is_dir() {
            return Err("unsafe guest /etc directory".into());
        }
        let resolver = if std::env::var("NELROOT_ENV_NETWORK").as_deref() == Ok("nat") {
            b"nameserver 10.0.2.3\n".to_vec()
        } else {
            std::fs::read("/etc/resolv.conf")?
        };
        // Prefer upstream DNS when systemd-resolved publishes a usable list.
        let resolver = if String::from_utf8_lossy(&resolver)
            .lines()
            .any(|line| line.trim() == "nameserver 127.0.0.53")
        {
            std::fs::read("/run/systemd/resolve/resolv.conf")
                .ok()
                .filter(|data| {
                    String::from_utf8_lossy(data).lines().any(|line| {
                        line.split_whitespace()
                            .nth(1)
                            .and_then(|value| value.parse::<std::net::IpAddr>().ok())
                            .is_some_and(|ip| line.starts_with("nameserver ") && !ip.is_loopback())
                    })
                })
                .unwrap_or(resolver)
        } else {
            resolver
        };
        let destination = etc.join("resolv.conf");
        let temporary = etc.join(format!(".nelroot-resolv-{}", std::process::id()));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&temporary)?;
        use std::io::Write;
        let result = file
            .write_all(&resolver)
            .and_then(|_| std::fs::rename(&temporary, &destination));
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        result?;
    }
    let vars = BTreeMap::from([
        ("HOME".into(), "/root".into()),
        (
            "TERM".into(),
            std::env::var("TERM").unwrap_or_else(|_| "xterm".into()),
        ),
        ("LANG".into(), "C".into()),
    ]);
    fn limit(
        key: &str,
        default: u64,
        min: u64,
        max: u64,
    ) -> Result<u64, Box<dyn std::error::Error>> {
        match std::env::var(key) {
            Ok(value) => {
                let number = value.parse::<u64>()?;
                if !(min..=max).contains(&number) {
                    return Err(format!("{key} must be between {min} and {max}").into());
                }
                Ok(number)
            }
            Err(std::env::VarError::NotPresent) => Ok(default),
            Err(error) => Err(error.into()),
        }
    }
    spawn_rootfs(
        rootfs,
        program,
        arguments,
        Path::new("/"),
        &vars,
        ResourceLimits {
            address_space_bytes: limit("NELROOT_ENV_MEMORY_MB", 4096, 128, 65536)? * 1024 * 1024,
            cpu_seconds: limit("NELROOT_ENV_CPU_SECONDS", 1800, 1, 86400)?,
            max_open_files: limit("NELROOT_ENV_OPEN_FILES", 4096, 64, 65536)?,
            max_file_size_bytes: limit("NELROOT_ENV_FILE_MB", 2048, 1, 65536)? * 1024 * 1024,
        },
        true,
    )
}

#[cfg(target_os = "linux")]
pub fn run_environment(
    rootfs: &Path,
    program: &str,
    arguments: &[String],
) -> Result<ExitStatus, Box<dyn std::error::Error>> {
    let mut guest = spawn_environment(rootfs, program, arguments)?;
    // Hand the controlling terminal to the guest, including if it stopped on its first read.
    let fg = unsafe { libc::tcgetpgrp(0) };
    let switched =
        fg > 0 && fg == unsafe { libc::getpgrp() } && unsafe { libc::tcsetpgrp(0, guest.pid) } == 0;
    if switched {
        unsafe {
            libc::kill(-guest.pid, libc::SIGCONT);
        }
    }
    let status = guest.wait();
    if switched {
        unsafe {
            let mut mask = std::mem::zeroed();
            let mut old = std::mem::zeroed();
            libc::sigemptyset(&mut mask);
            libc::sigaddset(&mut mask, libc::SIGTTOU);
            libc::pthread_sigmask(libc::SIG_BLOCK, &mask, &mut old);
            libc::tcsetpgrp(0, fg);
            libc::pthread_sigmask(libc::SIG_SETMASK, &old, std::ptr::null_mut());
        }
    }
    Ok(status?)
}

#[cfg(target_os = "linux")]
fn spawn_rootfs(
    rootfs: &Path,
    program: &str,
    arguments: &[String],
    guest_cwd: &Path,
    environment: &BTreeMap<String, String>,
    limits: ResourceLimits,
    persistent: bool,
) -> Result<RootlessProcess, Box<dyn std::error::Error>> {
    let nat = persistent && std::env::var("NELROOT_ENV_NETWORK").as_deref() == Ok("nat");
    let ports: Vec<(String, u16, u16)> = if nat {
        serde_json::from_str(&std::env::var("NELROOT_ENV_PORTS").unwrap_or_else(|_| "[]".into()))?
    } else {
        Vec::new()
    };
    check_session_ports(&ports)?;
    let host_net = persistent && std::env::var("NELROOT_ENV_NETWORK").as_deref() == Ok("host");
    // Some hosted CI/container environments deny CLONE_NEWNET even when
    // user, mount and PID namespaces are available. Keep strict isolation as
    // the default; allow an explicit opt-in for smoke tests that do not need
    // networking. In that mode the guest shares the host network namespace.
    let allow_shared_network = !persistent
        && std::env::var("NELROOT_ALLOW_SHARED_NETWORK")
            .is_ok_and(|value| value == "1" || value.eq_ignore_ascii_case("true"));
    if allow_shared_network {
        eprintln!(
            "NELRoot: shared-network fallback is enabled; guest networking may not be isolated"
        );
    }

    std::fs::create_dir_all(crate::core::config::runtime_dir())?;
    let runtime_root = crate::core::config::runtime_dir().canonicalize()?;
    let unique = format!(
        "rootfs-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    );
    let target = runtime_root.join(unique);
    std::fs::create_dir(&target)?;
    if let Err(error) = validate_rootless_launch(rootfs, &target, program, guest_cwd) {
        let _ = std::fs::remove_dir(&target);
        return Err(error.into());
    }

    let root_c = CString::new(rootfs.as_os_str().as_encoded_bytes())?;
    let target_c = CString::new(target.as_os_str().as_encoded_bytes())?;
    let cwd_c = CString::new(guest_cwd.as_os_str().as_encoded_bytes())?;
    let program_c = CString::new(program)?;
    let mut argv = Vec::with_capacity(arguments.len() + 2);
    argv.push(program_c.clone());
    for argument in arguments {
        argv.push(CString::new(argument.as_bytes())?);
    }
    let mut argv_ptrs: Vec<*const libc::c_char> = argv.iter().map(|value| value.as_ptr()).collect();
    argv_ptrs.push(std::ptr::null());

    let mut guest_environment = BTreeMap::from([
        (
            "PATH".to_owned(),
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".to_owned(),
        ),
        ("HOME".to_owned(), "/tmp".to_owned()),
        ("USER".to_owned(), "root".to_owned()),
        ("LOGNAME".to_owned(), "root".to_owned()),
    ]);
    for (key, value) in environment {
        if key.is_empty()
            || key.len() > 128
            || !key.chars().enumerate().all(|(index, character)| {
                if index == 0 {
                    character.is_ascii_alphabetic() || character == '_'
                } else {
                    character.is_ascii_alphanumeric() || character == '_'
                }
            })
            || value.contains('\0')
            || value.contains('\n')
            || value.contains('\r')
        {
            let _ = std::fs::remove_dir(&target);
            return Err(format!("invalid guest environment variable '{key}'").into());
        }
        guest_environment.insert(key.clone(), value.clone());
    }
    let env: Vec<CString> = guest_environment
        .iter()
        .map(|(key, value)| CString::new(format!("{key}={value}")))
        .collect::<Result<_, _>>()?;
    let mut env_ptrs: Vec<*const libc::c_char> = env.iter().map(|value| value.as_ptr()).collect();
    env_ptrs.push(std::ptr::null());

    let mut ready_pipe = [0; 2];
    let mut release_pipe = [0; 2];
    let mut error_pipe = [0; 2];
    if unsafe { libc::pipe2(ready_pipe.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        let error = io::Error::last_os_error();
        let _ = std::fs::remove_dir(&target);
        return Err(error.into());
    }
    if unsafe { libc::pipe2(release_pipe.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        let error = io::Error::last_os_error();
        unsafe {
            libc::close(ready_pipe[0]);
            libc::close(ready_pipe[1]);
        }
        let _ = std::fs::remove_dir(&target);
        return Err(error.into());
    }
    if unsafe { libc::pipe2(error_pipe.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        let error = io::Error::last_os_error();
        unsafe {
            libc::close(ready_pipe[0]);
            libc::close(ready_pipe[1]);
            libc::close(release_pipe[0]);
            libc::close(release_pipe[1]);
        }
        let _ = std::fs::remove_dir(&target);
        return Err(error.into());
    }

    let launcher_pid = unsafe { libc::getpid() };
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        let error = io::Error::last_os_error();
        unsafe {
            libc::close(ready_pipe[0]);
            libc::close(ready_pipe[1]);
            libc::close(release_pipe[0]);
            libc::close(release_pipe[1]);
            libc::close(error_pipe[0]);
            libc::close(error_pipe[1]);
        }
        let _ = std::fs::remove_dir(&target);
        return Err(error.into());
    }

    if pid == 0 {
        unsafe {
            // Give the guest supervisor and its descendants a dedicated host
            // process group so stop/drop can clean up the complete service tree.
            if libc::setpgid(0, 0) != 0 {
                libc::_exit(125);
            }
            libc::close(ready_pipe[0]);
            libc::close(release_pipe[1]);
            libc::close(error_pipe[0]);

            if libc::unshare(libc::CLONE_NEWUSER) != 0 {
                let errno = *libc::__errno_location();
                let value = errno.clamp(1, 255) as u8;
                libc::write(ready_pipe[1], (&value as *const u8).cast(), 1);
                libc::_exit(125);
            }
            // Set after entering the user namespace, which changes credentials.
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0
                || libc::getppid() != launcher_pid
            {
                libc::_exit(125);
            }
            let ready = 0_u8;
            if libc::write(ready_pipe[1], (&ready as *const u8).cast(), 1) != 1 {
                libc::_exit(125);
            }
            if !nat {
                libc::close(ready_pipe[1]);
            }

            let mut release = 0_u8;
            if libc::read(release_pipe[0], (&mut release as *mut u8).cast(), 1) != 1 || release != 1
            {
                libc::_exit(125);
            }
            if !nat {
                libc::close(release_pipe[0]);
            }

            // Prefer a private network namespace. Only fall back to the
            // host network when the caller explicitly opted in and the host
            // denied namespace creation with EPERM.
            if !host_net && libc::unshare(libc::CLONE_NEWNET) != 0 {
                let errno = *libc::__errno_location();
                if !(allow_shared_network && errno == libc::EPERM) {
                    rootless_child_fail(error_pipe[1], 13);
                }
            }

            if nat {
                if libc::write(ready_pipe[1], (&0u8 as *const u8).cast(), 1) != 1 {
                    libc::_exit(125);
                }
                libc::close(ready_pipe[1]);
                if libc::read(release_pipe[0], (&mut release as *mut u8).cast(), 1) != 1
                    || release != 1
                {
                    libc::_exit(125);
                }
                libc::close(release_pipe[0]);
            }
            if libc::unshare(libc::CLONE_NEWNS) != 0 {
                rootless_child_fail(error_pipe[1], 1);
            }
            if libc::mount(
                std::ptr::null(),
                c"/".as_ptr(),
                std::ptr::null(),
                (libc::MS_REC | libc::MS_PRIVATE) as libc::c_ulong,
                std::ptr::null(),
            ) != 0
            {
                rootless_child_fail(error_pipe[1], 2);
            }
            // Crear un namespace PID privado para el invitado.
            if libc::unshare(libc::CLONE_NEWPID) != 0 {
                rootless_child_fail(error_pipe[1], 14);
            }

            // Crear PID 1: ejecutará el programa invitado.
            let init_pid = nelroot_monitor_fork();
            if init_pid < 0 {
                rootless_child_fail(error_pipe[1], 15);
            }

            // El proceso original actúa como supervisor.
            if init_pid > 0 {
                libc::close(error_pipe[1]);

                let mut status = 0;
                loop {
                    let waited = libc::waitpid(init_pid, &mut status, 0);

                    if waited == init_pid {
                        break;
                    }

                    if waited < 0 {
                        let errno = *libc::__errno_location();
                        if errno == libc::EINTR {
                            continue;
                        }
                        libc::_exit(125);
                    }
                }

                if libc::WIFEXITED(status) {
                    libc::_exit(libc::WEXITSTATUS(status));
                }

                if libc::WIFSIGNALED(status) {
                    libc::_exit(128 + libc::WTERMSIG(status));
                }

                libc::_exit(125);
            }

            if libc::mount(
                root_c.as_ptr(),
                target_c.as_ptr(),
                std::ptr::null(),
                libc::MS_BIND as libc::c_ulong,
                std::ptr::null(),
            ) != 0
            {
                rootless_child_fail(error_pipe[1], 3);
            }

            // Preparar los montajes privados antes de hacer read-only la raíz.
            if libc::chdir(target_c.as_ptr()) != 0 {
                rootless_child_fail(error_pipe[1], 5);
            }

            if libc::mount(
                c"proc".as_ptr(),
                c"proc".as_ptr(),
                c"proc".as_ptr(),
                (libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC) as libc::c_ulong,
                std::ptr::null(),
            ) != 0
            {
                rootless_child_fail(error_pipe[1], 16);
            }

            if libc::mount(
                c"tmpfs".as_ptr(),
                c"dev".as_ptr(),
                c"tmpfs".as_ptr(),
                (libc::MS_NOSUID | libc::MS_NOEXEC) as libc::c_ulong,
                c"mode=755,size=4m".as_ptr().cast::<libc::c_void>(),
            ) != 0
            {
                rootless_child_fail(error_pipe[1], 17);
            }

            if persistent {
                // Allocate an independent PTY instance, never expose host PTYs.
                if libc::mkdir(c"dev/pts".as_ptr(), 0o755) != 0
                    || libc::mount(
                        c"devpts".as_ptr(),
                        c"dev/pts".as_ptr(),
                        c"devpts".as_ptr(),
                        (libc::MS_NOSUID | libc::MS_NOEXEC) as libc::c_ulong,
                        c"newinstance,ptmxmode=0666,mode=0620,gid=5"
                            .as_ptr()
                            .cast::<libc::c_void>(),
                    ) != 0
                    || libc::symlink(c"pts/ptmx".as_ptr(), c"dev/ptmx".as_ptr()) != 0
                {
                    rootless_child_fail(error_pipe[1], 19);
                }
                for (src, dst) in [
                    (c"/dev/null", c"dev/null"),
                    (c"/dev/zero", c"dev/zero"),
                    (c"/dev/urandom", c"dev/urandom"),
                    (c"/dev/random", c"dev/random"),
                    (c"/dev/tty", c"dev/tty"),
                ] {
                    let fd = libc::open(
                        dst.as_ptr(),
                        libc::O_CREAT | libc::O_EXCL | libc::O_WRONLY,
                        0o600 as libc::mode_t,
                    );
                    if fd < 0 {
                        rootless_child_fail(error_pipe[1], 19);
                    }
                    libc::close(fd);
                    if libc::mount(
                        src.as_ptr(),
                        dst.as_ptr(),
                        std::ptr::null(),
                        libc::MS_BIND as libc::c_ulong,
                        std::ptr::null(),
                    ) != 0
                    {
                        rootless_child_fail(error_pipe[1], 19);
                    }
                }
                for (src, dst) in [
                    (c"/proc/self/fd", c"dev/fd"),
                    (c"/proc/self/fd/0", c"dev/stdin"),
                    (c"/proc/self/fd/1", c"dev/stdout"),
                    (c"/proc/self/fd/2", c"dev/stderr"),
                ] {
                    if libc::symlink(src.as_ptr(), dst.as_ptr()) != 0 {
                        rootless_child_fail(error_pipe[1], 19);
                    }
                }
            }
            if !persistent
                && libc::mount(
                    c"tmpfs".as_ptr(),
                    c"tmp".as_ptr(),
                    c"tmpfs".as_ptr(),
                    (libc::MS_NOSUID | libc::MS_NODEV) as libc::c_ulong,
                    c"mode=1777,size=16m".as_ptr().cast::<libc::c_void>(),
                ) != 0
            {
                rootless_child_fail(error_pipe[1], 9);
            }

            if libc::chdir(c"/".as_ptr()) != 0 {
                rootless_child_fail(error_pipe[1], 7);
            }

            if libc::mount(
                std::ptr::null(),
                target_c.as_ptr(),
                std::ptr::null(),
                (libc::MS_BIND
                    | libc::MS_REMOUNT
                    | (if persistent { 0 } else { libc::MS_RDONLY })
                    | libc::MS_NOSUID
                    | libc::MS_NODEV) as libc::c_ulong,
                std::ptr::null(),
            ) != 0
            {
                rootless_child_fail(error_pipe[1], 4);
            }
            if libc::chdir(target_c.as_ptr()) != 0 {
                rootless_child_fail(error_pipe[1], 5);
            }
            if libc::syscall(libc::SYS_pivot_root, c".".as_ptr(), c"run".as_ptr()) != 0 {
                rootless_child_fail(error_pipe[1], 6);
            }
            if libc::chdir(c"/".as_ptr()) != 0 {
                rootless_child_fail(error_pipe[1], 7);
            }
            if libc::umount2(c"/run".as_ptr(), libc::MNT_DETACH) != 0 {
                rootless_child_fail(error_pipe[1], 8);
            }
            if libc::chdir(cwd_c.as_ptr()) != 0 {
                rootless_child_fail(error_pipe[1], 10);
            }
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                rootless_child_fail(error_pipe[1], 11);
            }
            if persistent {
                // Do not let guest root regain namespace administration on exec.
                for cap in 0..64 {
                    // Keep only filesystem and credential capabilities required by package managers.
                    if matches!(cap, 0 | 1 | 3 | 4 | 6 | 7) {
                        continue;
                    }
                    if libc::prctl(libc::PR_CAPBSET_DROP, cap, 0, 0, 0) != 0
                        && *libc::__errno_location() != libc::EINVAL
                    {
                        rootless_child_fail(error_pipe[1], 20);
                    }
                }
                if libc::syscall(
                    libc::SYS_close_range,
                    3u32,
                    u32::MAX,
                    libc::CLOSE_RANGE_CLOEXEC,
                ) != 0
                {
                    rootless_child_fail(error_pipe[1], 21);
                }
            }
            // Aplicar límites configurables al proceso invitado.
            let resource_limits = [
                (libc::RLIMIT_AS, limits.address_space_bytes),
                (libc::RLIMIT_CPU, limits.cpu_seconds),
                (libc::RLIMIT_NOFILE, limits.max_open_files),
                (libc::RLIMIT_FSIZE, limits.max_file_size_bytes),
                (libc::RLIMIT_CORE, 0),
            ];

            for (resource, value) in resource_limits {
                let limit = libc::rlimit {
                    rlim_cur: value as libc::rlim_t,
                    rlim_max: value as libc::rlim_t,
                };

                if libc::setrlimit(resource, &limit) != 0 {
                    rootless_child_fail(error_pipe[1], 18);
                }
            }

            libc::execve(program_c.as_ptr(), argv_ptrs.as_ptr(), env_ptrs.as_ptr());
            rootless_child_fail(error_pipe[1], 12);
        }
    }

    unsafe {
        libc::close(ready_pipe[1]);
        libc::close(release_pipe[0]);
        libc::close(error_pipe[1]);
    }
    let mut ready = 0_u8;
    let ready_result = loop {
        let result = unsafe { libc::read(ready_pipe[0], (&mut ready as *mut u8).cast(), 1) };
        if result < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
            continue;
        }
        break result;
    };
    unsafe {
        if !nat {
            libc::close(ready_pipe[0]);
        }
    }
    if ready_result != 1 || ready != 0 {
        unsafe {
            libc::close(release_pipe[1]);
            libc::kill(pid, libc::SIGKILL);
        }
        let _ = wait_for_child(pid);
        let _ = std::fs::remove_dir(&target);
        return Err(if ready_result == 1 {
            io::Error::from_raw_os_error(ready as i32).into()
        } else {
            io::Error::last_os_error().into()
        });
    }

    let mapping_result = if persistent {
        configure_package_namespace(pid)
    } else {
        configure_user_namespace_mappings(pid)
    };
    if let Err(error) = mapping_result {
        unsafe {
            libc::close(release_pipe[1]);
            libc::kill(pid, libc::SIGKILL);
        }
        let _ = wait_for_child(pid);
        unsafe {
            libc::close(error_pipe[0]);
        }
        let _ = std::fs::remove_dir(&target);
        return Err(error.into());
    }
    let release = 1_u8;
    let released = unsafe { libc::write(release_pipe[1], (&release as *const u8).cast(), 1) };
    unsafe {
        if !nat {
            libc::close(release_pipe[1]);
        }
    }
    if released != 1 {
        let error = io::Error::last_os_error();
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
        let _ = wait_for_child(pid);
        unsafe {
            libc::close(error_pipe[0]);
        }
        let _ = std::fs::remove_dir(&target);
        return Err(error.into());
    }

    let network = if nat {
        let mut byte = 0u8;
        let result = (|| -> Result<NatHelper, Box<dyn std::error::Error>> {
            let mut poll = libc::pollfd {
                fd: ready_pipe[0],
                events: libc::POLLIN,
                revents: 0,
            };
            if unsafe { libc::poll(&mut poll, 1, 10000) } <= 0
                || unsafe { libc::read(ready_pipe[0], (&mut byte as *mut u8).cast(), 1) } != 1
            {
                return Err("network namespace did not become ready".into());
            }
            let helper = configure_nat(pid, &target, &ports)?;
            if unsafe { libc::write(release_pipe[1], (&1u8 as *const u8).cast(), 1) } != 1 {
                return Err("network release failed".into());
            }
            Ok(helper)
        })();
        unsafe {
            libc::close(ready_pipe[0]);
            libc::close(release_pipe[1]);
        }
        match result {
            Ok(helper) => Some(helper),
            Err(error) => {
                unsafe {
                    libc::close(error_pipe[0]);
                    libc::kill(-pid, libc::SIGKILL);
                    libc::kill(pid, libc::SIGKILL);
                }
                let _ = wait_for_child(pid);
                let _ = std::fs::remove_dir(&target);
                return Err(error);
            }
        }
    } else {
        None
    };
    let child_failure = read_child_failure(error_pipe[0]);
    unsafe {
        libc::close(error_pipe[0]);
    }
    let child_failure = match child_failure {
        Ok(failure) => failure,
        Err(error) => {
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
                libc::kill(pid, libc::SIGKILL);
            }
            let _ = wait_for_child(pid);
            let _ = std::fs::remove_dir(&target);
            return Err(error.into());
        }
    };
    if let Some(failure) = child_failure {
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
            libc::kill(pid, libc::SIGKILL);
        }
        let _ = wait_for_child(pid);
        let _ = std::fs::remove_dir(&target);
        let stage = match failure.stage {
            1 => "create private mount namespace",
            2 => "make mount propagation private",
            3 => "bind-mount rootfs",
            4 => "remount rootfs read-only",
            5 => "enter rootfs mount",
            6 => "pivot_root",
            7 => "change to guest root",
            8 => "detach old root",
            9 => "mount writable /tmp",
            10 => "change guest working directory",
            11 => "enable no_new_privs",
            12 => "execute guest program",
            13 => "create private network namespace",
            14 => "create private PID namespace",
            15 => "start guest init process",
            16 => "mount guest /proc",
            17 => "mount private guest /dev",
            18 => "apply resource limits",
            19 => "populate private /dev",
            20 => "drop guest capabilities",
            21 => "close inherited descriptors",
            _ => "configure guest process",
        };
        let source = io::Error::from_raw_os_error(failure.errno);
        return Err(io::Error::new(
            source.kind(),
            format!("rootless runtime failed to {stage}: {source}"),
        )
        .into());
    }

    Ok(RootlessProcess {
        pid,
        runtime_mount: target,
        running: true,
        network,
    })
}

#[cfg(target_os = "linux")]
#[derive(Debug)]
struct NatHelper(std::process::Child);
#[cfg(target_os = "linux")]
impl Drop for NatHelper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
#[cfg(target_os = "linux")]
fn configure_nat(
    pid: libc::pid_t,
    target: &Path,
    ports: &[(String, u16, u16)],
) -> Result<NatHelper, Box<dyn std::error::Error>> {
    use std::io::Read;
    use std::os::{
        fd::AsRawFd,
        unix::{net::UnixStream, process::CommandExt},
    };
    use std::process::Stdio;
    use std::time::Duration;
    let (mut reader, writer) = UnixStream::pair()?;
    reader.set_read_timeout(Some(Duration::from_secs(10)))?;
    let fd = writer.as_raw_fd();
    // Keep the Unix socket path short even with a deeply nested NELROOT_HOME.
    let directory = std::fs::File::open(target)?;
    let socket = format!("/proc/self/fd/{}/nat.sock", directory.as_raw_fd());
    let mut command = Command::new("slirp4netns");
    command
        .args([
            "--configure",
            "--disable-host-loopback",
            "--mtu=1500",
            "--exit-fd=0",
        ])
        .arg(format!("--ready-fd={fd}"));
    if !ports.is_empty() {
        command
            .current_dir(target)
            .args(["--api-socket", "nat.sock"]);
    }
    command
        .arg(pid.to_string())
        .arg("tap0")
        .stdin(Stdio::piped())
        .stdout(Stdio::null());
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let helper = NatHelper(
        command
            .spawn()
            .map_err(|e| format!("cannot start slirp4netns: {e}"))?,
    );
    drop(writer);
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        let mut ready = [0u8; 1];
        reader
            .read_exact(&mut ready)
            .map_err(|e| format!("slirp4netns readiness failed: {e}"))?;
        for (proto, host, guest) in ports {
            let publish = || -> Result<(), Box<dyn std::error::Error>> {
                let mut stream = UnixStream::connect(&socket)?;
                stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                stream.set_write_timeout(Some(Duration::from_secs(5)))?;
                // slirp4netns handles one read per connection. Formatting directly
                // into the stream can split the JSON across several writes.
                send_forward(&mut stream, proto, *host, *guest)?;
                let mut response = Vec::new();
                stream.take(8193).read_to_end(&mut response)?;
                check_forwarding_reply(&response)
            };
            publish().map_err(|e| {
                format!("slirp4netns 127.0.0.1:{host} -> 10.0.2.100:{guest}/{proto}: {e}")
            })?;
        }
        Ok(())
    })();
    if !ports.is_empty() {
        let _ = std::fs::remove_file(&socket);
    }
    result?;
    Ok(helper)
}

#[cfg(target_os = "linux")]
fn send_forward(
    stream: &mut impl std::io::Write,
    proto: &str,
    host: u16,
    guest: u16,
) -> io::Result<()> {
    let data = forwarding_request(proto, host, guest)?;
    if stream.write(&data)? != data.len() {
        return Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "short slirp4netns API write",
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn forwarding_request(proto: &str, host: u16, guest: u16) -> io::Result<Vec<u8>> {
    if !matches!(proto, "tcp" | "udp") || host < 1024 || guest == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid NAT mapping",
        ));
    }
    Ok(serde_json::to_vec(
        &serde_json::json!({"execute":"add_hostfwd","arguments":{
            "proto":proto,"host_addr":"127.0.0.1","host_port":host,
            "guest_addr":"10.0.2.100","guest_port":guest
        }}),
    )?)
}

#[cfg(target_os = "linux")]
fn check_forwarding_reply(bytes: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    if bytes.len() > 8192 {
        return Err("oversized API reply".into());
    }
    let reply: serde_json::Value = serde_json::from_slice(bytes)?;
    if let Some(error) = reply.get("error") {
        return Err(format!(
            "forwarding rejected: {error}. Check whether the host port is already in use"
        )
        .into());
    }
    if !reply["return"].is_object() {
        return Err("invalid add_hostfwd response".into());
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod nat_tests {
    use super::*;
    #[test]
    fn one_write_for_debian_web() {
        #[derive(Default)]
        struct Capture(Vec<Vec<u8>>);
        impl io::Write for Capture {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> {
                self.0.push(b.to_vec());
                Ok(b.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut output = Capture::default();
        send_forward(&mut output, "tcp", 8080, 80).unwrap();
        assert_eq!(output.0.len(), 1);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output.0[0]).unwrap(),
            serde_json::json!({"arguments":{"guest_addr":"10.0.2.100","guest_port":80,"host_addr":"127.0.0.1","host_port":8080,"proto":"tcp"},"execute":"add_hostfwd"})
        );
        let mut tiny = [0u8; 4];
        assert!(send_forward(&mut &mut tiny[..], "tcp", 8080, 80).is_err());
    }
    #[test]
    fn complete_local_mapping() {
        for proto in ["tcp", "udp"] {
            let data = forwarding_request(proto, 8080, 8000).unwrap();
            let request: serde_json::Value = serde_json::from_slice(&data).unwrap();
            assert_eq!(request["execute"], "add_hostfwd");
            assert_eq!(
                request["arguments"],
                serde_json::json!({"proto":proto,"host_addr":"127.0.0.1","host_port":8080,"guest_addr":"10.0.2.100","guest_port":8000})
            );
        }
        assert!(forwarding_request("tcp", 80, 80).is_err());
        assert!(forwarding_request("udp", 8080, 0).is_err());
        assert!(forwarding_request("other", 8080, 80).is_err());
    }
    #[test]
    fn api_errors_are_preserved() {
        check_forwarding_reply(br#"{"return":{"id":0}}"#).unwrap();
        assert!(
            check_forwarding_reply(br#"{"error":{"desc":"busy"}}"#)
                .unwrap_err()
                .to_string()
                .contains("busy")
        );
        assert!(check_forwarding_reply(b"{}").is_err());
        assert!(check_forwarding_reply(b"{").is_err());
    }
}

/// Spawn a rootless guest process with the standard minimal environment.
#[cfg(target_os = "linux")]
pub fn spawn_rootless_image(
    image_name: &str,
    program: &str,
    arguments: &[String],
    guest_cwd: &Path,
    limits: ResourceLimits,
) -> Result<RootlessProcess, Box<dyn std::error::Error>> {
    spawn_rootless_image_with_env(
        image_name,
        program,
        arguments,
        guest_cwd,
        &BTreeMap::new(),
        limits,
    )
}

#[cfg(not(target_os = "linux"))]
pub fn spawn_rootless_image_with_env(
    _image_name: &str,
    _program: &str,
    _arguments: &[String],
    _guest_cwd: &Path,
    _environment: &BTreeMap<String, String>,
    _limits: ResourceLimits,
) -> Result<RootlessProcess, Box<dyn std::error::Error>> {
    Err("rootless guest processes are only supported on Linux hosts".into())
}

/// Run a rootless image command to completion. Long-running service callers
/// should use spawn_rootless_image and retain the returned supervisor.
#[cfg(target_os = "linux")]
pub fn run_rootless_image(
    image_name: &str,
    program: &str,
    arguments: &[String],
    guest_cwd: &Path,
    limits: ResourceLimits,
) -> Result<ExitStatus, Box<dyn std::error::Error>> {
    spawn_rootless_image(image_name, program, arguments, guest_cwd, limits)?
        .wait()
        .map_err(Into::into)
}

/// Whether this build contains the native Linux chroot process backend.
pub fn supported() -> bool {
    cfg!(target_os = "linux")
}

/// Whether the current process has the privilege required by chroot(2).
pub fn has_required_privileges() -> bool {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: geteuid has no pointer arguments or side effects.
        let is_root = unsafe { libc::geteuid() == 0 };
        let has_chroot_capability = std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|status| {
                status.lines().find_map(|line| {
                    line.strip_prefix("CapEff:")
                        .and_then(|value| u64::from_str_radix(value.trim(), 16).ok())
                })
            })
            .is_some_and(|effective| {
                let required = (1_u64 << 18) | (1_u64 << 7) | (1_u64 << 6);
                effective & required == required
            });
        is_root && has_chroot_capability
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

#[cfg(any(target_os = "linux", test))]
fn validate_guest_cwd(path: &Path) -> Result<(), &'static str> {
    if path.as_os_str().is_empty() || !path.is_absolute() {
        return Err("guest working directory must be an absolute path inside the image");
    }
    if path
        .components()
        .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err("guest working directory must not contain '..'");
    }
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
fn host_architecture_matches(guest: &str) -> bool {
    let host = std::env::consts::ARCH;
    matches!(
        (host, guest),
        ("aarch64", "aarch64" | "arm64")
            | ("x86_64", "x86_64" | "amd64")
            | ("x86", "x86" | "i686")
            | ("arm", "arm" | "armv7")
    )
}

/// Run one host-native program from a registered rootfs using Linux chroot(2).
///
/// The host kernel executes the guest ELF. This is not an independent ELF loader,
/// syscall emulator, or security sandbox. By default the child drops to uid/gid 65534.
pub fn run_image(
    image_name: &str,
    program: &str,
    arguments: &[String],
    guest_cwd: &Path,
    keep_root: bool,
) -> Result<ExitStatus, Box<dyn std::error::Error>> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (image_name, program, arguments, guest_cwd, keep_root);
        Err("the native chroot runtime is currently supported on Linux hosts only".into())
    }

    #[cfg(target_os = "linux")]
    {
        if !has_required_privileges() {
            return Err(
                "native chroot requires effective UID 0 plus CAP_SYS_CHROOT, CAP_SETUID and CAP_SETGID; ordinary unprivileged PRoot sessions do not provide them"
                    .into(),
            );
        }

        if !program.starts_with('/') || program.as_bytes().contains(&0) {
            return Err("guest executable must be an absolute path such as /bin/sh".into());
        }
        validate_guest_cwd(guest_cwd)?;

        let catalog = images::load_catalog()?;
        let image = catalog
            .images
            .iter()
            .find(|image| image.name == image_name)
            .ok_or_else(|| format!("image '{image_name}' is not registered"))?;

        if !host_architecture_matches(&image.architecture) {
            return Err(format!(
                "image architecture '{}' does not match host architecture '{}'; cross-architecture execution is not implemented",
                image.architecture,
                std::env::consts::ARCH
            )
            .into());
        }

        let rootfs = image
            .source
            .as_deref()
            .ok_or("registered image has no root filesystem path")?;
        let rootfs = images::validate_rootfs(Path::new(rootfs))?;
        let cwd_c = CString::new(guest_cwd.as_os_str().as_encoded_bytes())?;
        let root_c = CString::new(rootfs.as_os_str().as_encoded_bytes())?;

        let mut command = Command::new(program);
        command
            .args(arguments)
            .env_clear()
            .env("HOME", if keep_root { "/root" } else { "/nonexistent" })
            .env(
                "PATH",
                "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
            )
            .env("USER", if keep_root { "root" } else { "nobody" })
            .env("LOGNAME", if keep_root { "root" } else { "nobody" });

        if let Some(term) = std::env::var_os("TERM") {
            command.env("TERM", term);
        }

        use std::os::unix::process::CommandExt;
        // SAFETY: the pre-exec closure performs only low-level process setup
        // (chroot/chdir/credential changes) before exec. It does not allocate
        // or access shared Rust state.
        unsafe {
            command.pre_exec(move || {
                if libc::chroot(root_c.as_ptr()) != 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::chdir(c"/".as_ptr()) != 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::chdir(cwd_c.as_ptr()) != 0 {
                    return Err(io::Error::last_os_error());
                }

                if !keep_root {
                    if libc::setgroups(0, std::ptr::null()) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::setresgid(65534, 65534, 65534) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::setresuid(65534, 65534, 65534) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }

        eprintln!(
            "NELRoot: starting '{}' from {} (host kernel, native architecture)",
            program,
            rootfs.display()
        );
        if keep_root {
            eprintln!(
                "WARNING: guest process retains host root privileges; chroot is not a security boundary."
            );
        } else {
            eprintln!("NELRoot: guest credentials dropped to uid/gid 65534 (nobody).");
        }

        let mut process = SupervisedProcess::spawn(&mut command)?;
        process.wait().map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_user_namespace_sysctl_values() {
        assert_eq!(parse_sysctl_bool("1\n"), Some(true));
        assert_eq!(parse_sysctl_bool("0"), Some(false));
        assert_eq!(parse_sysctl_bool("enabled"), None);
        assert_eq!(parse_namespace_limit(" 42\n"), Some(42));
        assert_eq!(parse_namespace_limit("-1"), None);
    }

    #[test]
    fn rootless_namespace_policy_requires_visible_namespace_and_nonzero_limit() {
        let available = RootlessNamespaceInfo {
            current_user_namespace_visible: true,
            uid_map_readable: true,
            gid_map_readable: true,
            mount_namespace_visible: true,
            pid_namespace_visible: true,
            network_namespace_visible: true,
            unprivileged_userns_clone: Some(true),
            max_user_namespaces: Some(1024),
        };
        assert!(available.potentially_available());
        assert!(
            !RootlessNamespaceInfo {
                max_user_namespaces: Some(0),
                ..available
            }
            .potentially_available()
        );
        assert!(
            !RootlessNamespaceInfo {
                unprivileged_userns_clone: Some(false),
                ..available
            }
            .potentially_available()
        );
        assert!(
            !RootlessNamespaceInfo {
                current_user_namespace_visible: false,
                ..available
            }
            .potentially_available()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn user_namespace_id_map_format_is_single_id_and_newline_terminated() {
        assert_eq!(format_id_map(1000), "0 1000 1\n");
        assert_eq!(format_id_map(0), "0 0 1\n");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pivot_root_validation_requires_real_run_lock_and_tmp_directories() {
        let unique = format!(
            "nelroot-pivot-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock should be after epoch")
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(root.join("tmp")).expect("test /tmp should be created");
        std::fs::create_dir_all(root.join("run/lock")).expect("test /run/lock should be created");

        let (validated_root, validated_tmp) =
            validate_pivot_root_target(&root).expect("real /run and /tmp should validate");
        assert_eq!(validated_root, root.canonicalize().unwrap());
        assert_eq!(validated_tmp, validated_root.join("tmp"));

        std::fs::remove_dir_all(&root).expect("test rootfs should be removed");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pivot_root_validation_rejects_nonempty_run_lock_directory() {
        let unique = format!(
            "nelroot-pivot-nonempty-run-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock should be after epoch")
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(root.join("tmp")).expect("test /tmp should be created");
        std::fs::create_dir_all(root.join("run/lock")).expect("test /run/lock should be created");
        std::fs::write(root.join("run/lock/occupied"), "x").expect("test file should be created");

        assert!(validate_pivot_root_target(&root).is_err());
        std::fs::remove_dir_all(&root).expect("test rootfs should be removed");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pivot_root_validation_rejects_missing_tmp_directory() {
        let unique = format!(
            "nelroot-pivot-missing-tmp-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock should be after epoch")
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(root.join("run/lock")).expect("test /run/lock should be created");

        assert!(validate_pivot_root_target(&root).is_err());
        std::fs::remove_dir_all(&root).expect("test rootfs should be removed");
    }

    #[test]
    fn architecture_aliases_are_explicit() {
        assert!(host_architecture_matches(match std::env::consts::ARCH {
            "aarch64" => "arm64",
            "x86_64" => "amd64",
            other => other,
        }));
        assert!(!host_architecture_matches("mips64"));
    }

    #[test]
    fn runtime_support_matches_linux_target() {
        assert_eq!(supported(), cfg!(target_os = "linux"));
    }

    #[test]
    fn cwd_validation_requires_absolute_confined_path() {
        assert!(validate_guest_cwd(Path::new("/workspace")).is_ok());
        assert!(validate_guest_cwd(Path::new("workspace")).is_err());
        assert!(validate_guest_cwd(Path::new("/tmp/../etc")).is_err());
    }
}

// Keep the monitor alive during group TERM so it can reap the namespace
// init. PID 1 may ignore TERM. The owner's timeout still sends group KILL.
#[cfg(target_os = "linux")]
extern "C" fn nelroot_monitor_term(_: libc::c_int) {}

#[cfg(target_os = "linux")]
unsafe fn nelroot_monitor_fork() -> libc::pid_t {
    unsafe {
        // Parent PID is invisible to the new PID namespace. A private pipe
        // detects parent death in the gap between fork and prctl.
        let mut life = [-1; 2];
        if libc::pipe2(life.as_mut_ptr(), libc::O_CLOEXEC) != 0 {
            return -1;
        }
        let child = libc::fork();
        if child < 0 {
            let e = *libc::__errno_location();
            libc::close(life[0]);
            libc::close(life[1]);
            *libc::__errno_location() = e;
            return -1;
        }
        if child == 0 {
            libc::close(life[1]);
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0 {
                libc::_exit(125);
            }
            let mut probe = libc::pollfd {
                fd: life[0],
                events: libc::POLLIN,
                revents: 0,
            };
            if libc::poll(&mut probe, 1, 0) != 0 {
                libc::_exit(125);
            }
            libc::close(life[0]);
        } else {
            libc::close(life[0]);
            // Intentionally keep the writer until monitor exit. The guest
            // does not inherit this handler.
            if libc::signal(
                libc::SIGTERM,
                nelroot_monitor_term as *const () as libc::sighandler_t,
            ) == libc::SIG_ERR
            {
                libc::kill(child, libc::SIGKILL);
                libc::waitpid(child, std::ptr::null_mut(), 0);
                libc::_exit(125);
            }
        }
        child
    }
}

#[cfg(target_os = "linux")]
fn check_session_ports(ports: &[(String, u16, u16)]) -> io::Result<()> {
    for (proto, host, guest) in ports {
        let address = (std::net::Ipv4Addr::LOCALHOST, *host);
        let probe = match proto.as_str() {
            "tcp" => std::net::TcpListener::bind(address).map(drop),
            "udp" => std::net::UdpSocket::bind(address).map(drop),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "unknown port protocol",
                ));
            }
        };
        if let Err(e) = probe {
            return Err(io::Error::new(
                e.kind(),
                format!(
                    "cannot publish 127.0.0.1:{host} -> {guest}/{proto}: {e}. Check ss -lntup 'sport = :{host}' or choose another host port"
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod session_port_tests {
    use super::*;
    #[test]
    fn busy_tcp() {
        let s = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let p = s.local_addr().unwrap().port();
        let e = check_session_ports(&[("tcp".into(), p, 8000)]).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AddrInUse);
        assert!(e.to_string().contains(&p.to_string()));
    }
    #[test]
    fn busy_udp() {
        let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let p = s.local_addr().unwrap().port();
        assert_eq!(
            check_session_ports(&[("udp".into(), p, 53)])
                .unwrap_err()
                .kind(),
            io::ErrorKind::AddrInUse
        );
    }
}
