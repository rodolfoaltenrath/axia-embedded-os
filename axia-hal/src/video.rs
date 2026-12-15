//! Validate and clip framebuffer transfers without assuming a device.
//!
//! This calculates byte ranges only. The platform owns presentation, memory
//! attributes, synchronization, cache maintenance and any device access.

use axia_render::{PixelFormat, Rect};
use core::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutError {
    StrideTooSmall,
    DimensionsOverflow,
    BufferTooSmall,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyRow {
    pub source: Range<usize>,
    pub destination: Range<usize>,
}

/// Rows of a clipped transfer between equally sized surfaces of the same format.
/// Source and destination may have different byte strides. Both layouts are
/// checked in full before any row is returned, including for an empty damage
/// rectangle. The caller must ensure the buffers actually match the lengths.
pub struct PixelRows {
    source: usize,
    destination: usize,
    source_stride: usize,
    destination_stride: usize,
    row_bytes: usize,
    remaining: u32,
}

impl PixelRows {
    pub fn new(
        format: PixelFormat,
        dimensions: (u32, u32),
        strides: (usize, usize),
        lengths: (usize, usize),
        damage: Rect,
    ) -> Result<Self, LayoutError> {
        let (width, height) = dimensions;
        let bytes_per_pixel = match format {
            PixelFormat::Rgb565 => 2,
            PixelFormat::Xrgb8888 => 4,
        };
        let row_bytes = (width as usize)
            .checked_mul(bytes_per_pixel)
            .ok_or(LayoutError::DimensionsOverflow)?;
        if strides.0 < row_bytes || strides.1 < row_bytes {
            return Err(LayoutError::StrideTooSmall);
        }
        let required = |stride: usize| -> Result<usize, LayoutError> {
            if width == 0 || height == 0 {
                return Ok(0);
            }
            (height as usize - 1)
                .checked_mul(stride)
                .and_then(|offset| offset.checked_add(row_bytes))
                .ok_or(LayoutError::DimensionsOverflow)
        };
        if lengths.0 < required(strides.0)? || lengths.1 < required(strides.1)? {
            return Err(LayoutError::BufferTooSmall);
        }
        let area = Rect::new(0, 0, width, height).intersect(damage);
        if area.w == 0 || area.h == 0 {
            return Ok(Self {
                source: 0,
                destination: 0,
                source_stride: strides.0,
                destination_stride: strides.1,
                row_bytes: 0,
                remaining: 0,
            });
        }
        let x = area.x as usize * bytes_per_pixel;
        let y = area.y as usize;
        Ok(Self {
            source: y * strides.0 + x,
            destination: y * strides.1 + x,
            source_stride: strides.0,
            destination_stride: strides.1,
            row_bytes: area.w as usize * bytes_per_pixel,
            remaining: area.h,
        })
    }
}

impl Iterator for PixelRows {
    type Item = CopyRow;

    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining == 0 {
            return None;
        }
        let row = CopyRow {
            source: self.source..self.source + self.row_bytes,
            destination: self.destination..self.destination + self.row_bytes,
        };
        self.remaining -= 1;
        if self.remaining != 0 {
            self.source += self.source_stride;
            self.destination += self.destination_stride;
        }
        Some(row)
    }
}

/// Backwards-compatible RGB565 transfer, with byte strides and lengths.
pub struct Rgb565Rows(PixelRows);

impl Rgb565Rows {
    pub fn new(
        dimensions: (u32, u32),
        strides: (usize, usize),
        lengths: (usize, usize),
        damage: Rect,
    ) -> Result<Self, LayoutError> {
        PixelRows::new(PixelFormat::Rgb565, dimensions, strides, lengths, damage).map(Self)
    }
}

impl Iterator for Rgb565Rows {
    type Item = CopyRow;

