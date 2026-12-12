//! Hardware-independent trip accumulation using monotonic timestamps.
//!
//! Distance is the integral of the preceding valid speed sample, not a GPS
//! position-derived odometer. Unknown or overly long intervals are never guessed.
use crate::{Quality, Reading};

pub mod storage;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TripError {
    ClockWentBackwards,
    /// Conflicting speed observations share a timestamp; the interval after
    /// that timestamp cannot safely be integrated.
    ConflictingSample,
    ArithmeticOverflow,
    InvalidState,
}

/// Persistent data only; durability depends on the storage implementation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TripState {
    pub elapsed_ms: u64,
    pub distance_mm: u64,
    /// Fractional millimetres in units of 1/18 mm, always 0..18.
    pub remainder: u8,
    pub started: bool,
    /// False if one or more intervals could not be measured.
    pub complete: bool,
    /// False when elapsed time is unknown, for example across a reboot.
    pub elapsed_complete: bool,
}
impl Default for TripState {
    fn default() -> Self {
        Self {
            elapsed_ms: 0,
            distance_mm: 0,
            remainder: 0,
            started: false,
            complete: true,
            elapsed_complete: true,
        }
    }
}

/// The caller must justify `Continuous` using evidence from its time and storage
/// sources. Unknown downtime or sensor coverage must use `Unknown`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumePolicy {
    Continuous,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TripMetrics {
    pub distance_tenths: Reading<u32>,
    pub elapsed_seconds: Reading<u32>,
    pub average_tenths: Reading<u16>,
}

pub struct Trip {
    state: TripState,
    previous: Option<(u64, Option<u16>)>,
    max_gap_ms: u64,
    clock_faulted: bool,
}
impl Trip {
    pub fn new(max_gap_ms: u64) -> Self {
        Self {
            state: TripState::default(),
            previous: None,
            max_gap_ms,
            clock_faulted: false,
        }
    }
    /// Restore validated state without assuming the timestamp epoch survived.
    /// No interval is integrated across restoration until a new anchor arrives.
    pub fn restore(
        state: TripState,
        max_gap_ms: u64,
        policy: ResumePolicy,
    ) -> Result<Self, TripError> {
        if state.remainder >= 18
            || (!state.started
                && (state.elapsed_ms != 0
                    || state.distance_mm != 0
                    || state.remainder != 0
                    || !state.complete
                    || !state.elapsed_complete))
            || (state.elapsed_ms == 0 && (state.distance_mm != 0 || state.remainder != 0))
        {
            return Err(TripError::InvalidState);
        }
        let mut trip = Self {
            state,
            previous: None,
            max_gap_ms,
            clock_faulted: false,
        };
        if state.started && policy == ResumePolicy::Unknown {
            trip.state.complete = false;
            trip.state.elapsed_complete = false;
        }
        Ok(trip)
    }
    pub fn snapshot(&self) -> TripState {
        self.state
    }
    pub fn reset(&mut self) {
        self.state = TripState::default();
        self.previous = None;
        self.clock_faulted = false;
    }

    /// Declare that the clock epoch or elapsed time is no longer trustworthy.
    /// Preserve measured totals, but mark both time and distance incomplete
    /// once a journey has started. The next observation establishes an anchor
    /// in the replacement epoch; no interval across this call is integrated.
    /// The caller must stop using the old epoch and ensure the replacement
    /// clock and all future observations share a trustworthy epoch.
    pub fn mark_clock_discontinuity(&mut self) {
        self.previous = None;
        self.clock_faulted = false;
        if self.state.started {
            self.state.complete = false;
            self.state.elapsed_complete = false;
        }
    }

