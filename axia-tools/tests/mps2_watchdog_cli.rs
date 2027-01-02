#![cfg(unix)]

use std::process::Command;

#[test]
fn rejects_repeated_options_and_reports_qemu_exit() {
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_axia-mps2-watchdog"))
            .args(args)
            .output()
            .unwrap()
    };
    let duplicate = run(&["image", "--qemu", "qemu-system-arm", "--qemu", "ignored"]);
    assert!(!duplicate.status.success());
    assert!(String::from_utf8_lossy(&duplicate.stderr).contains("repeated argument"));
    let missing = run(&["image", "--qemu"]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("missing --qemu path"));
    let exited = run(&["image", "--qemu", "/bin/false"]);
    assert!(!exited.status.success());
    assert!(String::from_utf8_lossy(&exited.stderr).contains("QEMU exited before QMP"));
}
