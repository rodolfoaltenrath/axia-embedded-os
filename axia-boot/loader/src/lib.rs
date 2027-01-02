//! Loading for experimental AXKP and AXK2 probe formats, not a device bootloader.
#![no_std]

pub mod armv7;
pub mod handoff;

#[cfg(test)]
extern crate std;

const HEADER_SIZE: usize = 16;
const ALIGNED_HEADER_SIZE: usize = 20;
const MAX_IMAGE_SIZE: usize = 1024 * 1024;
const MAX_RELOCATIONS: usize = 64;
/// Largest structurally valid package, including the AXK2 header and relocations.
pub const MAX_PACKED_SIZE: usize = ALIGNED_HEADER_SIZE + MAX_IMAGE_SIZE + MAX_RELOCATIONS * 4;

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

/// Structurally validated probe metadata and image bytes, borrowed from input.
/// This does not authenticate the image or establish that it is executable.
pub struct Image<'a> {
    packed: &'a [u8],
    image_offset: usize,
    relocation_offset: usize,
    required_alignment: Option<u32>,
    size: usize,
    entry: u32,
    count: usize,
}

impl<'a> Image<'a> {
    pub fn entry(&self) -> u32 {
        self.entry
    }
    pub fn bytes(&self) -> &'a [u8] {
        &self.packed[self.image_offset..]
    }
    pub fn relocation_count(&self) -> usize {
        self.count
    }
    /// AXK2 records a minimum virtual base alignment; AXKP has no such metadata.
    pub fn required_alignment(&self) -> Option<u32> {
        self.required_alignment
    }
    pub fn relocation(&self, index: usize) -> Option<u32> {
        (index < self.count).then(|| word(self.packed, self.relocation_offset + index * 4))
    }

    /// Check a prospective virtual load base without copying or modifying data.
    /// The returned entry and size do not establish capacity, ownership,
    /// mapping, executable permissions, cache coherency or physical backing.
    /// AXKP carries no alignment requirement beyond the loader's four bytes.
    pub fn plan_at(&self, base: u32) -> Result<LoadedImage, LoadError> {
        let alignment = self.required_alignment.unwrap_or(4);
        if base & (alignment - 1) != 0 || base.checked_add((self.size - 1) as u32).is_none() {
            return Err(LoadError::Address);
        }
        let entry = base.checked_add(self.entry).ok_or(LoadError::Address)?;
        Ok(LoadedImage {
            entry,
            size: self.size,
        })
    }
}

fn parse(packed: &[u8], destination_size: Option<usize>) -> Result<Image<'_>, LoadError> {
    if packed.len() < HEADER_SIZE {
        return Err(LoadError::Header);
    }
    let (relocation_offset, required_alignment) = match &packed[..4] {
        b"AXKP" => (HEADER_SIZE, None),
        b"AXK2" if packed.len() >= ALIGNED_HEADER_SIZE => {
            let alignment = word(packed, 16);
            if !(4..=MAX_IMAGE_SIZE as u32).contains(&alignment) || !alignment.is_power_of_two() {
                return Err(LoadError::Header);
            }
            (ALIGNED_HEADER_SIZE, Some(alignment))
        }
        _ => return Err(LoadError::Header),
    };
    let size = word(packed, 4) as usize;
    let entry = word(packed, 8);
    let count = word(packed, 12) as usize;
    if !(4..=MAX_IMAGE_SIZE).contains(&size) || count > MAX_RELOCATIONS {
        return Err(LoadError::Size);
    }
    let image_offset = relocation_offset + count * 4;
    if packed.len() != image_offset + size || destination_size.is_some_and(|n| n < size) {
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
    Ok(Image {
        packed,
        image_offset,
        relocation_offset,
        required_alignment,
        size,
        entry,
        count,
    })
}

fn check_relocations(image: &Image<'_>) -> Result<(), LoadError> {
    for i in 0..image.count {
        let offset = word(image.packed, image.relocation_offset + i * 4) as usize;
        if offset & 3 != 0
            || offset > image.size - 4
            || word(image.bytes(), offset) as usize >= image.size
        {
            return Err(LoadError::Relocation);
        }
        for previous in 0..i {
            if word(image.packed, image.relocation_offset + previous * 4) as usize == offset {
                return Err(LoadError::Relocation);
            }
        }
    }
    Ok(())
}

/// Validate a packed image without loading or relocating it.
pub fn inspect(packed: &[u8]) -> Result<Image<'_>, LoadError> {
    let image = parse(packed, None)?;
    check_relocations(&image)?;
    Ok(image)
}

