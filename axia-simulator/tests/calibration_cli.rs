use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);
struct TestDirectory(PathBuf);
impl TestDirectory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "axia-calibration-cli-{}-{}",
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

#[test]
fn rejects_unverified_calibration_before_opening_window_or_store() {
    let directory = TestDirectory::new();
    let config = directory.0.join("touch.txt");
    let store = directory.0.join("store");
    fs::write(
        &config,
        "axia-touch-v1\npoint 0 0 0 0\npoint 479 0 479 0\npoint 0 271 0 271\ncheck 240 136 230 136\ntolerance 0\n",
    ).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
        .arg("--trip-store")
        .arg(&store)
        .arg("--touch-calibration")
        .arg(&config)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("verificação de calibração falhou"));
    assert!(!store.exists());
}

#[test]
fn rejects_oversized_calibration_without_starting_window() {
    let directory = TestDirectory::new();
    let config = directory.0.join("large.txt");
    fs::write(&config, vec![b'x'; 8_193]).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
        .arg("--touch-calibration")
        .arg(&config)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("excede 8192 bytes"));
}
