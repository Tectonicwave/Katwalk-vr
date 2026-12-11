use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

struct FakeProc {
    root: PathBuf,
    mounts: PathBuf,
}

impl FakeProc {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let root = std::env::temp_dir().join(format!(
            "katwalk-proc-scan-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mounts = root.with_extension("mounts");
        // Deliberately provide no privileged namespace metadata: normal
        // desktop users cannot inspect PID 1's namespace symlink.
        fs::create_dir_all(root.join("1")).unwrap();
        fs::create_dir_all(root.join("99999")).unwrap();
        fs::create_dir_all(root.join("self")).unwrap();
        fs::write(root.join("1/cmdline"), b"init\0").unwrap();
        fs::write(root.join("self/status"), b"Name:\tself\nNSpid:\t99999\n").unwrap();
        fs::write(
            mounts.as_path(),
            b"proc /proc proc rw,nosuid,nodev,noexec,relatime 0 0\n",
        )
        .unwrap();

        Self { root, mounts }
    }

    fn add_process(&self, pid: u32, command: &[u8]) -> PathBuf {
        let process = self.root.join(pid.to_string());
        fs::create_dir_all(&process).unwrap();
        fs::write(process.join("cmdline"), command).unwrap();

        process
    }

    fn scan(&self) -> std::io::Result<bool> {
        retired_daemon_running_at(&self.mounts, &self.root, 99999)
    }
}

impl Drop for FakeProc {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
        let _ = fs::remove_file(&self.mounts);
    }
}

#[test]
fn finds_incompatible_sensor_owner_in_complete_proc_view() {
    let proc = FakeProc::new();
    proc.add_process(12001, b"python\0-m\0katwalk.daemon\0");
    proc.add_process(12002, b"python\0other\0");

    assert!(proc.scan().unwrap());
}

#[test]
fn empty_result_requires_seeing_own_pid() {
    let proc = FakeProc::new();
    proc.add_process(12001, b"python\0other\0");

    assert!(!proc.scan().unwrap());

    fs::write(proc.root.join("self/status"), b"NSpid:\t77777\n").unwrap();

    assert_eq!(
        retired_daemon_running_at(&proc.mounts, &proc.root, 77777)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound
    );
}

#[test]
fn hidden_procfs_is_rejected() {
    let proc = FakeProc::new();
    fs::write(&proc.mounts, b"proc /proc proc rw,hidepid=2 0 0\n").unwrap();

    assert_eq!(
        proc.scan().unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
}

#[test]
fn nested_pid_namespace_is_rejected() {
    let proc = FakeProc::new();
    fs::write(
        proc.root.join("self/status"),
        b"Name:\tself\nNSpid:\t1 99999\n",
    )
    .unwrap();

    assert_eq!(
        proc.scan().unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
}

#[test]
fn mismatched_proc_pid_is_rejected() {
    let proc = FakeProc::new();
    fs::write(proc.root.join("self/status"), b"NSpid:\t12345\n").unwrap();

    assert_eq!(
        proc.scan().unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
}

#[test]
fn desktop_proc_scan_needs_no_pid1_namespace_access() {
    let proc = FakeProc::new();

    assert!(!proc.root.join("1/ns/pid").exists());

    proc.add_process(12001, b"editor\0notes about katwalk.daemon\0");

    assert!(!proc.scan().unwrap());

    proc.add_process(12002, b"python\0/opt/katwalk/daemon.py\0");

    assert!(proc.scan().unwrap());
}

#[test]
fn unreadable_cmdline_is_not_treated_as_no_legacy_daemon() {
    let proc = FakeProc::new();
    let process = proc.add_process(12001, b"python\0other\0");
    fs::remove_file(process.join("cmdline")).unwrap();
    fs::create_dir(process.join("cmdline")).unwrap();

    assert_eq!(
        proc.scan().unwrap_err().kind(),
        std::io::ErrorKind::IsADirectory
    );
}
