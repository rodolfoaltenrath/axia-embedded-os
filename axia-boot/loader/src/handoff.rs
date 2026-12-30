//! Preflight for an experimental, platform-supplied ARM handoff layout.
//!
//! The caller supplies verified mappings and ownership information; arithmetic
//! checks cannot discover aliases or validate physical mappings.

use crate::LoadedImage;

const ADDRESS_SPACE_END: u64 = 1u64 << 32;
const MAX_FRAGMENTS: usize = 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlanError {
    InvalidRegion,
    Image,
    Entry,
    Stack,
    Framebuffer,
    Context,
    Overlap,
}

/// A contiguous physical span. Fragment lists are in virtual-address order.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PhysicalSpan {
    start: u32,
    length: u32,
}

impl PhysicalSpan {
    pub fn new(start: u32, length: u32) -> Result<Self, PlanError> {
        if length == 0 || u64::from(start) + u64::from(length) > ADDRESS_SPACE_END {
            return Err(PlanError::InvalidRegion);
        }
        Ok(Self { start, length })
    }

    pub fn start(self) -> u32 {
        self.start
    }

    pub fn length(self) -> u32 {
        self.length
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Backing<'a> {
    Contiguous(PhysicalSpan),
    Fragmented(&'a [PhysicalSpan]),
}

/// A contiguous virtual region with caller-declared physical backing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Region<'a> {
    virtual_start: u32,
    length: u32,
    backing: Backing<'a>,
}

fn intersects(a: u32, a_len: u32, b: u32, b_len: u32) -> bool {
    u64::from(a) < u64::from(b) + u64::from(b_len) && u64::from(b) < u64::from(a) + u64::from(a_len)
}

impl<'a> Region<'a> {
    pub fn new(virtual_start: u32, physical_start: u32, length: u32) -> Result<Self, PlanError> {
        let span = PhysicalSpan::new(physical_start, length)?;
        if u64::from(virtual_start) + u64::from(length) > ADDRESS_SPACE_END {
            return Err(PlanError::InvalidRegion);
        }
        Ok(Self {
            virtual_start,
            length,
            backing: Backing::Contiguous(span),
        })
    }

    /// Fragments cover the virtual region consecutively, in supplied order.
    /// The list cannot contain physical aliases within the same region.
    pub fn fragmented(
        virtual_start: u32,
        length: u32,
        spans: &'a [PhysicalSpan],
    ) -> Result<Self, PlanError> {
        if length == 0
            || spans.is_empty()
            || spans.len() > MAX_FRAGMENTS
            || u64::from(virtual_start) + u64::from(length) > ADDRESS_SPACE_END
        {
            return Err(PlanError::InvalidRegion);
        }
        let mut total = 0u64;
        for (index, span) in spans.iter().enumerate() {
            PhysicalSpan::new(span.start, span.length)?;
            total += u64::from(span.length);
            if total > u64::from(length)
                || spans[..index].iter().any(|previous| {
                    intersects(previous.start, previous.length, span.start, span.length)
                })
            {
                return Err(PlanError::InvalidRegion);
            }
        }
        if total != u64::from(length) {
            return Err(PlanError::InvalidRegion);
        }
        Ok(Self {
            virtual_start,
            length,
            backing: Backing::Fragmented(spans),
        })
    }

    pub(crate) fn spans(&self) -> &[PhysicalSpan] {
        match &self.backing {
            Backing::Contiguous(span) => core::slice::from_ref(span),
            Backing::Fragmented(spans) => spans,
        }
    }

    pub(crate) fn virtual_start(&self) -> u32 {
        self.virtual_start
    }

    fn aligned(&self, alignment: u32) -> bool {
        let mut offset = 0u64;
        for span in self.spans() {
            let virtual_address = u64::from(self.virtual_start) + offset;
            if (virtual_address ^ u64::from(span.start)) & u64::from(alignment - 1) != 0 {
                return false;
            }
            offset += u64::from(span.length);
        }
        true
    }

    fn overlaps(&self, other: &Self) -> bool {
        intersects(
            self.virtual_start,
            self.length,
            other.virtual_start,
            other.length,
        ) || self.spans().iter().any(|a| {
            other
                .spans()
                .iter()
                .any(|b| intersects(a.start, a.length, b.start, b.length))
        })
    }
}

/// Required RGB565 surface geometry. `stride` is measured in bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rgb565Surface {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
}

pub struct HandoffLayout<'a> {
    pub image: Region<'a>,
    pub loaded: LoadedImage,
    pub stack: Region<'a>,
    pub minimum_stack: u32,
    pub framebuffer: Region<'a>,
    pub surface: Rgb565Surface,
    pub context: Region<'a>,
    pub minimum_context: u32,
    /// Regions still needed by the loader or the receiving kernel. These may
    /// overlap each other, but none may overlap a handoff region.
    pub protected: &'a [Region<'a>],
}

/// Values to install at transfer. This is not proof that mappings or CPU
/// state are valid, and does not prevent those assumptions changing later.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PreparedHandoff {
    pub entry: u32,
    pub stack_top: u32,
    pub context: u32,
}

