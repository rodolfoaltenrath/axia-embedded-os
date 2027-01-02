//! Package an experimental ARM ELF32 PIE as an AXKP or AXK2 probe image.
//! This is a probe format, not a general ELF loader or a device boot image.
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

const MAX_IMAGE: u64 = 1024 * 1024;
const MAX_RELOCS: u32 = 64;

fn bytes(data: &[u8], offset: u64, length: u64) -> Result<&[u8], &'static str> {
    let end = offset.checked_add(length).ok_or("truncated ELF")?;
    let start = usize::try_from(offset).map_err(|_| "truncated ELF")?;
    let end = usize::try_from(end).map_err(|_| "truncated ELF")?;
    data.get(start..end).ok_or("truncated ELF")
}
fn u16_at(data: &[u8], offset: u64) -> Result<u16, &'static str> {
    let b = bytes(data, offset, 2)?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}
fn u32_at(data: &[u8], offset: u64) -> Result<u32, &'static str> {
    let b = bytes(data, offset, 4)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}
#[derive(Clone, Copy)]
struct Segment {
    start: u32,
    end: u32,
    offset: u32,
    filesz: u32,
    flags: u32,
}
fn pack(data: &[u8]) -> Result<Vec<u8>, &'static str> {
    pack_with_alignment(data, None)
}

