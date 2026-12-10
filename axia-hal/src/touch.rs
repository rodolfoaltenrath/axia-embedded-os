//! Hardware-independent mapping from calibrated raw coordinates to pixels.
use axia_render::Rect;

/// Raw values at the beginning and end of an output axis, inclusive.
/// Reversing these endpoints inverts that axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Axis {
    pub start: i32,
    pub end: i32,
}

/// Linear axis-aligned calibration, optionally swapping the two raw axes.
/// This is not a driver and does not correct skew or nonlinear distortion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TouchMapper {
    x: Axis,
    y: Axis,
    output: Rect,
    swap_axes: bool,
}

impl TouchMapper {
    /// Reject degenerate calibration and output rectangles whose last pixel
    /// cannot be expressed as an i32 coordinate.
    pub fn new(x: Axis, y: Axis, output: Rect, swap_axes: bool) -> Option<Self> {
        if x.start == x.end
            || y.start == y.end
            || output.w == 0
            || output.h == 0
            || i64::from(output.x) + i64::from(output.w) - 1 > i64::from(i32::MAX)
            || i64::from(output.y) + i64::from(output.h) - 1 > i64::from(i32::MAX)
        {
            return None;
        }
        Some(Self {
            x,
            y,
            output,
            swap_axes,
        })
    }

    /// Returns None for out-of-calibration samples instead of clamping them to
    /// an edge. Rounding is to the nearest output pixel, with half rounded up.
    pub fn map(&self, raw_x: i32, raw_y: i32) -> Option<(i32, i32)> {
        let (x, y) = if self.swap_axes {
            (raw_y, raw_x)
        } else {
            (raw_x, raw_y)
        };
        fn map_axis(raw: i32, axis: Axis, origin: i32, length: u32) -> Option<i32> {
            let start = i64::from(axis.start);
            let end = i64::from(axis.end);
            let raw = i64::from(raw);
            if raw < start.min(end) || raw > start.max(end) {
                return None;
            }
            let distance = (raw - start).unsigned_abs();
            let span = (end - start).unsigned_abs();
            // Both operands are bounded by u32::MAX; the product fits u64.
            let scaled = distance * u64::from(length - 1);
            let rounded = scaled / span + u64::from((scaled % span) * 2 >= span);
            i32::try_from(i64::from(origin) + rounded as i64).ok()
        }
        Some((
            map_axis(x, self.x, self.output.x, self.output.w)?,
            map_axis(y, self.y, self.output.y, self.output.h)?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_corners_middle_and_outside_without_clamping() {
        let mapper = TouchMapper::new(
            Axis {
                start: 100,
                end: 1100,
            },
            Axis {
                start: 200,
                end: 2200,
            },
            Rect::new(10, 20, 481, 273),
            false,
        )
        .unwrap();
        assert_eq!(mapper.map(100, 200), Some((10, 20)));
        assert_eq!(mapper.map(1100, 2200), Some((490, 292)));
        assert_eq!(mapper.map(600, 1200), Some((250, 156)));
        assert_eq!(mapper.map(99, 1200), None);
        assert_eq!(mapper.map(600, 2201), None);
    }

    #[test]
    fn swapped_and_inverted_axes_map_to_expected_corners() {
        let mapper = TouchMapper::new(
            Axis {
                start: 2000,
                end: 1000,
            },
            Axis {
                start: -20,
                end: 20,
            },
            Rect::new(0, 0, 480, 272),
            true,
        )
        .unwrap();
        assert_eq!(mapper.map(-20, 2000), Some((0, 0)));
        assert_eq!(mapper.map(20, 1000), Some((479, 271)));
        assert_eq!(mapper.map(0, 1500), Some((240, 136)));
        assert_eq!(mapper.map(21, 1500), None);
    }

    #[test]
    fn invalid_ranges_and_extreme_arithmetic_are_handled() {
        let full = Axis {
            start: i32::MIN,
            end: i32::MAX,
        };
        assert!(TouchMapper::new(
            Axis { start: 1, end: 1 },
            full,
            Rect::new(0, 0, 10, 10),
            false
        )
        .is_none());
        assert!(TouchMapper::new(full, full, Rect::new(0, 0, 0, 1), false).is_none());
        assert!(TouchMapper::new(full, full, Rect::new(i32::MAX, 0, 2, 1), false).is_none());
        let mapper = TouchMapper::new(
            full,
            full,
            Rect::new(i32::MIN, i32::MIN, u32::MAX, u32::MAX),
            false,
        )
        .unwrap();
        assert_eq!(mapper.map(i32::MIN, i32::MIN), Some((i32::MIN, i32::MIN)));
        assert_eq!(
            mapper.map(i32::MAX, i32::MAX),
            Some((i32::MAX - 1, i32::MAX - 1))
        );
    }
}
