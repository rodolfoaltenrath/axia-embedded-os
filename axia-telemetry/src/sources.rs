//! Bounded per-field source selection and snapshot composition.
//!
//! All captures and evaluations use the same monotonic epoch. Producers must
//! synchronize access externally and wake the consumer on every update.
use crate::{
    aggregate::{Clock, MergeResult, Timed, Update},
    arbitrate::{Error, Selection, Selector},
    CaptureTimes, Quality, Reading, Sample, Status, Telemetry,
};

/// Maximum age of each source, independently configured for each field.
#[derive(Clone, Copy)]
pub struct SourceTimeouts<const N: usize> {
    pub speed: [u64; N],
    pub rpm: [u64; N],
    pub engine_temp: [u64; N],
    pub voltage_tenths: [u64; N],
    pub outside_temp: [u64; N],
    pub distance_tenths: [u64; N],
    pub elapsed_seconds: [u64; N],
    pub average_tenths: [u64; N],
    pub clock: [u64; N],
    pub status: [u64; N],
}

impl<const N: usize> SourceTimeouts<N> {
    pub const fn uniform(age: [u64; N]) -> Self {
        Self {
            speed: age,
            rpm: age,
            engine_temp: age,
            voltage_tenths: age,
            outside_temp: age,
            distance_tenths: age,
            elapsed_seconds: age,
            average_tenths: age,
            clock: age,
            status: age,
        }
    }
}

/// A snapshot and the earliest time at which source selection must be repeated.
/// Source updates require an earlier reevaluation, regardless of this deadline.
pub struct Evaluation {
    pub sample: Sample,
    /// Selected source index per field, or None if no source is eligible.
    pub sources: SourceIndices,
    pub next_deadline_ms: Option<u64>,
    /// The clock is absent or went backwards. Every field is unavailable.
    pub clock_error: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SourceIndices {
    pub speed: Option<usize>,
    pub rpm: Option<usize>,
    pub engine_temp: Option<usize>,
    pub voltage_tenths: Option<usize>,
    pub outside_temp: Option<usize>,
    pub distance_tenths: Option<usize>,
    pub elapsed_seconds: Option<usize>,
    pub average_tenths: Option<usize>,
    pub clock: Option<usize>,
    pub status: Option<usize>,
}

/// Each field is selected independently; lower source indexes have priority.
/// Invalid/stale/unavailable readings are not eligible. A fallback or recovery
/// must have a capture newer than the last published value for that field.
pub struct Sources<const N: usize> {
    speed: Selector<u16, N>,
    rpm: Selector<u16, N>,
    engine_temp: Selector<i16, N>,
    voltage_tenths: Selector<u16, N>,
    outside_temp: Selector<i16, N>,
    distance_tenths: Selector<u32, N>,
    elapsed_seconds: Selector<u32, N>,
    average_tenths: Selector<u16, N>,
    clock: Selector<Clock, N>,
    status: Selector<Status, N>,
}
impl<const N: usize> Sources<N> {
    pub const fn new(t: SourceTimeouts<N>) -> Self {
        Self {
            speed: Selector::new(t.speed),
            rpm: Selector::new(t.rpm),
            engine_temp: Selector::new(t.engine_temp),
            voltage_tenths: Selector::new(t.voltage_tenths),
            outside_temp: Selector::new(t.outside_temp),
            distance_tenths: Selector::new(t.distance_tenths),
            elapsed_seconds: Selector::new(t.elapsed_seconds),
            average_tenths: Selector::new(t.average_tenths),
            clock: Selector::new(t.clock),
            status: Selector::new(t.status),
        }
    }

