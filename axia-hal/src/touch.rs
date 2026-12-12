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

/// One measured raw touch position and its corresponding framebuffer pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalibrationPoint {
    pub raw: (i32, i32),
    pub pixel: (i32, i32),
}

/// Outcome of checking independent calibration points after integer rounding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalibrationVerification {
    pub checked: usize,
    /// Largest absolute horizontal or vertical error in pixels.
    pub max_axis_error: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalibrationVerificationError {
    NoPoints,
    TargetOutside { index: usize },
    Unmapped { index: usize },
    ExcessiveError { index: usize, dx: i64, dy: i64 },
}

/// Three-point affine calibration. This supports axis inversion, swapping,
/// rotation and skew, but cannot correct nonlinear distortion. The platform
/// must collect trustworthy points and coordinate access with the input driver.
pub struct AffineTouchMapper {
    origin: CalibrationPoint,
    raw_u: (i128, i128),
    raw_v: (i128, i128),
    pixel_u: (i128, i128),
    pixel_v: (i128, i128),
    determinant: i128,
    output: Rect,
}

impl AffineTouchMapper {
    /// Reject degenerate raw or pixel triangles and points outside `output`.
    /// The last pixel of the output must fit in an i32 coordinate.
    pub fn new(points: [CalibrationPoint; 3], output: Rect) -> Option<Self> {
        let right = i64::from(output.x) + i64::from(output.w) - 1;
        let bottom = i64::from(output.y) + i64::from(output.h) - 1;
        if output.w == 0
            || output.h == 0
            || right > i64::from(i32::MAX)
            || bottom > i64::from(i32::MAX)
        {
            return None;
        }
        if points.iter().any(|point| {
            i64::from(point.pixel.0) < i64::from(output.x)
                || i64::from(point.pixel.0) > right
                || i64::from(point.pixel.1) < i64::from(output.y)
                || i64::from(point.pixel.1) > bottom
        }) {
            return None;
        }
        fn delta(a: (i32, i32), b: (i32, i32)) -> (i128, i128) {
            (
                i128::from(a.0) - i128::from(b.0),
                i128::from(a.1) - i128::from(b.1),
            )
        }
        let raw_u = delta(points[1].raw, points[0].raw);
        let raw_v = delta(points[2].raw, points[0].raw);
        let pixel_u = delta(points[1].pixel, points[0].pixel);
        let pixel_v = delta(points[2].pixel, points[0].pixel);
        let determinant = raw_u.0 * raw_v.1 - raw_u.1 * raw_v.0;
        if determinant == 0 || pixel_u.0 * pixel_v.1 - pixel_u.1 * pixel_v.0 == 0 {
            return None;
        }
        Some(Self {
            origin: points[0],
            raw_u,
            raw_v,
            pixel_u,
            pixel_v,
            determinant,
            output,
        })
    }

    /// Map a raw sample to the nearest pixel; half values round away from zero.
    /// Coordinates outside the configured output are rejected before rounding,
    /// not clamped. The affine transform extrapolates beyond the sample triangle.
    pub fn map(&self, raw_x: i32, raw_y: i32) -> Option<(i32, i32)> {
        // Every difference is at most u32::MAX; cross products are below
        // 2^65 and scaled coordinates below 2^99, so i128 cannot overflow.
        let x = i128::from(raw_x) - i128::from(self.origin.raw.0);
        let y = i128::from(raw_y) - i128::from(self.origin.raw.1);
        let mut u = x * self.raw_v.1 - y * self.raw_v.0;
        let mut v = self.raw_u.0 * y - self.raw_u.1 * x;
        let mut den = self.determinant;
        if den < 0 {
            den = -den;
            u = -u;
            v = -v;
        }
        let coordinate = |origin: i32, a: i128, b: i128, low: i32, len: u32| -> Option<i32> {
            let numerator = i128::from(origin) * den + u * a + v * b;
            let lower = i128::from(low);
            let upper = lower + i128::from(len) - 1;
            if numerator < lower * den || numerator > upper * den {
                return None;
            }
            let quotient = numerator / den;
            let remainder = numerator % den;
            let rounded = quotient
                + if remainder.abs() * 2 >= den {
                    remainder.signum()
                } else {
                    0
                };
            i32::try_from(rounded).ok()
        };
        Some((
            coordinate(
                self.origin.pixel.0,
                self.pixel_u.0,
                self.pixel_v.0,
                self.output.x,
                self.output.w,
            )?,
            coordinate(
                self.origin.pixel.1,
                self.pixel_u.1,
                self.pixel_v.1,
                self.output.y,
                self.output.h,
            )?,
        ))
    }

