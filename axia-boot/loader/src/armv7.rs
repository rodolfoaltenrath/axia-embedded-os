//! Inspect ARMv7-A short-descriptor mappings through a caller-owned reader.
//!
//! This does not read physical memory itself, check access permissions, security
//! state, cached TLB entries, or prevent concurrent page-table modifications.
//! Only use results from a stable, independently authorized snapshot.

use crate::handoff::PhysicalSpan;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WalkError {
    UnsupportedConfiguration,
    MissingTtbr1,
    WalkDisabled,
    Unmapped,
    UnsupportedDescriptor,
    ReadFailure,
    InvalidRange,
    OutputTooSmall,
}

/// Register values captured together on the CPU whose address space is read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Registers {
    pub sctlr: u32,
    pub ttbcr: u32,
    pub ttbr0: u32,
    pub ttbr1: Option<u32>,
    /// Required for virtual addresses below 32 MiB; nonzero FCSE is unsupported.
    pub fcseidr: Option<u32>,
}

/// A descriptor-derived candidate, not proof of an accessible mapping.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Translation {
    pub physical_address: u32,
    pub bytes_remaining: u32,
    pub level1: u32,
    pub level2: Option<u32>,
}

impl Registers {
    /// Read only descriptor words requested by this function. The callback
    /// receives a 4-byte-aligned physical address and returns a little-endian
    /// decoded word, or `None` if the address cannot safely be read.
    pub fn translate(
        self,
        virtual_address: u32,
        read: &mut impl FnMut(u32) -> Option<u32>,
    ) -> Result<Translation, WalkError> {
        // MMU on, extended short descriptors, little-endian table walks, EAE=0.
        if self.sctlr & 1 == 0
            || self.sctlr & (1 << 23) == 0
            || self.sctlr & (1 << 25) != 0
            || self.ttbcr & (1 << 31) != 0
        {
            return Err(WalkError::UnsupportedConfiguration);
        }
        if virtual_address < 0x0200_0000
            && self
                .fcseidr
                .is_none_or(|fcseidr| fcseidr & 0xfe00_0000 != 0)
        {
            return Err(WalkError::UnsupportedConfiguration);
        }
        let n = self.ttbcr & 7;
        let use_ttbr1 = n != 0 && (virtual_address >> (32 - n)) != 0;
        let level1_address = if use_ttbr1 {
            if self.ttbcr & (1 << 5) != 0 {
                return Err(WalkError::WalkDisabled);
            }
            let ttbr1 = self.ttbr1.ok_or(WalkError::MissingTtbr1)?;
            (ttbr1 & !0x3fff) | ((virtual_address >> 18) & 0x3ffc)
        } else {
            if self.ttbcr & (1 << 4) != 0 {
                return Err(WalkError::WalkDisabled);
            }
            let alignment = 14 - n;
            let base = self.ttbr0 & (!0u32 << alignment);
            let table_mask = (1u32 << alignment) - 1;
            base | ((virtual_address >> 18) & table_mask & !3)
        };
        let level1 = read(level1_address).ok_or(WalkError::ReadFailure)?;
        match level1 & 3 {
            0 => Err(WalkError::Unmapped),
            1 => {
                let address = (level1 & 0xffff_fc00) | ((virtual_address >> 10) & 0x3fc);
                let level2 = read(address).ok_or(WalkError::ReadFailure)?;
                match level2 & 3 {
                    0 => Err(WalkError::Unmapped),
                    2 | 3 => Ok(Translation {
                        physical_address: (level2 & 0xffff_f000) | (virtual_address & 0xfff),
                        bytes_remaining: 4096 - (virtual_address & 0xfff),
                        level1,
                        level2: Some(level2),
                    }),
                    _ => Err(WalkError::UnsupportedDescriptor), // 64 KiB page
                }
            }
            2 if level1 & (1 << 18) == 0 => Ok(Translation {
                physical_address: (level1 & 0xfff0_0000) | (virtual_address & 0x000f_ffff),
                bytes_remaining: 0x10_0000 - (virtual_address & 0x000f_ffff),
                level1,
                level2: None,
            }),
            _ => Err(WalkError::UnsupportedDescriptor), // PXN section or supersection
        }
    }

