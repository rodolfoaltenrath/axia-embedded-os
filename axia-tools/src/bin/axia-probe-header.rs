//! Generate metadata for the experimental CE probe from a validated AXKP image.
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

// Loader limit: image plus header and at most 64 relocation words.
const MAX_PACKED: u64 = 1024 * 1024 + 16 + 64 * 4;

fn header(data: &[u8]) -> Result<String, axia_image_loader::LoadError> {
    let image = axia_image_loader::inspect(data)?;
    // Legacy CE probe loaders understand AXKP only; never generate a header
    // that would imply that they can consume the extended format.
    if image.required_alignment().is_some() {
        return Err(axia_image_loader::LoadError::Header);
    }
    let checksum = image.bytes().iter().fold(2166136261u32, |hash, byte| {
        (hash ^ u32::from(*byte)).wrapping_mul(16777619)
    });
    let mut relocations = String::new();
    for i in 0..image.relocation_count() {
        if i != 0 {
            relocations.push(',');
        }
        use std::fmt::Write as _;
        write!(
            &mut relocations,
            "{}UL",
            image.relocation(i).expect("validated index")
        )
        .expect("writing to string");
    }
    Ok(format!(
        "#define KERNEL_IMAGE_SIZE {}UL\n#define KERNEL_ENTRY {}UL\n#define KERNEL_RELOCS {}UL\n#define KERNEL_FILE_SIZE {}UL\n#define KERNEL_IMAGE_FNV 0x{checksum:08x}UL\nstatic const unsigned long kernel_expected_relocs[] = {{{relocations}}};\n",
        image.bytes().len(), image.entry(), image.relocation_count(), data.len()
    ))
}

fn run(input: &Path, output: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let mut bytes = Vec::new();
    File::open(input)?
        .take(MAX_PACKED + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_PACKED {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "packed image too large").into());
    }
    let contents = header(&bytes).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid AXKP: {error:?}"),
        )
    })?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)?;
    file.write_all(contents.as_bytes())?;
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 2 {
        return Err("usage: axia-probe-header AXKP OUTPUT".into());
    }
    run(Path::new(&args[0]), Path::new(&args[1]))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn image() -> Vec<u8> {
        let mut data = Vec::from(&b"AXKP"[..]);
        for word in [8u32, 0, 1, 4, 0x04030201, 0] {
            data.extend_from_slice(&word.to_le_bytes());
        }
        data
    }
    #[test]
    fn emits_expected_metadata_and_checksum() {
        assert_eq!(
            header(&image()).unwrap(),
            concat!(
                "#define KERNEL_IMAGE_SIZE 8UL\n",
                "#define KERNEL_ENTRY 0UL\n",
                "#define KERNEL_RELOCS 1UL\n",
                "#define KERNEL_FILE_SIZE 28UL\n",
                "#define KERNEL_IMAGE_FNV 0xc571f34dUL\n",
                "static const unsigned long kernel_expected_relocs[] = {4UL};\n",
            )
        );
    }
    #[test]
    fn refuses_aligned_format_for_legacy_ce_probes() {
        let mut aligned = image();
        aligned[..4].copy_from_slice(b"AXK2");
        aligned.splice(16..16, 4u32.to_le_bytes());
        assert!(axia_image_loader::inspect(&aligned).is_ok());
        assert_eq!(header(&aligned), Err(axia_image_loader::LoadError::Header));
    }
    #[test]
    fn rejects_invalid_entry_relocations_and_truncation() {
        let valid = image();
        for length in 0..valid.len() {
            assert!(header(&valid[..length]).is_err());
        }
        for (offset, value) in [(8, 2u32), (16, 3), (16, 8), (24, 8)] {
            let mut invalid = valid.clone();
            invalid[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert!(header(&invalid).is_err(), "offset {offset}");
        }
    }
    #[test]
    fn does_not_overwrite_or_create_on_invalid_input() {
        let dir = std::env::temp_dir().join(format!(
            "axia-header-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let input = dir.join("input.axkp");
        let output = dir.join("header.h");
        std::fs::write(&input, image()).unwrap();
        std::fs::write(&output, b"existing").unwrap();
        assert!(run(&input, &output).is_err());
        assert_eq!(std::fs::read(&output).unwrap(), b"existing");
        std::fs::remove_file(&output).unwrap();
        std::fs::write(&input, b"bad input").unwrap();
        assert!(run(&input, &output).is_err());
        assert!(!output.exists());
        let mut aligned = image();
        aligned[..4].copy_from_slice(b"AXK2");
        aligned.splice(16..16, 4u32.to_le_bytes());
        std::fs::write(&input, aligned).unwrap();
        assert!(run(&input, &output).is_err());
        assert!(!output.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
