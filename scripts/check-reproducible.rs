//! Compare isolated release builds of one QEMU image from two source copies.
//! This checks only the selected artifact and the current source and tools.
use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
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

/// Copy each file's bytes once into both snapshots, preserving permissions.
/// Refuse symlinks and non-regular files so a snapshot cannot traverse outside
/// the workspace or block reading from a special file.
fn snapshot(root: &Path, first: &Path, second: &Path, files: &[&str]) -> Result<()> {
    fs::create_dir(first)?;
    fs::create_dir(second)?;
    for file in files {
        let path = Path::new(file);
        if path.as_os_str().is_empty()
            || path
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(format!("caminho inválido: {file:?}").into());
        }
        let mut source = root.to_path_buf();
        for component in path.components() {
            source.push(component);
            if fs::symlink_metadata(&source)?.file_type().is_symlink() {
                return Err(format!("link simbólico: {file:?}").into());
            }
        }
        let metadata = fs::symlink_metadata(&source)?;
        if !metadata.file_type().is_file() {
            return Err(format!("não é arquivo regular: {file:?}").into());
        }
        let bytes = fs::read(&source)?;
        for destination in [first.join(path), second.join(path)] {
            fs::create_dir_all(destination.parent().ok_or("caminho sem diretório")?)?;
            fs::write(&destination, &bytes)?;
            fs::set_permissions(&destination, metadata.permissions())?;
        }
    }
    Ok(())
}

fn workspace_files(root: &Path) -> Result<Vec<String>> {
    let output = Command::new("git")
        .current_dir(root)
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ])
        .output()?;
    if !output.status.success() {
        return Err(format!("git ls-files terminou com {}", output.status).into());
    }
    output
        .stdout
        .split(|&byte| byte == 0)
        .filter(|entry| !entry.is_empty())
        .map(|entry| Ok(std::str::from_utf8(entry)?.to_owned()))
        .collect()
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
    let files = workspace_files(&root)?;
    let paths: Vec<&str> = files.iter().map(String::as_str).collect();
    let first = temp.0.join("source-first");
    let second = temp.0.join("source-second");
    snapshot(&root, &first, &second, &paths)?;
    println!("AXIA: compilando {name} em duas cópias do código");
    let a = build(&first, &temp.0.join("target-first"), &image)?;
    let b = build(&second, &temp.0.join("target-second"), &image)?;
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
    fn copies_the_same_source_into_both_snapshots_and_rejects_traversal() -> Result<()> {
        let temp = Temporary::new()?;
        let root = temp.0.join("source");
        fs::create_dir_all(root.join("nested"))?;
        fs::write(root.join("nested/file"), b"snapshot")?;
        let first = temp.0.join("first");
        let second = temp.0.join("second");
        snapshot(&root, &first, &second, &["nested/file"])?;
        assert_eq!(fs::read(first.join("nested/file"))?, b"snapshot");
        assert_eq!(fs::read(second.join("nested/file"))?, b"snapshot");
        assert!(snapshot(
            &root,
            &temp.0.join("bad1"),
            &temp.0.join("bad2"),
            &["../outside"]
        )
        .is_err());
        Ok(())
    }

    #[test]
    fn snapshots_tracked_modifications_and_untracked_files_but_not_ignored_files() -> Result<()> {
        let temp = Temporary::new()?;
        let root = temp.0.join("repo");
        fs::create_dir(&root)?;
        assert!(Command::new("git")
            .current_dir(&root)
            .args(["init", "-q"])
            .status()?
            .success());
        fs::write(root.join("tracked"), b"old")?;
        fs::write(root.join(".gitignore"), b"ignored\n")?;
        assert!(Command::new("git")
            .current_dir(&root)
            .args(["add", "tracked", ".gitignore"])
            .status()?
            .success());
        fs::write(root.join("tracked"), b"modified")?;
        fs::write(root.join("untracked"), b"new")?;
        fs::write(root.join("ignored"), b"excluded")?;
        let files = workspace_files(&root)?;
        assert!(files.iter().any(|name| name == "tracked"));
        assert!(files.iter().any(|name| name == "untracked"));
        assert!(!files.iter().any(|name| name == "ignored"));
        let paths: Vec<&str> = files.iter().map(String::as_str).collect();
        let first = temp.0.join("first");
        let second = temp.0.join("second");
        snapshot(&root, &first, &second, &paths)?;
        assert_eq!(fs::read(first.join("tracked"))?, b"modified");
        assert_eq!(fs::read(second.join("untracked"))?, b"new");
        assert!(!first.join("ignored").exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlink_inputs() -> Result<()> {
        let temp = Temporary::new()?;
        let root = temp.0.join("source");
        fs::create_dir(&root)?;
        std::os::unix::fs::symlink("/dev/null", root.join("link"))?;
        assert!(snapshot(&root, &temp.0.join("one"), &temp.0.join("two"), &["link"]).is_err());
        fs::create_dir(root.join("real"))?;
        fs::write(root.join("real/file"), b"data")?;
        std::os::unix::fs::symlink(root.join("real"), root.join("linked-dir"))?;
        assert!(snapshot(
            &root,
            &temp.0.join("three"),
            &temp.0.join("four"),
            &["linked-dir/file"]
        )
        .is_err());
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
