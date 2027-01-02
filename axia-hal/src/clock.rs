//! Extend a wrapping hardware counter into monotonic milliseconds.
//!
//! The platform must sample often enough to prove no more than `max_step`
//! ticks elapsed between reads. A complete missed wrap can look like a small
//! or zero delta and cannot be detected by this type. Counter frequency and
//! uninterrupted operation must also be established by the platform. The
//! counter must wrap at exactly 2^bits, including when counting down.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockError {
    InvalidCounter,
    StepTooLarge,
    Overflow,
    Faulted,
}

/// Direction of the hardware counter within its full power-of-two period.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CounterDirection {
    Increasing,
    Decreasing,
}

/// A platform cannot safely schedule the next sample with the requested interval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleError {
    NotStarted,
    Faulted,
    InvalidInterval,
    DeadlineOverflow,
}

/// Pure arithmetic only: no timer registers, interrupts or synchronization.
/// After an error, the clock remains faulted. Creating a replacement starts a
/// new epoch; consumers must be reset or otherwise explicitly resynchronized.
pub struct CounterClock {
    mask: u32,
    frequency_hz: u32,
    max_step: u32,
    direction: CounterDirection,
    previous: Option<u32>,
    millis: u64,
    remainder: u64,
    faulted: bool,
}
impl CounterClock {
    /// Construct an increasing counter. `bits` is 2..=32. `max_step` must be
    /// positive and strictly less than half a counter period; the first
    /// accepted read defines time zero.
    pub fn new(bits: u8, frequency_hz: u32, max_step: u32) -> Option<Self> {
        Self::with_direction(bits, frequency_hz, max_step, CounterDirection::Increasing)
    }

    /// Select increasing or decreasing counting. The down counter must wrap
    /// from zero to 2^bits - 1; programmable shorter reloads need a different
    /// adapter. All sampling and continuity obligations apply in both modes.
    pub fn with_direction(
        bits: u8,
        frequency_hz: u32,
        max_step: u32,
        direction: CounterDirection,
    ) -> Option<Self> {
        if !(2..=32).contains(&bits)
            || frequency_hz == 0
            || max_step == 0
            || u64::from(max_step) >= (1u64 << (bits - 1))
        {
            return None;
        }
        Some(Self {
            mask: u32::MAX >> (32 - bits),
            frequency_hz,
            max_step,
            direction,
            previous: None,
            millis: 0,
            remainder: 0,
            faulted: false,
        })
    }

    /// Largest whole-millisecond interval whose nominal duration does not
    /// exceed `max_step` counter ticks at the configured frequency. Zero means
    /// a millisecond scheduler cannot express a positive safe interval.
    /// This is an arithmetic bound, not a wakeup guarantee: the platform must
    /// account for clock tolerances, phase, interrupt latency and missed wraps.
    pub const fn max_sample_interval_ms(&self) -> u64 {
        (self.max_step as u64 * 1_000) / self.frequency_hz as u64
    }

    /// Deadline in this clock's epoch, based on its last accepted sample.
    /// The interval must be positive and no larger than the nominal whole-ms
    /// bound. The platform must choose a margin for latency and clock tolerance,
    /// program a real wakeup, and sample again by the deadline. A zero bound
    /// requires a finer-resolution mechanism; an unrepresentable deadline must
    /// not be treated as permission to sleep indefinitely.
    pub fn next_sample_deadline_ms(&self, interval_ms: u64) -> Result<u64, ScheduleError> {
        if self.faulted {
            return Err(ScheduleError::Faulted);
        }
        if self.previous.is_none() {
            return Err(ScheduleError::NotStarted);
        }
        if interval_ms == 0 || interval_ms > self.max_sample_interval_ms() {
            return Err(ScheduleError::InvalidInterval);
        }
        self.millis
            .checked_add(interval_ms)
            .ok_or(ScheduleError::DeadlineOverflow)
    }

    /// Permanently invalidate this instance when the platform detects an
    /// unavailable counter or loss of continuity that arithmetic cannot see.
    /// Subsequent samples return `Faulted`; a replacement establishes a new
    /// epoch and requires coordination with every clock consumer.
    pub fn mark_unavailable(&mut self) {
        self.faulted = true;
    }

