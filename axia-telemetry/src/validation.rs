//! Explicit per-field bounds, applied before aggregation or source selection.
//! No limits are inferred from a vehicle, sensor, or integer representation.
use crate::{
    aggregate::{Timed, Update},
    Quality, Reading,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds<T> {
    min: T,
    max: T,
}
impl<T: Copy + Ord> Bounds<T> {
    pub fn new(min: T, max: T) -> Option<Self> {
        (min <= max).then_some(Self { min, max })
    }

    /// Keep the original value and all pre-existing non-valid qualities.
    pub fn check(self, mut reading: Reading<T>) -> Reading<T> {
        if reading.quality == Quality::Valid && !(self.min..=self.max).contains(&reading.value) {
            reading.quality = Quality::Invalid;
        }
        reading
    }
}

/// Ordering errors must be handled by the caller; they are not readings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RateError {
    ClockWentBackwards,
    FutureCapture,
    OldCapture,
}

/// Optional limit on the absolute change of a single speed source in km/h per
/// second. All timestamps share a monotonic epoch, and each source needs its
/// own instance. This is a configured plausibility policy, not sensor evidence.
///
/// Rejected changes become invalid readings with their original capture time;
/// the caller must publish them to invalidate the prior source value. An
/// accepted baseline is retained through invalid readings, and is updated only
/// by a newer valid, in-limit capture. A long gap allows a larger change; this
/// type does not establish freshness and must be combined with source expiry.
/// A conflicting timestamp revokes that instant as a baseline; if no earlier
/// baseline exists, the next valid capture establishes a new one.
pub struct SpeedRateLimit {
    max_change_per_second: u32,
    baseline: Option<Timed<Reading<u16>>>,
    prior_baseline: Option<Timed<Reading<u16>>>,
    last_input: Option<Timed<Reading<u16>>>,
    last_output: Option<Timed<Reading<u16>>>,
    conflict: bool,
    last_now_ms: Option<u64>,
}
impl SpeedRateLimit {
    /// Zero permits only unchanged valid values after the first capture.
    pub const fn new(max_change_per_second: u32) -> Self {
        Self {
            max_change_per_second,
            baseline: None,
            prior_baseline: None,
            last_input: None,
            last_output: None,
            conflict: false,
            last_now_ms: None,
        }
    }

    /// Reset only when the application deliberately replaces this source or
    /// establishes a coordinated new clock epoch. The first valid reading after
    /// reset becomes a new baseline; no continuity across reset is proven.
    pub fn reset(&mut self) {
        *self = Self::new(self.max_change_per_second);
    }

    /// Validate an acquisition time against `now_ms` and the previous inputs.
    /// Repeating an identical capture reproduces the previous result. Different
    /// values at the same instant invalidate that instant until a newer one.
    /// A rejected old capture may be discarded. A clock failure requires the
    /// caller to invalidate the source and coordinate clock recovery; a future
    /// capture is not proof of a valid current reading. This is not a clock.
    pub fn apply(
        &mut self,
        mut input: Timed<Reading<u16>>,
        now_ms: u64,
    ) -> Result<Timed<Reading<u16>>, RateError> {
        if self.last_now_ms.is_some_and(|last| now_ms < last) {
            return Err(RateError::ClockWentBackwards);
        }
        self.last_now_ms = Some(now_ms);
        if input.captured_at_ms > now_ms {
            return Err(RateError::FutureCapture);
        }
        if let Some(last) = self.last_input {
            if input.captured_at_ms < last.captured_at_ms {
                return Err(RateError::OldCapture);
            }
            if input.captured_at_ms == last.captured_at_ms {
                if !self.conflict && input == last {
                    return Ok(self.last_output.expect("input has output"));
                }
                self.conflict = true;
                if self
                    .baseline
                    .is_some_and(|base| base.captured_at_ms == input.captured_at_ms)
                {
                    self.baseline = self.prior_baseline;
                }
                input.value.quality = Quality::Invalid;
                return Ok(input);
            }
        }
        self.conflict = false;
        self.last_input = Some(input);
        if input.value.quality == Quality::Valid {
            if let Some(base) = self.baseline {
                let elapsed = input.captured_at_ms - base.captured_at_ms;
                let change = u64::from(input.value.value.abs_diff(base.value.value)) * 1_000;
                let allowed = u64::from(self.max_change_per_second).saturating_mul(elapsed);
                if change > allowed {
                    input.value.quality = Quality::Invalid;
                }
            }
            if input.value.quality == Quality::Valid {
                self.prior_baseline = self.baseline;
                self.baseline = Some(input);
            }
        }
        self.last_output = Some(input);
        Ok(input)
    }
}

