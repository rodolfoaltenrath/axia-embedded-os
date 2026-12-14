use std::fs;
use std::process::Command;

#[test]
fn exports_viewport_matrix_without_opening_a_window_or_overwriting() {
    let directory = std::env::temp_dir().join(format!("axia-viewports-{}", std::process::id()));
    fs::create_dir(&directory).unwrap();
    let output = directory.join("captures");
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
            .arg("--export-viewport-matrix")
            .arg(&output)
            .output()
            .unwrap()
    };
    let first = run();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(fs::read_dir(&output).unwrap().count(), 81);
    let image = output.join("estreito-noite-alerta-viagem.bmp");
    let original = fs::read(&image).unwrap();
    assert_eq!(&original[..2], b"BM");
    assert!(!run().status.success());
    assert_eq!(fs::read(image).unwrap(), original);
    fs::remove_dir_all(directory).unwrap();
}
