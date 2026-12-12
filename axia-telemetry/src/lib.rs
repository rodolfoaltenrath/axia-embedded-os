#![no_std]

pub mod aggregate;
pub mod arbitrate;
pub mod nmea;
pub mod sources;
pub mod trip;
pub mod validation;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Valid,
    Stale,
    Invalid,
    Unavailable,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading<T: Copy> {
    pub value: T,
    pub quality: Quality,
}
impl<T: Copy> Reading<T> {
    pub const fn unavailable(value: T) -> Self {
        Self {
            value,
            quality: Quality::Unavailable,
        }
    }
    pub const fn valid(value: T) -> Self {
        Self {
            value,
            quality: Quality::Valid,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Normal,
    Warning,
    Unavailable,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Telemetry {
    pub speed: Reading<u16>,
    pub rpm: Reading<u16>,
    pub engine_temp: Reading<i16>,
    pub voltage_tenths: Reading<u16>,
    pub outside_temp: Reading<i16>,
    pub distance_tenths: Reading<u32>,
    pub elapsed_seconds: Reading<u32>,
    pub average_tenths: Reading<u16>,
    pub day: u8,
    pub month: u8,
    pub year: u16,
    pub hour: u8,
    pub minute: u8,
    pub clock_quality: Quality,
    pub status: Status,
}
impl Default for Telemetry {
    fn default() -> Self {
        Self {
            speed: Reading::unavailable(0),
            rpm: Reading::unavailable(0),
            engine_temp: Reading::unavailable(0),
            voltage_tenths: Reading::unavailable(0),
            outside_temp: Reading::unavailable(0),
            distance_tenths: Reading::unavailable(0),
            elapsed_seconds: Reading::unavailable(0),
            average_tenths: Reading::unavailable(0),
            day: 1,
            month: 1,
            year: 2026,
            hour: 0,
            minute: 0,
            clock_quality: Quality::Unavailable,
            status: Status::Unavailable,
        }
    }
}
impl Telemetry {
    /// Calendar validity only; this does not establish clock accuracy,
    /// timezone or whether the source has synchronized with a trusted clock.
    fn valid_calendar(&self) -> bool {
        valid_calendar(self.day, self.month, self.year, self.hour, self.minute)
    }
}

fn valid_calendar(day: u8, month: u8, year: u16, hour: u8, minute: u8) -> bool {
    if !(1..=9999).contains(&year) || hour > 23 || minute > 59 {
        return false;
    }
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&day)
}
/// Capture times share the platform's monotonic clock domain. A missing time
/// means the corresponding reading's age is unknown and cannot be trusted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CaptureTimes {
    pub speed: Option<u64>,
    pub rpm: Option<u64>,
    pub engine_temp: Option<u64>,
    pub voltage_tenths: Option<u64>,
    pub outside_temp: Option<u64>,
    pub distance_tenths: Option<u64>,
    pub elapsed_seconds: Option<u64>,
    pub average_tenths: Option<u64>,
    pub clock: Option<u64>,
    pub status: Option<u64>,
}
impl CaptureTimes {
    /// For snapshots whose fields were all actually captured together.
    pub const fn uniform(time: Option<u64>) -> Self {
        Self {
            speed: time,
            rpm: time,
            engine_temp: time,
            voltage_tenths: time,
            outside_temp: time,
            distance_tenths: time,
            elapsed_seconds: time,
            average_tenths: time,
            clock: time,
            status: time,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub data: Telemetry,
    pub captured_at_ms: CaptureTimes,
}
impl Sample {
    pub const fn uniform(data: Telemetry, captured_at_ms: Option<u64>) -> Self {
        Self {
            data,
            captured_at_ms: CaptureTimes::uniform(captured_at_ms),
        }
    }
}

/// Per-field maximum ages in monotonic milliseconds; values are policy, not hardware facts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeouts {
    pub speed: u64,
    pub rpm: u64,
    pub engine_temp: u64,
    pub voltage_tenths: u64,
    pub outside_temp: u64,
    pub distance_tenths: u64,
    pub elapsed_seconds: u64,
    pub average_tenths: u64,
    pub clock: u64,
    pub status: u64,
}
impl Timeouts {
    pub const fn uniform(ms: u64) -> Self {
        Self {
            speed: ms,
            rpm: ms,
            engine_temp: ms,
            voltage_tenths: ms,
            outside_temp: ms,
            distance_tenths: ms,
            elapsed_seconds: ms,
            average_tenths: ms,
            clock: ms,
            status: ms,
        }
    }
}
/// Ages each field independently using its own capture time and timeout.
pub struct Freshness {
    data: Telemetry,
    captured_at_ms: CaptureTimes,
    high_water: CaptureTimes,
    pending: Option<Sample>,
    last_now_ms: Option<u64>,
    timeouts: Timeouts,
}
impl Freshness {
    pub fn new(timeout_ms: u64) -> Self {
        Self::with_timeouts(Timeouts::uniform(timeout_ms))
    }
    pub fn with_timeouts(timeouts: Timeouts) -> Self {
        Self {
            data: Telemetry::default(),
            captured_at_ms: CaptureTimes::default(),
            high_water: CaptureTimes::default(),
            pending: None,
            last_now_ms: None,
            timeouts,
        }
    }
    /// Start a separately established clock epoch, discarding the current and
    /// pending samples and their capture-time high-water marks. Timeouts are
    /// retained. The caller must first discard old-epoch samples elsewhere and
    /// coordinate every other clock consumer; timestamps alone cannot identify
    /// which epoch a delayed sample belongs to.
    pub fn begin_clock_epoch(&mut self) {
        *self = Self::with_timeouts(self.timeouts);
    }
    /// Queue the latest complete aggregate for validation on the next update.
    pub fn observe(&mut self, sample: Sample) {
        self.pending = Some(sample);
    }
    fn apply(&mut self, mut sample: Sample, now_ms: Option<u64>, regressed: bool) {
        fn rejected(
            previous: &mut Option<u64>,
            incoming: Option<u64>,
            was_unusable: bool,
            changed: bool,
            now_ms: Option<u64>,
            regressed: bool,
        ) -> bool {
            let Some(new) = incoming else { return true };
            let Some(now) = now_ms else { return true };
            // A bad/future timestamp must not poison the high-water mark and
            // prevent a later correctly timestamped sample from recovering.
            if regressed || new > now {
                return true;
            }
            match *previous {
                Some(old) if new < old || (new == old && (was_unusable || changed)) => true,
                _ => {
                    *previous = Some(new);
                    false
                }
            }
        }
        fn reject_quality(q: &mut Quality) {
            if *q == Quality::Valid {
                *q = Quality::Stale;
            }
        }
        macro_rules! field {
            ($field:ident) => {
                if rejected(
                    &mut self.high_water.$field,
                    sample.captured_at_ms.$field,
                    self.data.$field.quality != Quality::Valid,
                    sample.data.$field != self.data.$field,
                    now_ms,
                    regressed,
                ) {
                    reject_quality(&mut sample.data.$field.quality);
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
        if rejected(
            &mut self.high_water.clock,
            sample.captured_at_ms.clock,
            self.data.clock_quality != Quality::Valid,
            (
                sample.data.day,
                sample.data.month,
                sample.data.year,
                sample.data.hour,
                sample.data.minute,
                sample.data.clock_quality,
            ) != (
                self.data.day,
                self.data.month,
                self.data.year,
                self.data.hour,
                self.data.minute,
                self.data.clock_quality,
            ),
            now_ms,
            regressed,
        ) {
            reject_quality(&mut sample.data.clock_quality);
        }
        if sample.data.clock_quality == Quality::Valid && !sample.data.valid_calendar() {
            sample.data.clock_quality = Quality::Invalid;
        }
        if rejected(
            &mut self.high_water.status,
            sample.captured_at_ms.status,
            self.data.status == Status::Unavailable,
            sample.data.status != self.data.status,
            now_ms,
            regressed,
        ) {
            sample.data.status = Status::Unavailable;
        }
        self.data = sample.data;
        self.captured_at_ms = sample.captured_at_ms;
    }
    /// Expired, missing, future or regressing times fail closed independently.
    pub fn update(&mut self, now_ms: Option<u64>) -> Telemetry {
        let regressed = matches!((self.last_now_ms, now_ms), (Some(last), Some(now)) if now < last);
        if let Some(sample) = self.pending.take() {
            self.apply(sample, now_ms, regressed);
        }
        // Preserve the clock's high-water mark through missing and regressing
        // readings; a later partial recovery must not make old time trustworthy.
        if !regressed {
            if let Some(now) = now_ms {
                self.last_now_ms = Some(now);
            }
        }
        let expired = |captured: Option<u64>, timeout_ms: u64| -> bool {
            regressed
                || match (captured, now_ms) {
                    (Some(captured), Some(now)) => now
                        .checked_sub(captured)
                        .is_none_or(|age| age >= timeout_ms),
                    _ => true,
                }
        };
        fn stale(q: &mut Quality, expired: bool) {
            if expired && *q == Quality::Valid {
                *q = Quality::Stale;
            }
        }
        macro_rules! field {
            ($field:ident) => {
                stale(
                    &mut self.data.$field.quality,
                    expired(self.captured_at_ms.$field, self.timeouts.$field),
                );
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
        stale(
            &mut self.data.clock_quality,
            expired(self.captured_at_ms.clock, self.timeouts.clock),
        );
        if expired(self.captured_at_ms.status, self.timeouts.status) {
            self.data.status = Status::Unavailable;
        }
        self.data
    }
    /// Earliest representable deadline among currently valid fields, for a
    /// platform timer. A deadline beyond u64::MAX cannot occur in this epoch.
    pub fn deadline_ms(&self) -> Option<u64> {
        let t = self.captured_at_ms;
        let d = self.data;
        let limits = self.timeouts;
        [
            (d.speed.quality == Quality::Valid, t.speed, limits.speed),
            (d.rpm.quality == Quality::Valid, t.rpm, limits.rpm),
            (
                d.engine_temp.quality == Quality::Valid,
                t.engine_temp,
                limits.engine_temp,
            ),
            (
                d.voltage_tenths.quality == Quality::Valid,
                t.voltage_tenths,
                limits.voltage_tenths,
            ),
            (
                d.outside_temp.quality == Quality::Valid,
                t.outside_temp,
                limits.outside_temp,
            ),
            (
                d.distance_tenths.quality == Quality::Valid,
                t.distance_tenths,
                limits.distance_tenths,
            ),
            (
                d.elapsed_seconds.quality == Quality::Valid,
                t.elapsed_seconds,
                limits.elapsed_seconds,
            ),
            (
                d.average_tenths.quality == Quality::Valid,
                t.average_tenths,
                limits.average_tenths,
            ),
            (d.clock_quality == Quality::Valid, t.clock, limits.clock),
            (d.status != Status::Unavailable, t.status, limits.status),
        ]
        .into_iter()
        .filter_map(|(valid, at, limit)| {
            if valid {
                at.and_then(|at| at.checked_add(limit))
            } else {
                None
            }
        })
        .min()
    }
}
pub trait TelemetrySource {
    fn sample(&mut self) -> Telemetry;
}

#[cfg(test)]
mod tests {
    use super::*;
    fn snapshot() -> Telemetry {
        Telemetry {
            speed: Reading::valid(82),
            rpm: Reading {
                value: 12,
                quality: Quality::Invalid,
            },
            status: Status::Normal,
            clock_quality: Quality::Valid,
            ..Telemetry::default()
        }
    }
    #[test]
    fn default_never_claims_sensor_values_are_valid() {
        let t = Telemetry::default();
        assert_eq!(t.speed.quality, Quality::Unavailable);
        assert_eq!(t.rpm.quality, Quality::Unavailable);
        assert_eq!(t.engine_temp.quality, Quality::Unavailable);
        assert_eq!(t.voltage_tenths.quality, Quality::Unavailable);
        assert_eq!(t.outside_temp.quality, Quality::Unavailable);
        assert_eq!(t.distance_tenths.quality, Quality::Unavailable);
        assert_eq!(t.elapsed_seconds.quality, Quality::Unavailable);
        assert_eq!(t.average_tenths.quality, Quality::Unavailable);
        assert_eq!(t.clock_quality, Quality::Unavailable);
        assert_eq!(t.status, Status::Unavailable);
    }
    #[test]
    fn replacement_epoch_discards_pending_and_prior_data_but_keeps_timeouts() {
        let mut limits = Timeouts::uniform(500);
        limits.speed = 5;
        let mut monitor = Freshness::with_timeouts(limits);
        monitor.observe(Sample::uniform(snapshot(), Some(100)));
        assert_eq!(monitor.update(Some(100)).speed.quality, Quality::Valid);
        monitor.observe(Sample::uniform(snapshot(), Some(101)));
        monitor.begin_clock_epoch();
        assert_eq!(monitor.deadline_ms(), None);
        let empty = monitor.update(Some(1));
        assert_eq!(empty.speed.quality, Quality::Unavailable);
        assert_eq!(empty.status, Status::Unavailable);
        monitor.observe(Sample::uniform(snapshot(), Some(2)));
        assert_eq!(monitor.update(Some(2)).speed.quality, Quality::Valid);
        assert_eq!(monitor.deadline_ms(), Some(7));
        assert_eq!(monitor.update(Some(7)).speed.quality, Quality::Stale);
    }
    #[test]
    fn deadlines_beyond_clock_range_do_not_cause_a_false_immediate_wakeup() {
        let captured = u64::MAX - 5;
        let mut timeouts = Timeouts::uniform(10);
        timeouts.rpm = 5;
        let mut monitor = Freshness::with_timeouts(timeouts);
        monitor.observe(Sample::uniform(
            Telemetry {
                speed: Reading::valid(42),
                rpm: Reading::valid(1000),
                ..Telemetry::default()
            },
            Some(captured),
        ));
        let initial = monitor.update(Some(captured));
        assert_eq!(initial.speed.quality, Quality::Valid);
        assert_eq!(monitor.deadline_ms(), Some(u64::MAX));
        let last_tick = monitor.update(Some(u64::MAX));
        assert_eq!(last_tick.rpm.quality, Quality::Stale);
        assert_eq!(last_tick.speed.quality, Quality::Valid);
        assert_eq!(monitor.deadline_ms(), None);
        assert_eq!(monitor.update(None).speed.quality, Quality::Stale);
    }

    #[test]
    fn expires_at_deadline_and_preserves_other_qualities_until_new_sample() {
        let mut monitor = Freshness::new(5000);
        monitor.observe(Sample {
            data: snapshot(),
            captured_at_ms: CaptureTimes::uniform(Some(100)),
        });
        assert_eq!(monitor.update(Some(5099)).speed.quality, Quality::Valid);
        assert_eq!(monitor.deadline_ms(), Some(5100));
        let stale = monitor.update(Some(5100));
        assert_eq!(stale.speed.quality, Quality::Stale);
        assert_eq!(stale.rpm.quality, Quality::Invalid);
        assert_eq!(stale.engine_temp.quality, Quality::Unavailable);
        assert_eq!(stale.clock_quality, Quality::Stale);
        assert_eq!(stale.status, Status::Unavailable);
        assert_eq!(monitor.deadline_ms(), None);
        monitor.observe(Sample {
            data: snapshot(),
            captured_at_ms: CaptureTimes::uniform(Some(5200)),
        });
        assert_eq!(monitor.update(Some(5200)).speed.quality, Quality::Valid);
    }
    #[test]
    fn unknown_regressing_and_future_clocks_fail_closed() {
        let mut monitor = Freshness::new(5000);
        monitor.observe(Sample {
            data: snapshot(),
            captured_at_ms: CaptureTimes::uniform(None),
        });
        assert_eq!(monitor.update(Some(10)).speed.quality, Quality::Stale);
        monitor.observe(Sample {
            data: snapshot(),
            captured_at_ms: CaptureTimes::uniform(Some(20)),
        });
        assert_eq!(monitor.update(Some(19)).speed.quality, Quality::Stale);
        assert_eq!(monitor.update(Some(20)).speed.quality, Quality::Stale);
        monitor.observe(Sample {
            data: snapshot(),
            captured_at_ms: CaptureTimes::uniform(Some(25)),
        });
        assert_eq!(monitor.update(None).speed.quality, Quality::Stale);
        monitor.observe(Sample {
            data: snapshot(),
            captured_at_ms: CaptureTimes::uniform(Some(30)),
        });
        assert_eq!(monitor.update(Some(30)).speed.quality, Quality::Valid);
        assert_eq!(monitor.update(Some(29)).speed.quality, Quality::Stale);
        assert_eq!(monitor.update(Some(31)).speed.quality, Quality::Stale);
    }
    #[test]
    fn independent_sources_expire_at_earliest_deadlines_and_never_refresh_each_other() {
        let mut monitor = Freshness::new(5000);
        let data = Telemetry {
            speed: Reading::valid(42),
            rpm: Reading::valid(2400),
            status: Status::Normal,
            ..Telemetry::default()
        };
        let mut captured_at_ms = CaptureTimes {
            speed: Some(100),
            rpm: Some(1000),
            status: Some(1000),
            ..CaptureTimes::default()
        };
        monitor.observe(Sample {
            data,
            captured_at_ms,
        });
        let first = monitor.update(Some(1000));
        assert_eq!(first.speed.quality, Quality::Valid);
        assert_eq!(first.rpm.quality, Quality::Valid);
        assert_eq!(monitor.deadline_ms(), Some(5100));
        let partial = monitor.update(Some(5100));
        assert_eq!(partial.speed.quality, Quality::Stale);
        assert_eq!(partial.rpm.quality, Quality::Valid);
        assert_eq!(partial.status, Status::Normal);
        assert_eq!(monitor.deadline_ms(), Some(6000));
        captured_at_ms.rpm = Some(5200);
        captured_at_ms.status = Some(5200);
        monitor.observe(Sample {
            data,
            captured_at_ms,
        });
        let refreshed = monitor.update(Some(5200));
        assert_eq!(refreshed.speed.quality, Quality::Stale);
        assert_eq!(refreshed.rpm.quality, Quality::Valid);
        assert_eq!(monitor.deadline_ms(), Some(10200));
        captured_at_ms.speed = Some(5300);
        monitor.observe(Sample {
            data,
            captured_at_ms,
        });
        assert_eq!(monitor.update(Some(5300)).speed.quality, Quality::Valid);
    }
    #[test]
    fn old_and_duplicate_readings_cannot_undo_staleness() {
        let mut monitor = Freshness::new(5000);
        let data = Telemetry {
            speed: Reading::valid(42),
            ..Telemetry::default()
        };
        monitor.observe(Sample::uniform(data, Some(1000)));
        assert_eq!(monitor.update(Some(1000)).speed.quality, Quality::Valid);
        monitor.observe(Sample::uniform(data, Some(900)));
        assert_eq!(monitor.update(Some(1001)).speed.quality, Quality::Stale);
        monitor.observe(Sample::uniform(data, Some(950)));
        assert_eq!(monitor.update(Some(1002)).speed.quality, Quality::Stale);
        monitor.observe(Sample::uniform(data, None));
        assert_eq!(monitor.update(Some(1003)).speed.quality, Quality::Stale);
        monitor.observe(Sample::uniform(data, Some(1000)));
        assert_eq!(monitor.update(Some(1004)).speed.quality, Quality::Stale);
        monitor.observe(Sample::uniform(data, Some(1005)));
        assert_eq!(monitor.update(Some(1005)).speed.quality, Quality::Valid);
    }
    #[test]
    fn separate_timeout_policies_apply_to_each_reading() {
        let mut limits = Timeouts::uniform(5000);
        limits.speed = 1000;
        let mut monitor = Freshness::with_timeouts(limits);
        let data = Telemetry {
            speed: Reading::valid(50),
            rpm: Reading::valid(2000),
            ..Telemetry::default()
        };
        monitor.observe(Sample::uniform(data, Some(100)));
        assert_eq!(monitor.update(Some(100)).speed.quality, Quality::Valid);
        assert_eq!(monitor.deadline_ms(), Some(1100));
        let partial = monitor.update(Some(1100));
        assert_eq!(partial.speed.quality, Quality::Stale);
        assert_eq!(partial.rpm.quality, Quality::Valid);
        assert_eq!(monitor.deadline_ms(), Some(5100));
    }
    #[test]
    fn future_timestamp_cannot_poison_new_valid_sample() {
        let mut monitor = Freshness::new(5000);
        let data = Telemetry {
            speed: Reading::valid(42),
            ..Telemetry::default()
        };
        monitor.observe(Sample::uniform(data, Some(1000)));
        assert_eq!(monitor.update(Some(1000)).speed.quality, Quality::Valid);
        monitor.observe(Sample::uniform(data, Some(u64::MAX)));
        assert_eq!(monitor.update(Some(1001)).speed.quality, Quality::Stale);
        monitor.observe(Sample::uniform(data, Some(1002)));
        assert_eq!(monitor.update(Some(1002)).speed.quality, Quality::Valid);
    }
    #[test]
    fn regression_or_missing_clock_does_not_lower_clock_high_water() {
        let mut monitor = Freshness::new(5_000);
        let data = Telemetry {
            speed: Reading::valid(42),
            ..Telemetry::default()
        };
        monitor.observe(Sample::uniform(data, Some(80)));
        assert_eq!(monitor.update(Some(100)).speed.quality, Quality::Valid);
        assert_eq!(monitor.update(Some(90)).speed.quality, Quality::Stale);
        monitor.observe(Sample::uniform(data, Some(95)));
        assert_eq!(monitor.update(Some(95)).speed.quality, Quality::Stale);
        assert_eq!(monitor.update(None).speed.quality, Quality::Stale);
        monitor.observe(Sample::uniform(data, Some(99)));
        assert_eq!(monitor.update(Some(99)).speed.quality, Quality::Stale);
        monitor.observe(Sample::uniform(data, Some(100)));
        assert_eq!(monitor.update(Some(100)).speed.quality, Quality::Valid);
    }

    #[test]
    fn changed_values_cannot_reuse_their_old_capture_timestamp() {
        let mut monitor = Freshness::new(5_000);
        let data = Telemetry {
            speed: Reading::valid(42),
            clock_quality: Quality::Valid,
            status: Status::Normal,
            ..Telemetry::default()
        };
        monitor.observe(Sample::uniform(data, Some(100)));
        assert_eq!(monitor.update(Some(100)).speed, Reading::valid(42));
        // Repeating the exact aggregate is legitimate when another source updates.
        monitor.observe(Sample::uniform(data, Some(100)));
        assert_eq!(monitor.update(Some(101)).speed, Reading::valid(42));
        let changed = Telemetry {
            speed: Reading::valid(99),
            minute: 2,
            status: Status::Warning,
            ..data
        };
        monitor.observe(Sample::uniform(changed, Some(100)));
        let result = monitor.update(Some(102));
        assert_eq!(result.speed.quality, Quality::Stale);
        assert_eq!(result.clock_quality, Quality::Stale);
        assert_eq!(result.status, Status::Unavailable);
        monitor.observe(Sample::uniform(data, Some(100)));
        let duplicate = monitor.update(Some(103));
        assert_eq!(duplicate.speed.quality, Quality::Stale);
        assert_eq!(duplicate.clock_quality, Quality::Stale);
        assert_eq!(duplicate.status, Status::Unavailable);
        monitor.observe(Sample::uniform(changed, Some(104)));
        let newer = monitor.update(Some(104));
        assert_eq!(newer.speed, Reading::valid(99));
        assert_eq!(newer.clock_quality, Quality::Valid);
        assert_eq!(newer.status, Status::Warning);
    }

    #[test]
    fn invalid_calendar_fields_fail_closed_without_affecting_other_readings() {
        let cases = [
            (2024, 2, 29, 23, 59, true),
            (2000, 2, 29, 0, 0, true),
            (1900, 2, 29, 0, 0, false),
            (2023, 2, 29, 0, 0, false),
            (2024, 4, 31, 0, 0, false),
            (2024, 1, 0, 0, 0, false),
            (2024, 0, 1, 0, 0, false),
            (2024, 13, 1, 0, 0, false),
            (2024, 1, 1, 24, 0, false),
            (2024, 1, 1, 0, 60, false),
            (0, 1, 1, 0, 0, false),
            (10_000, 1, 1, 0, 0, false),
        ];
        for (year, month, day, hour, minute, valid) in cases {
            let data = Telemetry {
                year,
                month,
                day,
                hour,
                minute,
                clock_quality: Quality::Valid,
                speed: Reading::valid(42),
                ..Telemetry::default()
            };
            let mut freshness = Freshness::new(1_000);
            freshness.observe(Sample::uniform(data, Some(100)));
            let result = freshness.update(Some(100));
            assert_eq!(
                result.clock_quality,
                if valid {
                    Quality::Valid
                } else {
                    Quality::Invalid
                },
                "{year}-{month}-{day} {hour}:{minute}"
            );
            assert_eq!(result.speed, Reading::valid(42));
        }
    }

    #[test]
    fn corrected_calendar_requires_a_new_capture_time() {
        let mut freshness = Freshness::new(1_000);
        let mut data = Telemetry {
            year: 2023,
            month: 2,
            day: 29,
            clock_quality: Quality::Valid,
            ..Telemetry::default()
        };
        freshness.observe(Sample::uniform(data, Some(100)));
        assert_eq!(freshness.update(Some(100)).clock_quality, Quality::Invalid);
        data.day = 28;
        freshness.observe(Sample::uniform(data, Some(100)));
        assert_eq!(freshness.update(Some(101)).clock_quality, Quality::Stale);
        freshness.observe(Sample::uniform(data, Some(102)));
        assert_eq!(freshness.update(Some(102)).clock_quality, Quality::Valid);
    }
}
