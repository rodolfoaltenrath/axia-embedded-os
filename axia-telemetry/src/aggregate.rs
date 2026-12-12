//! Merge independently captured updates without refreshing unrelated fields.
//!
//! All timestamps must use the same monotonic clock as the receiving platform.
//! The caller owns source arbitration if multiple sources publish one field.
use crate::{CaptureTimes, Quality, Reading, Sample, Status, Telemetry};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timed<T> {
    pub value: T,
    pub captured_at_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    pub day: u8,
    pub month: u8,
    pub year: u16,
    pub hour: u8,
    pub minute: u8,
    pub quality: Quality,
}

/// Only populated fields are updated; `Unavailable` is itself a reading.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Update {
    pub speed: Option<Timed<Reading<u16>>>,
    pub rpm: Option<Timed<Reading<u16>>>,
    pub engine_temp: Option<Timed<Reading<i16>>>,
    pub voltage_tenths: Option<Timed<Reading<u16>>>,
    pub outside_temp: Option<Timed<Reading<i16>>>,
    pub distance_tenths: Option<Timed<Reading<u32>>>,
    pub elapsed_seconds: Option<Timed<Reading<u32>>>,
    pub average_tenths: Option<Timed<Reading<u16>>>,
    pub clock: Option<Timed<Clock>>,
    pub status: Option<Timed<Status>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MergeResult {
    pub accepted: u8,
    pub rejected: u8,
}

/// Holds the latest accepted value and original capture time for each field.
/// Freshness and expiration remain the responsibility of `Freshness`.
#[derive(Default)]
pub struct Aggregator {
    data: Telemetry,
    captured_at_ms: CaptureTimes,
    last_now_ms: Option<u64>,
    pending_clock_error: bool,
}

/// A complete aggregate and whether a clock failure occurred since the last
/// snapshot. The caller must deliver the sample even when the flag is set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub sample: Sample,
    pub clock_error: bool,
}