/// Optional bounds for fields in one source. Unconfigured fields are unchanged.
/// Use a separate configuration for each source when their units or ranges differ.
#[derive(Clone, Copy, Debug, Default)]
pub struct Limits {
    pub speed: Option<Bounds<u16>>,
    pub rpm: Option<Bounds<u16>>,
    pub engine_temp: Option<Bounds<i16>>,
    pub voltage_tenths: Option<Bounds<u16>>,
    pub outside_temp: Option<Bounds<i16>>,
    pub distance_tenths: Option<Bounds<u32>>,
    pub elapsed_seconds: Option<Bounds<u32>>,
    pub average_tenths: Option<Bounds<u16>>,
}
impl Limits {
    /// Mark out-of-range valid readings invalid while retaining capture times.
    /// The caller must still publish these invalid readings, rather than drop
    /// them, so a selector can invalidate the prior value and try a fallback.
    pub fn apply(&self, mut update: Update) -> Update {
        macro_rules! field {
            ($name:ident) => {
                if let (Some(bounds), Some(item)) = (self.$name, &mut update.$name) {
                    item.value = bounds.check(item.value);
                }
            };
        }
        field!(speed);
        field!(rpm);
        field!(engine_temp);
        field!(voltage_tenths);
        field!(outside_temp);
        field!(distance_tenths);
        field!(elapsed_seconds);
        field!(average_tenths);
        update
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        aggregate::Timed,
        sources::{SourceTimeouts, Sources},
        trip::Trip,
    };

    fn speed(value: u16, time: u64) -> Update {
        Update {
            speed: Some(Timed {
                value: Reading::valid(value),
                captured_at_ms: time,
            }),
            ..Update::default()
        }
    }

    #[test]
    fn speed_rate_limit_rejects_jumps_preserves_time_and_recovers() {
        let reading = |value, time| Timed {
            value: Reading::valid(value),
            captured_at_ms: time,
        };
        let mut limit = SpeedRateLimit::new(10);
        assert_eq!(limit.apply(reading(40, 0), 0), Ok(reading(40, 0)));
        assert_eq!(limit.apply(reading(50, 1000), 1000), Ok(reading(50, 1000)));
        let jump = reading(61, 2000);
        let rejected = limit.apply(jump, 2000).unwrap();
        assert_eq!(rejected.value.quality, Quality::Invalid);
        assert_eq!(rejected.captured_at_ms, 2000);
        assert_eq!(limit.apply(jump, 2000), Ok(rejected));
        assert_eq!(limit.apply(reading(60, 2100), 2100), Ok(reading(60, 2100)));
        assert_eq!(
            limit.apply(reading(50, 2099), 2100),
            Err(RateError::OldCapture)
        );
        assert_eq!(
            limit.apply(reading(50, 3000), 2999),
            Err(RateError::FutureCapture)
        );
        assert_eq!(
            limit.apply(reading(50, 2900), 2899),
            Err(RateError::ClockWentBackwards)
        );
        limit.reset();
        assert_eq!(limit.apply(reading(99, 0), 0), Ok(reading(99, 0)));
    }

    #[test]
    fn conflicting_capture_revokes_its_baseline_and_existing_quality_survives() {
        let reading = |value, time| Timed {
            value: Reading::valid(value),
            captured_at_ms: time,
        };
        let mut limit = SpeedRateLimit::new(10);
        limit.apply(reading(10, 0), 0).unwrap();
        limit.apply(reading(20, 1000), 1000).unwrap();
        assert_eq!(
            limit.apply(reading(30, 1000), 1000).unwrap().value.quality,
            Quality::Invalid
        );
        assert_eq!(
            limit.apply(reading(20, 1000), 1000).unwrap().value.quality,
            Quality::Invalid
        );
        // 35 is too far from the prior unambiguous baseline at time zero.
        assert_eq!(
            limit.apply(reading(35, 2000), 2000).unwrap().value.quality,
            Quality::Invalid
        );
        let unavailable = Timed {
            value: Reading::unavailable(500),
            captured_at_ms: 3000,
        };
        assert_eq!(limit.apply(unavailable, 3000), Ok(unavailable));
        assert_eq!(limit.apply(reading(40, 3001), 3001), Ok(reading(40, 3001)));
        let mut overflow = SpeedRateLimit::new(u32::MAX);
        overflow.apply(reading(0, 0), 0).unwrap();
        assert_eq!(
            overflow.apply(reading(u16::MAX, u64::MAX), u64::MAX),
            Ok(reading(u16::MAX, u64::MAX))
        );
        let mut zero = SpeedRateLimit::new(0);
        zero.apply(reading(42, 0), 0).unwrap();
        assert_eq!(
            zero.apply(reading(43, u64::MAX), u64::MAX)
                .unwrap()
                .value
                .quality,
            Quality::Invalid
        );
    }

