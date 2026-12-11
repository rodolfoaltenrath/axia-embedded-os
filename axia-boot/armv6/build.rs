use std::{env, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=raspi.ld");
    println!("cargo:rustc-check-cfg=cfg(axia_qemu_armv6)");
    if env::var("TARGET").as_deref() == Ok("armv6-none-eabi") {
        println!("cargo:rustc-cfg=axia_qemu_armv6");
        let script = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("raspi.ld");
        println!(
            "cargo:rustc-link-arg-bin=axia-qemu-armv6=-T{}",
            script.display()
        );
        println!(
            "cargo:rustc-link-arg-bin=axia-qemu-raspi-display=-T{}",
            script.display()
        );
        println!(
            "cargo:rustc-link-arg-bin=axia-qemu-raspi-irq=-T{}",
            script.display()
        );
        println!(
            "cargo:rustc-link-arg-bin=axia-qemu-raspi-storage=-T{}",
            script.display()
        );
    }
}
