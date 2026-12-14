use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);
struct TestDirectory(PathBuf);
impl TestDirectory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "axia-nmea-cli-{}-{}",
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
fn oversized_replay_is_rejected_before_opening_store_or_window() {
    let directory = TestDirectory::new();
    let input = directory.0.join("oversized.nmea");
    let store = directory.0.join("store");
    fs::write(&input, vec![b'x'; 65_537]).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
        .arg("--trip-store")
        .arg(&store)
        .arg("--nmea-replay")
        .arg(&input)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("excede 65536 bytes"));
    assert!(!store.exists());
}

#[test]
fn replay_requires_a_regular_file() {
    let directory = TestDirectory::new();
    let result = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
        .arg("--nmea-replay")
        .arg(&directory.0)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("arquivo regular"));
}

#[test]
fn replay_interval_is_validated_before_opening_files_or_a_window() {
    let directory = TestDirectory::new();
    let missing = directory.0.join("missing.nmea");
    let store = directory.0.join("store");
    for interval in ["0", "49", "60001", "nan"] {
        let result = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
            .arg("--trip-store")
            .arg(&store)
            .arg("--nmea-replay")
            .arg(&missing)
            .arg("--nmea-interval-ms")
            .arg(interval)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("intervalo NMEA"));
        assert!(!store.exists());
    }
    let result = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
        .args(["--nmea-interval-ms", "250"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("exige --nmea-replay"));
    for interval in ["50", "60000"] {
        let result = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
            .arg("--nmea-replay")
            .arg(&missing)
            .args(["--nmea-interval-ms", interval])
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(!String::from_utf8_lossy(&result.stderr).contains("intervalo NMEA"));
    }
}