    /// Publish a partial source update. Each populated field is independently
    /// accepted or rejected; invalid source indexes leave all fields untouched.
    /// A conflicting duplicate is rejected but invalidates that source's field.
    /// Always evaluate after an update, even if all fields were rejected.
    pub fn observe(
        &mut self,
        source: usize,
        update: Update,
        now_ms: Option<u64>,
    ) -> Result<MergeResult, Error> {
        if source >= N {
            return Err(Error::InvalidSource);
        }
        let mut result = MergeResult::default();
        macro_rules! put {
            ($field:ident, $item:expr) => {
                if let Some(item) = $item {
                    if self.$field.observe(source, item, now_ms).is_ok() {
                        result.accepted += 1;
                    } else {
                        result.rejected += 1;
                    }
                }
            };
        }
        put!(speed, update.speed);
        put!(rpm, update.rpm);
        put!(engine_temp, update.engine_temp);
        put!(voltage_tenths, update.voltage_tenths);
        put!(outside_temp, update.outside_temp);
        put!(distance_tenths, update.distance_tenths);
        put!(elapsed_seconds, update.elapsed_seconds);
        put!(average_tenths, update.average_tenths);
        put!(
            clock,
            update.clock.map(|item| Timed {
                value: Reading {
                    value: item.value,
                    quality: item.value.quality
                },
                captured_at_ms: item.captured_at_ms,
            })
        );
        put!(
            status,
            update.status.map(|item| Timed {
                value: Reading {
                    value: item.value,
                    quality: if item.value == Status::Unavailable {
                        Quality::Unavailable
                    } else {
                        Quality::Valid
                    },
                },
                captured_at_ms: item.captured_at_ms,
            })
        );
        Ok(result)
    }

