use std::{env, path::PathBuf};
fn main() {
    println!("cargo:rerun-if-changed=virt.ld");
    println!("cargo:rustc-check-cfg=cfg(axia_qemu_armv7a)");
    if env::var("TARGET").as_deref() == Ok("armv7a-none-eabi") {
        println!("cargo:rustc-cfg=axia_qemu_armv7a");
        let script = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("virt.ld");
        println!(
            "cargo:rustc-link-arg-bin=axia-qemu-virt=-T{}",
            script.display()
        );
    }
}
