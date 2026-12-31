use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static NEXT: AtomicU64 = AtomicU64::new(0);
struct TestDirectory(PathBuf);
impl TestDirectory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "axia-input-cli-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn rejects_before_opening_store(directory: &TestDirectory, input: &std::path::Path) {
    for option in [
        "--touch-calibration",
        "--nmea-replay",
        "--nmea-timed-replay",
    ] {
        let store = directory.0.join("store");
        let mut child = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
            .arg("--trip-store")
            .arg(&store)
            .arg(option)
            .arg(input)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("simulador bloqueou ao abrir {option}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let result = child.wait_with_output().unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("arquivo regular"));
        assert!(!store.exists());
    }
}

#[test]
fn directory_inputs_are_rejected_before_store_or_window() {
    let directory = TestDirectory::new();
    rejects_before_opening_store(&directory, &directory.0);
}

#[cfg(unix)]
#[test]
fn fifo_inputs_are_rejected_without_a_writer() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let directory = TestDirectory::new();
    let path = directory.0.join("fifo");
    let fifo = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: fifo is a NUL-terminated path inside the test directory.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    rejects_before_opening_store(&directory, &path);
}