    /// Evaluate every field even on clock failure, invalidating all selections.
    /// Unavailable fields carry no capture time and must replace the previously
    /// delivered snapshot; retaining the old snapshot would hide failure.
    pub fn evaluate(&mut self, now_ms: Option<u64>) -> Evaluation {
        let mut sample = Sample {
            data: Telemetry::default(),
            captured_at_ms: CaptureTimes::default(),
        };
        let mut deadline: Option<u64> = None;
        let mut clock_error = false;
        let mut sources = SourceIndices::default();
        macro_rules! select {
            ($selector:ident, $apply:expr) => {
                match self.$selector.select(now_ms) {
                    Ok(Selection::Reading {
                        source,
                        reading,
                        deadline_ms,
                        ..
                    }) => {
                        sources.$selector = Some(source);
                        $apply(&mut sample, reading);
                        if let Some(next) = deadline_ms {
                            deadline = Some(deadline.map_or(next, |old| old.min(next)));
                        }
                    }
                    Ok(Selection::Unavailable) => {}
                    Err(_) => clock_error = true,
                }
            };
        }
        macro_rules! field {
            ($field:ident) => {
                select!($field, |sample: &mut Sample, reading: Timed<_>| {
                    sample.data.$field = reading.value;
                    sample.captured_at_ms.$field = Some(reading.captured_at_ms);
                });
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
        select!(
            clock,
            |sample: &mut Sample, reading: Timed<Reading<Clock>>| {
                let clock = reading.value.value;
                sample.data.day = clock.day;
                sample.data.month = clock.month;
                sample.data.year = clock.year;
                sample.data.hour = clock.hour;
                sample.data.minute = clock.minute;
                sample.data.clock_quality = clock.quality;
                sample.captured_at_ms.clock = Some(reading.captured_at_ms);
            }
        );
        select!(
            status,
            |sample: &mut Sample, reading: Timed<Reading<Status>>| {
                sample.data.status = reading.value.value;
                sample.captured_at_ms.status = Some(reading.captured_at_ms);
            }
        );
        // Selectors can have different high-water marks if observations were
        // partial. A single clock error invalidates the entire snapshot.
        if clock_error {
            // Reset every selector's published selection, including those
            // already evaluated successfully at this clock value.
            self.invalidate_clock();
            return Evaluation {
                sample: Sample {
                    data: Telemetry::default(),
                    captured_at_ms: CaptureTimes::default(),
                },
                sources: SourceIndices::default(),
                next_deadline_ms: None,
                clock_error: true,
            };
        }
        Evaluation {
            sample,
            sources,
            next_deadline_ms: deadline,
            clock_error: false,
        }
    }

    fn invalidate_clock(&mut self) {
        let _ = self.speed.select(None);
        let _ = self.rpm.select(None);
        let _ = self.engine_temp.select(None);
        let _ = self.voltage_tenths.select(None);
        let _ = self.outside_temp.select(None);
        let _ = self.distance_tenths.select(None);
        let _ = self.elapsed_seconds.select(None);
        let _ = self.average_tenths.select(None);
        let _ = self.clock.select(None);
        let _ = self.status.select(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Freshness;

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
    fn independently_selects_fields_and_hands_off_at_earliest_deadline() {
        let mut timeouts = SourceTimeouts::uniform([100, 200]);
        timeouts.rpm = [500, 500];
        let mut sources = Sources::new(timeouts);
        let update = Update {
            speed: speed(60, 10).speed,
            rpm: Some(Timed {
                value: Reading::valid(2_000),
                captured_at_ms: 10,
            }),
            status: Some(Timed {
                value: Status::Normal,
                captured_at_ms: 10,
            }),
            ..Update::default()
        };
        assert_eq!(sources.observe(0, update, Some(10)).unwrap().accepted, 3);
        sources.observe(1, speed(62, 50), Some(50)).unwrap();
        let first = sources.evaluate(Some(50));
        assert_eq!(first.sample.data.speed, Reading::valid(60));
        assert_eq!(first.sources.speed, Some(0));
        assert_eq!(first.sources.rpm, Some(0));
        assert_eq!(first.sample.data.rpm, Reading::valid(2_000));
        assert_eq!(first.next_deadline_ms, Some(110));
        let fallback = sources.evaluate(Some(110));
        assert_eq!(fallback.sample.data.speed, Reading::valid(62));
        assert_eq!(fallback.sources.speed, Some(1));
        assert_eq!(fallback.sources.rpm, Some(0));
        assert_eq!(fallback.sources.status, None);
        assert_eq!(fallback.sample.captured_at_ms.speed, Some(50));
        assert_eq!(fallback.sample.captured_at_ms.rpm, Some(10));
        assert_eq!(fallback.sample.data.status, Status::Unavailable);
        assert_eq!(fallback.next_deadline_ms, Some(250));
        let mut freshness = Freshness::new(1_000);
        freshness.observe(first.sample);
        freshness.update(Some(50));
        freshness.observe(fallback.sample);
        let data = freshness.update(Some(110));
        assert_eq!(data.speed, Reading::valid(62));
        assert_eq!(data.rpm, Reading::valid(2_000));
        assert_eq!(data.status, Status::Unavailable);
        sources.observe(0, speed(64, 120), Some(120)).unwrap();
        assert_eq!(
            sources.evaluate(Some(120)).sample.data.speed,
            Reading::valid(64)
        );
    }

    #[test]
    fn lost_clock_and_old_fallback_never_revalidate_old_samples() {
        let mut sources = Sources::new(SourceTimeouts::uniform([100, 1_000]));
        sources.observe(1, speed(40, 1), Some(1)).unwrap();
        sources.observe(0, speed(50, 5), Some(5)).unwrap();
        assert_eq!(
            sources.evaluate(Some(5)).sample.data.speed,
            Reading::valid(50)
        );
        sources
            .observe(
                0,
                Update {
                    speed: Some(Timed {
                        value: Reading::unavailable(0),
                        captured_at_ms: 6,
                    }),
                    ..Update::default()
                },
                Some(6),
            )
            .unwrap();
        assert_eq!(
            sources.evaluate(Some(6)).sample.data.speed.quality,
            Quality::Unavailable
        );
        sources.observe(1, speed(41, 7), Some(7)).unwrap();
        assert_eq!(
            sources.evaluate(Some(7)).sample.data.speed,
            Reading::valid(41)
        );
        let lost = sources.evaluate(None);
        assert!(lost.clock_error);
        assert_eq!(lost.sample.data.speed.quality, Quality::Unavailable);
        assert!(sources.evaluate(Some(6)).clock_error);
        assert_eq!(
            sources.evaluate(Some(7)).sample.data.speed.quality,
            Quality::Unavailable
        );
        sources.observe(1, speed(42, 8), Some(8)).unwrap();
        assert_eq!(
            sources.evaluate(Some(8)).sample.data.speed,
            Reading::valid(42)
        );
    }

    #[test]
    fn rejects_invalid_source_and_preserves_per_field_capture_quality() {
        let mut sources = Sources::new(SourceTimeouts::uniform([100]));
        assert_eq!(
            sources.observe(1, speed(60, 1), Some(1)),
            Err(Error::InvalidSource)
        );
        let clock = Clock {
            day: 11,
            month: 12,
            year: 2026,
            hour: 12,
            minute: 34,
            quality: Quality::Valid,
        };
        let update = Update {
            speed: speed(60, 10).speed,
            rpm: Some(Timed {
                value: Reading::valid(2_000),
                captured_at_ms: 11,
            }),
            clock: Some(Timed {
                value: clock,
                captured_at_ms: 8,
            }),
            ..Update::default()
        };
        assert_eq!(
            sources.observe(0, update, Some(10)).unwrap(),
            MergeResult {
                accepted: 2,
                rejected: 1
            }
        );
        let selected = sources.evaluate(Some(10));
        assert_eq!(selected.sample.data.speed, Reading::valid(60));
        assert_eq!(selected.sample.data.rpm.quality, Quality::Unavailable);
        assert_eq!(selected.sample.data.clock_quality, Quality::Valid);
        assert_eq!(selected.sample.captured_at_ms.clock, Some(8));
        assert_eq!(selected.next_deadline_ms, Some(108));
        let mut none = Sources::<0>::new(SourceTimeouts::uniform([]));
        assert_eq!(
            none.observe(0, speed(1, 0), Some(0)),
            Err(Error::InvalidSource)
        );
        assert!(!none.evaluate(Some(0)).clock_error);
    }

    #[test]
    fn clock_regression_after_partial_update_invalidates_every_field() {
        let mut sources = Sources::new(SourceTimeouts::uniform([100]));
        sources
            .observe(
                0,
                Update {
                    speed: speed(50, 10).speed,
                    rpm: Some(Timed {
                        value: Reading::valid(2_000),
                        captured_at_ms: 10,
                    }),
                    ..Update::default()
                },
                Some(10),
            )
            .unwrap();
        let initial = sources.evaluate(Some(10));
        assert_eq!(initial.sample.data.speed, Reading::valid(50));
        assert_eq!(initial.sample.data.rpm, Reading::valid(2_000));
        sources
            .observe(
                0,
                Update {
                    rpm: Some(Timed {
                        value: Reading::valid(2_100),
                        captured_at_ms: 20,
                    }),
                    ..Update::default()
                },
                Some(20),
            )
            .unwrap();
        let invalid = sources.evaluate(Some(15));
        assert!(invalid.clock_error);
        assert_eq!(invalid.sources, SourceIndices::default());
        assert_eq!(invalid.sample.data.speed.quality, Quality::Unavailable);
        assert_eq!(invalid.sample.data.rpm.quality, Quality::Unavailable);
        assert_eq!(invalid.next_deadline_ms, None);
        let recovered_clock = sources.evaluate(Some(20));
        assert!(!recovered_clock.clock_error);
        assert_eq!(
            recovered_clock.sample.data.speed.quality,
            Quality::Unavailable
        );
        sources.observe(0, speed(51, 21), Some(21)).unwrap();
        assert_eq!(
            sources.evaluate(Some(21)).sample.data.speed,
            Reading::valid(51)
        );
    }
}
