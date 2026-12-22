//! Loading for the experimental AXKP probe format, not a device bootloader.
#![no_std]

pub mod armv7;
pub mod handoff;

#[cfg(test)]
extern crate std;

const HEADER_SIZE: usize = 16;
const MAX_IMAGE_SIZE: usize = 1024 * 1024;
const MAX_RELOCATIONS: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoadError {
    Header,
    Size,
    Entry,
    Address,
    Relocation,
}

/// The caller must map the destination at `base`, synchronize instruction
/// caches, establish execute permissions, and select a suitable stack before
/// calling `entry`. This structure does not establish any of those conditions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LoadedImage {
    pub entry: u32,
    pub size: usize,
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

/// Validate the entire image before copying it and applying its relocations.
///
/// `base` is the 32-bit address where `destination` will be mapped at
/// execution, not necessarily its address in the current address space.
/// On error the destination remains unchanged. AXKP supplies no authentication
/// or executable-segment metadata; only trusted, independently checked probe
/// images should be used. Nothing here transfers control to the image.
pub fn load(packed: &[u8], destination: &mut [u8], base: u32) -> Result<LoadedImage, LoadError> {
    if packed.len() < HEADER_SIZE || &packed[..4] != b"AXKP" {
        return Err(LoadError::Header);
    }
    let size = word(packed, 4) as usize;
    let entry = word(packed, 8);
    let count = word(packed, 12) as usize;
    if !(4..=MAX_IMAGE_SIZE).contains(&size) || count > MAX_RELOCATIONS {
        return Err(LoadError::Size);
    }
    let image_offset = HEADER_SIZE + count * 4;
    if packed.len() != image_offset + size || destination.len() < size {
        return Err(LoadError::Size);
    }
    let code = (entry & !1) as usize;
    let instruction_size = if entry & 1 != 0 { 2 } else { 4 };
    if (entry & 1 == 0 && entry & 3 != 0)
        || code
            .checked_add(instruction_size)
            .is_none_or(|end| end > size)
    {
        return Err(LoadError::Entry);
    }
    if base & 3 != 0 || base.checked_add((size - 1) as u32).is_none() {
        return Err(LoadError::Address);
    }
    let entry_address = base.checked_add(entry).ok_or(LoadError::Address)?;
    let image = &packed[image_offset..];
    for i in 0..count {
        let offset = word(packed, HEADER_SIZE + i * 4) as usize;
        if offset & 3 != 0 || offset > size - 4 || word(image, offset) as usize >= size {
            return Err(LoadError::Relocation);
        }
        for previous in 0..i {
            if word(packed, HEADER_SIZE + previous * 4) as usize == offset {
                return Err(LoadError::Relocation);
            }
        }
    }
    destination[..size].copy_from_slice(image);
    for i in 0..count {
        let offset = word(packed, HEADER_SIZE + i * 4) as usize;
        let value = base + word(image, offset);
        destination[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    Ok(LoadedImage {
        entry: entry_address,
        size,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;
    use std::vec::Vec;

    fn fixture() -> Vec<u8> {
        let mut packed = vec![0; 16 + 8 + 32];
        packed[..4].copy_from_slice(b"AXKP");
        packed[4..8].copy_from_slice(&32u32.to_le_bytes());
        packed[8..12].copy_from_slice(&4u32.to_le_bytes());
        packed[12..16].copy_from_slice(&2u32.to_le_bytes());
        packed[16..20].copy_from_slice(&8u32.to_le_bytes());
        packed[20..24].copy_from_slice(&16u32.to_le_bytes());
        packed[32..36].copy_from_slice(&12u32.to_le_bytes());
        packed[40..44].copy_from_slice(&28u32.to_le_bytes());
        packed
    }

    fn write_word(packed: &mut [u8], offset: usize, value: u32) {
        packed[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn rejected_without_changes(packed: &[u8], size: usize, base: u32, error: LoadError) {
        let mut destination = vec![0xa5; size];
        assert_eq!(load(packed, &mut destination, base), Err(error));
        assert!(destination.iter().all(|byte| *byte == 0xa5));
    }

    #[test]
    fn loads_at_distinct_bases_without_touching_tail() {
        for base in [0x1000, 0x8100_0000] {
            let mut destination = [0xa5; 40];
            let loaded = load(&fixture(), &mut destination, base).unwrap();
            assert_eq!(
                loaded,
                LoadedImage {
                    entry: base + 4,
                    size: 32
                }
            );
            assert_eq!(word(&destination, 8), base + 12);
            assert_eq!(word(&destination, 16), base + 28);
            assert_eq!(&destination[32..], &[0xa5; 8]);
        }
    }

    #[test]
    fn validates_all_relocations_before_writing() {
        for (offset, value) in [(20, 8), (20, 29), (20, 32), (40, 32)] {
            let mut packed = fixture();
            write_word(&mut packed, offset, value);
            rejected_without_changes(&packed, 32, 0x1000, LoadError::Relocation);
        }
    }

    #[test]
    fn rejects_invalid_sizes_addresses_and_entries() {
        let packed = fixture();
        rejected_without_changes(&packed[..15], 32, 0x1000, LoadError::Header);
        rejected_without_changes(&packed[..55], 32, 0x1000, LoadError::Size);
        rejected_without_changes(&packed, 31, 0x1000, LoadError::Size);
        rejected_without_changes(&packed, 32, 0x1001, LoadError::Address);
        rejected_without_changes(&packed, 32, 0xffff_fff0, LoadError::Address);
        for (offset, value, error) in [
            (4, 3, LoadError::Size),
            (4, 1024 * 1024 + 1, LoadError::Size),
            (12, 65, LoadError::Size),
            (8, 2, LoadError::Entry),
            (8, 32, LoadError::Entry),
            (8, 33, LoadError::Entry),
        ] {
            let mut invalid = packed.clone();
            write_word(&mut invalid, offset, value);
            rejected_without_changes(&invalid, 32, 0x1000, error);
        }
    }

    #[test]
    fn supports_thumb_entry_and_top_of_address_space() {
        let mut packed = fixture();
        write_word(&mut packed, 8, 31);
        let mut destination = [0; 32];
        assert_eq!(
            load(&packed, &mut destination, 0xffff_ffe0).unwrap().entry,
            u32::MAX
        );
    }
}