    #[test]
    fn configured_bounds_preserve_times_and_existing_qualities() {
        assert!(Bounds::new(10, 9).is_none());
        let bounds = Bounds::new(-20, 80).unwrap();
        assert_eq!(bounds.check(Reading::valid(-20)), Reading::valid(-20));
        assert_eq!(bounds.check(Reading::valid(80)), Reading::valid(80));
        assert_eq!(bounds.check(Reading::valid(81)).quality, Quality::Invalid);
        assert_eq!(
            bounds
                .check(Reading {
                    value: 81,
                    quality: Quality::Stale
                })
                .quality,
            Quality::Stale
        );
        let limits = Limits {
            speed: Bounds::new(0, 200),
            ..Limits::default()
        };
        let filtered = limits.apply(speed(201, 42));
        assert_eq!(filtered.speed.unwrap().captured_at_ms, 42);
        assert_eq!(filtered.speed.unwrap().value.quality, Quality::Invalid);
        assert_eq!(Limits::default().apply(speed(201, 42)), speed(201, 42));
    }

    #[test]
    fn independent_limits_only_modify_their_own_numeric_field() {
        let limits = Limits {
            rpm: Bounds::new(0, 100),
            engine_temp: Bounds::new(-10, 10),
            voltage_tenths: Bounds::new(50, 150),
            outside_temp: Bounds::new(-40, 40),
            distance_tenths: Bounds::new(0, 100),
            elapsed_seconds: Bounds::new(0, 200),
            average_tenths: Bounds::new(0, 300),
            ..Limits::default()
        };
        let at = |value| {
            Some(Timed {
                value: Reading::valid(value),
                captured_at_ms: 7,
            })
        };
        let update = Update {
            speed: at(65535), // no speed limit configured
            rpm: at(101),
            engine_temp: Some(Timed {
                value: Reading::valid(-11),
                captured_at_ms: 8,
            }),
            voltage_tenths: at(49),
            outside_temp: Some(Timed {
                value: Reading::valid(41),
                captured_at_ms: 9,
            }),
            distance_tenths: Some(Timed {
                value: Reading::valid(101),
                captured_at_ms: 10,
            }),
            elapsed_seconds: Some(Timed {
                value: Reading::valid(201),
                captured_at_ms: 11,
            }),
            average_tenths: at(301),
            ..Update::default()
        };
        let checked = limits.apply(update);
        assert_eq!(checked.speed, update.speed);
        assert_eq!(checked.rpm.unwrap().value.quality, Quality::Invalid);
        assert_eq!(checked.engine_temp.unwrap().value.quality, Quality::Invalid);
        assert_eq!(
            checked.voltage_tenths.unwrap().value.quality,
            Quality::Invalid
        );
        assert_eq!(
            checked.outside_temp.unwrap().value.quality,
            Quality::Invalid
        );
        assert_eq!(
            checked.distance_tenths.unwrap().value.quality,
            Quality::Invalid
        );
        assert_eq!(
            checked.elapsed_seconds.unwrap().value.quality,
            Quality::Invalid
        );
        assert_eq!(
            checked.average_tenths.unwrap().value.quality,
            Quality::Invalid
        );
        assert_eq!(checked.elapsed_seconds.unwrap().captured_at_ms, 11);
    }

    #[test]
    fn invalid_primary_switches_to_newer_backup_and_never_invents_distance() {
        let limits = Limits {
            speed: Bounds::new(0, 200),
            ..Limits::default()
        };
        let mut sources = Sources::new(SourceTimeouts::uniform([10_000, 10_000]));
        let mut trip = Trip::new(5_000);
        sources
            .observe(0, limits.apply(speed(60, 1000)), Some(1000))
            .unwrap();
        let first = sources.evaluate(Some(1000));
        trip.observe(1000, first.sample.data.speed).unwrap();
        sources
            .observe(1, limits.apply(speed(55, 2000)), Some(2000))
            .unwrap();
        sources
            .observe(0, limits.apply(speed(500, 2000)), Some(2000))
            .unwrap();
        let fallback = sources.evaluate(Some(2000));
        assert_eq!(fallback.sources.speed, Some(1));
        assert_eq!(fallback.sample.data.speed, Reading::valid(55));
        trip.observe(2000, fallback.sample.data.speed).unwrap();
        assert_eq!(trip.snapshot().distance_mm, 16_666);
        sources
            .observe(1, limits.apply(speed(500, 3000)), Some(3000))
            .unwrap();
        let lost = sources.evaluate(Some(3000));
        assert_eq!(lost.sample.data.speed.quality, Quality::Unavailable);
        trip.observe(3000, lost.sample.data.speed).unwrap();
        assert_eq!(trip.snapshot().distance_mm, 16_666);
        assert_eq!(trip.metrics().distance_tenths.quality, Quality::Stale);
        sources
            .observe(0, limits.apply(speed(50, 4000)), Some(4000))
            .unwrap();
        let resumed = sources.evaluate(Some(4000));
        assert_eq!(resumed.sample.data.speed, Reading::valid(50));
        trip.observe(4000, resumed.sample.data.speed).unwrap();
        assert_eq!(trip.snapshot().distance_mm, 16_666);
    }
}
