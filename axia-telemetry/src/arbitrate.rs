//! Select one reading from independently timestamped sources of the same field.
//!
//! Slot order is priority order; this module does not decide which physical
//! sensors are trustworthy, compare plausibility, or synchronize producers.
//! All times must share the receiving platform's monotonic epoch.
use crate::{aggregate::Timed, Quality, Reading};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidSource,
    ClockUnavailable,
    ClockWentBackwards,
    FutureCapture,
    OldOrDuplicateCapture,
    ConflictingCapture,
}

/// The caller must propagate `Unavailable` or a clock error as an unavailable
/// field; retaining the previously selected value would hide a source failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection<T: Copy> {
    Reading {
        source: usize,
        reading: Timed<Reading<T>>,
        /// Re-evaluate at this time, or earlier on a source update.
        deadline_ms: Option<u64>,
    },
    Unavailable,
}

/// Why a source is or is not eligible at the selector's last observed time.
/// `Eligible` means the source meets the selection rules, but a higher-priority
/// source may win. This does not establish sensor accuracy or actual freshness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceState {
    NeverObserved,
    InvalidatedByClock,
    NonValid(Quality),
    Expired,
    BlockedByPublishedCapture,
    Eligible,
    Selected,
}

/// Bounded selector for a single field. Lower slot numbers have priority.
/// A fallback must have a strictly newer capture than the last published value;
/// otherwise it waits for another sample instead of moving time backwards.
pub struct Selector<T: Copy + PartialEq, const N: usize> {
    sources: [Option<Timed<Reading<T>>>; N],
    usable: [bool; N],
    max_age_ms: [u64; N],
    last_now_ms: Option<u64>,
    published_at_ms: Option<u64>,
    selected: Option<(usize, Timed<Reading<T>>)>,
}

impl<T: Copy + PartialEq, const N: usize> Selector<T, N> {
    pub const fn new(max_age_ms: [u64; N]) -> Self {
        Self {
            sources: [None; N],
            usable: [false; N],
            max_age_ms,
            last_now_ms: None,
            published_at_ms: None,
            selected: None,
        }
    }

    /// Adopt a separately established clock epoch, retaining age limits but
    /// discarding all sources, selections and timestamps. The caller must
    /// discard old-epoch messages and coordinate every other clock consumer.
    pub fn begin_clock_epoch(&mut self) {
        *self = Self::new(self.max_age_ms);
    }

    pub(crate) fn check_clock(&mut self, now_ms: Option<u64>) -> Result<u64, Error> {
        let Some(now) = now_ms else {
            self.selected = None;
            self.usable.fill(false);
            return Err(Error::ClockUnavailable);
        };
        if self.last_now_ms.is_some_and(|last| now < last) {
            self.selected = None;
            self.usable.fill(false);
            return Err(Error::ClockWentBackwards);
        }
        self.last_now_ms = Some(now);
        Ok(now)
    }

    /// Store a source update, including explicit unavailable or invalid data.
    /// Older and identical duplicate captures leave the source untouched.
    /// A conflicting duplicate invalidates that source until a newer capture.
    /// Clock failure invalidates cached captures even for an invalid source;
    /// in that case the clock error takes precedence over `InvalidSource`.
    pub fn observe(
        &mut self,
        source: usize,
        reading: Timed<Reading<T>>,
        now_ms: Option<u64>,
    ) -> Result<(), Error> {
        let now = self.check_clock(now_ms)?;
        if source >= N {
            return Err(Error::InvalidSource);
        }
        if reading.captured_at_ms > now {
            return Err(Error::FutureCapture);
        }
        let slot = &mut self.sources[source];
        if let Some(old) = slot {
            if reading.captured_at_ms < old.captured_at_ms {
                return Err(Error::OldOrDuplicateCapture);
            }
            if reading.captured_at_ms == old.captured_at_ms {
                if reading.value != old.value {
                    old.value.quality = Quality::Invalid;
                    if self
                        .selected
                        .is_some_and(|(selected, _)| selected == source)
                    {
                        self.selected = None;
                    }
                    return Err(Error::ConflictingCapture);
                }
                return Err(Error::OldOrDuplicateCapture);
            }
        }
        *slot = Some(reading);
        self.usable[source] = true;
        Ok(())
    }

