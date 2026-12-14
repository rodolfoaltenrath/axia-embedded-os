//! Fail when a little-endian ELF32 image outgrows a configured budget.
//!
//! Budgets guard the QEMU benches against silent growth. They are not limits
//! of any device and say nothing about stack or heap use at run time.
//!
//! Usage: memory-budget IMAGE MAX_LOAD_BYTES MAX_STATIC_RAM_BYTES
use std::process::ExitCode;

const SHT_NOBITS: u32 = 8;
const SHF_WRITE: u32 = 1;
const SHF_ALLOC: u32 = 2;

#[derive(Debug, PartialEq, Eq)]
struct Usage {
    /// Bytes stored in the image for code, constants and initial data.
    load: u64,
    /// Writable data and zeroed memory, excluding the reserved `.stack`.
    static_ram: u64,
}

fn usage(image: &[u8]) -> Result<Usage, &'static str> {
    let bytes = |offset: usize, len: usize| {
        offset
            .checked_add(len)
            .and_then(|end| image.get(offset..end))
            .ok_or("truncated ELF")
    };
    let half = |offset| -> Result<usize, &'static str> {
        Ok(u16::from_le_bytes(bytes(offset, 2)?.try_into().unwrap()).into())
    };
    let word = |offset| -> Result<u32, &'static str> {
        Ok(u32::from_le_bytes(bytes(offset, 4)?.try_into().unwrap()))
    };
    if bytes(0, 6)? != b"\x7fELF\x01\x01" {
        return Err("not a little-endian ELF32 image");
    }
    let table = word(0x20)? as usize;
    let entry = half(0x2e)?;
    let count = half(0x30)?;
    let names = half(0x32)?;
    if table == 0 || count == 0 || entry < 40 || names >= count {
        return Err("missing or unsupported section table");
    }
    // A cut table means a cut file, even if the fields read here survive.
    bytes(table, count * entry)?;
    let header = |index: usize| {
        index
            .checked_mul(entry)
            .and_then(|offset| offset.checked_add(table))
            .ok_or("truncated ELF")
    };
    let strings = word(header(names)? + 0x10)? as usize;
    let mut total = Usage {
        load: 0,
        static_ram: 0,
    };
    for index in 0..count {
        let at = header(index)?;
        let kind = word(at + 4)?;
        let flags = word(at + 8)?;
        let size = u64::from(word(at + 0x14)?);
        if flags & SHF_ALLOC == 0 {
            continue;
        }
        let name = image
            .get(strings + word(at)? as usize..)
            .and_then(|rest| rest.split(|&byte| byte == 0).next())
            .ok_or("invalid section name")?;
        if kind != SHT_NOBITS {
            total.load += size;
        }
        if flags & SHF_WRITE != 0 && name != b".stack" {
            total.static_ram += size;
        }
    }
    if total.load == 0 {
        return Err("image has no loadable content");
    }
    Ok(total)
}

fn run(args: &[String]) -> Result<bool, String> {
    let [path, max_load, max_ram] = args else {
        return Err("usage: memory-budget IMAGE MAX_LOAD_BYTES MAX_STATIC_RAM_BYTES".into());
    };
    let limit = |text: &String| {
        text.parse::<u64>()
            .map_err(|_| format!("invalid byte count: {text}"))
    };
    let (max_load, max_ram) = (limit(max_load)?, limit(max_ram)?);
    let image = std::fs::read(path).map_err(|error| format!("{path}: {error}"))?;
    let used = usage(&image).map_err(|error| format!("{path}: {error}"))?;
    println!(
        "{path}: load {} of {max_load} bytes, static RAM {} of {max_ram} bytes",
        used.load, used.static_ram
    );
    Ok(used.load <= max_load && used.static_ram <= max_ram)
}

fn main() -> ExitCode {
    match run(&std::env::args().skip(1).collect::<Vec<_>>()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => {
            eprintln!("memory budget exceeded");
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal image: null, name table, then the given (name, type, flags,
    /// size) sections.
    fn image(sections: &[(&str, u32, u32, u32)]) -> Vec<u8> {
        let mut names = vec![0u8];
        let offsets: Vec<u32> = sections
            .iter()
            .map(|section| {
                let at = names.len() as u32;
                names.extend(section.0.bytes());
                names.push(0);
                at
            })
            .collect();
        let table = 52 + names.len();
        let mut data = vec![0u8; table];
        data[..6].copy_from_slice(b"\x7fELF\x01\x01");
        data[0x20..0x24].copy_from_slice(&(table as u32).to_le_bytes());
        data[0x2e..0x30].copy_from_slice(&40u16.to_le_bytes());
        data[0x30..0x32].copy_from_slice(&(sections.len() as u16 + 2).to_le_bytes());
        data[0x32..0x34].copy_from_slice(&1u16.to_le_bytes());
        data[52..].copy_from_slice(&names);
        let mut push = |name: u32, kind: u32, flags: u32, offset: u32, size: u32| {
            for field in [name, kind, flags, 0, offset, size, 0, 0, 0, 0] {
                data.extend(field.to_le_bytes());
            }
        };
        push(0, 0, 0, 0, 0);
        push(0, 3, 0, 52, names.len() as u32);
        for (section, offset) in sections.iter().zip(offsets) {
            push(offset, section.1, section.2, 0, section.3);
        }
        data
    }

    #[test]
    fn separates_stored_bytes_from_writable_memory_and_stack() {
        let data = image(&[
            (".text", 1, SHF_ALLOC | 4, 100),
            (".data", 1, SHF_ALLOC | SHF_WRITE, 20),
            (".bss", SHT_NOBITS, SHF_ALLOC | SHF_WRITE, 3_000),
            (".stack", SHT_NOBITS, SHF_ALLOC | SHF_WRITE, 40_000),
            (".debug_info", 1, 0, 500_000),
        ]);
        assert_eq!(
            usage(&data),
            Ok(Usage {
                load: 120,
                static_ram: 3_020
            })
        );
    }

    #[test]
    fn rejects_damaged_or_empty_images_without_panicking() {
        let data = image(&[(".text", 1, SHF_ALLOC, 100)]);
        for length in 0..data.len() {
            assert!(usage(&data[..length]).is_err(), "length {length}");
        }
        for index in 0..data.len() {
            for value in [0, 1, 0x7f, 0xff] {
                let mut damaged = data.clone();
                damaged[index] = value;
                let _ = usage(&damaged);
            }
        }
        assert!(usage(&image(&[])).is_err());
    }
}
