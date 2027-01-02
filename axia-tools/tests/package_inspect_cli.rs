use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);
struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "axia-package-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn package(aligned: bool) -> Vec<u8> {
    let mut result = if aligned {
        b"AXK2".to_vec()
    } else {
        b"AXKP".to_vec()
    };
    for word in [32u32, 4, 1] {
        result.extend_from_slice(&word.to_le_bytes());
    }
    if aligned {
        result.extend_from_slice(&16u32.to_le_bytes());
    }
    result.extend_from_slice(&8u32.to_le_bytes());
    let mut image = [0u8; 32];
    image[8..12].copy_from_slice(&12u32.to_le_bytes());
    result.extend_from_slice(&image);
    result
}
#[test]
fn inspects_both_formats_and_rejects_bad_placements_without_writing() {
    let directory = Directory::new();
    let path = directory.0.join("image.bin");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_axia-package-inspect"))
            .arg(&path)
            .args(args)
            .output()
            .unwrap()
    };
    for (aligned, format) in [(false, "AXKP"), (true, "AXK2")] {
        let bytes = package(aligned);
        fs::write(&path, &bytes).unwrap();
        let output = run(&["--base", "0x1000"]);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report = String::from_utf8(output.stdout).unwrap();
        assert!(report.contains(&format!("Formato: {format}; imagem: 32 bytes")));
        assert!(report.contains("relocações: 1"));
        assert!(report.contains("Base: 0x00001000; fim exclusivo: 0x1020; entrada: 0x00001004"));
        assert!(report.contains(if aligned {
            "Alinhamento declarado: 16 bytes"
        } else {
            "Alinhamento declarado: ausente"
        }));
        let top = run(&["--base", "0xffffffe0"]);
        assert!(top.status.success());
        assert!(String::from_utf8_lossy(&top.stdout).contains("fim exclusivo: 0x100000000"));
        assert!(!run(&["--base", "0xfffffff0"]).status.success());
        assert!(!run(&["--base", "0x100000000"]).status.success());
        if aligned {
            assert!(!run(&["--base", "0x1004"]).status.success());
        }
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
    let mut invalid = package(true);
    invalid[20..24].copy_from_slice(&3u32.to_le_bytes());
    fs::write(&path, &invalid).unwrap();
    let failed = run(&[]);
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("Relocation"));
    assert_eq!(fs::read(&path).unwrap(), invalid);
}
#[test]
fn rejects_oversized_input_and_directories() {
    let directory = Directory::new();
    let path = directory.0.join("big");
    fs::write(&path, vec![0u8; axia_image_loader::MAX_PACKED_SIZE + 1]).unwrap();
    for candidate in [&path, &directory.0] {
        let result = Command::new(env!("CARGO_BIN_EXE_axia-package-inspect"))
            .arg(candidate)
            .output()
            .unwrap();
        assert!(!result.status.success());
    }
    assert_eq!(
        fs::metadata(path).unwrap().len() as usize,
        axia_image_loader::MAX_PACKED_SIZE + 1
    );
}