    /// Read a raw counter sample. Repeated samples are allowed. Conversion
    /// carries fractional milliseconds so frequent polls do not lose time.
    pub fn sample(&mut self, raw: u32) -> Result<u64, ClockError> {
        if self.faulted {
            return Err(ClockError::Faulted);
        }
        if raw & !self.mask != 0 {
            self.faulted = true;
            return Err(ClockError::InvalidCounter);
        }
        let Some(previous) = self.previous else {
            self.previous = Some(raw);
            return Ok(0);
        };
        let delta = match self.direction {
            CounterDirection::Increasing => raw.wrapping_sub(previous),
            CounterDirection::Decreasing => previous.wrapping_sub(raw),
        } & self.mask;
        if delta > self.max_step {
            self.faulted = true;
            return Err(ClockError::StepTooLarge);
        }
        // delta <= u32::MAX and remainder < u32::MAX, so this fits in u64.
        let scaled = u64::from(delta) * 1000 + self.remainder;
        let increment = scaled / u64::from(self.frequency_hz);
        let Some(millis) = self.millis.checked_add(increment) else {
            self.faulted = true;
            return Err(ClockError::Overflow);
        };
        self.millis = millis;
        self.remainder = scaled % u64::from(self.frequency_hz);
        self.previous = Some(raw);
        Ok(millis)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extends_wraps_and_preserves_fractional_milliseconds() {
        let mut clock = CounterClock::new(8, 3000, 100).unwrap();
        assert_eq!(clock.sample(250), Ok(0));
        assert_eq!(clock.sample(251), Ok(0));
        assert_eq!(clock.sample(252), Ok(0));
        assert_eq!(clock.sample(253), Ok(1));
        assert_eq!(clock.sample(2), Ok(2));
        assert_eq!(clock.sample(2), Ok(2));
        assert_eq!(clock.sample(5), Ok(3));
    }

    #[test]
    fn decreasing_counter_wraps_and_keeps_fractional_time() {
        let mut clock =
            CounterClock::with_direction(8, 3000, 100, CounterDirection::Decreasing).unwrap();
        assert_eq!(clock.sample(5), Ok(0));
        assert_eq!(clock.sample(4), Ok(0));
        assert_eq!(clock.sample(3), Ok(0));
        assert_eq!(clock.sample(2), Ok(1));
        assert_eq!(clock.sample(253), Ok(2));
        assert_eq!(clock.sample(253), Ok(2));
        assert_eq!(clock.sample(250), Ok(3));
        assert_eq!(clock.next_sample_deadline_ms(10), Ok(13));
        assert_eq!(clock.sample(251), Err(ClockError::StepTooLarge));
        assert_eq!(clock.sample(249), Err(ClockError::Faulted));
    }

    #[test]
    fn directions_match_exact_reference_over_wraps_and_all_widths() {
        let mut rng = 0x1234_5678u32;
        for bits in 2..=32 {
            let mask = u32::MAX >> (32 - bits);
            let max_step = (((1u64 << (bits - 1)) - 1).min(50_000_000)) as u32;
            for frequency in [1, 3_000, u32::MAX] {
                let mut up = CounterClock::with_direction(
                    bits,
                    frequency,
                    max_step,
                    CounterDirection::Increasing,
                )
                .unwrap();
                let mut down = CounterClock::with_direction(
                    bits,
                    frequency,
                    max_step,
                    CounterDirection::Decreasing,
                )
                .unwrap();
                let mut raw = mask;
                assert_eq!(up.sample(raw), Ok(0));
                assert_eq!(down.sample(mask ^ raw), Ok(0));
                let mut ticks = 0u64;
                for _ in 0..500 {
                    rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                    let delta = rng % (max_step + 1);
                    ticks += u64::from(delta);
                    raw = raw.wrapping_add(delta) & mask;
                    let expected = ticks * 1000 / u64::from(frequency);
                    assert_eq!(up.sample(raw), Ok(expected), "up {bits} bits");
                    assert_eq!(down.sample(mask ^ raw), Ok(expected), "down {bits} bits");
                }
                assert_eq!(up.max_sample_interval_ms(), down.max_sample_interval_ms());
            }
        }
    }

    #[test]
    fn supports_32_bit_wrap_and_large_frequencies() {
        let mut clock = CounterClock::new(32, 1000, 100).unwrap();
        assert_eq!(clock.sample(u32::MAX - 3), Ok(0));
        assert_eq!(clock.sample(4), Ok(8));
        let mut fast = CounterClock::new(32, u32::MAX, 2_000_000_000).unwrap();
        assert_eq!(fast.sample(0), Ok(0));
        assert_eq!(fast.sample(2_000_000_000), Ok(465));
    }

    #[test]
    fn rejects_invalid_configuration_and_latches_counter_faults() {
        assert!(CounterClock::new(1, 1000, 1).is_none());
        assert!(CounterClock::new(33, 1000, 1).is_none());
        assert!(CounterClock::new(8, 0, 1).is_none());
        assert!(CounterClock::new(8, 1000, 0).is_none());
        assert!(CounterClock::new(8, 1000, 128).is_none());
        let mut invalid = CounterClock::new(8, 1000, 100).unwrap();
        assert_eq!(invalid.sample(256), Err(ClockError::InvalidCounter));
        assert_eq!(invalid.sample(0), Err(ClockError::Faulted));
        let mut backwards = CounterClock::new(8, 1000, 100).unwrap();
        assert_eq!(backwards.sample(100), Ok(0));
        assert_eq!(backwards.sample(99), Err(ClockError::StepTooLarge));
        assert_eq!(backwards.sample(101), Err(ClockError::Faulted));
    }

    #[test]
    fn reports_a_conservative_whole_millisecond_sampling_bound() {
        assert_eq!(
            CounterClock::new(8, 1_000, 100)
                .unwrap()
                .max_sample_interval_ms(),
            100
        );
        assert_eq!(
            CounterClock::new(8, 3_000, 100)
                .unwrap()
                .max_sample_interval_ms(),
            33
        );
        assert_eq!(
            CounterClock::new(32, u32::MAX, 1)
                .unwrap()
                .max_sample_interval_ms(),
            0
        );
        assert_eq!(
            CounterClock::new(32, 1, 2_000_000_000)
                .unwrap()
                .max_sample_interval_ms(),
            2_000_000_000_000
        );
    }

    #[test]
    fn sample_deadline_follows_last_read_and_fails_closed() {
        let mut clock = CounterClock::new(8, 3_000, 100).unwrap();
        assert_eq!(
            clock.next_sample_deadline_ms(10),
            Err(ScheduleError::NotStarted)
        );
        assert_eq!(clock.sample(250), Ok(0));
        assert_eq!(
            clock.next_sample_deadline_ms(0),
            Err(ScheduleError::InvalidInterval)
        );
        assert_eq!(
            clock.next_sample_deadline_ms(34),
            Err(ScheduleError::InvalidInterval)
        );
        assert_eq!(clock.next_sample_deadline_ms(10), Ok(10));
        assert_eq!(clock.sample(6), Ok(4));
        assert_eq!(clock.next_sample_deadline_ms(10), Ok(14));
        clock.millis = u64::MAX - 3;
        assert_eq!(
            clock.next_sample_deadline_ms(4),
            Err(ScheduleError::DeadlineOverflow)
        );
        clock.mark_unavailable();
        assert_eq!(
            clock.next_sample_deadline_ms(10),
            Err(ScheduleError::Faulted)
        );
        let mut fast = CounterClock::new(32, u32::MAX, 1).unwrap();
        fast.sample(0).unwrap();
        assert_eq!(
            fast.next_sample_deadline_ms(1),
            Err(ScheduleError::InvalidInterval)
        );
    }

    #[test]
    fn reported_counter_loss_latches_until_replaced() {
        let mut clock = CounterClock::new(8, 1_000, 100).unwrap();
        assert_eq!(clock.sample(100), Ok(0));
        assert_eq!(clock.sample(105), Ok(5));
        clock.mark_unavailable();
        clock.mark_unavailable();
        assert_eq!(clock.sample(106), Err(ClockError::Faulted));
        let mut replacement = CounterClock::new(8, 1_000, 100).unwrap();
        assert_eq!(replacement.sample(106), Ok(0));
        assert_eq!(replacement.sample(107), Ok(1));
    }

    #[test]
    fn detects_accumulation_overflow_without_wrapping() {
        let mut clock = CounterClock::new(8, 1, 100).unwrap();
        assert_eq!(clock.sample(0), Ok(0));
        clock.millis = u64::MAX - 1;
        assert_eq!(clock.sample(1), Err(ClockError::Overflow));
        assert_eq!(clock.sample(2), Err(ClockError::Faulted));
    }
}