    /// Integrate the previous speed over an interval only when both endpoints
    /// are valid and the interval does not exceed max_gap_ms. A zero speed is
    /// valid and elapsed time continues while stopped. Identical observations at
    /// one timestamp are idempotent. A conflicting observation at that same
    /// timestamp invalidates the speed anchor and, after a journey has started,
    /// marks distance incomplete. A regressing timestamp marks time and
    /// distance incomplete and blocks observations until the caller explicitly
    /// establishes a trusted epoch with `mark_clock_discontinuity` or resets
    /// the trip. Arithmetic overflow leaves state intact.
    pub fn observe(&mut self, now_ms: u64, speed_kmh: Reading<u16>) -> Result<(), TripError> {
        if self.clock_faulted {
            return Err(TripError::ClockWentBackwards);
        }
        let current_speed = (speed_kmh.quality == Quality::Valid).then_some(speed_kmh.value);
        let Some((previous_ms, previous_speed)) = self.previous else {
            self.previous = Some((now_ms, current_speed));
            if current_speed.is_some() {
                self.state.started = true;
            }
            return Ok(());
        };
        let Some(delta) = now_ms.checked_sub(previous_ms) else {
            self.mark_clock_discontinuity();
            self.clock_faulted = true;
            return Err(TripError::ClockWentBackwards);
        };
        if delta == 0 {
            if previous_speed == current_speed {
                return Ok(());
            }
            if self.state.started {
                self.state.complete = false;
            }
            self.previous = Some((previous_ms, None));
            return Err(TripError::ConflictingSample);
        }
        let mut next = self.state;
        // Before the first valid speed, establish time anchors but do not invent
        // a journey start time or count an unknown interval.
        if !next.started {
            if current_speed.is_some() {
                next.started = true;
            }
        } else {
            next.elapsed_ms = next
                .elapsed_ms
                .checked_add(delta)
                .ok_or(TripError::ArithmeticOverflow)?;
            if delta > 0 {
                if let (true, Some(previous_speed), Some(_)) =
                    (delta <= self.max_gap_ms, previous_speed, current_speed)
                {
                    // km/h * ms * 5/18 gives millimetres. Divide the time
                    // before multiplying so an oversized intermediate does
                    // not reject a distance that still fits in u64.
                    let factor = u64::from(previous_speed) * 5;
                    let fraction = (delta % 18) * factor + u64::from(next.remainder);
                    let whole = (delta / 18)
                        .checked_mul(factor)
                        .and_then(|value| value.checked_add(fraction / 18))
                        .ok_or(TripError::ArithmeticOverflow)?;
                    next.distance_mm = next
                        .distance_mm
                        .checked_add(whole)
                        .ok_or(TripError::ArithmeticOverflow)?;
                    next.remainder = (fraction % 18) as u8;
                } else {
                    next.complete = false;
                }
            }
        }
        self.state = next;
        self.previous = Some((now_ms, current_speed));
        Ok(())
    }

