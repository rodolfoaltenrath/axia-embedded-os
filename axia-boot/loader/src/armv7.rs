//! Inspect ARMv7-A short-descriptor mappings through a caller-owned reader.
//!
//! This does not read physical memory itself, establish security or stage-2
//! state, inspect cached TLB entries, or freeze page-table modifications.
//! Only use results from a stable, independently authorized snapshot.

use crate::handoff::{PhysicalSpan, Region};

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
    PermissionDenied,
    UnsupportedAccessState,
    MappingMismatch,
}

/// Required access by privileged software in a non-secure, stage-1-only regime.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    Read,
    ReadWrite,
    Execute,
}

/// The caller must establish that stage 2 is disabled and the current security
/// state is non-secure. A descriptor-only check cannot verify those facts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AccessContext {
    pub dacr: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AccessCheck {
    pub context: AccessContext,
    pub access: Access,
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

impl Translation {
    /// Check a conservative subset of PL1 short-descriptor permissions.
    /// This assumes a stable, non-secure stage-1-only address space; it does
    /// not establish ownership, TLB freshness, or the absence of bus faults.
    pub fn check_access(
        self,
        sctlr: u32,
        context: AccessContext,
        access: Access,
    ) -> Result<(), WalkError> {
        // AFE changes AP semantics; TRE changes memory-type interpretation.
        if sctlr & 1 == 0
            || sctlr & (1 << 23) == 0
            || sctlr & ((1 << 25) | (1 << 29) | (1 << 28)) != 0
        {
            return Err(WalkError::UnsupportedAccessState);
        }
        let domain = (self.level1 >> 5) & 15;
        let domain_mode = (context.dacr >> (domain * 2)) & 3;
        // Manager domains skip AP/XN checks. Refuse rather than infer protection.
        if domain_mode != 1 {
            return Err(if domain_mode == 0 {
                WalkError::PermissionDenied
            } else {
                WalkError::UnsupportedAccessState
            });
        }
        let (ap, xn, pxn, tex, cb) = match self.level2 {
            Some(page) if self.level1 & 3 == 1 && page & 2 != 0 => (
                ((page >> 4) & 3) | ((page >> 7) & 4),
                page & 1 != 0,
                self.level1 & 4 != 0,
                (page >> 6) & 7,
                (page >> 2) & 3,
            ),
            None if self.level1 & 3 == 2 && self.level1 & (1 << 18) == 0 => (
                ((self.level1 >> 10) & 3) | ((self.level1 >> 13) & 4),
                self.level1 & (1 << 4) != 0,
                self.level1 & 1 != 0,
                (self.level1 >> 12) & 7,
                (self.level1 >> 2) & 3,
            ),
            _ => return Err(WalkError::UnsupportedDescriptor),
        };
        // Recognize only two normal-memory encodings needed by this bench.
        // Device/strongly ordered and other encodings are not accepted as RAM.
        if tex != 1 || (cb != 0 && cb != 3) {
            return Err(WalkError::UnsupportedAccessState);
        }
        let privileged_read = matches!(ap, 1 | 2 | 3 | 5 | 6 | 7);
        let privileged_write = matches!(ap, 1..=3);
        let unprivileged_write = ap == 3;
        let executable = privileged_read
            && !xn
            && !pxn
            && !(sctlr & (1 << 19) != 0 && privileged_write)
            && !(sctlr & (1 << 20) != 0 && unprivileged_write);
        let allowed = match access {
            Access::Read => privileged_read,
            Access::ReadWrite => privileged_read && privileged_write,
            Access::Execute => executable,
        };
        if allowed {
            Ok(())
        } else {
            Err(WalkError::PermissionDenied)
        }
    }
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
        self.collect_inner(start, length, output, read, None)
    }

    /// Collect only if every descriptor permits the requested access under
    /// the caller's explicitly established access context.
    pub fn collect_checked(
        self,
        start: u32,
        length: u32,
        output: &mut [PhysicalSpan],
        read: &mut impl FnMut(u32) -> Option<u32>,
        check: AccessCheck,
    ) -> Result<usize, WalkError> {
        self.collect_inner(start, length, output, read, Some(check))
    }

    /// Verify every descriptor in the range without producing physical spans.
    pub fn verify_access(
        self,
        start: u32,
        length: u32,
        read: &mut impl FnMut(u32) -> Option<u32>,
        check: AccessCheck,
    ) -> Result<(), WalkError> {
        if length == 0 || u64::from(start) + u64::from(length) > 1u64 << 32 {
            return Err(WalkError::InvalidRange);
        }
        let mut position = u64::from(start);
        let end = position + u64::from(length);
        while position < end {
            let entry = self.translate(position as u32, read)?;
            entry.check_access(self.sctlr, check.context, check.access)?;
            position += (end - position).min(u64::from(entry.bytes_remaining));
        }
        Ok(())
    }

    /// Verify permissions and a caller-declared contiguous physical backing.
    /// This compares every traversed descriptor, including unaligned ranges.
    /// The caller must independently establish ownership and snapshot stability.
    pub fn verify_linear_checked(
        self,
        start: u32,
        physical_start: u32,
        length: u32,
        read: &mut impl FnMut(u32) -> Option<u32>,
        check: AccessCheck,
    ) -> Result<(), WalkError> {
        if length == 0
            || u64::from(start) + u64::from(length) > 1u64 << 32
            || u64::from(physical_start) + u64::from(length) > 1u64 << 32
        {
            return Err(WalkError::InvalidRange);
        }
        let mut offset = 0u64;
        while offset < u64::from(length) {
            let entry = self.translate((u64::from(start) + offset) as u32, read)?;
            entry.check_access(self.sctlr, check.context, check.access)?;
            if u64::from(entry.physical_address) != u64::from(physical_start) + offset {
                return Err(WalkError::MappingMismatch);
            }
            offset += (u64::from(length) - offset).min(u64::from(entry.bytes_remaining));
        }
        Ok(())
    }

    /// Verify a previously validated region against the page tables without
    /// allocating an output list. Fragment boundaries need not coincide with
    /// page boundaries or with the walker's coalescing. Region construction
    /// rejects missing coverage and physical aliases within the declaration.
    /// Ownership, stable tables and a consistent TLB remain the caller's duty.
    pub fn verify_region_checked(
        self,
        region: &Region<'_>,
        read: &mut impl FnMut(u32) -> Option<u32>,
        check: AccessCheck,
    ) -> Result<(), WalkError> {
        let mut position = u64::from(region.virtual_start());
        for span in region.spans() {
            self.verify_linear_checked(position as u32, span.start(), span.length(), read, check)?;
            position += u64::from(span.length());
        }
        Ok(())
    }

    fn collect_inner(
        self,
        start: u32,
        length: u32,
        output: &mut [PhysicalSpan],
        read: &mut impl FnMut(u32) -> Option<u32>,
        check: Option<AccessCheck>,
    ) -> Result<usize, WalkError> {
        if length == 0 || u64::from(start) + u64::from(length) > 1u64 << 32 {
            return Err(WalkError::InvalidRange);
        }
        let mut position = u64::from(start);
        let end = position + u64::from(length);
        let mut count = 0usize;
        while position < end {
            let entry = self.translate(position as u32, read)?;
            if let Some(check) = check {
                entry.check_access(self.sctlr, check.context, check.access)?;
            }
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

    fn section_with_ap(ap: u32) -> Translation {
        Translation {
            physical_address: 0x6000_0000,
            bytes_remaining: 0x100000,
            level1: 0x6000_100e | ((ap & 3) << 10) | ((ap & 4) << 13),
            level2: None,
        }
    }

    fn page_with_ap(ap: u32) -> Translation {
        Translation {
            physical_address: 0x6000_0000,
            bytes_remaining: 4096,
            level1: 0x20001,
            level2: Some(0x6000_004e | ((ap & 3) << 4) | ((ap & 4) << 7)),
        }
    }

    #[test]
    fn checks_privileged_read_write_and_execute_for_all_ap_encodings() {
        let context = AccessContext { dacr: 1 };
        for ap in 0..=7 {
            for entry in [section_with_ap(ap), page_with_ap(ap)] {
                let read = matches!(ap, 1 | 2 | 3 | 5 | 6 | 7);
                let write = matches!(ap, 1..=3);
                for (access, allowed) in [
                    (Access::Read, read),
                    (Access::ReadWrite, write),
                    (Access::Execute, read),
                ] {
                    assert_eq!(
                        entry.check_access(regs().sctlr, context, access).is_ok(),
                        allowed,
                        "AP={ap} {access:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn rejects_domains_execute_never_and_uncertain_memory_attributes() {
        let context = AccessContext { dacr: 1 };
        let section = section_with_ap(3);
        for dacr in [0, 2, 3] {
            assert!(section
                .check_access(regs().sctlr, AccessContext { dacr }, Access::Read)
                .is_err());
        }
        let xn = Translation {
            level1: section.level1 | (1 << 4),
            ..section
        };
        assert_eq!(
            xn.check_access(regs().sctlr, context, Access::Execute),
            Err(WalkError::PermissionDenied)
        );
        assert!(xn
            .check_access(regs().sctlr, context, Access::ReadWrite)
            .is_ok());
        let page = page_with_ap(3);
        let xn_page = Translation {
            level2: Some(page.level2.unwrap() | 1),
            ..page
        };
        assert_eq!(
            xn_page.check_access(regs().sctlr, context, Access::Execute),
            Err(WalkError::PermissionDenied)
        );
        let pxn = Translation {
            level1: page.level1 | 4,
            ..page
        };
        assert_eq!(
            pxn.check_access(regs().sctlr, context, Access::Execute),
            Err(WalkError::PermissionDenied)
        );
        for sctlr in [regs().sctlr | (1 << 28), regs().sctlr | (1 << 29)] {
            assert_eq!(
                page.check_access(sctlr, context, Access::Read),
                Err(WalkError::UnsupportedAccessState)
            );
        }
        let device = Translation {
            level2: Some(page.level2.unwrap() & !0x4c),
            ..page
        };
        assert_eq!(
            device.check_access(regs().sctlr, context, Access::Execute),
            Err(WalkError::UnsupportedAccessState)
        );
        let domain_five = Translation {
            level1: page.level1 | (5 << 5),
            ..page
        };
        assert!(domain_five
            .check_access(
                regs().sctlr,
                AccessContext { dacr: 1 << 10 },
                Access::ReadWrite
            )
            .is_ok());
        assert_eq!(
            domain_five.check_access(regs().sctlr, context, Access::Read),
            Err(WalkError::PermissionDenied)
        );
        assert_eq!(
            page.check_access(0, context, Access::Read),
            Err(WalkError::UnsupportedAccessState)
        );
    }

    #[test]
    fn checks_write_implies_execute_never_and_unprivileged_write() {
        let context = AccessContext { dacr: 1 };
        let wxn = regs().sctlr | (1 << 19);
        let uwxn = regs().sctlr | (1 << 20);
        assert_eq!(
            page_with_ap(1).check_access(wxn, context, Access::Execute),
            Err(WalkError::PermissionDenied)
        );
        assert!(page_with_ap(5)
            .check_access(wxn, context, Access::Execute)
            .is_ok());
        assert_eq!(
            page_with_ap(3).check_access(uwxn, context, Access::Execute),
            Err(WalkError::PermissionDenied)
        );
        assert!(page_with_ap(2)
            .check_access(uwxn, context, Access::Execute)
            .is_ok());
    }

    #[test]
    fn checks_every_page_of_a_range() {
        let mut table = BTreeMap::new();
        table.insert(0x10000 + 0x800 * 4, 0x20001);
        table.insert(0x20000, 0x4000_007e);
        table.insert(0x20004, 0x4000_107f); // XN, but still readable.
        let check = AccessCheck {
            context: AccessContext { dacr: 1 },
            access: Access::Execute,
        };
        let mut output = [PhysicalSpan::new(0, 1).unwrap(); 2];
        assert_eq!(
            regs().collect_checked(
                0x8000_0000,
                8192,
                &mut output,
                &mut |a| read(&table, a),
                check
            ),
            Err(WalkError::PermissionDenied)
        );
        assert_eq!(
            regs().verify_access(0x8000_0000, 8192, &mut |a| read(&table, a), check),
            Err(WalkError::PermissionDenied)
        );
        assert!(regs()
            .verify_access(0x8000_0000, 4096, &mut |a| read(&table, a), check)
            .is_ok());
        let check = AccessCheck {
            access: Access::ReadWrite,
            ..check
        };
        assert!(regs()
            .verify_access(0x8000_0000, 8192, &mut |a| read(&table, a), check)
            .is_ok());
    }

    #[test]
    fn verifies_contiguous_backing_and_access_across_page_boundaries() {
        let mut table = BTreeMap::new();
        table.insert(0x10000 + 0x800 * 4, 0x20001);
        table.insert(0x20000, 0x4000_007e);
        table.insert(0x20004, 0x4000_107e);
        let check = AccessCheck {
            context: AccessContext { dacr: 1 },
            access: Access::ReadWrite,
        };
        let verify = |table: &BTreeMap<_, _>, physical| {
            regs().verify_linear_checked(0x8000_0ff0, physical, 32, &mut |a| read(table, a), check)
        };
        assert_eq!(verify(&table, 0x4000_0ff0), Ok(()));
        assert_eq!(verify(&table, 0x8000_0ff0), Err(WalkError::MappingMismatch));
        table.insert(0x20004, 0x4000_307e);
        assert_eq!(verify(&table, 0x4000_0ff0), Err(WalkError::MappingMismatch));
        table.insert(0x20004, 0x4000_125e); // AP=101, read-only
        assert_eq!(
            verify(&table, 0x4000_0ff0),
            Err(WalkError::PermissionDenied)
        );
        table.remove(&0x20004);
        assert_eq!(verify(&table, 0x4000_0ff0), Err(WalkError::ReadFailure));
    }

    #[test]
    fn verifies_fragmented_region_independent_of_fragment_boundaries() {
        let mut table = BTreeMap::new();
        table.insert(0x10000 + 0x800 * 4, 0x20001);
        for (index, address) in [0x4000_1000, 0x4000_0000, 0x4000_2000]
            .into_iter()
            .enumerate()
        {
            table.insert(0x20000 + index as u32 * 4, address | 0x7e);
        }
        // Start partway through the first page and split it again at an
        // arbitrary byte. No output buffer is required.
        let spans = [
            PhysicalSpan::new(0x4000_1080, 0x400).unwrap(),
            PhysicalSpan::new(0x4000_1480, 0xb80).unwrap(),
            PhysicalSpan::new(0x4000_0000, 0x1000).unwrap(),
            PhysicalSpan::new(0x4000_2000, 0x80).unwrap(),
        ];
        let region = Region::fragmented(0x8000_0080, 0x2000, &spans).unwrap();
        let check = AccessCheck {
            context: AccessContext { dacr: 1 },
            access: Access::ReadWrite,
        };
        let verify = |table: &BTreeMap<_, _>| {
            regs().verify_region_checked(&region, &mut |a| read(table, a), check)
        };
        assert_eq!(verify(&table), Ok(()));
        table.insert(0x20004, 0x4000_307e);
        assert_eq!(verify(&table), Err(WalkError::MappingMismatch));
        table.insert(0x20004, 0x4000_025e); // AP=101, read-only.
        assert_eq!(verify(&table), Err(WalkError::PermissionDenied));
        table.remove(&0x20008);
        table.insert(0x20004, 0x4000_007e);
        assert_eq!(verify(&table), Err(WalkError::ReadFailure));
    }

    #[test]
    fn verifies_declared_regions_at_the_top_of_address_space() {
        let check = AccessCheck {
            context: AccessContext { dacr: 1 },
            access: Access::Read,
        };
        let spans = [
            PhysicalSpan::new(u32::MAX - 1, 1).unwrap(),
            PhysicalSpan::new(u32::MAX, 1).unwrap(),
        ];
        let region = Region::fragmented(u32::MAX - 1, 2, &spans).unwrap();
        assert_eq!(
            regs().verify_region_checked(&region, &mut |_| Some(0xfff0_1c0e), check),
            Ok(())
        );
    }

    #[test]
    fn verifies_linear_ranges_at_address_space_boundaries() {
        let check = AccessCheck {
            context: AccessContext { dacr: 1 },
            access: Access::Read,
        };
        assert_eq!(
            regs().verify_linear_checked(u32::MAX, u32::MAX, 1, &mut |_| Some(0xfff0_1c0e), check),
            Ok(())
        );
        for (virt, phys, len) in [(0, 0, 0), (u32::MAX, 0, 2), (0, u32::MAX, 2)] {
            assert_eq!(
                regs().verify_linear_checked(
                    virt,
                    phys,
                    len,
                    &mut |_| panic!("invalid range read"),
                    check
                ),
                Err(WalkError::InvalidRange)
            );
        }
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