    /// Check independent measurements against a caller-selected tolerance.
    /// The tolerance applies separately to each axis, after rounding. At least
    /// one point is required. This cannot prove correctness outside the tested
    /// positions, detect nonlinear distortion elsewhere, or assess touch noise.
    pub fn verify(
        &self,
        points: &[CalibrationPoint],
        max_error_px: u32,
    ) -> Result<CalibrationVerification, CalibrationVerificationError> {
        if points.is_empty() {
            return Err(CalibrationVerificationError::NoPoints);
        }
        let right = i64::from(self.output.x) + i64::from(self.output.w) - 1;
        let bottom = i64::from(self.output.y) + i64::from(self.output.h) - 1;
        let mut max_axis_error = 0;
        for (index, point) in points.iter().enumerate() {
            if i64::from(point.pixel.0) < i64::from(self.output.x)
                || i64::from(point.pixel.0) > right
                || i64::from(point.pixel.1) < i64::from(self.output.y)
                || i64::from(point.pixel.1) > bottom
            {
                return Err(CalibrationVerificationError::TargetOutside { index });
            }
            let mapped = self
                .map(point.raw.0, point.raw.1)
                .ok_or(CalibrationVerificationError::Unmapped { index })?;
            let dx = i64::from(mapped.0) - i64::from(point.pixel.0);
            let dy = i64::from(mapped.1) - i64::from(point.pixel.1);
            let error = dx.unsigned_abs().max(dy.unsigned_abs());
            if error > u64::from(max_error_px) {
                return Err(CalibrationVerificationError::ExcessiveError { index, dx, dy });
            }
            max_axis_error = max_axis_error.max(error as u32);
        }
        Ok(CalibrationVerification {
            checked: points.len(),
            max_axis_error,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(raw: (i32, i32), pixel: (i32, i32)) -> CalibrationPoint {
        CalibrationPoint { raw, pixel }
    }

    #[test]
    fn affine_mapping_corrects_skew_and_extrapolates_the_fourth_corner() {
        let mapper = AffineTouchMapper::new(
            [
                point((100, 200), (10, 20)),
                point((1100, 300), (490, 20)),
                point((200, 2200), (10, 292)),
            ],
            Rect::new(10, 20, 481, 273),
        )
        .unwrap();
        assert_eq!(mapper.map(100, 200), Some((10, 20)));
        assert_eq!(mapper.map(1100, 300), Some((490, 20)));
        assert_eq!(mapper.map(200, 2200), Some((10, 292)));
        assert_eq!(mapper.map(1200, 2300), Some((490, 292)));
        assert_eq!(mapper.map(650, 1250), Some((250, 156)));
        assert_eq!(mapper.map(99, 200), None);
        assert_eq!(mapper.map(1201, 2300), None);
    }

    #[test]
    fn affine_mapping_handles_inversion_rounding_and_invalid_configuration() {
        let output = Rect::new(-2, -2, 5, 5);
        let points = [
            point((0, 0), (-2, -2)),
            point((0, 8), (2, -2)),
            point((8, 0), (-2, 2)),
        ];
        let mapper = AffineTouchMapper::new(points, output).unwrap();
        assert_eq!(mapper.map(3, 1), Some((-2, -1)));
        assert_eq!(mapper.map(8, 8), Some((2, 2)));
        assert_eq!(mapper.map(-1, 1), None);
        let collinear = [points[0], points[1], point((0, 4), (-2, 2))];
        assert!(AffineTouchMapper::new(collinear, output).is_none());
        let collapsed = [points[0], points[1], point((8, 0), (0, -2))];
        assert!(AffineTouchMapper::new(collapsed, output).is_none());
        let outside = [points[0], points[1], point((8, 0), (3, 0))];
        assert!(AffineTouchMapper::new(outside, output).is_none());
        assert!(AffineTouchMapper::new(points, Rect::new(0, 0, 0, 1)).is_none());
        assert!(AffineTouchMapper::new(points, Rect::new(i32::MAX, 0, 2, 1)).is_none());
    }

    #[test]
    fn affine_mapping_extreme_coordinates_do_not_overflow() {
        let lo = i32::MIN;
        let hi = i32::MAX;
        let mapper = AffineTouchMapper::new(
            [
                point((lo, lo), (lo, lo)),
                point((hi, lo), (hi - 1, lo)),
                point((lo, hi), (lo, hi - 1)),
            ],
            Rect::new(lo, lo, u32::MAX, u32::MAX),
        )
        .unwrap();
        assert_eq!(mapper.map(lo, lo), Some((lo, lo)));
        assert_eq!(mapper.map(hi, hi), Some((hi - 1, hi - 1)));
    }

    #[test]
    fn independent_points_verify_tolerance_and_report_failures() {
        let mapper = AffineTouchMapper::new(
            [
                point((100, 200), (10, 20)),
                point((1100, 300), (490, 20)),
                point((200, 2200), (10, 292)),
            ],
            Rect::new(10, 20, 481, 273),
        )
        .unwrap();
        let checks = [
            point((650, 1250), (250, 156)),
            point((1200, 2300), (488, 291)),
        ];
        assert_eq!(
            mapper.verify(&checks, 2),
            Ok(CalibrationVerification {
                checked: 2,
                max_axis_error: 2
            })
        );
        assert_eq!(
            mapper.verify(&checks, 1),
            Err(CalibrationVerificationError::ExcessiveError {
                index: 1,
                dx: 2,
                dy: 1
            })
        );
        assert_eq!(
            mapper.verify(&[], 2),
            Err(CalibrationVerificationError::NoPoints)
        );
        assert_eq!(
            mapper.verify(&[checks[0], point((99, 200), (10, 20))], 2),
            Err(CalibrationVerificationError::Unmapped { index: 1 })
        );
        assert_eq!(
            mapper.verify(&[point((100, 200), (9, 20))], 2),
            Err(CalibrationVerificationError::TargetOutside { index: 0 })
        );
    }

    #[test]
    fn verification_handles_maximum_coordinate_difference() {
        let lo = i32::MIN;
        let hi = i32::MAX;
        let mapper = AffineTouchMapper::new(
            [
                point((lo, lo), (lo, lo)),
                point((hi, lo), (hi - 1, lo)),
                point((lo, hi), (lo, hi - 1)),
            ],
            Rect::new(lo, lo, u32::MAX, u32::MAX),
        )
        .unwrap();
        let check = [point((lo, lo), (hi - 1, lo))];
        assert_eq!(
            mapper.verify(&check, u32::MAX),
            Ok(CalibrationVerification {
                checked: 1,
                max_axis_error: u32::MAX - 1
            })
        );
        assert_eq!(
            mapper.verify(&check, u32::MAX - 2),
            Err(CalibrationVerificationError::ExcessiveError {
                index: 0,
                dx: -i64::from(u32::MAX - 1),
                dy: 0
            })
        );
    }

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