    pub fn metrics(&self) -> TripMetrics {
        if !self.state.started {
            return TripMetrics {
                distance_tenths: Reading::unavailable(0),
                elapsed_seconds: Reading::unavailable(0),
                average_tenths: Reading::unavailable(0),
            };
        }
        let quality = if self.state.complete {
            Quality::Valid
        } else {
            Quality::Stale
        };
        let distance_tenths = match u32::try_from(self.state.distance_mm / 100_000) {
            Ok(value) => Reading { value, quality },
            Err(_) => Reading {
                value: 0,
                quality: Quality::Invalid,
            },
        };
        let elapsed_seconds = match u32::try_from(self.state.elapsed_ms / 1000) {
            Ok(value) => Reading {
                value,
                quality: if self.state.elapsed_complete {
                    Quality::Valid
                } else {
                    Quality::Stale
                },
            },
            Err(_) => Reading {
                value: 0,
                quality: Quality::Invalid,
            },
        };
        let average_tenths = if self.state.elapsed_ms == 0 {
            Reading::unavailable(0)
        } else {
            // mm / ms * 36 = tenths of km/h. Include the stored fractional mm.
            let distance_18 =
                u128::from(self.state.distance_mm) * 18 + u128::from(self.state.remainder);
            let value = distance_18 * 2 / u128::from(self.state.elapsed_ms);
            match u16::try_from(value) {
                Ok(value) => Reading {
                    value,
                    quality: if self.state.elapsed_complete {
                        quality
                    } else {
                        Quality::Stale
                    },
                },
                Err(_) => Reading {
                    value: 0,
                    quality: Quality::Invalid,
                },
            }
        };
        TripMetrics {
            distance_tenths,
            elapsed_seconds,
            average_tenths,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn valid(speed: u16) -> Reading<u16> {
        Reading::valid(speed)
    }
    #[test]
    fn integrates_speed_and_stopped_time() {
        let mut trip = Trip::new(60_000);
        assert_eq!(trip.metrics().distance_tenths.quality, Quality::Unavailable);
        trip.observe(0, valid(60)).unwrap();
        assert_eq!(trip.metrics().average_tenths.quality, Quality::Unavailable);
        trip.observe(60_000, valid(0)).unwrap();
        assert_eq!(trip.snapshot().distance_mm, 1_000_000);
        assert_eq!(trip.metrics().distance_tenths, Reading::valid(10));
        assert_eq!(trip.metrics().elapsed_seconds, Reading::valid(60));
        assert_eq!(trip.metrics().average_tenths, Reading::valid(600));
        trip.observe(120_000, valid(0)).unwrap();
        assert_eq!(trip.metrics().distance_tenths, Reading::valid(10));
        assert_eq!(trip.metrics().average_tenths, Reading::valid(300));
    }
    #[test]
    fn fractional_distance_does_not_drift_across_many_samples() {
        let mut trip = Trip::new(1);
        trip.observe(0, valid(1)).unwrap();
        for time in 1..=18_000 {
            trip.observe(time, valid(1)).unwrap();
        }
        assert_eq!(trip.snapshot().distance_mm, 5000);
        assert_eq!(trip.snapshot().remainder, 0);
        assert_eq!(trip.metrics().average_tenths, Reading::valid(10));
    }
    #[test]
    fn missing_speed_and_gaps_are_not_invented() {
        let mut trip = Trip::new(1000);
        trip.observe(0, valid(36)).unwrap();
        trip.observe(1000, valid(36)).unwrap();
        trip.observe(2000, Reading::unavailable(0)).unwrap();
        trip.observe(3000, valid(36)).unwrap();
        trip.observe(5001, valid(36)).unwrap();
        assert_eq!(trip.snapshot().distance_mm, 10_000);
        assert_eq!(trip.metrics().elapsed_seconds, Reading::valid(5));
        assert_eq!(trip.metrics().distance_tenths.quality, Quality::Stale);
        assert_eq!(trip.metrics().average_tenths.quality, Quality::Stale);
        trip.reset();
        assert_eq!(trip.snapshot(), TripState::default());
        trip.observe(6000, valid(0)).unwrap();
        assert_eq!(trip.metrics().distance_tenths, Reading::valid(0));
    }
    #[test]
    fn initial_unavailable_sample_does_not_start_a_journey() {
        let mut trip = Trip::new(1000);
        trip.observe(0, Reading::unavailable(0)).unwrap();
        trip.observe(1000, valid(0)).unwrap();
        assert_eq!(trip.snapshot().elapsed_ms, 0);
        assert_eq!(trip.metrics().distance_tenths, Reading::valid(0));
    }
    #[test]
    fn interrupted_clock_keeps_totals_and_reanchors_without_inventing_time() {
        let mut trip = Trip::new(2_000);
        trip.observe(1_000, valid(36)).unwrap();
        trip.observe(2_000, valid(36)).unwrap();
        let before = trip.snapshot();
        trip.mark_clock_discontinuity();
        let interrupted = trip.snapshot();
        assert_eq!(interrupted.distance_mm, before.distance_mm);
        assert_eq!(interrupted.elapsed_ms, before.elapsed_ms);
        assert_eq!(trip.metrics().distance_tenths.quality, Quality::Stale);
        assert_eq!(trip.metrics().elapsed_seconds.quality, Quality::Stale);
        assert_eq!(trip.metrics().average_tenths.quality, Quality::Stale);
        trip.mark_clock_discontinuity();
        assert_eq!(trip.snapshot(), interrupted);
        trip.observe(10, valid(36)).unwrap();
        assert_eq!(trip.snapshot(), interrupted);
        trip.observe(1_010, valid(36)).unwrap();
        assert_eq!(trip.snapshot().distance_mm, 20_000);
        assert_eq!(trip.snapshot().elapsed_ms, 2_000);
        assert_eq!(trip.metrics().distance_tenths.quality, Quality::Stale);
        assert_eq!(trip.metrics().elapsed_seconds.quality, Quality::Stale);
        let restored = Trip::restore(trip.snapshot(), 2_000, ResumePolicy::Continuous).unwrap();
        assert_eq!(restored.metrics(), trip.metrics());
        trip.reset();
        assert_eq!(trip.snapshot(), TripState::default());
        trip.observe(2_000, valid(36)).unwrap();
        assert_eq!(trip.metrics().elapsed_seconds.quality, Quality::Valid);
    }

    #[test]
    fn interrupted_clock_before_journey_does_not_invent_an_incomplete_trip() {
        let mut trip = Trip::new(1_000);
        trip.observe(100, Reading::unavailable(0)).unwrap();
        trip.mark_clock_discontinuity();
        assert_eq!(trip.snapshot(), TripState::default());
        trip.observe(1, valid(36)).unwrap();
        assert_eq!(trip.metrics().elapsed_seconds, Reading::valid(0));
        assert_eq!(trip.metrics().distance_tenths, Reading::valid(0));
    }
    #[test]
    fn regression_invalidates_trip_and_requires_explicit_clock_recovery() {
        let mut trip = Trip::new(2_000);
        trip.observe(100, valid(36)).unwrap();
        trip.observe(1_100, valid(36)).unwrap();
        let before = trip.snapshot();
        assert_eq!(
            trip.observe(99, valid(36)),
            Err(TripError::ClockWentBackwards)
        );
        assert_eq!(trip.snapshot().distance_mm, before.distance_mm);
        assert_eq!(trip.snapshot().elapsed_ms, before.elapsed_ms);
        assert_eq!(trip.metrics().distance_tenths.quality, Quality::Stale);
        assert_eq!(trip.metrics().elapsed_seconds.quality, Quality::Stale);
        assert_eq!(
            trip.observe(2_100, valid(36)),
            Err(TripError::ClockWentBackwards)
        );
        trip.mark_clock_discontinuity();
        trip.observe(10, valid(36)).unwrap();
        assert_eq!(trip.snapshot().distance_mm, before.distance_mm);
        assert_eq!(trip.snapshot().elapsed_ms, before.elapsed_ms);
        trip.observe(1_010, valid(36)).unwrap();
        assert_eq!(trip.snapshot().distance_mm, before.distance_mm + 10_000);
        assert_eq!(trip.snapshot().elapsed_ms, before.elapsed_ms + 1_000);
        assert_eq!(trip.metrics().average_tenths.quality, Quality::Stale);
    }
    #[test]
    fn regression_before_trip_start_blocks_until_explicit_reset() {
        let mut trip = Trip::new(1_000);
        trip.observe(100, Reading::unavailable(0)).unwrap();
        assert_eq!(
            trip.observe(99, valid(36)),
            Err(TripError::ClockWentBackwards)
        );
        assert_eq!(trip.snapshot(), TripState::default());
        assert_eq!(
            trip.observe(101, valid(36)),
            Err(TripError::ClockWentBackwards)
        );
        trip.reset();
        trip.observe(1, valid(36)).unwrap();
        assert_eq!(trip.metrics().elapsed_seconds, Reading::valid(0));
    }
    #[test]
    fn arithmetic_overflow_does_not_mutate_state() {
        let mut trip = Trip::new(u64::MAX);
        trip.observe(100, valid(u16::MAX)).unwrap();
        let before = trip.snapshot();
        assert_eq!(
            trip.observe(u64::MAX, valid(1)),
            Err(TripError::ArithmeticOverflow)
        );
        assert_eq!(trip.snapshot(), before);
        trip.observe(101, valid(1)).unwrap();
        assert_eq!(trip.snapshot().elapsed_ms, 1);
    }

    #[test]
    fn large_intervals_match_exact_reference_and_only_real_overflow_fails() {
        let initial = TripState {
            elapsed_ms: 1,
            distance_mm: 0,
            remainder: 17,
            started: true,
            complete: true,
            elapsed_complete: true,
        };
        for speed in [0, 1, 3, 4, u16::MAX] {
            for delta in [0, 1, 17, 18, 19, 1_000, u64::MAX - 1] {
                let mut trip = Trip::restore(initial, u64::MAX, ResumePolicy::Continuous).unwrap();
                trip.observe(0, valid(speed)).unwrap();
                let numerator = u128::from(speed) * u128::from(delta) * 5 + 17;
                let expected = numerator / 18;
                let result = trip.observe(delta, valid(speed));
                if expected > u128::from(u64::MAX) {
                    assert_eq!(result, Err(TripError::ArithmeticOverflow));
                    assert_eq!(trip.snapshot(), initial);
                } else {
                    result.unwrap();
                    let actual = trip.snapshot();
                    assert_eq!(actual.distance_mm, expected as u64);
                    assert_eq!(actual.remainder, (numerator % 18) as u8);
                    assert_eq!(actual.elapsed_ms, 1 + delta);
                }
            }
        }
    }
    #[test]
    fn conflicting_same_time_samples_invalidate_the_interval_and_survive_checkpoint() {
        let mut trip = Trip::new(10_000);
        trip.observe(0, valid(36)).unwrap();
        trip.observe(1_000, valid(36)).unwrap();
        let before = trip.snapshot();
        trip.observe(1_000, valid(36)).unwrap();
        assert_eq!(trip.snapshot(), before);
        assert_eq!(
            trip.observe(1_000, valid(72)),
            Err(TripError::ConflictingSample)
        );
        assert_eq!(trip.snapshot().distance_mm, 10_000);
        assert!(!trip.snapshot().complete);
        let checkpoint = trip.snapshot();
        let restored = Trip::restore(checkpoint, 10_000, ResumePolicy::Unknown).unwrap();
        assert_eq!(restored.metrics().distance_tenths.quality, Quality::Stale);
        trip.observe(2_000, valid(36)).unwrap();
        assert_eq!(trip.snapshot().distance_mm, 10_000);
        assert_eq!(trip.metrics().elapsed_seconds, Reading::valid(2));
        trip.observe(3_000, valid(36)).unwrap();
        assert_eq!(trip.snapshot().distance_mm, 20_000);
        assert_eq!(trip.metrics().distance_tenths.quality, Quality::Stale);
    }
    #[test]
    fn conflicting_initial_samples_do_not_invent_a_journey_start() {
        let mut trip = Trip::new(10_000);
        trip.observe(0, Reading::unavailable(0)).unwrap();
        assert_eq!(
            trip.observe(0, valid(36)),
            Err(TripError::ConflictingSample)
        );
        assert!(!trip.snapshot().started);
        trip.observe(1_000, valid(36)).unwrap();
        assert_eq!(trip.snapshot().elapsed_ms, 0);
        assert_eq!(trip.metrics().distance_tenths, Reading::valid(0));
    }
    #[test]
    fn restoration_requires_valid_state_and_explicit_continuity() {
        let mut trip = Trip::new(1000);
        trip.observe(0, valid(36)).unwrap();
        trip.observe(1000, valid(36)).unwrap();
        let state = trip.snapshot();
        let resumed = Trip::restore(state, 1000, ResumePolicy::Unknown).unwrap();
        assert_eq!(resumed.metrics().distance_tenths.quality, Quality::Stale);
        assert_eq!(resumed.metrics().elapsed_seconds.quality, Quality::Stale);
        assert_eq!(resumed.metrics().average_tenths.quality, Quality::Stale);
        let resumed = Trip::restore(state, 1000, ResumePolicy::Continuous).unwrap();
        assert_eq!(resumed.snapshot(), state);
        let mut bad = state;
        bad.remainder = 18;
        assert!(matches!(
            Trip::restore(bad, 1000, ResumePolicy::Unknown),
            Err(TripError::InvalidState)
        ));
    }
    #[test]
    fn average_requires_both_distance_and_elapsed_time_to_be_complete() {
        let state = TripState {
            elapsed_ms: 1000,
            distance_mm: 10_000,
            started: true,
            complete: true,
            elapsed_complete: false,
            ..TripState::default()
        };
        let trip = Trip::restore(state, 1000, ResumePolicy::Continuous).unwrap();
        assert_eq!(trip.metrics().distance_tenths.quality, Quality::Valid);
        assert_eq!(trip.metrics().elapsed_seconds.quality, Quality::Stale);
        assert_eq!(trip.metrics().average_tenths.quality, Quality::Stale);
    }
}