fn pack_with_alignment(data: &[u8], minimum: Option<u32>) -> Result<Vec<u8>, &'static str> {
    let aligned = minimum.is_some();
    let minimum = minimum.unwrap_or(4);
    if !(4..=MAX_IMAGE as u32).contains(&minimum) || !minimum.is_power_of_two() {
        return Err("invalid minimum base alignment");
    }
    if bytes(data, 0, 7)? != b"\x7fELF\x01\x01\x01" || data.len() < 52 {
        return Err("expected ELF32 little endian");
    }
    let entry = u32_at(data, 24)?;
    let phoff = u64::from(u32_at(data, 28)?);
    let shoff = u64::from(u32_at(data, 32)?);
    let phnum = u64::from(u16_at(data, 44)?);
    let shnum = u64::from(u16_at(data, 48)?);
    if u16_at(data, 16)? != 3
        || u16_at(data, 18)? != 40
        || u32_at(data, 20)? != 1
        || u16_at(data, 40)? != 52
        || u16_at(data, 42)? != 32
        || u16_at(data, 46)? != 40
        || phnum == 0
        || shnum == 0
    {
        return Err("expected ARM PIE with normal ELF tables");
    }
    bytes(data, phoff, 32 * phnum)?;
    bytes(data, shoff, 40 * shnum)?;
    let mut segments = Vec::new();
    let mut dynamics = Vec::new();
    for i in 0..phnum {
        let p = phoff + i * 32;
        let kind = u32_at(data, p)?;
        let offset = u32_at(data, p + 4)?;
        let addr = u32_at(data, p + 8)?;
        let filesz = u32_at(data, p + 16)?;
        let memsz = u32_at(data, p + 20)?;
        let flags = u32_at(data, p + 24)?;
        match kind {
            3 => return Err("interpreter not supported"),
            7 => return Err("thread-local storage not supported"),
            2 => dynamics.push((addr, offset, filesz, memsz)),
            1 => {
                let end = u64::from(addr) + u64::from(memsz);
                if filesz > memsz || memsz == 0 || end > MAX_IMAGE {
                    return Err("invalid load segment");
                }
                bytes(data, u64::from(offset), u64::from(filesz))?;
                segments.push(Segment {
                    start: addr,
                    end: end as u32,
                    offset,
                    filesz,
                    flags,
                });
            }
            _ => {}
        }
    }
    segments.sort_by_key(|s| (s.start, s.end, s.offset, s.filesz, s.flags));
    if segments.first().is_none_or(|s| s.start != 0) {
        return Err("expected load image based at zero");
    }
    if segments.windows(2).any(|pair| pair[0].end > pair[1].start) {
        return Err("overlapping load segments");
    }
    let code = entry & !1;
    let instruction_size = if entry & 1 != 0 { 2 } else { 4 };
    if (entry & 1 == 0 && entry & 3 != 0)
        || !segments.iter().any(|s| {
            s.start <= code
                && u64::from(code) + instruction_size <= u64::from(s.start) + u64::from(s.filesz)
                && s.flags & 1 != 0
        })
    {
        return Err("entry outside executable segment");
    }
    let image_len = segments.last().ok_or("missing load segment")?.end as usize;
    let mut image = vec![0; image_len];
    for s in &segments {
        let start = s.start as usize;
        image[start..start + s.filesz as usize].copy_from_slice(bytes(
            data,
            u64::from(s.offset),
            u64::from(s.filesz),
        )?);
    }
    let loaded_from = |addr: u32, offset: u32, size: u32| {
        segments.iter().any(|s| {
            s.start <= addr
                && u64::from(addr) + u64::from(size) <= u64::from(s.start) + u64::from(s.filesz)
                && u64::from(offset) == u64::from(s.offset) + u64::from(addr - s.start)
        })
    };
    if dynamics.len() != 1 {
        return Err("expected one dynamic segment");
    }
    let (dyn_addr, dyn_offset, dyn_size, dyn_memsize) = dynamics[0];
    if dyn_size == 0
        || dyn_size != dyn_memsize
        || dyn_size % 8 != 0
        || !loaded_from(dyn_addr, dyn_offset, dyn_size)
    {
        return Err("invalid dynamic segment");
    }
    let mut dynamic_sections = Vec::new();
    let mut relocation_sections = Vec::new();
    let mut required_alignment = minimum;
    for i in 0..shnum {
        let p = shoff + i * 40;
        let kind = u32_at(data, p + 4)?;
        let flags = u32_at(data, p + 8)?;
        let addr = u32_at(data, p + 12)?;
        let offset = u32_at(data, p + 16)?;
        let size = u32_at(data, p + 20)?;
        let alignment = u32_at(data, p + 32)?;
        let entsize = u32_at(data, p + 36)?;
        if flags & 2 != 0 {
            if flags & 0x400 != 0 {
                return Err("thread-local storage not supported");
            }
            // Legacy AXKP guarantees four-byte base alignment only. AXK2
            // records the maximum declared allocated-section alignment.
            if alignment > MAX_IMAGE as u32
                || (!aligned && alignment > 4)
                || (alignment > 1 && (!alignment.is_power_of_two() || addr % alignment != 0))
            {
                return Err("unsupported allocated section alignment");
            }
            required_alignment = required_alignment.max(alignment);
            // Nonempty allocated sections must be inside a suitable PT_LOAD.
            // NOBITS takes no file bytes, while every other section must match
            // the same file-to-virtual mapping used for the image copy.
            if size != 0 {
                let mapped = segments.iter().any(|s| {
                    s.start <= addr
                        && u64::from(addr) + u64::from(size) <= u64::from(s.end)
                        && (flags & 1 == 0 || s.flags & 2 != 0)
                        && (flags & 4 == 0 || s.flags & 1 != 0)
                        && (kind != 8
                            || u64::from(addr) >= u64::from(s.start) + u64::from(s.filesz))
                });
                if !mapped || (kind != 8 && !loaded_from(addr, offset, size)) {
                    return Err("allocated section outside matching load segment");
                }
            }
        }
        if kind == 6 {
            dynamic_sections.push((addr, offset, size, flags, entsize));
        }
        if !matches!(kind, 4 | 9) || flags & 2 == 0 {
            continue;
        }
        if kind != 9
            || entsize != 8
            || size == 0
            || size % 8 != 0
            || !loaded_from(addr, offset, size)
        {
            return Err("unsupported allocated relocation table");
        }
        relocation_sections.push((addr, offset, size));
    }
    if dynamic_sections.len() != 1
        || dynamic_sections[0].0 != dyn_addr
        || dynamic_sections[0].1 != dyn_offset
        || dynamic_sections[0].2 != dyn_size
        || dynamic_sections[0].3 & 2 == 0
        || dynamic_sections[0].4 != 8
    {
        return Err("dynamic section does not match segment");
    }
    let mut tags = std::collections::BTreeMap::new();
    let mut terminated = false;
    for j in (0..dyn_size).step_by(8) {
        let tag = u32_at(data, u64::from(dyn_offset) + u64::from(j))?;
        let value = u32_at(data, u64::from(dyn_offset) + u64::from(j) + 4)?;
        if terminated {
            if tag != 0 || value != 0 {
                return Err("data after dynamic terminator");
            }
        } else if tag == 0 {
            if value != 0 {
                return Err("invalid dynamic terminator");
            }
            terminated = true;
        } else if !matches!(
            tag,
            4 | 5 | 6 | 10 | 11 | 17 | 18 | 19 | 21 | 0x6ffffef5 | 0x6ffffffa | 0x6ffffffb
        ) || tags.insert(tag, value).is_some()
        {
            return Err("unsupported or duplicate dynamic tag");
        }
    }
    if !terminated
        || tags.get(&21).copied().unwrap_or(0) != 0
        || tags.get(&0x6ffffffb).copied().unwrap_or(0) & !0x08000000 != 0
    {
        return Err("unsupported dynamic table");
    }
    if relocation_sections.len() != 1 {
        return Err("expected one allocated relocation table");
    }
    let (rel_addr, rel_offset, rel_size) = relocation_sections[0];
    if tags.get(&17) != Some(&rel_addr)
        || tags.get(&18) != Some(&rel_size)
        || tags.get(&19) != Some(&8)
        || tags.get(&0x6ffffffa).copied().unwrap_or(rel_size / 8) != rel_size / 8
        || rel_size / 8 > MAX_RELOCS
    {
        return Err("dynamic relocations do not match section");
    }
    let mut relocs = Vec::new();
    for j in (0..rel_size).step_by(8) {
        let target = u32_at(data, u64::from(rel_offset) + u64::from(j))?;
        let info = u32_at(data, u64::from(rel_offset) + u64::from(j) + 4)?;
        if info != 23
            || target % 4 != 0
            || !segments.iter().any(|s| {
                s.start <= target && u64::from(target) + 4 <= u64::from(s.end) && s.flags & 2 != 0
            })
        {
            return Err("unsupported or invalid relocation");
        }
        if u32_at(&image, u64::from(target))? as usize >= image.len() {
            return Err("relative target outside image");
        }
        if relocs.contains(&target) {
            return Err("duplicate relocations");
        }
        relocs.push(target);
    }
    let header_size = if aligned { 20 } else { 16 };
    let mut output = Vec::with_capacity(header_size + relocs.len() * 4 + image.len());
    output.extend_from_slice(if aligned { b"AXK2" } else { b"AXKP" });
    for word in [image.len() as u32, entry, relocs.len() as u32] {
        output.extend_from_slice(&word.to_le_bytes());
    }
    if aligned {
        output.extend_from_slice(&required_alignment.to_le_bytes());
    }
    for reloc in relocs {
        output.extend_from_slice(&reloc.to_le_bytes());
    }
    output.extend_from_slice(&image);
    Ok(output)
}

