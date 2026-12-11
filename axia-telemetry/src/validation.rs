//! Explicit per-field bounds, applied before aggregation or source selection.
//! No limits are inferred from a vehicle, sensor, or integer representation.
use crate::{aggregate::Update, Quality, Reading};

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
