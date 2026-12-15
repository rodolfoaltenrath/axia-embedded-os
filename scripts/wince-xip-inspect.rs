//! Inspect a flat, live Windows CE XIP capture. It does not make a boot image.
//! Usage: rustc --edition 2021 scripts/wince-xip-inspect.rs -o wince-xip-inspect
//!        wince-xip-inspect AXIAXIP.BIN [--audit | --files OUTDIR | --sections MODULE OUTDIR]
//! Sections are stored bytes, not reconstructed or decompressed executables.
use std::{env, fs, io::Write, path::Path, process::ExitCode};

fn create_private(path: &Path) -> Result<fs::File, String> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn word(data: &[u8], at: usize) -> Result<u32, String> {
    let bytes: [u8; 4] = data
        .get(at..at.checked_add(4).ok_or("offset overflow")?)
        .ok_or("truncated word")?
        .try_into()
        .unwrap();
    Ok(u32::from_le_bytes(bytes))
}
fn checked_range(data: &[u8], at: usize, size: usize) -> Result<&[u8], String> {
    data.get(at..at.checked_add(size).ok_or("offset overflow")?)
        .ok_or("truncated image".into())
}
fn name(data: &[u8], addr: u32, base: u32) -> Result<String, String> {
    let offset = addr.checked_sub(base).ok_or("name before image")? as usize;
    let rest = data.get(offset..).ok_or("name outside image")?;
    let len = rest
        .iter()
        .take(256)
        .position(|&b| b == 0)
        .ok_or("unterminated name")?;
    if !rest[..len]
        .iter()
        .all(|b| b.is_ascii_graphic() || *b == b' ')
    {
        return Err("name contains non-ASCII bytes".into());
    }
    Ok(String::from_utf8(rest[..len].to_vec()).unwrap())
}
fn inspect(data: &[u8]) -> Result<Vec<String>, String> {
    if checked_range(data, 0x40, 4)? != b"ECEC" {
        return Err("missing ECEC signature".into());
    }
    let toc = word(data, 0x44)?;
    let offset = word(data, 0x48)? as usize;
    let base = toc
        .checked_sub(u32::try_from(offset).map_err(|_| "invalid TOC offset")?)
        .ok_or("TOC precedes image")?;
    checked_range(data, offset, 84)?;
    let first = word(data, offset + 8)?;
    let last = word(data, offset + 12)?;
    let modules = word(data, offset + 16)? as usize;
    let files = word(data, offset + 48)? as usize;
    if base != first || last.checked_sub(first) != u32::try_from(data.len()).ok() {
        return Err("declared image interval does not match capture".into());
    }
    if modules > 4096 || files > 4096 {
        return Err("unreasonable entry count".into());
    }
    let table = offset.checked_add(84).ok_or("table overflow")?;
    let file_table = table
        .checked_add(modules.checked_mul(32).ok_or("module table overflow")?)
        .ok_or("table overflow")?;
    checked_range(data, table, modules * 32)?;
    checked_range(data, file_table, files * 28)?;
    let mut lines = vec![format!(
        "base={base:#010x} end={last:#010x} toc={toc:#010x} modules={modules} files={files}"
    )];
    for i in 0..modules {
        let p = table + i * 32;
        lines.push(format!(
            "module {i}: {} ({} bytes)",
            name(data, word(data, p + 16)?, base)?,
            word(data, p + 12)?
        ));
    }
    for i in 0..files {
        let p = file_table + i * 28;
        lines.push(format!(
            "file {i}: {} ({} bytes; stored {})",
            name(data, word(data, p + 20)?, base)?,
            word(data, p + 12)?,
            word(data, p + 16)?
        ));
    }
    Ok(lines)
}
#[derive(Debug, PartialEq, Eq)]
struct Section {
    offset: usize,
    size: usize,
    address: u32,
    flags: u32,
}
fn sections(data: &[u8], wanted: &str) -> Result<Vec<Section>, String> {
    inspect(data)?;
    let toc = word(data, 0x44)?;
    let offset = word(data, 0x48)? as usize;
    let base = toc.checked_sub(offset as u32).ok_or("invalid base")?;
    let count = word(data, offset + 16)? as usize;
    let table = offset + 84;
    let mut found = None;
    for i in 0..count {
        let p = table + i * 32;
        if name(data, word(data, p + 16)?, base)?.eq_ignore_ascii_case(wanted) {
            found = Some((word(data, p + 20)?, word(data, p + 24)?));
            break;
        }
    }
    let (e32, o32) = found.ok_or("module not found")?;
    section_entries(data, base, e32, o32)
}
fn section_entries(data: &[u8], base: u32, e32: u32, o32: u32) -> Result<Vec<Section>, String> {
    let e32 = e32.checked_sub(base).ok_or("E32 before image")? as usize;
    let o32 = o32.checked_sub(base).ok_or("O32 before image")? as usize;
    let count = u16::from_le_bytes(checked_range(data, e32, 2)?.try_into().unwrap()) as usize;
    if count > 96 {
        return Err("unreasonable section count".into());
    }
    checked_range(data, o32, count * 24)?;
    let mut result = Vec::new();
    for index in 0..count {
        let p = o32 + index * 24;
        let size = word(data, p + 8)? as usize;
        let source = word(data, p + 12)?;
        let address = word(data, p + 16)?;
        let flags = word(data, p + 20)?;
        let offset = if size == 0 {
            0
        } else {
            source.checked_sub(base).ok_or("section before image")? as usize
        };
        checked_range(data, offset, size)?;
        result.push(Section {
            offset,
            size,
            address,
            flags,
        });
    }
    Ok(result)
}

