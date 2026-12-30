use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);
struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "axia-capture-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn run(command: &str, a: &Path, b: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_axia-capture"))
        .arg(command)
        .arg(a)
        .arg(b)
        .output()
        .unwrap()
}
#[test]
fn compares_captures_and_rejects_wrong_size_without_modifying_inputs() {
    let directory = Directory::new();
    let first = directory.0.join("first.bin");
    let second = directory.0.join("second.bin");
    let data = vec![0; 480 * 272 * 2];
    fs::write(&first, &data).unwrap();
    fs::write(&second, &data).unwrap();
    let equal = run("compare", &first, &second);
    assert!(equal.status.success());
    assert!(String::from_utf8_lossy(&equal.stdout).contains("identicas"));
    let mut changed = data.clone();
    changed[(271 * 480 + 42) * 2 + 1] = 1;
    fs::write(&second, &changed).unwrap();
    let difference = run("compare", &first, &second);
    assert_eq!(difference.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&difference.stdout).contains("Primeiro: (42, 271)"));
    assert!(String::from_utf8_lossy(&difference.stdout).contains("Pixels diferentes: 1"));
    assert_eq!(fs::read(&first).unwrap(), data);
    assert_eq!(fs::read(&second).unwrap(), changed);
    for length in [0, 480 * 272 * 2 - 1, 480 * 272 * 2 + 1] {
        fs::write(&second, vec![0; length]).unwrap();
        let invalid = run("compare", &first, &second);
        assert_eq!(invalid.status.code(), Some(2));
    }
}
#[test]
fn bmp_requires_valid_input_and_refuses_existing_output() {
    let directory = Directory::new();
    let input = directory.0.join("input.bin");
    let output = directory.0.join("image.bmp");
    fs::write(&input, b"short").unwrap();
    assert_eq!(run("bmp", &input, &output).status.code(), Some(2));
    assert!(!output.exists());
    fs::write(&input, vec![0; 480 * 272 * 2]).unwrap();
    fs::write(&output, b"preserve").unwrap();
    assert_eq!(run("bmp", &input, &output).status.code(), Some(2));
    assert_eq!(fs::read(&output).unwrap(), b"preserve");
    fs::remove_file(&output).unwrap();
    assert!(run("bmp", &input, &output).status.success());
    assert_eq!(fs::metadata(&output).unwrap().len(), 54 + 480 * 272 * 3);
}