    /// Collect and coalesce physical spans covering a virtual byte range.
    /// The output is meaningful only on success. Callers must discard it on
    /// any error and ensure that the snapshot stays fixed through handoff.
    pub fn collect(
        self,
        start: u32,
        length: u32,
        output: &mut [PhysicalSpan],
        read: &mut impl FnMut(u32) -> Option<u32>,
    ) -> Result<usize, WalkError> {
        if length == 0 || u64::from(start) + u64::from(length) > 1u64 << 32 {
            return Err(WalkError::InvalidRange);
        }
        let mut position = u64::from(start);
        let end = position + u64::from(length);
        let mut count = 0usize;
        while position < end {
            let entry = self.translate(position as u32, read)?;
            let chunk = (end - position).min(u64::from(entry.bytes_remaining)) as u32;
            if count > 0
                && u64::from(output[count - 1].start()) + u64::from(output[count - 1].length())
                    == u64::from(entry.physical_address)
            {
                let previous = output[count - 1];
                let new_length = previous
                    .length()
                    .checked_add(chunk)
                    .ok_or(WalkError::InvalidRange)?;
                output[count - 1] = PhysicalSpan::new(previous.start(), new_length)
                    .map_err(|_| WalkError::InvalidRange)?;
            } else {
                let slot = output.get_mut(count).ok_or(WalkError::OutputTooSmall)?;
                *slot = PhysicalSpan::new(entry.physical_address, chunk)
                    .map_err(|_| WalkError::InvalidRange)?;
                count += 1;
            }
            position += u64::from(chunk);
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn regs() -> Registers {
        Registers {
            sctlr: (1 << 23) | 1,
            ttbcr: 0,
            ttbr0: 0x10000,
            ttbr1: None,
            fcseidr: Some(0),
        }
    }

    fn read(table: &BTreeMap<u32, u32>, address: u32) -> Option<u32> {
        table.get(&address).copied()
    }

    #[test]
    fn translates_sections_and_small_pages_with_offsets() {
        let mut table = BTreeMap::new();
        table.insert(0x10000 + 0x123 * 4, 0x6000_0002);
        table.insert(0x10000 + 0x800 * 4, 0x20001);
        table.insert(0x20000 + 0x12 * 4, 0x7000_307e);
        assert_eq!(
            regs().translate(0x1234_5678, &mut |a| read(&table, a)),
            Ok(Translation {
                physical_address: 0x6004_5678,
                bytes_remaining: 0xba988,
                level1: 0x6000_0002,
                level2: None,
            })
        );
        assert_eq!(
            regs().translate(0x8001_2345, &mut |a| read(&table, a)),
            Ok(Translation {
                physical_address: 0x7000_3345,
                bytes_remaining: 0xcbb,
                level1: 0x20001,
                level2: Some(0x7000_307e),
            })
        );
    }

    #[test]
    fn selects_split_ttbrs_and_requires_upper_table() {
        let mut table = BTreeMap::new();
        // N=1 gives an 8 KiB TTBR0 table. Low bits are TTBR attributes.
        table.insert(0x12000 + 0x123 * 4, 0x4000_0002);
        table.insert(0x20000 + 0x800 * 4, 0x5000_0002);
        let mut config = Registers {
            ttbcr: 1,
            ttbr0: 0x13fef,
            ttbr1: None,
            ..regs()
        };
        assert_eq!(
            config
                .translate(0x1230_0001, &mut |a| read(&table, a))
                .unwrap()
                .physical_address,
            0x4000_0001
        );
        assert_eq!(
            config.translate(0x8000_0000, &mut |a| read(&table, a)),
            Err(WalkError::MissingTtbr1)
        );
        config.ttbr1 = Some(0x23fff);
        assert_eq!(
            config
                .translate(0x8000_0001, &mut |a| read(&table, a))
                .unwrap()
                .physical_address,
            0x5000_0001
        );
        config.ttbcr |= 1 << 5;
        assert_eq!(
            config.translate(0x8000_0000, &mut |a| read(&table, a)),
            Err(WalkError::WalkDisabled)
        );
        config.ttbcr = 1 | (1 << 4);
        assert_eq!(
            config.translate(0x1230_0000, &mut |a| read(&table, a)),
            Err(WalkError::WalkDisabled)
        );
    }

    #[test]
    fn selects_correct_table_and_index_for_every_supported_split() {
        for n in 0..=7 {
            let config = Registers {
                ttbcr: n,
                ttbr0: 0x40000,
                ttbr1: Some(0x80000),
                ..regs()
            };
            for (virtual_address, expected_table) in [
                (0x0100_0001u32, 0x40000u32),
                (0x8000_0001u32, if n == 0 { 0x40000 } else { 0x80000 }),
            ] {
                let expected_address = expected_table + (virtual_address >> 20) * 4;
                let result = config.translate(virtual_address, &mut |address| {
                    assert_eq!(address, expected_address, "N={n}");
                    Some(0x6000_0002)
                });
                assert_eq!(result.unwrap().physical_address, 0x6000_0001, "N={n}");
            }
        }
    }

    #[test]
    fn translates_last_byte_without_wrapping_the_range() {
        let mut output = [PhysicalSpan::new(0, 1).unwrap(); 1];
        let count = regs()
            .collect(u32::MAX, 1, &mut output, &mut |_| Some(0xfff0_0002))
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(output[0], PhysicalSpan::new(u32::MAX, 1).unwrap());
    }

    #[test]
    fn collects_reordered_pages_and_coalesces_adjacent_ones() {
        let mut table = BTreeMap::new();
        table.insert(0x10000 + 0x800 * 4, 0x20001);
        for (index, address) in [0x4000_1000, 0x4000_0000, 0x4000_2000, 0x4000_3000]
            .into_iter()
            .enumerate()
        {
            table.insert(0x20000 + index as u32 * 4, address | 0x7e);
        }
        let blank = PhysicalSpan::new(0, 1).unwrap();
        let mut output = [blank; 4];
        let count = regs()
            .collect(0x8000_0080, 0x3f80, &mut output, &mut |a| read(&table, a))
            .unwrap();
        assert_eq!(count, 3);
        assert_eq!(
            &output[..count],
            &[
                PhysicalSpan::new(0x4000_1080, 0xf80).unwrap(),
                PhysicalSpan::new(0x4000_0000, 0x1000).unwrap(),
                PhysicalSpan::new(0x4000_2000, 0x2000).unwrap(),
            ]
        );
        assert_eq!(
            regs().collect(0x8000_0080, 0x3f80, &mut output[..2], &mut |a| read(
                &table, a
            )),
            Err(WalkError::OutputTooSmall)
        );
    }

    #[test]
    fn fails_closed_on_missing_and_unsupported_metadata() {
        let mut table = BTreeMap::new();
        let address = 0x10000 + 0x123 * 4;
        assert_eq!(
            regs().translate(0x1230_0000, &mut |a| read(&table, a)),
            Err(WalkError::ReadFailure)
        );
        for (descriptor, error) in [
            (0, WalkError::Unmapped),
            (3, WalkError::UnsupportedDescriptor),
            (2 | (1 << 18), WalkError::UnsupportedDescriptor),
        ] {
            table.insert(address, descriptor);
            assert_eq!(
                regs().translate(0x1230_0000, &mut |a| read(&table, a)),
                Err(error)
            );
        }
        table.insert(address, 0x20001);
        table.insert(0x20000, 1); // Unsupported large page.
        assert_eq!(
            regs().translate(0x1230_0000, &mut |a| read(&table, a)),
            Err(WalkError::UnsupportedDescriptor)
        );
        for config in [
            Registers { sctlr: 0, ..regs() },
            Registers {
                sctlr: regs().sctlr | (1 << 25),
                ..regs()
            },
            Registers {
                ttbcr: 1 << 31,
                ..regs()
            },
        ] {
            assert_eq!(
                config.translate(0x1230_0000, &mut |a| read(&table, a)),
                Err(WalkError::UnsupportedConfiguration)
            );
        }
        for fcseidr in [None, Some(0x0200_0000)] {
            let config = Registers { fcseidr, ..regs() };
            assert_eq!(
                config.translate(0x0100_0000, &mut |a| read(&table, a)),
                Err(WalkError::UnsupportedConfiguration)
            );
        }
        let mut output = [PhysicalSpan::new(0, 1).unwrap(); 1];
        assert_eq!(
            regs().collect(u32::MAX, 2, &mut output, &mut |a| read(&table, a)),
            Err(WalkError::InvalidRange)
        );
    }
}
