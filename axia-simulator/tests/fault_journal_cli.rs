use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);
struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "axia-fault-cli-{}-{}",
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
fn run(dir: &Path, operation: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
        .arg("--fault-journal")
        .arg(dir)
        .args(operation)
        .output()
        .unwrap()
}
fn success(result: &Output) -> String {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout.clone()).unwrap()
}
#[test]
fn persists_recovers_and_replicates_clear_across_processes() {
    let dir = Directory::new();
    assert!(success(&run(&dir.0, &["inspect"])).contains("vazio"));
    let recorded = success(&run(&dir.0, &["record", "17", "1", "2", "3", "4"]));
    assert!(recorded.contains("código 17, contexto 1 2 3 4"));
    assert!(recorded.contains("redundante: true"));
    assert!(success(&run(&dir.0, &["inspect"])).contains("código 17"));
    let second = dir.0.join("fault-1.axfj");
    let mut bytes = fs::read(&second).unwrap();
    bytes[20] ^= 1;
    fs::write(&second, bytes).unwrap();
    let recovered = success(&run(&dir.0, &["inspect"]));
    assert!(recovered.contains("código 17"));
    assert!(recovered.contains("recuperado: true"));
    let cleared = success(&run(&dir.0, &["clear"]));
    assert!(cleared.contains("limpo"));
    let paths = [dir.0.join("fault-0.axfj"), second];
    let copies = paths.each_ref().map(|path| fs::read(path).unwrap());
    assert_eq!(success(&run(&dir.0, &["clear"])), cleared);
    for (path, expected) in paths.iter().zip(copies) {
        assert_eq!(fs::read(path).unwrap(), expected);
    }
    for path in &paths {
        let saved = fs::read(path).unwrap();
        let mut corrupt = saved.clone();
        corrupt[20] ^= 1;
        fs::write(path, corrupt).unwrap();
        let result = success(&run(&dir.0, &["inspect"]));
        assert!(result.contains("limpo"));
        assert!(result.contains("recuperado: true"));
        fs::write(path, saved).unwrap();
    }
}
#[test]
fn refuses_invalid_arguments_and_does_not_overwrite_corrupt_evidence() {
    let dir = Directory::new();
    let missing = dir.0.join("not-created");
    assert!(!run(&missing, &["record", "x", "0", "0", "0", "0"])
        .status
        .success());
    assert!(!missing.exists());
    let first = dir.0.join("fault-0.axfj");
    fs::write(&first, b"damaged evidence").unwrap();
    assert!(!run(&dir.0, &["clear"]).status.success());
    assert!(!run(&dir.0, &["record", "1", "0", "0", "0", "0"])
        .status
        .success());
    assert_eq!(fs::read(first).unwrap(), b"damaged evidence");
}

#[test]
fn imports_valid_retained_fault_without_modifying_source() {
    use axia_kernel::fault_record::FaultRecord;
    let dir = Directory::new();
    let source = dir.0.join("retained.bin");
    let store = dir.0.join("journal");
    let data = FaultRecord {
        code: 23,
        context: [9, 8, 7, 6],
    }
    .encode();
    fs::write(&source, data).unwrap();
    let imported = run(&store, &["import", source.to_str().unwrap()]);
    let output = success(&imported);
    assert!(output.contains("código 23, contexto 9 8 7 6"));
    assert!(output.contains("redundante: true"));
    assert_eq!(fs::read(&source).unwrap(), data);
    assert!(success(&run(&store, &["inspect"])).contains("código 23"));
    let copies = ["fault-0.axfj", "fault-1.axfj"].map(|name| fs::read(store.join(name)).unwrap());
    assert_eq!(
        success(&run(&store, &["import", source.to_str().unwrap()])),
        output
    );
    for (slot, original) in ["fault-0.axfj", "fault-1.axfj"].into_iter().zip(copies) {
        assert_eq!(fs::read(store.join(slot)).unwrap(), original);
    }
    for slot in ["fault-0.axfj", "fault-1.axfj"] {
        let path = store.join(slot);
        let saved = fs::read(&path).unwrap();
        let mut damaged = saved.clone();
        damaged[20] ^= 1;
        fs::write(&path, damaged).unwrap();
        assert!(success(&run(&store, &["inspect"])).contains("código 23"));
        fs::write(path, saved).unwrap();
    }
    assert_eq!(fs::read(source).unwrap(), data);
}

#[test]
fn rejects_invalid_import_before_opening_or_creating_the_store() {
    use axia_kernel::fault_record::FaultRecord;
    let dir = Directory::new();
    let source = dir.0.join("retained.bin");
    let store = dir.0.join("never-created");
    let data = FaultRecord {
        code: 23,
        context: [9, 8, 7, 6],
    }
    .encode();
    for invalid in [&data[..31], &[0; 32][..], &[0xff; 33][..]] {
        fs::write(&source, invalid).unwrap();
        let output = run(&store, &["import", source.to_str().unwrap()]);
        assert!(!output.status.success());
        assert!(!store.exists());
        assert_eq!(fs::read(&source).unwrap(), invalid);
    }
}
