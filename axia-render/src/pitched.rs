//! Copy retained RGB565 pixels to a bounded, arbitrarily oriented byte buffer.
//! This is memory-only; it does not map a device or synchronize a display.

use crate::Rect;

/// Offset of pixel (0, 0) in the supplied slice and signed strides in bytes.
/// RGB565 pixels are little-endian. Strides must describe non-overlapping
/// rows or columns; the buffer must contain every complete visible pixel.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    pub origin: usize,
    pub x_stride: i32,
    pub y_stride: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidLayout,
    BufferTooSmall,
}

impl Layout {
    fn validate(self, len: usize) -> Result<(), Error> {
        if self.width > i32::MAX as u32 || self.height > i32::MAX as u32 {
            return Err(Error::InvalidLayout);
        }
        if self.width == 0 || self.height == 0 {
            return if self.origin <= len {
                Ok(())
            } else {
                Err(Error::BufferTooSmall)
            };
        }
        let x = i64::from(self.x_stride);
        let y = i64::from(self.y_stride);
        let dx = x * i64::from(self.width - 1);
        let dy = y * i64::from(self.height - 1);
        // Restrict layouts to non-overlapping rows or columns. This is more
        // conservative than all mathematically possible non-overlapping grids.
        let row_major =
            (self.width == 1 || x.abs() >= 2) && (self.height == 1 || y.abs() >= dx.abs() + 2);
        let column_major =
            (self.height == 1 || y.abs() >= 2) && (self.width == 1 || x.abs() >= dy.abs() + 2);
        if !row_major && !column_major {
            return Err(Error::InvalidLayout);
        }
        let origin = i64::try_from(self.origin).map_err(|_| Error::BufferTooSmall)?;
        let min = origin
            .checked_add(dx.min(0))
            .and_then(|v| v.checked_add(dy.min(0)));
        let max = origin
            .checked_add(dx.max(0))
            .and_then(|v| v.checked_add(dy.max(0)))
            .and_then(|v| v.checked_add(2));
        if min.is_none_or(|v| v < 0)
            || max.is_none_or(|v| u64::try_from(v).ok().is_none_or(|v| v > len as u64))
        {
            return Err(Error::BufferTooSmall);
        }
        Ok(())
    }
}

/// Copy the clipped damage rectangle. Both full layouts are validated before
/// any bytes are written, including when the damage does not intersect them.
/// Source and destination must describe the same logical dimensions.
pub fn copy_rgb565(
    source: &[u8],
    source_layout: Layout,
    destination: &mut [u8],
    destination_layout: Layout,
    damage: Rect,
) -> Result<(), Error> {
    if source_layout.width != destination_layout.width
        || source_layout.height != destination_layout.height
    {
        return Err(Error::InvalidLayout);
    }
    source_layout.validate(source.len())?;
    destination_layout.validate(destination.len())?;
    let clipped = Rect::new(0, 0, source_layout.width, source_layout.height).intersect(damage);
    for y in clipped.y..clipped.y + clipped.h as i32 {
        for x in clipped.x..clipped.x + clipped.w as i32 {
            let offset = |layout: Layout| -> usize {
                (layout.origin as i64
                    + i64::from(x) * i64::from(layout.x_stride)
                    + i64::from(y) * i64::from(layout.y_stride)) as usize
            };
            let s = offset(source_layout);
            let d = offset(destination_layout);
            destination[d..d + 2].copy_from_slice(&source[s..s + 2]);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_rotated_and_negative_stride_with_damage_and_padding() {
        let src = [1, 2, 3, 4, 5, 6, 0xee, 0xee, 7, 8, 9, 10, 11, 12];
        let source = Layout {
            width: 3,
            height: 2,
            origin: 0,
            x_stride: 2,
            y_stride: 8,
        };
        // Columns stored right to left, with four bytes of padding per column.
        let target = Layout {
            width: 3,
            height: 2,
            origin: 16,
            x_stride: -8,
            y_stride: 2,
        };
        let mut out = [0xaa; 24];
        copy_rgb565(&src, source, &mut out, target, Rect::new(1, 0, 2, 2)).unwrap();
        assert_eq!(&out[0..4], &[5, 6, 11, 12]);
        assert_eq!(&out[8..12], &[3, 4, 9, 10]);
        assert!(out[4..8].iter().chain(&out[12..]).all(|&b| b == 0xaa));
    }

    #[test]
    fn invalid_and_truncated_layouts_never_modify_destination() {
        let good = Layout {
            width: 2,
            height: 2,
            origin: 0,
            x_stride: 2,
            y_stride: 4,
        };
        for bad in [
            Layout {
                x_stride: 1,
                ..good
            },
            Layout {
                y_stride: 2,
                ..good
            },
            Layout {
                origin: 0,
                x_stride: -2,
                ..good
            },
            Layout { origin: 4, ..good },
            Layout { width: 3, ..good },
        ] {
            let mut out = [0xaa; 8];
            assert!(copy_rgb565(&[0; 8], good, &mut out, bad, Rect::new(0, 0, 2, 2)).is_err());
            assert_eq!(out, [0xaa; 8]);
        }
        let mut out = [0xaa; 8];
        assert_eq!(
            copy_rgb565(&[0; 7], good, &mut out, good, Rect::new(100, 100, 1, 1)),
            Err(Error::BufferTooSmall)
        );
        assert_eq!(out, [0xaa; 8]);
    }

    #[test]
    fn empty_and_single_pixel_axes_are_valid() {
        let empty = Layout {
            width: 0,
            height: 3,
            origin: 0,
            x_stride: 0,
            y_stride: 0,
        };
        copy_rgb565(&[], empty, &mut [], empty, Rect::new(0, 0, 3, 3)).unwrap();
        let single = Layout {
            width: 1,
            height: 1,
            origin: 0,
            x_stride: 0,
            y_stride: 0,
        };
        let mut out = [0; 2];
        copy_rgb565(&[12, 34], single, &mut out, single, Rect::new(-1, -1, 3, 3)).unwrap();
        assert_eq!(out, [12, 34]);
    }

    #[test]
    fn all_axis_directions_match_logical_pixels() {
        let source = Layout {
            width: 3,
            height: 2,
            origin: 0,
            x_stride: 2,
            y_stride: 6,
        };
        let bytes = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        for (xs, ys) in [
            (2, 8),
            (-2, 8),
            (2, -8),
            (-2, -8),
            (6, 2),
            (-6, 2),
            (6, -2),
            (-6, -2),
        ] {
            let origin = (if xs < 0 { -xs * 2 } else { 0 }) + (if ys < 0 { -ys } else { 0 });
            let target = Layout {
                origin: origin as usize,
                x_stride: xs,
                y_stride: ys,
                ..source
            };
            let mut out = [0xaa; 20];
            copy_rgb565(&bytes, source, &mut out, target, Rect::new(-5, -2, 8, 4)).unwrap();
            for y in 0..2i32 {
                for x in 0..3i32 {
                    let s = (y * 6 + x * 2) as usize;
                    let d = (origin + x * xs + y * ys) as usize;
                    assert_eq!(&out[d..d + 2], &bytes[s..s + 2], "strides {xs}, {ys}");
                }
            }
        }
    }
}
