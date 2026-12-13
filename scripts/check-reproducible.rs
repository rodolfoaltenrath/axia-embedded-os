//! Compare isolated release builds of one QEMU image in the current workspace.
//! This checks only the selected artifact and the current source and tools.
use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

struct Temporary(PathBuf);
impl Temporary {
    fn new() -> Result<Self> {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = env::temp_dir().join(format!("axia-repro-{}-{stamp}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Temporary {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("falha ao remover {}: {error}", self.0.display());
        }
    }
}

struct Image {
    args: &'static [&'static str],
    target: &'static str,
    name: &'static str,
}
fn image(name: &str) -> Option<Image> {
    match name {
        "mps2" => Some(Image {
            args: &[
                "build",
                "--locked",
                "-p",
                "axia-boot",
                "--features",
                "smoke",
            ],
            target: "thumbv7m-none-eabi",
            name: "axia-qemu-mps2",
        }),
        "virt" => Some(Image {
            args: &[
                "build",
                "--locked",
                "-p",
                "axia-boot-virt",
                "--features",
                "smoke",
            ],
            target: "armv7a-none-eabi",
            name: "axia-qemu-virt",
        }),
        "armv6" => Some(Image {
            args: &[
                "+nightly",
                "build",
                "--locked",
                "-Z",
                "build-std=core",
                "-p",
                "axia-boot-armv6",
                "--features",
                "qemu-armv6",
            ],
            target: "armv6-none-eabi",
            name: "axia-qemu-armv6",
        }),
        _ => None,
    }
}
fn build(root: &Path, target_dir: &Path, image: &Image) -> Result<PathBuf> {
    let status = Command::new("cargo")
        .current_dir(root)
        .args(image.args)
        .args(["--target", image.target, "--release"])
        .env("CARGO_TARGET_DIR", target_dir)
        .env("CARGO_INCREMENTAL", "0")
        .env("SOURCE_DATE_EPOCH", "0")
        .status()?;
    if !status.success() {
        return Err(format!("cargo terminou com {status}").into());
    }
    Ok(target_dir
        .join(image.target)
        .join("release")
        .join(image.name))
}
fn compare(left: &Path, right: &Path) -> Result<u64> {
    let mut a = File::open(left)?;
    let mut b = File::open(right)?;
    let length = a.metadata()?.len();
    if length != b.metadata()?.len() {
        return Err("imagens têm tamanhos diferentes".into());
    }
    let mut offset = 0u64;
    let mut first = [0u8; 8192];
    let mut second = [0u8; 8192];
    while offset < length {
        let count = usize::try_from((length - offset).min(first.len() as u64))?;
        a.read_exact(&mut first[..count])?;
        b.read_exact(&mut second[..count])?;
        if let Some(index) = first[..count]
            .iter()
            .zip(&second[..count])
            .position(|(x, y)| x != y)
        {
            return Err(format!("imagens diferem no byte {}", offset + index as u64).into());
        }
        offset += count as u64;
    }
    if length == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "imagem vazia").into());
    }
    Ok(length)
}
fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let name = args
        .next()
        .ok_or("uso: check-reproducible mps2|virt|armv6")?;
    if args.next().is_some() {
        return Err("argumentos em excesso".into());
    }
    let image = image(&name).ok_or("imagem desconhecida: use mps2, virt ou armv6")?;
    let root = env::current_dir()?;
    if !root.join("Cargo.lock").is_file() || !root.join("axia-boot").is_dir() {
        return Err("execute na raiz do workspace Axia".into());
    }
    let temp = Temporary::new()?;
    println!("AXIA: compilando {name} duas vezes em diretórios separados");
    let a = build(&root, &temp.0.join("first"), &image)?;
    let b = build(&root, &temp.0.join("second"), &image)?;
    let length = compare(&a, &b)?;
    println!("AXIA: {name}: {length} bytes idênticos nos dois builds");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_content_length_and_chunk_boundaries() -> Result<()> {
        let temp = Temporary::new()?;
        let left = temp.0.join("a");
        let right = temp.0.join("b");
        let mut bytes = vec![0x42; 9_000];
        fs::write(&left, &bytes)?;
        fs::write(&right, &bytes)?;
        assert_eq!(compare(&left, &right)?, 9_000);
        bytes[8_192] ^= 1;
        fs::write(&right, &bytes)?;
        assert!(compare(&left, &right)
            .unwrap_err()
            .to_string()
            .contains("8192"));
        fs::write(&right, [1, 2])?;
        assert!(compare(&left, &right).is_err());
        fs::write(&left, [])?;
        fs::write(&right, [])?;
        assert!(compare(&left, &right).is_err());
        Ok(())
    }

    #[test]
    fn only_known_images_are_accepted() {
        assert_eq!(image("mps2").unwrap().target, "thumbv7m-none-eabi");
        assert_eq!(image("virt").unwrap().target, "armv7a-none-eabi");
        assert_eq!(image("armv6").unwrap().target, "armv6-none-eabi");
        assert!(image("unknown").is_none());
    }
}
