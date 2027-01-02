//! Inspect experimental AXKP/AXK2 packages without loading or executing them.
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::Path;

fn require_regular(metadata: &fs::Metadata) -> io::Result<()> {
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "entrada exige arquivo regular",
        ));
    }
    Ok(())
}

fn open_verified(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Avoid blocking if a FIFO replaces the path after the first check.
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    require_regular(&file.metadata()?)?;
    Ok(file)
}

fn read_package(path: &Path) -> io::Result<Vec<u8>> {
    require_regular(&fs::metadata(path)?)?;
    let mut bytes = Vec::new();
    open_verified(path)?
        .take(axia_image_loader::MAX_PACKED_SIZE as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > axia_image_loader::MAX_PACKED_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "pacote excede o limite",
        ));
    }
    Ok(bytes)
}

fn address(value: &str) -> Result<u32, &'static str> {
    if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16).map_err(|_| "base inválida")
    } else {
        value.parse().map_err(|_| "base inválida")
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let (input, base) = match args.as_slice() {
        [path] => (path, None),
        [path, option, base] if option == "--base" => {
            let text = base.to_str().ok_or("base inválida")?;
            (path, Some(address(text)?))
        }
        _ => return Err("uso: axia-package-inspect ARQUIVO [--base ENDEREÇO]".into()),
    };
    let bytes = read_package(Path::new(input))?;
    let image = axia_image_loader::inspect(&bytes)
        .map_err(|error| format!("pacote inválido: {error:?}"))?;
    // Check the requested placement before emitting any successful report.
    let placement = base
        .map(|base| image.plan_at(base))
        .transpose()
        .map_err(|error| format!("base incompatível: {error:?}"))?;
    let format = if image.required_alignment().is_some() {
        "AXK2"
    } else {
        "AXKP"
    };
    println!(
        "Formato: {format}; imagem: {} bytes; entrada relativa: {:#010x}; relocações: {}",
        image.bytes().len(),
        image.entry(),
        image.relocation_count()
    );
    match image.required_alignment() {
        Some(alignment) => println!("Alinhamento declarado: {alignment} bytes"),
        None => println!("Alinhamento declarado: ausente; carregador exige base múltipla de 4"),
    }
    if let (Some(base), Some(loaded)) = (base, placement) {
        let end = u64::from(base) + loaded.size as u64;
        println!(
            "Base: {base:#010x}; fim exclusivo: {end:#x}; entrada: {:#010x}",
            loaded.entry
        );
    }
    println!("Inspeção estrutural; mapeamento, permissões e execução não foram verificados.");
    Ok(())
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    run()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_only_supported_addresses() {
        assert_eq!(address("0Xffffffff"), Ok(u32::MAX));
        assert_eq!(address("16"), Ok(16));
        for value in ["", "0x", "-1", "0x100000000", "4294967296", "0xzz"] {
            assert!(address(value).is_err());
        }
    }
    #[cfg(unix)]
    #[test]
    fn refuses_fifo_replacing_the_original_before_opening() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::sync::mpsc;
        use std::time::Duration;
        let path = env::temp_dir().join(format!(
            "axia-package-fifo-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(&path, b"data").unwrap();
        require_regular(&fs::metadata(&path).unwrap()).unwrap();
        fs::remove_file(&path).unwrap();
        let cpath = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: path is NUL-terminated and owned exclusively by this test.
        assert_eq!(unsafe { libc::mkfifo(cpath.as_ptr(), 0o600) }, 0);
        let (tx, rx) = mpsc::channel();
        let thread_path = path.clone();
        std::thread::spawn(move || {
            let _ = tx.send(open_verified(&thread_path).map(|_| ()));
        });
        let result = rx
            .recv_timeout(Duration::from_secs(3))
            .expect("abertura bloqueou");
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        fs::remove_file(path).unwrap();
    }
}