fn run(
    input: &Path,
    output: &Path,
    alignment: Option<u32>,
) -> Result<usize, Box<dyn std::error::Error>> {
    let data = fs::read(input)?;
    let packed = if alignment.is_some() {
        pack_with_alignment(&data, alignment)
    } else {
        pack(&data)
    }
    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)?;
    file.write_all(&packed)?;
    Ok(packed.len())
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (alignment, paths) = match args.as_slice() {
        [input, output] => (None, [input, output]),
        [option, input, output] if option == "--aligned" => (Some(4), [input, output]),
        [option, input, output]
            if option
                .to_str()
                .is_some_and(|value| value.starts_with("--aligned=")) =>
        {
            let value = option.to_str().unwrap().strip_prefix("--aligned=").unwrap();
            (Some(value.parse::<u32>()?), [input, output])
        }
        _ => return Err("usage: pack-kernel-probe [--aligned[=MINIMUM]] ELF OUTPUT".into()),
    };
    let size = run(Path::new(paths[0]), Path::new(paths[1]), alignment)?;
    println!("packed {size} bytes");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn put(data: &mut [u8], at: usize, value: u32) {
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    fn words(data: &mut [u8], at: usize, values: &[u32]) {
        for (i, value) in values.iter().enumerate() {
            put(data, at + i * 4, *value);
        }
    }
    fn fixture() -> Vec<u8> {
        let mut image = vec![0; 512];
        image[..7].copy_from_slice(b"\x7fELF\x01\x01\x01");
        image[16..20].copy_from_slice(&[3, 0, 40, 0]);
        put(&mut image, 20, 1);
        words(&mut image, 24, &[192, 52, 392]);
        image[40..50].copy_from_slice(&[52, 0, 32, 0, 2, 0, 40, 0, 2, 0]);
        words(&mut image, 52, &[1, 0, 0, 0, 384, 384, 7, 4]);
        words(&mut image, 84, &[2, 216, 216, 216, 40, 40, 6, 4]);
        put(&mut image, 200, 144);
        words(&mut image, 208, &[200, 23]);
        words(
            &mut image,
            216,
            &[17, 208, 18, 8, 19, 8, 0x6ffffffa, 1, 0, 0],
        );
        words(&mut image, 392, &[0, 9, 2, 208, 208, 8, 0, 0, 4, 8]);
        words(&mut image, 432, &[0, 6, 2, 216, 216, 40, 0, 0, 4, 8]);
        image
    }
    #[test]
    fn packs_expected_image_and_preserves_zero_fill() {
        let image = fixture();
        let packed = pack(&image).unwrap();
        assert_eq!(&packed[..4], b"AXKP");
        assert_eq!(
            (
                u32_at(&packed, 4).unwrap(),
                u32_at(&packed, 8).unwrap(),
                u32_at(&packed, 12).unwrap(),
                u32_at(&packed, 16).unwrap()
            ),
            (384, 192, 1, 200)
        );
        assert_eq!(&packed[20..], &image[..384]);
        let mut image = fixture();
        put(&mut image, 68, 360); // PT_LOAD file size; remaining mapped bytes are zero.
        let packed = pack(&image).unwrap();
        assert!(packed[20 + 360..].iter().all(|&b| b == 0));
    }
    #[test]
    fn rejects_mutated_headers_segments_and_relocations() {
        for (offset, value) in [(6, 0), (20, 2), (40, 0)] {
            let mut image = fixture();
            image[offset] = value;
            assert!(pack(&image).is_err(), "offset {offset}");
        }
        for (offset, value) in [
            (24, 384),
            (24, 194),
            (84, 7),
            (84, 0),
            (212, 2),
            (208, 383),
            (200, 384),
            (216, 1),
            (216, 7),
            (216, 23),
            (216, 12),
            (220, 216),
            (228, 16),
            (236, 4),
            (244, 2),
            (224, 17),
            (248, 21),
            (436, 0),
            (396, 0),
            (408, 216),
            (88, 224),
        ] {
            let mut image = fixture();
            put(&mut image, offset, value);
            assert!(pack(&image).is_err(), "offset {offset}, value {value}");
        }
        let mut image = fixture();
        image[44..46].copy_from_slice(&3u16.to_le_bytes());
        words(&mut image, 116, &[1, 0, 200, 200, 16, 16, 6, 4]);
        assert!(pack(&image).is_err());
    }
    #[test]
    fn aligned_format_records_strongest_declared_section_alignment() {
        let image = fixture();
        let legacy = pack(&image).unwrap();
        let aligned = pack_with_alignment(&image, Some(4)).unwrap();
        assert_eq!(&aligned[..4], b"AXK2");
        assert_eq!(u32_at(&aligned, 16).unwrap(), 4);
        assert_eq!(&aligned[20..], &legacy[16..]);
        let stricter = pack_with_alignment(&image, Some(32)).unwrap();
        assert_eq!(u32_at(&stricter, 16).unwrap(), 32);
        for minimum in [0, 2, 3, 0x20_0000, u32::MAX] {
            assert!(pack_with_alignment(&image, Some(minimum)).is_err());
        }
        let mut stronger = image.clone();
        put(&mut stronger, 392 + 32, 16); // address 208 is 16-byte aligned.
        assert!(pack(&stronger).is_err());
        let aligned = pack_with_alignment(&stronger, Some(4)).unwrap();
        assert_eq!(u32_at(&aligned, 16).unwrap(), 16);
        for alignment in [3, 32, 0x20_0000, u32::MAX] {
            let mut invalid = image.clone();
            put(&mut invalid, 392 + 32, alignment);
            assert!(pack_with_alignment(&invalid, Some(4)).is_err());
        }
    }

    #[test]
    fn validates_alignment_and_backing_of_allocated_sections() {
        // The AXKP loader guarantees only four-byte-aligned bases.
        for alignment in [3, 8, 16, u32::MAX] {
            let mut image = fixture();
            put(&mut image, 392 + 32, alignment);
            assert_eq!(pack(&image), Err("unsupported allocated section alignment"));
        }
        for alignment in [0, 1, 2, 4] {
            let mut image = fixture();
            put(&mut image, 392 + 32, alignment);
            assert!(pack(&image).is_ok());
        }
        let mut image = fixture();
        put(&mut image, 392 + 12, 209);
        assert_eq!(pack(&image), Err("unsupported allocated section alignment"));
        let mut image = fixture();
        put(&mut image, 392 + 16, 212);
        assert_eq!(
            pack(&image),
            Err("allocated section outside matching load segment")
        );
        let mut image = fixture();
        put(&mut image, 52 + 24, 5); // Executable and readable, but not writable.
        put(&mut image, 392 + 8, 3); // Section claims write access.
        assert_eq!(
            pack(&image),
            Err("allocated section outside matching load segment")
        );
        let mut image = fixture();
        put(&mut image, 392 + 8, 0x402);
        assert_eq!(pack(&image), Err("thread-local storage not supported"));
        let mut image = fixture();
        image[48..50].copy_from_slice(&3u16.to_le_bytes());
        // A valid NOBITS region must be backed by the zero-fill part of PT_LOAD.
        put(&mut image, 68, 360);
        words(&mut image, 472, &[0, 8, 3, 360, 360, 24, 0, 0, 4, 0]);
        assert!(pack(&image).is_ok());
        put(&mut image, 472 + 12, 356);
        assert_eq!(
            pack(&image),
            Err("allocated section outside matching load segment")
        );
        put(&mut image, 472 + 12, 384);
        assert_eq!(
            pack(&image),
            Err("allocated section outside matching load segment")
        );
    }

    #[test]
    fn arbitrary_truncations_never_panic_or_produce_partial_images() {
        let image = fixture();
        for length in 0..472 {
            assert!(pack(&image[..length]).is_err(), "length {length}");
        }
        for offset in [28, 32, 56, 60, 68, 72, 88, 92, 100, 104, 404, 408, 412] {
            let mut invalid = image.clone();
            put(&mut invalid, offset, u32::MAX);
            assert!(pack(&invalid).is_err(), "offset {offset}");
        }
    }

    #[test]
    fn existing_output_and_invalid_input_are_left_untouched() {
        let directory = std::env::temp_dir().join(format!(
            "axia-packer-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&directory).unwrap();
        let input = directory.join("input.elf");
        let output = directory.join("output.axkp");
        fs::write(&input, fixture()).unwrap();
        fs::write(&output, b"keep me").unwrap();
        assert!(run(&input, &output, None).is_err());
        assert_eq!(fs::read(&output).unwrap(), b"keep me");
        fs::remove_file(&output).unwrap();
        assert!(run(&input, &output, Some(3)).is_err());
        assert!(!output.exists());
        fs::write(&input, b"bad ELF").unwrap();
        assert!(run(&input, &output, None).is_err());
        assert!(!output.exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn linked_elf_rejects_mutated_dynamic_and_relocation_tables() {
        let Some(path) = std::env::var_os("AXIA_TEST_ELF") else {
            return;
        };
        let image = fs::read(path).unwrap();
        assert!(pack(&image).is_ok());
        let shoff = u64::from(u32_at(&image, 32).unwrap());
        let shnum = u64::from(u16_at(&image, 48).unwrap());
        let mut rel = None;
        let mut dynamic = None;
        for i in 0..shnum {
            let section = shoff + i * 40;
            let kind = u32_at(&image, section + 4).unwrap();
            let flags = u32_at(&image, section + 8).unwrap();
            if flags & 2 != 0 {
                if kind == 9 {
                    rel = Some(section);
                }
                if kind == 6 {
                    dynamic = Some(section);
                }
            }
        }
        let rel = rel.unwrap();
        let dynamic = dynamic.unwrap();
        let mut excessive_alignment = image.clone();
        put(&mut excessive_alignment, rel as usize + 32, 8);
        assert_eq!(
            pack(&excessive_alignment),
            Err("unsupported allocated section alignment")
        );
        let rel_addr = u32_at(&image, rel + 12).unwrap();
        let rel_offset = u32_at(&image, rel + 16).unwrap();
        let dyn_offset = u32_at(&image, dynamic + 16).unwrap();
        let dyn_size = u32_at(&image, dynamic + 20).unwrap();
        let rel_tag = (0..dyn_size)
            .step_by(8)
            .map(|offset| u64::from(dyn_offset) + u64::from(offset))
            .find(|&offset| u32_at(&image, offset).unwrap() == 17)
            .unwrap();
        for (offset, value) in [
            (rel + 4, 0),
            (u64::from(rel_offset) + 4, 2),
            (rel_tag, 1),
            (rel_tag + 4, rel_addr + 8),
        ] {
            let mut modified = image.clone();
            put(&mut modified, offset as usize, value);
            assert!(pack(&modified).is_err(), "offset {offset}");
        }
    }
}