/// Validate the entire image before copying it and applying its relocations.
///
/// `base` is the 32-bit address where `destination` will be mapped at
/// execution, not necessarily its address in the current address space.
/// On error the destination remains unchanged. AXKP supplies no authentication,
/// executable-segment metadata or section-alignment requirements. Four-byte
/// base alignment does not prove that an arbitrary image's data is properly
/// aligned. Only trusted, independently checked probe images should be used;
/// the experimental packer rejects declared allocated-section alignment above
/// four bytes. AXK2 records a base alignment that this loader checks; the
/// validity of that declaration still depends on the producer. Neither format
/// transfers control to the image.
pub fn load(packed: &[u8], destination: &mut [u8], base: u32) -> Result<LoadedImage, LoadError> {
    let image = parse(packed, Some(destination.len()))?;
    let loaded = image.plan_at(base)?;
    let size = loaded.size;
    check_relocations(&image)?;
    destination[..size].copy_from_slice(image.bytes());
    for i in 0..image.count {
        let offset = word(packed, image.relocation_offset + i * 4) as usize;
        let value = base + word(image.bytes(), offset);
        destination[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    Ok(loaded)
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
    fn placement_plan_and_load_agree_without_touching_the_input() {
        let legacy = fixture();
        let mut aligned = legacy.clone();
        aligned[..4].copy_from_slice(b"AXK2");
        aligned.splice(16..16, 16u32.to_le_bytes());
        for packed in [&legacy, &aligned] {
            let before = packed.clone();
            let image = inspect(packed).unwrap();
            for base in [0, 4, 16, 0x1004, 0x1010, 0xffff_ffe0, 0xffff_fff0, u32::MAX] {
                let mut destination = [0xa5; 32];
                let planned = image.plan_at(base);
                let loaded = load(packed, &mut destination, base);
                assert_eq!(planned, loaded, "base {base:#x}");
                if loaded.is_err() {
                    assert_eq!(destination, [0xa5; 32]);
                }
            }
            assert_eq!(*packed, before);
        }
    }

    #[test]
    fn aligned_format_enforces_base_before_writing_and_preserves_relocations() {
        let mut packed = fixture();
        packed[..4].copy_from_slice(b"AXK2");
        packed.splice(16..16, 16u32.to_le_bytes());
        let inspected = inspect(&packed).unwrap();
        assert_eq!(inspected.required_alignment(), Some(16));
        assert_eq!(inspected.relocation_count(), 2);
        assert_eq!(inspected.relocation(0), Some(8));
        assert_eq!(inspected.relocation(1), Some(16));
        assert_eq!(inspect(&fixture()).unwrap().required_alignment(), None);
        rejected_without_changes(&packed, 32, 0x1004, LoadError::Address);
        for base in [0x1000, 0x8000_0000] {
            let mut destination = [0xa5; 40];
            let loaded = load(&packed, &mut destination, base).unwrap();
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
        let mut duplicate = packed.clone();
        write_word(&mut duplicate, 24, 8);
        rejected_without_changes(&duplicate, 32, 0x1000, LoadError::Relocation);
        for alignment in [0, 1, 2, 3, 5, 0x20_0000, u32::MAX] {
            let mut invalid = packed.clone();
            write_word(&mut invalid, 16, alignment);
            rejected_without_changes(&invalid, 32, 0x1000, LoadError::Header);
            assert!(inspect(&invalid).is_err());
        }
        for length in 0..packed.len() {
            let mut destination = [0xa5; 32];
            assert!(load(&packed[..length], &mut destination, 0x1000).is_err());
            assert_eq!(destination, [0xa5; 32]);
        }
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
    fn inspection_and_loading_agree_on_structure_and_relocations() {
        let valid = fixture();
        let inspected = inspect(&valid).unwrap();
        assert_eq!(inspected.entry(), 4);
        assert_eq!(inspected.bytes(), &valid[24..]);
        assert_eq!(inspected.relocation_count(), 2);
        assert_eq!(inspected.relocation(0), Some(8));
        assert_eq!(inspected.relocation(1), Some(16));
        assert_eq!(inspected.relocation(usize::MAX), None);
        let mut aligned = valid.clone();
        aligned[..4].copy_from_slice(b"AXK2");
        aligned.splice(16..16, 16u32.to_le_bytes());
        for fixture in [&valid, &aligned] {
            for offset in 0..fixture.len() {
                for byte in 0..=255u8 {
                    let mut modified = fixture.clone();
                    modified[offset] = byte;
                    let inspected = inspect(&modified).map(|_| ());
                    let mut output = [0xa5; 32];
                    let loaded = load(&modified, &mut output, 0).map(|_| ());
                    assert_eq!(inspected, loaded, "offset {offset}, byte {byte}");
                    if loaded.is_err() {
                        assert_eq!(output, [0xa5; 32]);
                    }
                }
            }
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