    fn next(&mut self) -> Option<Self::Item> {
        self.0.next()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    #[test]
    fn clipped_transfer_respects_different_strides_and_padding() {
        let source: Vec<u8> = (0..32).collect();
        let mut destination = [0xee; 36];
        let rows = Rgb565Rows::new((4, 3), (12, 14), (32, 36), Rect::new(-2, 1, 5, 3)).unwrap();
        for row in rows {
            destination[row.destination].copy_from_slice(&source[row.source]);
        }
        assert_eq!(&destination[14..20], &source[12..18]);
        assert_eq!(&destination[28..34], &source[24..30]);
        for (index, byte) in destination.iter().enumerate() {
            if !(14..20).contains(&index) && !(28..34).contains(&index) {
                assert_eq!(*byte, 0xee);
            }
        }
    }

    #[test]
    fn empty_damage_and_empty_surfaces_produce_no_writes() {
        assert_eq!(
            Rgb565Rows::new((4, 3), (8, 8), (24, 24), Rect::new(99, 0, 1, 1))
                .unwrap()
                .count(),
            0
        );
        assert_eq!(
            Rgb565Rows::new(
                (0, u32::MAX),
                (usize::MAX, usize::MAX),
                (0, 0),
                Rect::new(0, 0, 1, 1)
            )
            .unwrap()
            .count(),
            0
        );
    }

    #[test]
    fn invalid_layout_is_rejected_even_when_damage_is_empty() {
        assert!(matches!(
            Rgb565Rows::new((4, 3), (7, 8), (24, 24), Rect::new(0, 0, 0, 0)),
            Err(LayoutError::StrideTooSmall)
        ));
        assert!(matches!(
            Rgb565Rows::new((4, 3), (8, 8), (23, 24), Rect::new(0, 0, 0, 0)),
            Err(LayoutError::BufferTooSmall)
        ));
        assert!(matches!(
            Rgb565Rows::new(
                (1, 3),
                (usize::MAX, 2),
                (usize::MAX, 6),
                Rect::new(0, 0, 0, 0)
            ),
            Err(LayoutError::DimensionsOverflow)
        ));
    }

    #[test]
    fn xrgb8888_clips_rows_and_preserves_padding() {
        let source: Vec<u8> = (0..44).collect();
        let mut destination = [0xee; 50];
        let rows = PixelRows::new(
            PixelFormat::Xrgb8888,
            (3, 3),
            (16, 19),
            (source.len(), destination.len()),
            Rect::new(1, -1, 4, 3),
        )
        .unwrap();
        for row in rows {
            destination[row.destination].copy_from_slice(&source[row.source]);
        }
        assert_eq!(&destination[4..12], &source[4..12]);
        assert_eq!(&destination[23..31], &source[20..28]);
        for (i, value) in destination.iter().enumerate() {
            if !(4..12).contains(&i) && !(23..31).contains(&i) {
                assert_eq!(*value, 0xee);
            }
        }
        assert!(matches!(
            PixelRows::new(
                PixelFormat::Xrgb8888,
                (3, 3),
                (11, 19),
                (44, 50),
                Rect::new(0, 0, 0, 0),
            ),
            Err(LayoutError::StrideTooSmall)
        ));
        assert!(matches!(
            PixelRows::new(
                PixelFormat::Xrgb8888,
                (3, 3),
                (16, 19),
                (43, 50),
                Rect::new(0, 0, 0, 0),
            ),
            Err(LayoutError::BufferTooSmall)
        ));
    }

    #[test]
    fn all_small_rectangles_match_pixel_reference() {
        for width in 0u32..=5 {
            for height in 0u32..=4 {
                let src_stride = width as usize * 2 + 3;
                let dst_stride = width as usize * 2 + 5;
                let src_len = if width == 0 || height == 0 {
                    0
                } else {
                    (height as usize - 1) * src_stride + width as usize * 2
                };
                let dst_len = if width == 0 || height == 0 {
                    0
                } else {
                    (height as usize - 1) * dst_stride + width as usize * 2
                };
                let source: Vec<u8> = (0..src_len).map(|n| n as u8).collect();
                for x in -2i32..=6 {
                    for y in -2i32..=5 {
                        for w in 0u32..=5 {
                            for h in 0u32..=4 {
                                let damage = Rect::new(x, y, w, h);
                                let mut actual = std::vec![0xee; dst_len];
                                let mut expected = actual.clone();
                                for row in Rgb565Rows::new(
                                    (width, height),
                                    (src_stride, dst_stride),
                                    (src_len, dst_len),
                                    damage,
                                )
                                .unwrap()
                                {
                                    actual[row.destination].copy_from_slice(&source[row.source]);
                                }
                                for py in 0..height {
                                    for px in 0..width {
                                        if i64::from(px) >= i64::from(x)
                                            && i64::from(px) < i64::from(x) + i64::from(w)
                                            && i64::from(py) >= i64::from(y)
                                            && i64::from(py) < i64::from(y) + i64::from(h)
                                        {
                                            let src = py as usize * src_stride + px as usize * 2;
                                            let dst = py as usize * dst_stride + px as usize * 2;
                                            expected[dst..dst + 2]
                                                .copy_from_slice(&source[src..src + 2]);
                                        }
                                    }
                                }
                                assert_eq!(
                                    actual, expected,
                                    "size {width}x{height}, damage {damage:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
