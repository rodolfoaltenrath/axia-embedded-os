//! Pack and check Windows CE `B000FF` images, the `.bin` layout read by
//! Windows CE bootloaders.
//!
//! Layout (little endian): the text `B000FF\n`, the image start and length,
//! then records of `address, length, checksum, data`, then an end record
//! `0, entry, 0`. The checksum is the byte sum modulo 2^32, not a CRC.
//!
//! This only handles the container. Some bootloaders also require a
//! `ROMHDR` and a table-of-contents entry inside the image. That requirement
//! has been reported for another MStar device and is NOT verified for the
//! GP034, so this tool does not generate it. Nothing here is a statement
//! about what the GP034 bootloader accepts, where it loads an image or
//! where execution starts.
//!
//! Usage:
//!   b000ff pack FLAT OUT BASE ENTRY [RECORD_BYTES]
//!   b000ff check IMAGE
//! Addresses accept decimal or `0x` hexadecimal.
use std::fs;
use std::process::ExitCode;

const MAGIC: &[u8; 7] = b"B000FF\n";
const HEADER: usize = MAGIC.len() + 8;
const DEFAULT_RECORD: usize = 0xf000;

fn checksum(data: &[u8]) -> u32 {
    data.iter().fold(0u32, |sum, &b| sum.wrapping_add(b.into()))
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

/// Wrap a contiguous image that starts at `base` into B000FF records.
fn pack(flat: &[u8], base: u32, entry: u32, record: usize) -> Result<Vec<u8>, String> {
    if flat.is_empty() || flat.len() % 4 != 0 {
        return Err("image length must be a non-zero multiple of 4".into());
    }
    if record == 0 || record % 4 != 0 {
        return Err("record size must be a non-zero multiple of 4".into());
    }
    let span = u32::try_from(flat.len()).map_err(|_| "image larger than 4 GiB")?;
    if base == 0 {
        return Err("base zero conflicts with the end record".into());
    }
    if base.checked_add(span).is_none() {
        return Err("image runs past the end of the 32-bit address space".into());
    }
    if entry < base || entry - base >= span {
        return Err("entry point is outside the image".into());
    }
    let mut out = Vec::with_capacity(HEADER + flat.len() + 12 * (flat.len() / record + 2));
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&base.to_le_bytes());
    out.extend_from_slice(&span.to_le_bytes());
    for (index, chunk) in flat.chunks(record).enumerate() {
        let address = base + (index * record) as u32;
        out.extend_from_slice(&address.to_le_bytes());
        out.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
        out.extend_from_slice(&checksum(chunk).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    for value in [0, entry, 0] {
        out.extend_from_slice(&u32::to_le_bytes(value));
    }
    Ok(out)
}

#[derive(Debug, PartialEq, Eq)]
struct Summary {
    start: u32,
    length: u32,
    entry: u32,
    records: usize,
    /// Bytes inside the declared range that no record covers.
    gap_bytes: u32,
}

/// Validate an image the way a loader reading it would, collecting every problem.
fn check(image: &[u8]) -> Result<Summary, Vec<String>> {
    if image.len() < HEADER || &image[..MAGIC.len()] != MAGIC {
        return Err(vec!["not a B000FF image".into()]);
    }
    let (start, length) = (word(image, 7), word(image, 11));
    let mut errors = Vec::new();
    if length == 0 || start.checked_add(length).is_none() {
        errors.push("invalid or overflowing image range".into());
    }
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    let (mut position, mut records, mut entry) = (HEADER, 0usize, None);
    while position + 12 <= image.len() {
        let (address, size, sum) = (
            word(image, position),
            word(image, position + 4),
            word(image, position + 8),
        );
        position += 12;
        if address == 0 && sum == 0 {
            entry = Some(size);
            break;
        }
        let payload = (size as usize)
            .checked_add(position)
            .and_then(|end| image.get(position..end));
        let Some(payload) = payload.filter(|_| size != 0) else {
            errors.push(format!("record {records} is empty or truncated"));
            return Err(errors);
        };
        position += payload.len();
        if checksum(payload) != sum {
            errors.push(format!("record {records}: checksum mismatch"));
        }
        let end = u64::from(address) + u64::from(size);
        if address < start || end > u64::from(start) + u64::from(length) {
            errors.push(format!("record {records}: outside the image range"));
        } else {
            ranges.push((address, size));
        }
        records += 1;
    }
    let Some(entry) = entry else {
        errors.push("missing end record".into());
        return Err(errors);
    };
    if position != image.len() {
        errors.push("trailing bytes after end record".into());
    }
    if records == 0 {
        errors.push("image contains no data records".into());
    }
    if entry < start || u64::from(entry) >= u64::from(start) + u64::from(length) {
        errors.push("entry point is outside the image".into());
    }
    if !ranges.iter().any(|&(address, size)| {
        u64::from(entry) >= u64::from(address)
            && u64::from(entry) < u64::from(address) + u64::from(size)
    }) {
        errors.push("entry point is not covered by a data record".into());
    }
    ranges.sort_unstable();
    let mut covered = 0u32;
    let mut next = start;
    for (address, size) in ranges {
        if address < next {
            errors.push(format!("record at {address:#x} overlaps the previous one"));
        } else {
            next = address.saturating_add(size);
            covered += size;
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(Summary {
        start,
        length,
        entry,
        records,
        gap_bytes: length - covered,
    })
}

fn number(text: &str) -> Result<u32, String> {
    let parsed = match text.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16),
        None => text.parse(),
    };
    parsed.map_err(|_| format!("not a 32-bit number: {text}"))
}

fn show(summary: &Summary) {
    println!(
        "ok: start {:#010x}, length {:#x}, entry {:#010x}, {} records, {} bytes without a record",
        summary.start, summary.length, summary.entry, summary.records, summary.gap_bytes
    );
}

fn run(args: &[String]) -> Result<(), String> {
    let read = |path: &String| fs::read(path).map_err(|e| format!("{path}: {e}"));
    let report = |result: Result<Summary, Vec<String>>| {
        result.map(|s| show(&s)).map_err(|errors| errors.join("\n"))
    };
    match args {
        [cmd, image] if cmd == "check" => report(check(&read(image)?)),
        [cmd, flat, out, base, entry, rest @ ..] if cmd == "pack" && rest.len() <= 1 => {
            let record = match rest.first() {
                Some(text) => usize::try_from(number(text)?).map_err(|e| e.to_string())?,
                None => DEFAULT_RECORD,
            };
            let image = pack(&read(flat)?, number(base)?, number(entry)?, record)?;
            let summary = check(&image).map_err(|errors| errors.join("\n"))?;
            fs::write(out, &image).map_err(|e| format!("{out}: {e}"))?;
            show(&summary);
            Ok(())
        }
        _ => {
            Err("usage: b000ff pack FLAT OUT BASE ENTRY [RECORD_BYTES] | b000ff check IMAGE".into())
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 7 + 3) as u8).collect()
    }

    #[test]
    fn round_trip_covers_the_whole_range() {
        let flat = sample(0x2_0004);
        let image = pack(&flat, 0x6030_0000, 0x6030_0000, 0xf000).unwrap();
        let summary = check(&image).unwrap();
        assert_eq!(
            summary,
            Summary {
                start: 0x6030_0000,
                length: 0x2_0004,
                entry: 0x6030_0000,
                records: 3,
                gap_bytes: 0,
            }
        );
    }

    #[test]
    fn records_hold_the_data_in_order() {
        let flat = sample(32);
        let image = pack(&flat, 0x1000, 0x1010, 16).unwrap();
        assert_eq!(&image[..7], MAGIC);
        assert_eq!(&image[HEADER + 12..HEADER + 28], &flat[..16]);
        assert_eq!(word(&image, HEADER), 0x1000);
        assert_eq!(word(&image, HEADER + 28), 0x1010);
        assert_eq!(
            &image[image.len() - 12..],
            &[0, 0, 0, 0, 0x10, 0x10, 0, 0, 0, 0, 0, 0]
        );
    }

    #[test]
    fn checksum_is_a_byte_sum_not_a_crc() {
        assert_eq!(checksum(&[1, 2, 3, 250]), 256);
        assert_eq!(checksum(&[]), 0);
    }

    #[test]
    fn corrupted_data_is_reported() {
        let mut image = pack(&sample(64), 0x1000, 0x1000, 32).unwrap();
        image[HEADER + 12] ^= 0xff;
        let errors = check(&image).unwrap_err();
        assert!(
            errors[0].contains("record 0: checksum mismatch"),
            "{errors:?}"
        );
    }

    #[test]
    fn truncation_and_missing_end_record_are_reported() {
        let image = pack(&sample(64), 0x1000, 0x1000, 32).unwrap();
        assert!(check(&image[..image.len() - 12]).unwrap_err()[0].contains("missing end"));
        assert!(check(&image[..HEADER + 20]).unwrap_err()[0].contains("truncated"));
        assert!(check(b"B000FF").is_err());
        assert!(check(&[0; 40]).is_err());
    }

    #[test]
    fn overlap_and_out_of_range_records_are_reported() {
        let mut image = pack(&sample(64), 0x1000, 0x1000, 32).unwrap();
        // Move the second record onto the first.
        let second = HEADER + 12 + 32;
        image[second..second + 4].copy_from_slice(&0x1000u32.to_le_bytes());
        assert!(check(&image)
            .unwrap_err()
            .iter()
            .any(|e| e.contains("overlaps")));
        image[second..second + 4].copy_from_slice(&0x9000u32.to_le_bytes());
        assert!(check(&image)
            .unwrap_err()
            .iter()
            .any(|e| e.contains("outside")));
    }

    #[test]
    fn gaps_are_counted_but_allowed() {
        let image = pack(&sample(64), 0x1000, 0x1000, 32).unwrap();
        // Drop the second record by rebuilding the image without it.
        let mut gapped = image[..HEADER + 12 + 32].to_vec();
        gapped.extend_from_slice(&image[image.len() - 12..]);
        assert_eq!(check(&gapped).unwrap().gap_bytes, 32);
        let entry_offset = gapped.len() - 8;
        gapped[entry_offset..entry_offset + 4].copy_from_slice(&0x1020u32.to_le_bytes());
        assert!(check(&gapped)
            .unwrap_err()
            .iter()
            .any(|e| e.contains("not covered")));
    }

    #[test]
    fn invalid_packing_requests_are_rejected() {
        let flat = sample(16);
        assert!(pack(&[], 0, 0, 4).is_err());
        assert!(pack(&sample(10), 0, 0, 4).is_err());
        assert!(pack(&flat, 0, 0, 0).is_err());
        assert!(pack(&flat, 0, 0, 6).is_err());
        assert!(
            pack(&flat, 0, 16, 4).is_err(),
            "entry at the end is outside"
        );
        assert!(pack(&flat, 0x1000, 0xfff, 4).is_err(), "entry before base");
        assert!(pack(&flat, u32::MAX - 7, u32::MAX - 7, 4).is_err(), "wraps");
    }

    #[test]
    fn numbers_accept_decimal_and_hex() {
        assert_eq!(number("0x20300000"), Ok(0x2030_0000));
        assert_eq!(number("4096"), Ok(4096));
        assert!(number("0x1_0000_0000").is_err());
        assert!(number("abc").is_err());
    }

    #[test]
    fn rejects_ambiguous_and_invalid_images() {
        assert!(pack(&[0; 4], 0, 0, 4).is_err());
        let mut image = pack(&[1; 8], 0x1000, 0x1000, 8).unwrap();
        image.push(0);
        assert!(check(&image)
            .unwrap_err()
            .iter()
            .any(|e| e.contains("trailing")));
        image.pop();
        image[7..11].copy_from_slice(&(u32::MAX - 3).to_le_bytes());
        assert!(check(&image)
            .unwrap_err()
            .iter()
            .any(|e| e.contains("overflowing")));
        let mut empty = MAGIC.to_vec();
        empty.extend_from_slice(&0x1000u32.to_le_bytes());
        empty.extend_from_slice(&4u32.to_le_bytes());
        for value in [0u32, 0x1000, 0] {
            empty.extend_from_slice(&value.to_le_bytes());
        }
        assert!(check(&empty)
            .unwrap_err()
            .iter()
            .any(|e| e.contains("no data")));
    }
}
