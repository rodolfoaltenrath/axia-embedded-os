//! Bounded per-field source selection and snapshot composition.
//!
//! All captures and evaluations use the same monotonic epoch. Producers must
//! synchronize access externally and wake the consumer on every update.
use crate::{
    aggregate::{Clock, MergeResult, Timed, Update},
    arbitrate::{Error, Selection, Selector, SourceState},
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
    /// Expiry of the selected speed, independent of other field deadlines.
    /// None also covers an unrepresentable deadline or no selected speed;
    /// check `sources.speed` to distinguish availability.
    pub speed_deadline_ms: Option<u64>,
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

/// Diagnostic state for every field from one source. These are cached
/// observations, not evidence of a physical sensor or its accuracy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceStates {
    pub speed: SourceState,
    pub rpm: SourceState,
    pub engine_temp: SourceState,
    pub voltage_tenths: SourceState,
    pub outside_temp: SourceState,
    pub distance_tenths: SourceState,
    pub elapsed_seconds: SourceState,
    pub average_tenths: SourceState,
    pub clock: SourceState,
    pub status: SourceState,
    /// An observed clock failure still has to be reported by `evaluate`.
    /// Per-field eligibility cannot override that pending invalid snapshot.
    pub pending_clock_error: bool,
}

/// Fields an application requires for its own health policy. These flags do
/// not define which sensors are appropriate for a particular device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RequiredFields(u16);
impl RequiredFields {
    pub const SPEED: Self = Self(1 << 0);
    pub const RPM: Self = Self(1 << 1);
    pub const ENGINE_TEMP: Self = Self(1 << 2);
    pub const VOLTAGE: Self = Self(1 << 3);
    pub const OUTSIDE_TEMP: Self = Self(1 << 4);
    pub const DISTANCE: Self = Self(1 << 5);
    pub const ELAPSED: Self = Self(1 << 6);
    pub const AVERAGE: Self = Self(1 << 7);
    pub const CLOCK: Self = Self(1 << 8);
    pub const STATUS: Self = Self(1 << 9);
    pub const ALL: Self = Self((1 << 10) - 1);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl Evaluation {
    /// Return the required fields for which no eligible source was selected.
    /// A selected warning status is still present: this checks availability,
    /// not the meaning or plausibility of a selected value. Reevaluate after
    /// updates and at `next_deadline_ms` before relying on the result.
    pub fn missing_required(&self, required: RequiredFields) -> RequiredFields {
        let fields = [
            self.sources.speed,
            self.sources.rpm,
            self.sources.engine_temp,
            self.sources.voltage_tenths,
            self.sources.outside_temp,
            self.sources.distance_tenths,
            self.sources.elapsed_seconds,
            self.sources.average_tenths,
            self.sources.clock,
            self.sources.status,
        ];
        let mut missing = 0;
        for (index, source) in fields.iter().enumerate() {
            if source.is_none() {
                missing |= 1 << index;
            }
        }
        RequiredFields(required.0 & missing)
    }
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
    pending_clock_error: bool,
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
            pending_clock_error: false,
        }
    }

    /// Inspect one source at the last observed time without changing state.
    /// Evaluate after each update and at deadlines before using the result;
    /// the states do not advance the clock or prove the age of a measurement.
    pub fn source_states(&self, source: usize) -> Result<SourceStates, Error> {
        Ok(SourceStates {
            speed: self.speed.source_state(source)?,
            rpm: self.rpm.source_state(source)?,
            engine_temp: self.engine_temp.source_state(source)?,
            voltage_tenths: self.voltage_tenths.source_state(source)?,
            outside_temp: self.outside_temp.source_state(source)?,
            distance_tenths: self.distance_tenths.source_state(source)?,
            elapsed_seconds: self.elapsed_seconds.source_state(source)?,
            average_tenths: self.average_tenths.source_state(source)?,
            clock: self.clock.source_state(source)?,
            status: self.status.source_state(source)?,
            pending_clock_error: self.pending_clock_error,
        })
    }

    /// Adopt a separately established clock epoch. All field captures,
    /// selection history and pending clock failures are discarded; per-source
    /// age limits are retained. The caller must first discard queued old-epoch
    /// messages and coordinate the kernel and all other clock consumers.
    pub fn begin_clock_epoch(&mut self) {
        self.speed.begin_clock_epoch();
        self.rpm.begin_clock_epoch();
        self.engine_temp.begin_clock_epoch();
        self.voltage_tenths.begin_clock_epoch();
        self.outside_temp.begin_clock_epoch();
        self.distance_tenths.begin_clock_epoch();
        self.elapsed_seconds.begin_clock_epoch();
        self.average_tenths.begin_clock_epoch();
        self.clock.begin_clock_epoch();
        self.status.begin_clock_epoch();
        self.pending_clock_error = false;
    }

    /// Publish a partial source update. Each populated field is independently
    /// accepted or rejected; invalid source indexes do not change field data.
    /// A conflicting duplicate is rejected but invalidates that source's field.
    /// An impossible valid calendar is marked invalid before source selection.
    /// A missing or regressing clock rejects the populated fields and
    /// invalidates cached captures across all fields, even for an empty update.
    /// The next evaluation reports the clock failure even if time recovers
    /// before then; updates in between cannot hide that failure. Clock failures
    /// are recorded even for invalid source indexes, which still return
    /// `InvalidSource`; a valid clock observation also advances the high-water
    /// mark regardless of the source index.
    /// Always evaluate after an update, even if all fields were rejected.
    pub fn observe(
        &mut self,
        source: usize,
        update: Update,
        now_ms: Option<u64>,
    ) -> Result<MergeResult, Error> {
        // Advance all fields together: an invalid time on a partial update
        // must invalidate even fields absent from that update.
        let mut clock_ok = true;
        macro_rules! check_clock {
            ($($field:ident),+ $(,)?) => {
                $(clock_ok &= self.$field.check_clock(now_ms).is_ok();)+
            };
        }
        check_clock!(
            speed,
            rpm,
            engine_temp,
            voltage_tenths,
            outside_temp,
            distance_tenths,
            elapsed_seconds,
            average_tenths,
            clock,
            status
        );
        if !clock_ok {
            self.invalidate_clock();
            self.pending_clock_error = true;
        }
        if source >= N {
            return Err(Error::InvalidSource);
        }
        let mut result = MergeResult::default();
        macro_rules! put {
            ($field:ident, $item:expr) => {
                if let Some(item) = $item {
                    if clock_ok && self.$field.observe(source, item, now_ms).is_ok() {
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
            update.clock.map(|mut item| {
                let c = &mut item.value;
                if c.quality == Quality::Valid
                    && !crate::valid_calendar(c.day, c.month, c.year, c.hour, c.minute)
                {
                    c.quality = Quality::Invalid;
                }
                Timed {
                    value: Reading {
                        value: *c,
                        quality: c.quality,
                    },
                    captured_at_ms: item.captured_at_ms,
                }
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
        let mut speed_deadline = None;
        let mut clock_error = core::mem::take(&mut self.pending_clock_error);
        let mut sources = SourceIndices::default();
        macro_rules! select {
            ($selector:ident, $apply:expr $(, $record:expr)?) => {
                match self.$selector.select(now_ms) {
                    Ok(Selection::Reading {
                        source,
                        reading,
                        deadline_ms,
                        ..
                    }) => {
                        sources.$selector = Some(source);
                        $apply(&mut sample, reading);
                        $( $record(deadline_ms); )?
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
        select!(
            speed,
            |sample: &mut Sample, reading: Timed<_>| {
                sample.data.speed = reading.value;
                sample.captured_at_ms.speed = Some(reading.captured_at_ms);
            },
            |value| speed_deadline = value
        );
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
                speed_deadline_ms: None,
                clock_error: true,
            };
        }
        Evaluation {
            sample,
            sources,
            next_deadline_ms: deadline,
            speed_deadline_ms: speed_deadline,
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
    fn diagnostics_track_each_field_and_pending_clock_failure() {
        let mut sources = Sources::new(SourceTimeouts::uniform([10, 100]));
        assert_eq!(sources.source_states(2), Err(Error::InvalidSource));
        sources
            .observe(
                0,
                Update {
                    speed: speed(40, 10).speed,
                    rpm: Some(Timed {
                        value: Reading::valid(1000),
                        captured_at_ms: 10,
                    }),
                    ..Update::default()
                },
                Some(10),
            )
            .unwrap();
        sources.observe(1, speed(30, 11), Some(11)).unwrap();
        sources.evaluate(Some(11));
        let primary = sources.source_states(0).unwrap();
        assert_eq!(primary.speed, SourceState::Selected);
        assert_eq!(primary.rpm, SourceState::Selected);
        assert_eq!(primary.clock, SourceState::NeverObserved);
        assert_eq!(
            sources.source_states(1).unwrap().speed,
            SourceState::Eligible
        );
        sources.evaluate(Some(20));
        assert_eq!(
            sources.source_states(0).unwrap().speed,
            SourceState::Expired
        );
        assert_eq!(
            sources.source_states(1).unwrap().speed,
            SourceState::Selected
        );
        sources.observe(0, Update::default(), None).unwrap();
        assert!(sources.source_states(0).unwrap().pending_clock_error);
        assert_eq!(
            sources.source_states(1).unwrap().speed,
            SourceState::InvalidatedByClock
        );
        sources.observe(1, speed(31, 21), Some(21)).unwrap();
        let before_evaluation = sources.source_states(1).unwrap();
        assert!(before_evaluation.pending_clock_error);
        assert_eq!(before_evaluation.speed, SourceState::Eligible);
        let unavailable = sources.evaluate(Some(21));
        assert_eq!(unavailable.sample.data.speed.quality, Quality::Unavailable);
        let after_evaluation = sources.source_states(1).unwrap();
        assert!(!after_evaluation.pending_clock_error);
        assert_eq!(after_evaluation.speed, SourceState::InvalidatedByClock);
        sources.begin_clock_epoch();
        assert_eq!(
            sources.source_states(1).unwrap().speed,
            SourceState::NeverObserved
        );
    }

    #[test]
    fn speed_deadline_is_independent_and_follows_failover_and_clock_faults() {
        let mut timeouts = SourceTimeouts::uniform([10, 20]);
        timeouts.rpm = [3, 20];
        let mut sources = Sources::new(timeouts);
        sources
            .observe(
                0,
                Update {
                    speed: speed(60, 0).speed,
                    rpm: Some(Timed {
                        value: Reading::valid(2000),
                        captured_at_ms: 0,
                    }),
                    ..Update::default()
                },
                Some(0),
            )
            .unwrap();
        sources.observe(1, speed(50, 1), Some(1)).unwrap();
        let selected = sources.evaluate(Some(1));
        assert_eq!(selected.sources.speed, Some(0));
        assert_eq!(selected.next_deadline_ms, Some(3));
        assert_eq!(selected.speed_deadline_ms, Some(10));
        let fallback = sources.evaluate(Some(10));
        assert_eq!(fallback.sources.speed, Some(1));
        assert_eq!(fallback.speed_deadline_ms, Some(21));
        assert_eq!(sources.evaluate(Some(21)).speed_deadline_ms, None);
        assert_eq!(sources.evaluate(None).speed_deadline_ms, None);

        let mut near_limit = Sources::new(SourceTimeouts::uniform([10]));
        near_limit
            .observe(0, speed(1, u64::MAX - 2), Some(u64::MAX - 2))
            .unwrap();
        let selected = near_limit.evaluate(Some(u64::MAX - 1));
        assert_eq!(selected.sources.speed, Some(0));
        assert_eq!(selected.speed_deadline_ms, None);
    }

    #[test]
    fn selected_speed_deadline_prevents_trip_from_bridging_a_missed_expiry() {
        use crate::trip::Trip;
        let mut timeouts = SourceTimeouts::uniform([1_000]);
        timeouts.rpm = [100];
        let mut sources = Sources::new(timeouts);
        sources
            .observe(
                0,
                Update {
                    speed: speed(36, 0).speed,
                    rpm: Some(Timed {
                        value: Reading::valid(2_000),
                        captured_at_ms: 0,
                    }),
                    ..Update::default()
                },
                Some(0),
            )
            .unwrap();
        let selected = sources.evaluate(Some(0));
        let mut trip = Trip::new(10_000);
        trip.observe_until(0, selected.sample.data.speed, selected.speed_deadline_ms)
            .unwrap();
        // An unrelated field expires first and must not truncate speed validity.
        let selected = sources.evaluate(Some(500));
        trip.observe_until(500, selected.sample.data.speed, selected.speed_deadline_ms)
            .unwrap();
        assert_eq!(trip.snapshot().distance_mm, 5_000);
        assert!(trip.snapshot().complete);
        // A new reading cannot retroactively fill an unobserved expiry.
        sources.observe(0, speed(36, 1_500), Some(1_500)).unwrap();
        let selected = sources.evaluate(Some(1_500));
        trip.observe_until(
            1_500,
            selected.sample.data.speed,
            selected.speed_deadline_ms,
        )
        .unwrap();
        assert_eq!(trip.snapshot().distance_mm, 5_000);
        assert_eq!(trip.snapshot().elapsed_ms, 1_500);
        assert!(!trip.snapshot().complete);
    }

    #[test]
    fn new_epoch_clears_all_fields_and_keeps_source_policies() {
        let mut timeouts = SourceTimeouts::uniform([3, 10]);
        timeouts.rpm = [8, 20];
        let mut sources = Sources::new(timeouts);
        sources
            .observe(
                0,
                Update {
                    speed: speed(60, 100).speed,
                    rpm: Some(Timed {
                        value: Reading::valid(2000),
                        captured_at_ms: 100,
                    }),
                    ..Update::default()
                },
                Some(100),
            )
            .unwrap();
        sources.observe(1, speed(50, 101), Some(101)).unwrap();
        assert_eq!(
            sources.evaluate(Some(101)).sample.data.speed,
            Reading::valid(60)
        );
        sources.observe(0, Update::default(), None).unwrap();
        sources.begin_clock_epoch();
        let empty = sources.evaluate(Some(0));
        assert!(!empty.clock_error);
        assert_eq!(empty.sample.data.speed.quality, Quality::Unavailable);
        assert_eq!(empty.sample.data.rpm.quality, Quality::Unavailable);
        assert_eq!(empty.next_deadline_ms, None);
        sources
            .observe(
                0,
                Update {
                    speed: speed(61, 1).speed,
                    rpm: Some(Timed {
                        value: Reading::valid(2100),
                        captured_at_ms: 1,
                    }),
                    ..Update::default()
                },
                Some(1),
            )
            .unwrap();
        sources.observe(1, speed(51, 2), Some(2)).unwrap();
        let initial = sources.evaluate(Some(2));
        assert_eq!(initial.sources.speed, Some(0));
        assert_eq!(initial.next_deadline_ms, Some(4));
        let fallback = sources.evaluate(Some(4));
        assert_eq!(fallback.sources.speed, Some(1));
        assert_eq!(fallback.sources.rpm, Some(0));
        assert_eq!(fallback.next_deadline_ms, Some(9));
        assert_eq!(
            sources.evaluate(Some(9)).sample.data.rpm.quality,
            Quality::Unavailable
        );
    }

    #[test]
    fn invalid_source_cannot_hide_clock_failure_from_the_next_snapshot() {
        for bad_time in [None, Some(9)] {
            let mut sources = Sources::new(SourceTimeouts::uniform([100, 100]));
            sources.observe(0, speed(60, 10), Some(10)).unwrap();
            sources.observe(1, speed(50, 10), Some(10)).unwrap();
            assert_eq!(
                sources.evaluate(Some(10)).sample.data.speed,
                Reading::valid(60)
            );
            assert_eq!(
                sources.observe(2, Update::default(), bad_time),
                Err(Error::InvalidSource)
            );
            // Even fresh updates arriving before evaluation cannot erase the
            // report; the application must see the unavailable snapshot.
            sources.observe(0, speed(61, 11), Some(11)).unwrap();
            let failed = sources.evaluate(Some(11));
            assert!(failed.clock_error);
            assert_eq!(failed.sample.data.speed.quality, Quality::Unavailable);
            assert_eq!(failed.sources.speed, None);
            assert_eq!(
                sources.evaluate(Some(11)).sample.data.speed.quality,
                Quality::Unavailable
            );
            sources.observe(1, speed(51, 12), Some(12)).unwrap();
            assert_eq!(
                sources.evaluate(Some(12)).sample.data.speed,
                Reading::valid(51)
            );
        }
        let mut sources = Sources::new(SourceTimeouts::uniform([100]));
        sources.observe(0, speed(60, 10), Some(10)).unwrap();
        assert_eq!(
            sources.observe(1, Update::default(), Some(20)),
            Err(Error::InvalidSource)
        );
        assert!(sources.evaluate(Some(19)).clock_error);
    }

    #[test]
    fn required_fields_report_absence_failover_expiry_and_clock_failure() {
        let required = RequiredFields::SPEED
            .union(RequiredFields::RPM)
            .union(RequiredFields::STATUS);
        let mut sources = Sources::new(SourceTimeouts::uniform([10, 20]));
        let empty = sources.evaluate(Some(0));
        assert_eq!(
            empty.missing_required(RequiredFields::ALL),
            RequiredFields::ALL
        );
        assert!(empty.missing_required(RequiredFields::default()).is_empty());
        sources
            .observe(
                0,
                Update {
                    speed: speed(60, 1).speed,
                    rpm: Some(Timed {
                        value: Reading::valid(2_000),
                        captured_at_ms: 1,
                    }),
                    status: Some(Timed {
                        value: Status::Warning,
                        captured_at_ms: 1,
                    }),
                    ..Update::default()
                },
                Some(1),
            )
            .unwrap();
        assert!(sources
            .evaluate(Some(1))
            .missing_required(required)
            .is_empty());
        sources.observe(1, speed(62, 2), Some(2)).unwrap();
        let expired = sources.evaluate(Some(11));
        assert_eq!(expired.sources.speed, Some(1));
        assert_eq!(
            expired.missing_required(required),
            RequiredFields::RPM.union(RequiredFields::STATUS)
        );
        let missing = sources.evaluate(Some(22)).missing_required(required);
        assert_eq!(missing, required);
        assert!(missing.contains(RequiredFields::SPEED));
        assert!(!missing.contains(RequiredFields::CLOCK));
        assert_eq!(sources.evaluate(None).missing_required(required), required);
        sources.observe(0, speed(65, 23), Some(23)).unwrap();
        assert_eq!(
            sources.evaluate(Some(23)).missing_required(required),
            RequiredFields::RPM.union(RequiredFields::STATUS)
        );
    }

    #[test]
    fn invalid_calendar_uses_newer_backup_and_primary_recovers_on_new_capture() {
        let clock = |day, month, year, time| Update {
            clock: Some(Timed {
                value: Clock {
                    day,
                    month,
                    year,
                    hour: 12,
                    minute: 34,
                    quality: Quality::Valid,
                },
                captured_at_ms: time,
            }),
            ..Update::default()
        };
        let mut sources = Sources::new(SourceTimeouts::uniform([100, 100]));
        sources
            .observe(0, clock(28, 2, 2025, 10), Some(10))
            .unwrap();
        let first = sources.evaluate(Some(10));
        assert_eq!(first.sources.clock, Some(0));
        sources
            .observe(1, clock(29, 2, 2024, 11), Some(11))
            .unwrap();
        // February 29 in a common year is impossible; the backup was captured
        // after the previously published clock and is eligible for selection.
        sources
            .observe(0, clock(29, 2, 2025, 12), Some(12))
            .unwrap();
        let fallback = sources.evaluate(Some(12));
        assert_eq!(fallback.sources.clock, Some(1));
        assert_eq!(fallback.sample.captured_at_ms.clock, Some(11));
        assert_eq!(fallback.sample.data.clock_quality, Quality::Valid);
        assert_eq!(
            (fallback.sample.data.day, fallback.sample.data.year),
            (29, 2024)
        );
        let mut freshness = Freshness::new(100);
        freshness.observe(first.sample);
        freshness.update(Some(10));
        freshness.observe(fallback.sample);
        assert_eq!(freshness.update(Some(12)).clock_quality, Quality::Valid);
        // Correcting a capture without a new timestamp cannot rehabilitate it.
        sources
            .observe(0, clock(28, 2, 2025, 12), Some(12))
            .unwrap();
        assert_eq!(sources.evaluate(Some(12)).sources.clock, Some(1));
        sources.observe(0, clock(1, 3, 2025, 13), Some(13)).unwrap();
        let recovered = sources.evaluate(Some(13));
        assert_eq!(recovered.sources.clock, Some(0));
        assert_eq!(recovered.sample.captured_at_ms.clock, Some(13));
        freshness.observe(recovered.sample);
        assert_eq!(freshness.update(Some(13)).clock_quality, Quality::Valid);
        assert_eq!(
            (
                freshness.update(Some(13)).month,
                freshness.update(Some(13)).day
            ),
            (3, 1)
        );
    }

    #[test]
    fn impossible_calendar_does_not_displace_newer_published_clock_with_old_backup() {
        let mut sources = Sources::new(SourceTimeouts::uniform([100, 100]));
        let clock = |day, time| Update {
            clock: Some(Timed {
                value: Clock {
                    day,
                    month: 4,
                    year: 2026,
                    hour: 0,
                    minute: 0,
                    quality: Quality::Valid,
                },
                captured_at_ms: time,
            }),
            ..Update::default()
        };
        sources.observe(1, clock(1, 1), Some(1)).unwrap();
        sources.observe(0, clock(2, 5), Some(5)).unwrap();
        assert_eq!(sources.evaluate(Some(5)).sources.clock, Some(0));
        sources.observe(0, clock(31, 6), Some(6)).unwrap();
        let lost = sources.evaluate(Some(6));
        assert_eq!(lost.sources.clock, None);
        assert_eq!(lost.sample.data.clock_quality, Quality::Unavailable);
        assert_eq!(lost.sample.captured_at_ms.clock, None);
        sources.observe(1, clock(3, 7), Some(7)).unwrap();
        assert_eq!(sources.evaluate(Some(7)).sources.clock, Some(1));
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

    #[test]
    fn missing_clock_on_partial_update_invalidates_all_pending_fields() {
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
        let rejected = sources.observe(0, speed(51, 11), None).unwrap();
        assert_eq!((rejected.accepted, rejected.rejected), (0, 1));
        sources.observe(0, speed(52, 12), Some(12)).unwrap();
        let lost = sources.evaluate(Some(12));
        assert!(lost.clock_error);
        assert_eq!(lost.sample.data.speed.quality, Quality::Unavailable);
        assert_eq!(lost.sample.data.rpm.quality, Quality::Unavailable);
        let still_lost = sources.evaluate(Some(12));
        assert!(!still_lost.clock_error);
        assert_eq!(still_lost.sample.data.speed.quality, Quality::Unavailable);
        sources.observe(0, speed(53, 13), Some(13)).unwrap();
        let recovered = sources.evaluate(Some(13));
        assert_eq!(recovered.sample.data.speed, Reading::valid(53));
        assert_eq!(recovered.sample.data.rpm.quality, Quality::Unavailable);
    }

    #[test]
    fn regression_on_empty_update_is_reported_after_clock_recovers() {
        let mut sources = Sources::new(SourceTimeouts::uniform([100]));
        sources.observe(0, speed(50, 10), Some(10)).unwrap();
        assert_eq!(
            sources.evaluate(Some(10)).sample.data.speed,
            Reading::valid(50)
        );
        assert_eq!(
            sources.observe(0, Update::default(), Some(9)).unwrap(),
            MergeResult::default()
        );
        assert!(sources.evaluate(Some(10)).clock_error);
        assert_eq!(
            sources.evaluate(Some(10)).sample.data.speed.quality,
            Quality::Unavailable
        );
        sources.observe(0, speed(51, 11), Some(11)).unwrap();
        assert_eq!(
            sources.evaluate(Some(11)).sample.data.speed,
            Reading::valid(51)
        );
    }
}