impl Aggregator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Discard all captured fields and pending clock errors when the caller
    /// establishes a new clock epoch. Old messages must be drained and other
    /// clock consumers coordinated before accepting fresh captures.
    pub fn begin_clock_epoch(&mut self) {
        *self = Self::new();
    }

    /// Reject missing/regressing clocks, future times and duplicate or older
    /// captures. A conflicting duplicate invalidates the affected field until
    /// a newer capture; older or identical duplicates leave it unchanged.
    /// A clock failure invalidates all fields and is reported by the next
    /// snapshot, even if the clock recovers before it is taken.
    pub fn merge(&mut self, update: Update, now_ms: Option<u64>) -> MergeResult {
        let usable_now = match (self.last_now_ms, now_ms) {
            (_, None) => None,
            (Some(last), Some(now)) if now < last => None,
            (_, Some(now)) => {
                self.last_now_ms = Some(now);
                Some(now)
            }
        };
        if usable_now.is_none() {
            self.invalidate();
            self.pending_clock_error = true;
        }
        let mut result = MergeResult::default();
        fn accept<T>(item: &Timed<T>, old: Option<u64>, now: Option<u64>) -> bool {
            matches!(now, Some(now) if item.captured_at_ms <= now)
                && old.is_none_or(|old| item.captured_at_ms > old)
        }
        fn duplicate_conflict<T: PartialEq>(
            item: &Timed<T>,
            old: Option<u64>,
            now: Option<u64>,
            value: &T,
        ) -> bool {
            matches!(now, Some(now) if item.captured_at_ms <= now)
                && old == Some(item.captured_at_ms)
                && item.value != *value
        }
        macro_rules! field {
            ($field:ident) => {
                if let Some(item) = update.$field {
                    if accept(&item, self.captured_at_ms.$field, usable_now) {
                        self.data.$field = item.value;
                        self.captured_at_ms.$field = Some(item.captured_at_ms);
                        result.accepted += 1;
                    } else {
                        if duplicate_conflict(
                            &item,
                            self.captured_at_ms.$field,
                            usable_now,
                            &self.data.$field,
                        ) {
                            self.data.$field.quality = Quality::Invalid;
                        }
                        result.rejected += 1;
                    }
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
        if let Some(item) = update.status {
            if accept(&item, self.captured_at_ms.status, usable_now) {
                self.data.status = item.value;
                self.captured_at_ms.status = Some(item.captured_at_ms);
                result.accepted += 1;
            } else {
                if duplicate_conflict(
                    &item,
                    self.captured_at_ms.status,
                    usable_now,
                    &self.data.status,
                ) {
                    self.data.status = Status::Unavailable;
                }
                result.rejected += 1;
            }
        }
        if let Some(item) = update.clock {
            if accept(&item, self.captured_at_ms.clock, usable_now) {
                self.data.day = item.value.day;
                self.data.month = item.value.month;
                self.data.year = item.value.year;
                self.data.hour = item.value.hour;
                self.data.minute = item.value.minute;
                self.data.clock_quality = item.value.quality;
                self.captured_at_ms.clock = Some(item.captured_at_ms);
                result.accepted += 1;
            } else {
                let previous = Clock {
                    day: self.data.day,
                    month: self.data.month,
                    year: self.data.year,
                    hour: self.data.hour,
                    minute: self.data.minute,
                    quality: self.data.clock_quality,
                };
                if duplicate_conflict(&item, self.captured_at_ms.clock, usable_now, &previous) {
                    self.data.clock_quality = Quality::Invalid;
                }
                result.rejected += 1;
            }
        }
        result
    }

    fn invalidate(&mut self) {
        self.data.speed.quality = Quality::Unavailable;
        self.data.rpm.quality = Quality::Unavailable;
        self.data.engine_temp.quality = Quality::Unavailable;
        self.data.voltage_tenths.quality = Quality::Unavailable;
        self.data.outside_temp.quality = Quality::Unavailable;
        self.data.distance_tenths.quality = Quality::Unavailable;
        self.data.elapsed_seconds.quality = Quality::Unavailable;
        self.data.average_tenths.quality = Quality::Unavailable;
        self.data.clock_quality = Quality::Unavailable;
        self.data.status = Status::Unavailable;
    }

    /// Consume a pending fault and return the complete aggregate. If a clock
    /// failure is pending, intervening captures are invalidated as well; new
    /// captures are required after this snapshot. Callers must serialize access.
    pub fn evaluate(&mut self) -> Snapshot {
        let clock_error = core::mem::take(&mut self.pending_clock_error);
        if clock_error {
            self.invalidate();
        }
        Snapshot {
            sample: Sample {
                data: self.data,
                captured_at_ms: self.captured_at_ms,
            },
            clock_error,
        }
    }

    /// Convenience form for callers that only need the complete sample.
    pub fn snapshot(&mut self) -> Sample {
        self.evaluate().sample
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Freshness;

    fn at<T>(value: T, captured_at_ms: u64) -> Option<Timed<T>> {
        Some(Timed {
            value,
            captured_at_ms,
        })
    }

    #[test]
    fn new_epoch_discards_all_fields_and_pending_clock_failure() {
        let mut aggregate = Aggregator::new();
        aggregate.merge(
            Update {
                speed: at(Reading::valid(50), 100),
                rpm: at(Reading::valid(2000), 100),
                ..Update::default()
            },
            Some(100),
        );
        aggregate.merge(Update::default(), None);
        aggregate.begin_clock_epoch();
        let empty = aggregate.evaluate();
        assert!(!empty.clock_error);
        assert_eq!(empty.sample.data.speed.quality, Quality::Unavailable);
        assert_eq!(empty.sample.data.rpm.quality, Quality::Unavailable);
        assert_eq!(empty.sample.captured_at_ms.speed, None);
        assert_eq!(
            aggregate
                .merge(
                    Update {
                        speed: at(Reading::valid(45), 1),
                        ..Update::default()
                    },
                    Some(1)
                )
                .accepted,
            1
        );
        let fresh = aggregate.evaluate();
        assert_eq!(fresh.sample.data.speed, Reading::valid(45));
        assert_eq!(fresh.sample.data.rpm.quality, Quality::Unavailable);
    }

    #[test]
    fn independent_sources_preserve_other_values_and_expire_independently() {
        let mut aggregate = Aggregator::new();
        let mut freshness = Freshness::new(1_000);
        assert_eq!(
            aggregate.merge(
                Update {
                    speed: at(Reading::valid(40), 100),
                    ..Update::default()
                },
                Some(100)
            ),
            MergeResult {
                accepted: 1,
                rejected: 0
            }
        );
        assert_eq!(
            aggregate
                .merge(
                    Update {
                        rpm: at(Reading::valid(2_000), 800),
                        ..Update::default()
                    },
                    Some(800)
                )
                .accepted,
            1
        );
        let sample = aggregate.snapshot();
        assert_eq!(sample.captured_at_ms.speed, Some(100));
        assert_eq!(sample.captured_at_ms.rpm, Some(800));
        freshness.observe(sample);
        let first = freshness.update(Some(800));
        assert_eq!(first.speed, Reading::valid(40));
        assert_eq!(first.rpm, Reading::valid(2_000));
        assert_eq!(freshness.deadline_ms(), Some(1_100));
        assert_eq!(freshness.update(Some(1_100)).speed.quality, Quality::Stale);
        aggregate.merge(
            Update {
                rpm: at(Reading::valid(2_100), 1_200),
                ..Update::default()
            },
            Some(1_200),
        );
        freshness.observe(aggregate.snapshot());
        let next = freshness.update(Some(1_200));
        assert_eq!(next.speed.quality, Quality::Stale);
        assert_eq!(next.rpm, Reading::valid(2_100));
        assert_eq!(freshness.deadline_ms(), Some(2_200));
    }

    #[test]
    fn rejects_old_duplicate_and_future_without_poisoning_state() {
        let mut aggregate = Aggregator::new();
        aggregate.merge(
            Update {
                speed: at(Reading::valid(50), 100),
                ..Update::default()
            },
            Some(100),
        );
        for (value, capture, now) in [
            (99, 99, Some(101)),
            (50, 100, Some(102)),
            (99, 200, Some(103)),
        ] {
            let result = aggregate.merge(
                Update {
                    speed: at(Reading::valid(value), capture),
                    ..Update::default()
                },
                now,
            );
            assert_eq!(
                result,
                MergeResult {
                    accepted: 0,
                    rejected: 1
                }
            );
            assert_eq!(aggregate.snapshot().data.speed, Reading::valid(50));
        }
        assert_eq!(
            aggregate
                .merge(
                    Update {
                        speed: at(Reading::valid(51), 104),
                        ..Update::default()
                    },
                    Some(104)
                )
                .accepted,
            1
        );
        assert_eq!(aggregate.snapshot().data.speed, Reading::valid(51));
    }

    #[test]
    fn clock_failure_is_reported_after_intervening_updates_and_requires_new_captures() {
        let mut aggregate = Aggregator::new();
        aggregate.merge(
            Update {
                speed: at(Reading::valid(50), 10),
                rpm: at(Reading::valid(2000), 10),
                status: at(Status::Normal, 10),
                ..Update::default()
            },
            Some(10),
        );
        assert_eq!(aggregate.snapshot().data.speed, Reading::valid(50));
        assert_eq!(
            aggregate.merge(Update::default(), None),
            MergeResult::default()
        );
        assert_eq!(
            aggregate
                .merge(
                    Update {
                        speed: at(Reading::valid(51), 11),
                        ..Update::default()
                    },
                    Some(11)
                )
                .accepted,
            1
        );
        let failed = aggregate.evaluate();
        assert!(failed.clock_error);
        assert_eq!(failed.sample.data.speed.quality, Quality::Unavailable);
        assert_eq!(failed.sample.data.rpm.quality, Quality::Unavailable);
        assert_eq!(failed.sample.data.status, Status::Unavailable);
        assert_eq!(failed.sample.captured_at_ms.speed, Some(11));
        assert!(!aggregate.evaluate().clock_error);
        assert_eq!(
            aggregate
                .merge(
                    Update {
                        speed: at(Reading::valid(51), 11),
                        ..Update::default()
                    },
                    Some(11)
                )
                .rejected,
            1
        );
        assert_ne!(aggregate.snapshot().data.speed.quality, Quality::Valid);
        aggregate.merge(
            Update {
                speed: at(Reading::valid(52), 12),
                ..Update::default()
            },
            Some(12),
        );
        assert_eq!(aggregate.snapshot().data.speed, Reading::valid(52));
        assert_eq!(
            aggregate.merge(Update::default(), Some(11)),
            MergeResult::default()
        );
        assert!(aggregate.evaluate().clock_error);
        assert_eq!(
            aggregate.snapshot().data.speed.quality,
            Quality::Unavailable
        );
    }

    #[test]
    fn updates_failures_and_clock_as_atomic_fields() {
        let mut aggregate = Aggregator::new();
        let clock = Clock {
            day: 10,
            month: 12,
            year: 2026,
            hour: 15,
            minute: 21,
            quality: Quality::Valid,
        };
        let result = aggregate.merge(
            Update {
                speed: at(Reading::valid(60), 1),
                clock: at(clock, 1),
                status: at(Status::Normal, 1),
                ..Update::default()
            },
            Some(1),
        );
        assert_eq!(result.accepted, 3);
        aggregate.merge(
            Update {
                speed: at(Reading::unavailable(0), 2),
                status: at(Status::Unavailable, 2),
                ..Update::default()
            },
            Some(2),
        );
        let sample = aggregate.snapshot();
        assert_eq!(sample.data.speed.quality, Quality::Unavailable);
        assert_eq!(sample.data.status, Status::Unavailable);
        assert_eq!(
            (sample.data.day, sample.data.hour, sample.data.minute),
            (10, 15, 21)
        );
        assert_eq!(sample.captured_at_ms.clock, Some(1));
    }

    #[test]
    fn conflicting_duplicates_invalidate_each_field_until_newer_capture() {
        let clock = Clock {
            day: 11,
            month: 12,
            year: 2026,
            hour: 12,
            minute: 0,
            quality: Quality::Valid,
        };
        let mut aggregate = Aggregator::new();
        let original = Update {
            speed: at(Reading::valid(60), 10),
            rpm: at(Reading::valid(1000), 10),
            clock: at(clock, 10),
            status: at(Status::Normal, 10),
            ..Update::default()
        };
        assert_eq!(aggregate.merge(original, Some(10)).accepted, 4);
        assert_eq!(aggregate.merge(original, Some(10)).rejected, 4);
        assert_eq!(aggregate.snapshot().data.speed, Reading::valid(60));
        let mut changed_clock = clock;
        changed_clock.minute = 1;
        let conflict = Update {
            speed: at(Reading::valid(500), 10),
            clock: at(changed_clock, 10),
            status: at(Status::Warning, 10),
            ..Update::default()
        };
        assert_eq!(aggregate.merge(conflict, Some(10)).rejected, 3);
        let invalid = aggregate.snapshot();
        assert_eq!(invalid.data.speed.quality, Quality::Invalid);
        assert_eq!(invalid.data.rpm, Reading::valid(1000));
        assert_eq!(invalid.data.clock_quality, Quality::Invalid);
        assert_eq!(invalid.data.status, Status::Unavailable);
        aggregate.merge(original, Some(10));
        assert_eq!(aggregate.snapshot().data.speed.quality, Quality::Invalid);
        assert_eq!(aggregate.snapshot().data.clock_quality, Quality::Invalid);
        assert_eq!(aggregate.snapshot().data.status, Status::Unavailable);
        let fresh = Update {
            speed: at(Reading::valid(61), 11),
            clock: at(clock, 11),
            status: at(Status::Normal, 11),
            ..Update::default()
        };
        assert_eq!(aggregate.merge(fresh, Some(11)).accepted, 3);
        let recovered = aggregate.snapshot();
        assert_eq!(recovered.data.speed, Reading::valid(61));
        assert_eq!(recovered.data.clock_quality, Quality::Valid);
        assert_eq!(recovered.data.status, Status::Normal);
    }
}