/// Check that the module section tables and stored file payloads named by
/// this XIP's index lie within the capture. This does not decompress or prove
/// content integrity, bootability, or completeness of the physical flash.
fn audit(data: &[u8]) -> Result<Vec<String>, String> {
    inspect(data)?;
    let toc = word(data, 0x44)?;
    let offset = word(data, 0x48)? as usize;
    let base = toc.checked_sub(offset as u32).ok_or("invalid base")?;
    let modules = word(data, offset + 16)? as usize;
    let files = word(data, offset + 48)? as usize;
    let table = offset + 84;
    let files_table = table + modules * 32;
    let mut section_count = 0usize;
    let mut compressed_sections = 0usize;
    let mut stored_bytes = 0u64;
    let mut issues = Vec::new();
    for index in 0..modules {
        let p = table + index * 32;
        let module = name(data, word(data, p + 16)?, base)?;
        match section_entries(data, base, word(data, p + 20)?, word(data, p + 24)?) {
            Ok(entries) => {
                section_count += entries.len();
                compressed_sections += entries.iter().filter(|s| s.flags & 0x2000 != 0).count();
                stored_bytes += entries.iter().map(|s| s.size as u64).sum::<u64>();
            }
            Err(error) => issues.push(format!("module {index} {module}: {error}")),
        }
    }
    let mut compressed_files = 0usize;
    for index in 0..files {
        let p = files_table + index * 28;
        let file = name(data, word(data, p + 20)?, base)?;
        let size = word(data, p + 16)? as usize;
        let original_size = word(data, p + 12)? as usize;
        let address = word(data, p + 24)?;
        if size != original_size {
            compressed_files += 1;
        }
        let valid = if size == 0 {
            true
        } else {
            address
                .checked_sub(base)
                .and_then(|n| checked_range(data, n as usize, size).ok())
                .is_some()
        };
        if valid {
            stored_bytes += size as u64;
        } else {
            issues.push(format!("file {index} {file}: payload outside capture"));
        }
    }
    let mut lines = vec![format!(
        "modules={modules} sections={section_count} compressed_sections={compressed_sections} files={files} compressed_files={compressed_files} stored_bytes={stored_bytes}"
    )];
    if issues.is_empty() {
        lines.push("all indexed section and file payload ranges fit the capture; content and recoverability not verified".into());
        Ok(lines)
    } else {
        Err(issues.join("; "))
    }
}
fn save_sections(data: &[u8], module: &str, dir: &Path) -> Result<(), String> {
    if module.is_empty()
        || !module
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'_' || c == b'-')
        || module == "."
        || module == ".."
    {
        return Err("invalid module name".into());
    }
    let entries = sections(data, module)?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    for (i, section) in entries.iter().enumerate() {
        let path = dir.join(format!("{module}.section{i}.bin"));
        let mut file = create_private(&path)?;
        file.write_all(&data[section.offset..section.offset + section.size])
            .map_err(|e| e.to_string())?;
        println!(
            "{} size={} runtime={:#010x} flags={:#010x} compressed={}",
            path.display(),
            section.size,
            section.address,
            section.flags,
            section.flags & 0x2000 != 0
        );
    }
    Ok(())
}
fn save_files(data: &[u8], dir: &Path) -> Result<(), String> {
    audit(data)?;
    let toc = word(data, 0x44)?;
    let offset = word(data, 0x48)? as usize;
    let base = toc.checked_sub(offset as u32).ok_or("invalid base")?;
    let modules = word(data, offset + 16)? as usize;
    let files = word(data, offset + 48)? as usize;
    let table = offset + 84 + modules * 32;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    for index in 0..files {
        let p = table + index * 28;
        let name = name(data, word(data, p + 20)?, base)?;
        let size = word(data, p + 16)? as usize;
        let real = word(data, p + 12)?;
        let address = word(data, p + 24)?;
        let offset = if size == 0 {
            0
        } else {
            address.checked_sub(base).ok_or("file before image")? as usize
        };
        let bytes = checked_range(data, offset, size)?;
        // Use the index instead of the ROM-supplied name as the host path.
        let path = dir.join(format!("file-{index:04}.stored"));
        let mut file = create_private(&path)?;
        file.write_all(bytes).map_err(|e| e.to_string())?;
        println!(
            "{} name={name:?} stored={size} real={real} compressed={}",
            path.display(),
            size != real as usize
        );
    }
    Ok(())
}
fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() != 1 && args.len() != 2 && args.len() != 3 && args.len() != 4 {
        eprintln!(
            "usage: wince-xip-inspect IMAGE [--audit | --files OUTDIR | --sections MODULE OUTDIR]"
        );
        return ExitCode::FAILURE;
    }
    let result = fs::read(&args[0])
        .map_err(|e| e.to_string())
        .and_then(|data| {
            if args.len() == 1 {
                for line in inspect(&data)? {
                    println!("{line}");
                }
                Ok(())
            } else if args.len() == 2 && args[1] == "--audit" {
                for line in audit(&data)? {
                    println!("{line}");
                }
                Ok(())
            } else if args.len() == 3 && args[1] == "--files" {
                save_files(&data, Path::new(&args[2]))
            } else if args.len() == 4 && args[1] == "--sections" {
                let module = args[2].to_str().ok_or("module name must be UTF-8")?;
                save_sections(&data, module, Path::new(&args[3]))
            } else {
                Err("expected --sections".into())
            }
        });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("invalid XIP capture: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn put(data: &mut [u8], at: usize, value: u32) {
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    fn image() -> Vec<u8> {
        let mut data = vec![0u8; 512];
        data[0x40..0x44].copy_from_slice(b"ECEC");
        put(&mut data, 0x44, 0x80000080);
        put(&mut data, 0x48, 0x80);
        put(&mut data, 0x88, 0x80000000);
        put(&mut data, 0x8c, 0x80000200);
        put(&mut data, 0x90, 1);
        put(&mut data, 0xb0, 1);
        put(&mut data, 0x80 + 84 + 16, 0x80000180);
        put(&mut data, 0x80 + 84 + 32 + 20, 0x80000190);
        data[0x180..0x186].copy_from_slice(b"a.dll\0");
        data[0x190..0x196].copy_from_slice(b"b.dat\0");
        data
    }
    #[test]
    fn parses_entries() {
        let lines = inspect(&image()).unwrap();
        assert!(lines[1].contains("a.dll"));
        assert!(lines[2].contains("b.dat"));
    }
    #[test]
    fn rejects_truncated_capture() {
        let mut data = image();
        data.pop();
        assert!(inspect(&data).is_err());
    }
    #[test]
    fn rejects_outside_name() {
        let mut data = image();
        put(&mut data, 0x80 + 84 + 16, 0x7fffffff);
        assert!(inspect(&data).is_err());
    }
    #[test]
    fn rejects_bad_signature() {
        let mut data = image();
        data[0x40] = 0;
        assert!(inspect(&data).is_err());
    }
    #[test]
    fn rejects_section_outside_image() {
        let mut data = image();
        let toc = 0x80 + 84;
        put(&mut data, toc + 20, 0x800001a0);
        put(&mut data, toc + 24, 0x800001c0);
        data[0x1a0] = 1;
        put(&mut data, 0x1c8, 16);
        put(&mut data, 0x1cc, 0x800001f8);
        assert!(sections(&data, "a.dll").is_err());
    }
    #[test]
    fn finds_compressed_section_without_decompressing() {
        let mut data = image();
        let toc = 0x80 + 84;
        put(&mut data, toc + 20, 0x800001a0);
        put(&mut data, toc + 24, 0x800001c0);
        data[0x1a0] = 1;
        put(&mut data, 0x1c8, 4);
        put(&mut data, 0x1cc, 0x800001f0);
        put(&mut data, 0x1d0, 0xc0001000);
        put(&mut data, 0x1d4, 0x2000);
        assert_eq!(
            sections(&data, "A.DLL").unwrap(),
            vec![Section {
                offset: 0x1f0,
                size: 4,
                address: 0xc0001000,
                flags: 0x2000
            }]
        );
    }

    fn image_with_payloads() -> Vec<u8> {
        let mut data = image();
        let module = 0x80 + 84;
        let file = module + 32;
        put(&mut data, module + 20, 0x800001a0);
        put(&mut data, module + 24, 0x800001c0);
        data[0x1a0] = 1;
        put(&mut data, 0x1c8, 4);
        put(&mut data, 0x1cc, 0x800001e0);
        put(&mut data, 0x1d4, 0x2000);
        put(&mut data, file + 12, 8);
        put(&mut data, file + 16, 4);
        put(&mut data, file + 24, 0x800001f0);
        data
    }

    #[test]
    fn audits_module_and_file_payloads_without_decompression() {
        let result = audit(&image_with_payloads()).unwrap();
        assert!(result[0].contains("sections=1 compressed_sections=1"));
        assert!(result[0].contains("files=1 compressed_files=1 stored_bytes=8"));
    }

    #[test]
    fn audit_rejects_file_payload_truncated_at_end_of_capture() {
        let mut data = image_with_payloads();
        put(&mut data, 0x80 + 84 + 32 + 24, 0x800001fe);
        assert!(audit(&data)
            .unwrap_err()
            .contains("payload outside capture"));
    }

    #[test]
    fn audit_rejects_invalid_module_section_table() {
        let mut data = image_with_payloads();
        put(&mut data, 0x80 + 84 + 24, 0x800001f8);
        assert!(audit(&data).unwrap_err().contains("module 0 a.dll"));
    }

    #[test]
    fn file_extraction_preserves_stored_bytes_and_never_overwrites() {
        let mut data = image_with_payloads();
        data[0x1f0..0x1f4].copy_from_slice(&[0x10, 0x20, 0x30, 0x40]);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("axia-xip-test-{}-{now}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        save_files(&data, &dir).unwrap();
        let path = dir.join("file-0000.stored");
        assert_eq!(fs::read(&path).unwrap(), [0x10, 0x20, 0x30, 0x40]);
        assert!(save_files(&data, &dir).is_err());
        assert_eq!(fs::read(&path).unwrap(), [0x10, 0x20, 0x30, 0x40]);
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
