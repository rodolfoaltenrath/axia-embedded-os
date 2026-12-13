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
    /// A valid input was already expired; it was treated as unavailable.
    InvalidSpeedDeadline,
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
    previous_valid_until: Option<u64>,
    max_gap_ms: u64,
    clock_faulted: bool,
}
impl Trip {
    pub fn new(max_gap_ms: u64) -> Self {
        Self {
            state: TripState::default(),
            previous: None,
            previous_valid_until: None,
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
            previous_valid_until: None,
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
        self.previous_valid_until = None;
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
        self.previous_valid_until = None;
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
    /// the trip. Arithmetic overflow leaves state intact. This form does not
    /// supply an expiry for the new speed; use `observe_until` when one exists.
    /// Repeating a timestamp cannot extend an already recorded deadline.
    pub fn observe(&mut self, now_ms: u64, speed_kmh: Reading<u16>) -> Result<(), TripError> {
        self.observe_until(now_ms, speed_kmh, None)
    }

    /// Observe speed with its exclusive source-expiry deadline, when known.
    /// If the previous valid speed expired before this observation, the whole
    /// unobserved interval is conservatively excluded from distance and marked
    /// incomplete, even if a new valid speed is available now. A deadline at
    /// this exact observation still covers the preceding half-open interval.
    /// `None` means no representable deadline, not proof of unlimited freshness;
    /// the caller must propagate source changes and schedule its own wakeups.
    /// A valid reading already expired at `now_ms` is recorded as unavailable
    /// and returns `InvalidSpeedDeadline`. It cannot preserve an old speed or
    /// hide a later clock regression. Clock and arithmetic errors take precedence.
    pub fn observe_until(
        &mut self,
        now_ms: u64,
        speed_kmh: Reading<u16>,
        valid_until_ms: Option<u64>,
    ) -> Result<(), TripError> {
        if speed_kmh.quality == Quality::Valid
            && valid_until_ms.is_some_and(|deadline| now_ms >= deadline)
        {
            return match self.observe_current(now_ms, Reading::unavailable(speed_kmh.value), None) {
                Ok(()) | Err(TripError::ConflictingSample) => Err(TripError::InvalidSpeedDeadline),
                Err(error) => Err(error),
            };
        }
        self.observe_current(now_ms, speed_kmh, valid_until_ms)
    }

    fn observe_current(
        &mut self,
        now_ms: u64,
        speed_kmh: Reading<u16>,
        valid_until_ms: Option<u64>,
    ) -> Result<(), TripError> {
        if self.clock_faulted {
            return Err(TripError::ClockWentBackwards);
        }
        if self
            .previous
            .is_some_and(|(previous_ms, _)| now_ms < previous_ms)
        {
            self.mark_clock_discontinuity();
            self.clock_faulted = true;
            return Err(TripError::ClockWentBackwards);
        }
        let current_speed = (speed_kmh.quality == Quality::Valid).then_some(speed_kmh.value);
        let current_deadline = current_speed.and(valid_until_ms);
        let Some((previous_ms, previous_speed)) = self.previous else {
            self.previous = Some((now_ms, current_speed));
            self.previous_valid_until = current_deadline;
            if current_speed.is_some() {
                self.state.started = true;
            } else if self.state.started {
                // A restored journey has no anchor yet, but an unavailable
                // first observation still proves speed coverage was lost.
                self.state.complete = false;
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
                self.previous_valid_until = match (self.previous_valid_until, current_deadline) {
                    (Some(old), Some(new)) => Some(old.min(new)),
                    (Some(old), None) => Some(old),
                    (None, deadline) => deadline,
                };
                return Ok(());
            }
            if self.state.started {
                self.state.complete = false;
            }
            self.previous = Some((previous_ms, None));
            self.previous_valid_until = None;
            return Err(TripError::ConflictingSample);
        }
        let previous_speed = if self
            .previous_valid_until
            .is_some_and(|deadline| now_ms > deadline)
        {
            None
        } else {
            previous_speed
        };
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
        self.previous_valid_until = current_deadline;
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
    fn expired_speed_deadline_cannot_bridge_a_delayed_observation() {
        let speed = Reading::valid(36);
        let mut late = Trip::new(10_000);
        late.observe_until(0, speed, Some(1_000)).unwrap();
        late.observe_until(1_500, speed, Some(3_000)).unwrap();
        assert_eq!(late.snapshot().distance_mm, 0);
        assert_eq!(late.snapshot().elapsed_ms, 1_500);
        assert!(!late.snapshot().complete);
        assert!(late.snapshot().elapsed_complete);
        late.observe_until(2_000, speed, Some(3_000)).unwrap();
        assert_eq!(late.snapshot().distance_mm, 5_000);
        assert_eq!(late.metrics().distance_tenths.quality, Quality::Stale);

        let mut boundary = Trip::new(10_000);
        boundary.observe_until(0, speed, Some(1_000)).unwrap();
        boundary.observe_until(1_000, speed, Some(2_000)).unwrap();
        assert_eq!(boundary.snapshot().distance_mm, 10_000);
        assert!(boundary.snapshot().complete);
    }

    #[test]
    fn deadline_rejection_and_duplicates_cannot_extend_old_validity() {
        let speed = Reading::valid(36);
        let mut trip = Trip::new(10_000);
        trip.observe_until(10, speed, Some(20)).unwrap();
        assert_eq!(
            trip.observe_until(15, speed, Some(15)),
            Err(TripError::InvalidSpeedDeadline)
        );
        assert_eq!(trip.snapshot().elapsed_ms, 5);
        assert_eq!(trip.snapshot().distance_mm, 0);
        assert!(!trip.snapshot().complete);
        trip.observe_until(16, speed, Some(30)).unwrap();
        assert_eq!(trip.snapshot().distance_mm, 0);
        trip.observe_until(17, speed, Some(30)).unwrap();
        assert_eq!(trip.snapshot().distance_mm, 10);

        let mut trip = Trip::new(10_000);
        trip.observe_until(10, speed, Some(20)).unwrap();
        trip.observe_until(10, speed, Some(100)).unwrap();
        trip.observe(10, speed).unwrap();
        trip.observe_until(21, speed, Some(30)).unwrap();
        assert_eq!(trip.snapshot().distance_mm, 0);
        assert!(!trip.snapshot().complete);

        let mut backward = Trip::new(10_000);
        backward.observe_until(10, speed, Some(20)).unwrap();
        assert_eq!(
            backward.observe_until(9, speed, Some(9)),
            Err(TripError::ClockWentBackwards)
        );
        assert_eq!(
            backward.observe_until(11, speed, Some(20)),
            Err(TripError::ClockWentBackwards)
        );
    }

    #[test]
    fn expired_input_records_time_and_cannot_hide_regression_or_conflict() {
        let speed = Reading::valid(36);
        let mut trip = Trip::new(10_000);
        trip.observe_until(10, speed, Some(100)).unwrap();
        assert_eq!(
            trip.observe_until(20, speed, Some(20)),
            Err(TripError::InvalidSpeedDeadline)
        );
        assert_eq!(
            trip.observe_until(19, speed, Some(30)),
            Err(TripError::ClockWentBackwards)
        );
        assert_eq!(
            trip.observe_until(21, speed, Some(30)),
            Err(TripError::ClockWentBackwards)
        );

        let mut same_tick = Trip::new(10_000);
        same_tick.observe_until(10, speed, Some(100)).unwrap();
        assert_eq!(
            same_tick.observe_until(10, speed, Some(10)),
            Err(TripError::InvalidSpeedDeadline)
        );
        assert!(!same_tick.snapshot().complete);
        same_tick.observe_until(11, speed, Some(30)).unwrap();
        assert_eq!(same_tick.snapshot().distance_mm, 0);

        let mut not_started = Trip::new(10_000);
        assert_eq!(
            not_started.observe_until(10, speed, Some(9)),
            Err(TripError::InvalidSpeedDeadline)
        );
        assert!(!not_started.snapshot().started);
        assert_eq!(
            not_started.observe_until(9, speed, Some(20)),
            Err(TripError::ClockWentBackwards)
        );
    }

    #[test]
    fn expired_first_observation_invalidates_restored_distance() {
        let state = TripState {
            elapsed_ms: 1_000,
            distance_mm: 1_000,
            started: true,
            ..TripState::default()
        };
        let mut trip = Trip::restore(state, 1_000, ResumePolicy::Continuous).unwrap();
        assert_eq!(
            trip.observe_until(10, Reading::valid(36), Some(10)),
            Err(TripError::InvalidSpeedDeadline)
        );
        assert_eq!(trip.snapshot().distance_mm, state.distance_mm);
        assert_eq!(trip.snapshot().elapsed_ms, state.elapsed_ms);
        assert!(!trip.snapshot().complete);
        assert!(trip.snapshot().elapsed_complete);
        assert_eq!(trip.metrics().distance_tenths.quality, Quality::Stale);
        trip.observe_until(11, Reading::valid(36), Some(100))
            .unwrap();
        assert_eq!(trip.snapshot().distance_mm, state.distance_mm);

        let mut unavailable = Trip::restore(state, 1_000, ResumePolicy::Continuous).unwrap();
        unavailable.observe(10, Reading::unavailable(0)).unwrap();
        assert!(!unavailable.snapshot().complete);
        assert!(unavailable.snapshot().elapsed_complete);
    }

    #[test]
    fn arithmetic_failure_takes_precedence_over_expired_input() {
        let state = TripState {
            elapsed_ms: u64::MAX,
            started: true,
            ..TripState::default()
        };
        let mut trip = Trip::restore(state, 10, ResumePolicy::Continuous).unwrap();
        trip.observe_until(0, Reading::valid(36), Some(10)).unwrap();
        assert_eq!(
            trip.observe_until(1, Reading::valid(36), Some(1)),
            Err(TripError::ArithmeticOverflow)
        );
        assert_eq!(trip.snapshot(), state);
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