    /// Inspect one slot without changing selection or advancing the clock.
    /// Age uses the last clock observation, not the current wall time. Call
    /// `select` after updates and at deadlines before relying on this state.
    /// A clock failure invalidates retained captures until a newer update.
    pub fn source_state(&self, source: usize) -> Result<SourceState, Error> {
        let item = self.sources.get(source).ok_or(Error::InvalidSource)?;
        let Some(reading) = *item else {
            return Ok(SourceState::NeverObserved);
        };
        if !self.usable[source] {
            return Ok(SourceState::InvalidatedByClock);
        }
        if reading.value.quality != Quality::Valid {
            return Ok(SourceState::NonValid(reading.value.quality));
        }
        let now = self.last_now_ms.expect("accepted captures require a clock");
        if now - reading.captured_at_ms >= self.max_age_ms[source] {
            return Ok(SourceState::Expired);
        }
        let unchanged = self.selected == Some((source, reading));
        if self.published_at_ms.is_some_and(|old| {
            reading.captured_at_ms < old || (reading.captured_at_ms == old && !unchanged)
        }) {
            return Ok(SourceState::BlockedByPublishedCapture);
        }
        Ok(if unchanged {
            SourceState::Selected
        } else {
            SourceState::Eligible
        })
    }

    /// Select the highest-priority valid, unexpired, publishable capture.
    /// An unchanged selection may be returned again with its original time.
    /// Call on every source update and by the returned deadline. On an error,
    /// propagate unavailable and require a newer capture before recovery.
    pub fn select(&mut self, now_ms: Option<u64>) -> Result<Selection<T>, Error> {
        let now = self.check_clock(now_ms)?;
        for (source, item) in self.sources.iter().enumerate() {
            let Some(reading) = *item else { continue };
            if !self.usable[source]
                || reading.value.quality != Quality::Valid
                || now - reading.captured_at_ms >= self.max_age_ms[source]
            {
                continue;
            }
            let unchanged = self.selected == Some((source, reading));
            if self.published_at_ms.is_some_and(|old| {
                reading.captured_at_ms < old || (reading.captured_at_ms == old && !unchanged)
            }) {
                continue;
            }
            self.published_at_ms = Some(reading.captured_at_ms);
            self.selected = Some((source, reading));
            return Ok(Selection::Reading {
                source,
                reading,
                deadline_ms: reading.captured_at_ms.checked_add(self.max_age_ms[source]),
            });
        }
        self.selected = None;
        Ok(Selection::Unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(value: u16, time: u64) -> Timed<Reading<u16>> {
        Timed {
            value: Reading::valid(value),
            captured_at_ms: time,
        }
    }

    #[test]
    fn source_diagnostics_follow_priority_expiry_conflict_and_clock_recovery() {
        let mut selector = Selector::<u16, 2>::new([10, 100]);
        assert_eq!(selector.source_state(2), Err(Error::InvalidSource));
        assert_eq!(selector.source_state(0), Ok(SourceState::NeverObserved));
        selector.observe(0, reading(40, 10), Some(10)).unwrap();
        selector.observe(1, reading(30, 10), Some(10)).unwrap();
        assert_eq!(selector.source_state(0), Ok(SourceState::Eligible));
        selector.select(Some(10)).unwrap();
        assert_eq!(selector.source_state(0), Ok(SourceState::Selected));
        assert_eq!(
            selector.source_state(1),
            Ok(SourceState::BlockedByPublishedCapture)
        );
        selector.observe(1, reading(31, 11), Some(11)).unwrap();
        selector.select(Some(11)).unwrap();
        assert_eq!(selector.source_state(1), Ok(SourceState::Eligible));
        selector.select(Some(20)).unwrap();
        assert_eq!(selector.source_state(0), Ok(SourceState::Expired));
        assert_eq!(selector.source_state(1), Ok(SourceState::Selected));
        assert_eq!(
            selector.observe(1, reading(32, 11), Some(20)),
            Err(Error::ConflictingCapture)
        );
        assert_eq!(
            selector.source_state(1),
            Ok(SourceState::NonValid(Quality::Invalid))
        );
        assert_eq!(selector.select(None), Err(Error::ClockUnavailable));
        assert_eq!(
            selector.source_state(0),
            Ok(SourceState::InvalidatedByClock)
        );
        assert_eq!(
            selector.source_state(1),
            Ok(SourceState::InvalidatedByClock)
        );
        selector.observe(1, reading(33, 21), Some(21)).unwrap();
        selector.select(Some(21)).unwrap();
        assert_eq!(selector.source_state(1), Ok(SourceState::Selected));
        selector.begin_clock_epoch();
        assert_eq!(selector.source_state(1), Ok(SourceState::NeverObserved));
    }

    #[test]
    fn new_epoch_discards_selection_and_preserves_each_age_limit() {
        let mut selector = Selector::<u16, 2>::new([3, 10]);
        selector.observe(0, reading(40, 100), Some(100)).unwrap();
        selector.observe(1, reading(30, 101), Some(101)).unwrap();
        assert!(matches!(
            selector.select(Some(101)),
            Ok(Selection::Reading { source: 0, .. })
        ));
        selector.begin_clock_epoch();
        assert_eq!(selector.select(Some(0)), Ok(Selection::Unavailable));
        selector.observe(0, reading(41, 1), Some(1)).unwrap();
        selector.observe(1, reading(31, 2), Some(2)).unwrap();
        assert!(matches!(
            selector.select(Some(2)),
            Ok(Selection::Reading {
                source: 0,
                deadline_ms: Some(4),
                ..
            })
        ));
        assert!(matches!(
            selector.select(Some(4)),
            Ok(Selection::Reading {
                source: 1,
                deadline_ms: Some(12),
                ..
            })
        ));
        assert_eq!(selector.select(Some(12)), Ok(Selection::Unavailable));
    }

    #[test]
    fn invalid_source_cannot_hide_clock_loss_or_regression() {
        for bad_time in [None, Some(9)] {
            let mut selector = Selector::<u16, 1>::new([100]);
            selector.observe(0, reading(10, 10), Some(10)).unwrap();
            assert!(matches!(
                selector.select(Some(10)),
                Ok(Selection::Reading { .. })
            ));
            let expected = if bad_time.is_none() {
                Error::ClockUnavailable
            } else {
                Error::ClockWentBackwards
            };
            assert_eq!(
                selector.observe(1, reading(11, 10), bad_time),
                Err(expected)
            );
            assert_eq!(selector.select(Some(10)), Ok(Selection::Unavailable));
            selector.observe(0, reading(12, 11), Some(11)).unwrap();
            assert!(matches!(
                selector.select(Some(11)),
                Ok(Selection::Reading { .. })
            ));
        }
        let mut selector = Selector::<u16, 1>::new([100]);
        selector.observe(0, reading(10, 10), Some(10)).unwrap();
        assert_eq!(
            selector.observe(1, reading(11, 20), Some(20)),
            Err(Error::InvalidSource)
        );
        assert_eq!(selector.select(Some(19)), Err(Error::ClockWentBackwards));
    }

    #[test]
    fn priority_failover_and_recovery_preserve_capture_times() {
        let mut selector = Selector::<u16, 2>::new([100, 200]);
        selector.observe(0, reading(40, 10), Some(10)).unwrap();
        assert!(matches!(
            selector.select(Some(10)),
            Ok(Selection::Reading {
                source: 0,
                deadline_ms: Some(110),
                ..
            })
        ));
        selector.observe(1, reading(42, 50), Some(50)).unwrap();
        assert!(matches!(
            selector.select(Some(50)),
            Ok(Selection::Reading { source: 0, .. })
        ));
        assert_eq!(
            selector.select(Some(110)),
            Ok(Selection::Reading {
                source: 1,
                reading: reading(42, 50),
                deadline_ms: Some(250)
            })
        );
        selector.observe(0, reading(41, 120), Some(120)).unwrap();
        assert!(matches!(
            selector.select(Some(120)),
            Ok(Selection::Reading { source: 0, .. })
        ));
    }

    #[test]
    fn old_fallback_and_clock_recovery_require_fresh_capture() {
        let mut selector = Selector::<u16, 2>::new([100, 1000]);
        selector.observe(1, reading(10, 1), Some(1)).unwrap();
        selector.observe(0, reading(20, 5), Some(5)).unwrap();
        assert!(matches!(
            selector.select(Some(5)),
            Ok(Selection::Reading { source: 0, .. })
        ));
        selector
            .observe(
                0,
                Timed {
                    value: Reading::unavailable(0),
                    captured_at_ms: 6,
                },
                Some(6),
            )
            .unwrap();
        assert_eq!(selector.select(Some(6)), Ok(Selection::Unavailable));
        selector.observe(1, reading(11, 7), Some(7)).unwrap();
        assert!(matches!(
            selector.select(Some(7)),
            Ok(Selection::Reading { source: 1, .. })
        ));
        assert_eq!(selector.select(None), Err(Error::ClockUnavailable));
        assert_eq!(selector.select(Some(6)), Err(Error::ClockWentBackwards));
        assert_eq!(selector.select(Some(7)), Ok(Selection::Unavailable));
        selector.observe(1, reading(12, 8), Some(8)).unwrap();
        assert!(matches!(
            selector.select(Some(8)),
            Ok(Selection::Reading { source: 1, .. })
        ));
    }

    #[test]
    fn rejects_invalid_updates_without_poisoning_sources() {
        let mut selector = Selector::<u16, 1>::new([10]);
        assert_eq!(
            selector.observe(1, reading(1, 0), Some(0)),
            Err(Error::InvalidSource)
        );
        assert_eq!(
            selector.observe(0, reading(1, 10), Some(9)),
            Err(Error::FutureCapture)
        );
        selector.observe(0, reading(2, 9), Some(9)).unwrap();
        assert_eq!(
            selector.observe(0, reading(3, 9), Some(9)),
            Err(Error::ConflictingCapture)
        );
        assert_eq!(
            selector.observe(0, reading(3, 8), Some(9)),
            Err(Error::OldOrDuplicateCapture)
        );
        assert_eq!(selector.select(Some(9)), Ok(Selection::Unavailable));
        assert_eq!(selector.select(Some(19)), Ok(Selection::Unavailable));
        assert_eq!(
            Selector::<u8, 0>::new([]).select(Some(0)),
            Ok(Selection::Unavailable)
        );
    }

    #[test]
    fn conflicting_capture_invalidates_only_its_source_until_newer_data() {
        let mut selector = Selector::<u16, 2>::new([100, 100]);
        selector.observe(0, reading(60, 10), Some(10)).unwrap();
        assert!(matches!(
            selector.select(Some(10)),
            Ok(Selection::Reading { source: 0, .. })
        ));
        assert_eq!(
            selector.observe(0, reading(60, 10), Some(10)),
            Err(Error::OldOrDuplicateCapture)
        );
        assert!(matches!(
            selector.select(Some(10)),
            Ok(Selection::Reading { source: 0, .. })
        ));
        selector.observe(1, reading(61, 11), Some(11)).unwrap();
        assert_eq!(
            selector.observe(0, reading(500, 10), Some(11)),
            Err(Error::ConflictingCapture)
        );
        assert!(matches!(
            selector.select(Some(11)),
            Ok(Selection::Reading { source: 1, .. })
        ));
        assert_eq!(
            selector.observe(0, reading(60, 10), Some(11)),
            Err(Error::ConflictingCapture)
        );
        assert!(matches!(
            selector.select(Some(11)),
            Ok(Selection::Reading { source: 1, .. })
        ));
        selector.observe(0, reading(62, 12), Some(12)).unwrap();
        assert!(matches!(
            selector.select(Some(12)),
            Ok(Selection::Reading { source: 0, .. })
        ));
    }

    #[test]
    fn clock_failure_invalidates_unpublished_and_backup_captures() {
        let mut selector = Selector::<u16, 2>::new([100, 100]);
        selector.observe(0, reading(60, 10), Some(10)).unwrap();
        selector.observe(1, reading(61, 11), Some(11)).unwrap();
        assert_eq!(selector.select(None), Err(Error::ClockUnavailable));
        assert_eq!(selector.select(Some(11)), Ok(Selection::Unavailable));
        assert_eq!(
            selector.observe(1, reading(61, 11), Some(11)),
            Err(Error::OldOrDuplicateCapture)
        );
        selector.observe(1, reading(62, 12), Some(12)).unwrap();
        assert!(matches!(
            selector.select(Some(12)),
            Ok(Selection::Reading { source: 1, .. })
        ));
        assert_eq!(selector.select(Some(11)), Err(Error::ClockWentBackwards));
        assert_eq!(selector.select(Some(12)), Ok(Selection::Unavailable));
        selector.observe(0, reading(63, 13), Some(13)).unwrap();
        assert!(matches!(
            selector.select(Some(13)),
            Ok(Selection::Reading { source: 0, .. })
        ));
    }
}