impl HandoffLayout<'_> {
    pub fn validate(&self) -> Result<PreparedHandoff, PlanError> {
        let size = u32::try_from(self.loaded.size).map_err(|_| PlanError::Image)?;
        if self.image.virtual_start & 3 != 0
            || !self.image.aligned(4)
            || size < 4
            || size > self.image.length
        {
            return Err(PlanError::Image);
        }
        let entry = self.loaded.entry;
        let code = entry & !1;
        let instruction_size = if entry & 1 == 0 { 4u64 } else { 2u64 };
        if (entry & 1 == 0 && entry & 3 != 0)
            || code < self.image.virtual_start
            || u64::from(code) + instruction_size
                > u64::from(self.image.virtual_start) + u64::from(size)
        {
            return Err(PlanError::Entry);
        }
        let stack_top = u64::from(self.stack.virtual_start) + u64::from(self.stack.length);
        if self.minimum_stack == 0
            || self.stack.length < self.minimum_stack
            || self.stack.virtual_start & 7 != 0
            || !self.stack.aligned(8)
            || stack_top >= ADDRESS_SPACE_END
            || stack_top & 7 != 0
        {
            return Err(PlanError::Stack);
        }
        let row = u64::from(self.surface.width) * 2;
        if self.surface.width == 0
            || self.surface.height == 0
            || u64::from(self.surface.stride) < row
            || self.framebuffer.virtual_start & 1 != 0
            || !self.framebuffer.aligned(2)
            || u64::from(self.surface.height - 1) * u64::from(self.surface.stride) + row
                > u64::from(self.framebuffer.length)
        {
            return Err(PlanError::Framebuffer);
        }
        if self.minimum_context == 0
            || self.context.length < self.minimum_context
            || self.context.virtual_start & 3 != 0
            || !self.context.aligned(4)
        {
            return Err(PlanError::Context);
        }
        let required = [self.image, self.stack, self.framebuffer, self.context];
        for (index, region) in required.iter().enumerate() {
            if required[index + 1..]
                .iter()
                .chain(self.protected)
                .any(|other| region.overlaps(other))
            {
                return Err(PlanError::Overlap);
            }
        }
        Ok(PreparedHandoff {
            entry,
            stack_top: stack_top as u32,
            context: self.context.virtual_start,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(virtual_start: u32, physical_start: u32, length: u32) -> Region<'static> {
        Region::new(virtual_start, physical_start, length).unwrap()
    }

    fn layout<'a>(protected: &'a [Region<'a>]) -> HandoffLayout<'a> {
        HandoffLayout {
            image: region(0x8000_0000, 0x4000_0000, 0x10_0000),
            loaded: LoadedImage {
                entry: 0x8000_0100,
                size: 0x80000,
            },
            stack: region(0x4020_0000, 0x4020_0000, 0x80000),
            minimum_stack: 0x10000,
            framebuffer: region(0x4040_0000, 0x4040_0000, 480 * 272 * 2),
            surface: Rgb565Surface {
                width: 480,
                height: 272,
                stride: 960,
            },
            context: region(0x4050_0000, 0x4050_0000, 64),
            minimum_context: 32,
            protected,
        }
    }

    #[test]
    fn accepts_separate_virtual_and_physical_image_addresses() {
        let protected = [region(0x4060_0000, 0x4060_0000, 4096)];
        assert_eq!(
            layout(&protected).validate(),
            Ok(PreparedHandoff {
                entry: 0x8000_0100,
                stack_top: 0x4028_0000,
                context: 0x4050_0000,
            })
        );
    }

    #[test]
    fn rejects_virtual_and_physical_aliases_including_protected_memory() {
        let protected = [region(0x4060_0000, 0x4060_0000, 4096)];
        for conflicting in [
            region(0x8000_1000, 0x4070_0000, 64), // Virtual image overlap.
            region(0x8070_0000, 0x4000_1000, 64), // Physical image alias.
            region(0x8060_0000, 0x4060_0000, 64), // Physical protected alias.
            region(0x4060_0000, 0x4070_0000, 64), // Virtual protected overlap.
        ] {
            let mut plan = layout(&protected);
            plan.context = conflicting;
            assert_eq!(plan.validate(), Err(PlanError::Overlap));
        }
        // Touching boundaries are not an overlap.
        let mut plan = layout(&[]);
        plan.context = region(0x4050_0000, 0x4010_0000, 64);
        assert!(plan.validate().is_ok());
    }

    #[test]
    fn rejects_invalid_image_stack_context_and_framebuffer() {
        let mut plan = layout(&[]);
        plan.loaded.entry = 0x8008_0000;
        assert_eq!(plan.validate(), Err(PlanError::Entry));
        plan.loaded.entry = 0x8000_0102;
        assert_eq!(plan.validate(), Err(PlanError::Entry));
        plan.loaded.entry = 0x8000_0101;
        assert!(plan.validate().is_ok());
        plan.loaded.size = 0x10_0001;
        assert_eq!(plan.validate(), Err(PlanError::Image));
        let mut plan = layout(&[]);
        plan.stack = region(0x4020_0000, 0x4020_0000, 0x10008);
        plan.minimum_stack = 0x10010;
        assert_eq!(plan.validate(), Err(PlanError::Stack));
        plan.minimum_stack = 0x10000;
        plan.stack = region(0xffff_0000, 0x4020_0000, 0x10000);
        assert_eq!(plan.validate(), Err(PlanError::Stack));
        let mut plan = layout(&[]);
        plan.surface.stride = 959;
        assert_eq!(plan.validate(), Err(PlanError::Framebuffer));
        plan.surface.stride = 960;
        plan.surface.height = u32::MAX;
        assert_eq!(plan.validate(), Err(PlanError::Framebuffer));
        plan.surface.height = 272;
        plan.context = region(0x4050_0002, 0x4050_0000, 64);
        assert_eq!(plan.validate(), Err(PlanError::Context));
    }

    #[test]
    fn checks_stack_framebuffer_and_loader_backing_even_with_distinct_virtual_ranges() {
        let mut plan = layout(&[]);
        plan.framebuffer = region(0x4100_0000, 0x4020_1000, 480 * 272 * 2);
        assert_eq!(plan.validate(), Err(PlanError::Overlap));
        let protected = [region(0x4100_0000, 0x4000_1000, 4096)];
        assert_eq!(layout(&protected).validate(), Err(PlanError::Overlap));
    }

    #[test]
    fn accepts_only_sufficient_rgb565_rows_with_padding() {
        let mut plan = layout(&[]);
        plan.surface = Rgb565Surface {
            width: 2,
            height: 2,
            stride: 8,
        };
        plan.framebuffer = region(0x4040_0000, 0x4040_0000, 11);
        assert_eq!(plan.validate(), Err(PlanError::Framebuffer));
        plan.framebuffer = region(0x4040_0000, 0x4040_0000, 12);
        assert!(plan.validate().is_ok());
        plan.surface.width = 0;
        assert_eq!(plan.validate(), Err(PlanError::Framebuffer));
    }

    #[test]
    fn rejects_wrapping_empty_and_unrepresentable_regions() {
        assert_eq!(Region::new(0, 0, 0), Err(PlanError::InvalidRegion));
        assert_eq!(Region::new(u32::MAX, 0, 2), Err(PlanError::InvalidRegion));
        assert_eq!(Region::new(0, u32::MAX, 2), Err(PlanError::InvalidRegion));
        assert!(Region::new(u32::MAX, u32::MAX, 1).is_ok());
    }

    #[test]
    fn accepts_reordered_fragments_and_checks_each_physical_span() {
        let spans = [
            PhysicalSpan::new(0x4004_0000, 0x40000).unwrap(),
            PhysicalSpan::new(0x4000_0000, 0x40000).unwrap(),
            PhysicalSpan::new(0x400c_0000, 0x40000).unwrap(),
            PhysicalSpan::new(0x4008_0000, 0x40000).unwrap(),
        ];
        let mut plan = layout(&[]);
        plan.image = Region::fragmented(0x8000_0000, 0x10_0000, &spans).unwrap();
        assert!(plan.validate().is_ok());
        plan.context = region(0x4050_0000, 0x400f_ff00, 64);
        assert_eq!(plan.validate(), Err(PlanError::Overlap));
        let protected = [region(0x4100_0000, 0x4008_1000, 64)];
        let mut plan = layout(&protected);
        plan.image = Region::fragmented(0x8000_0000, 0x10_0000, &spans).unwrap();
        assert_eq!(plan.validate(), Err(PlanError::Overlap));
    }

    #[test]
    fn rejects_bad_fragment_coverage_internal_aliases_and_alignment() {
        let first = PhysicalSpan::new(0x4000_0000, 0x40000).unwrap();
        let duplicate = [first, first];
        assert_eq!(
            Region::fragmented(0x8000_0000, 0x80000, &duplicate),
            Err(PlanError::InvalidRegion)
        );
        assert_eq!(
            Region::fragmented(0x8000_0000, 0x80000, &[first]),
            Err(PlanError::InvalidRegion)
        );
        assert_eq!(
            Region::fragmented(0x8000_0000, 4, &[]),
            Err(PlanError::InvalidRegion)
        );
        let too_many = std::vec![first; MAX_FRAGMENTS + 1];
        assert_eq!(
            Region::fragmented(0x8000_0000, 0x40000, &too_many),
            Err(PlanError::InvalidRegion)
        );
        let invalid = [PhysicalSpan {
            start: u32::MAX,
            length: 2,
        }];
        assert_eq!(
            Region::fragmented(0x8000_0000, 2, &invalid),
            Err(PlanError::InvalidRegion)
        );
        let spans = [first, PhysicalSpan::new(0x4010_0001, 0xc0000).unwrap()];
        let mut plan = layout(&[]);
        plan.image = Region::fragmented(0x8000_0000, 0x10_0000, &spans).unwrap();
        assert_eq!(plan.validate(), Err(PlanError::Image));
    }
}
