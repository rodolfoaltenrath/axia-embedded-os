//! Bounded timer bookkeeping in one monotonic millisecond clock domain.
//!
//! This does not read a clock, run callbacks, synchronize producers, or wake a
//! sleeping CPU. The platform must arrange wakeup by `next_deadline` and poll
//! again after any wake. A new clock epoch requires a new `Timers` instance.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerError {
    InvalidSlot,
    ZeroPeriod,
    ClockWentBackwards,
    ClockUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Timer {
    deadline: u64,
    period: Option<u64>,
}

/// A single delivery for an elapsed timer. Periodic expirations are coalesced:
/// `missed` is the number of additional periods already elapsed. A periodic
/// timer is disarmed if its next deadline cannot be represented in `u64`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Expiration {
    pub slot: usize,
    pub deadline_ms: u64,
    pub missed: u64,
    pub rescheduled: bool,
}

/// Fixed-size timer table. Equal deadlines are delivered in slot order.
pub struct Timers<const N: usize> {
    slots: [Option<Timer>; N],
    last_now: Option<u64>,
    clock_fault: Option<TimerError>,
}

impl<const N: usize> Default for Timers<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Timers<N> {
    pub const fn new() -> Self {
        Self {
            slots: [None; N],
            last_now: None,
            clock_fault: None,
        }
    }

    /// Replace a slot with a one-shot or periodic timer. Past deadlines are
    /// allowed and will be returned on the next poll. Invalid requests leave
    /// the table unchanged. All deadlines must use the polling clock's epoch.
    pub fn arm(
        &mut self,
        slot: usize,
        deadline_ms: u64,
        period_ms: Option<u64>,
    ) -> Result<(), TimerError> {
        if let Some(fault) = self.clock_fault {
            return Err(fault);
        }
        let timer = self.slots.get_mut(slot).ok_or(TimerError::InvalidSlot)?;
        if period_ms == Some(0) {
            return Err(TimerError::ZeroPeriod);
        }
        *timer = Some(Timer {
            deadline: deadline_ms,
            period: period_ms,
        });
        Ok(())
    }

    pub fn cancel(&mut self, slot: usize) -> Result<bool, TimerError> {
        if let Some(fault) = self.clock_fault {
            return Err(fault);
        }
        Ok(self
            .slots
            .get_mut(slot)
            .ok_or(TimerError::InvalidSlot)?
            .take()
            .is_some())
    }

    /// A fault is not an empty table and must not be treated as permission to
    /// wait indefinitely. Recover by constructing a table for a trusted epoch.
    pub fn next_deadline(&self) -> Result<Option<u64>, TimerError> {
        if let Some(fault) = self.clock_fault {
            return Err(fault);
        }
        Ok(self.slots.iter().flatten().map(|t| t.deadline).min())
    }

    /// Report an unavailable clock. Faults latch until a new table is created;
    /// pending timers cannot be safely translated to a replacement epoch here.
    pub fn clock_unavailable(&mut self) {
        if self.clock_fault.is_none() {
            self.clock_fault = Some(TimerError::ClockUnavailable);
        }
    }

    pub fn clock_fault(&self) -> Option<TimerError> {
        self.clock_fault
    }

    /// Return at most one due timer. Repeated calls drain other due slots.
    /// A backward clock leaves timers unchanged and latches a fault, even if
    /// a later timestamp reaches the previous high-water mark.
    pub fn poll(&mut self, now_ms: u64) -> Result<Option<Expiration>, TimerError> {
        if let Some(fault) = self.clock_fault {
            return Err(fault);
        }
        if self.last_now.is_some_and(|last| now_ms < last) {
            self.clock_fault = Some(TimerError::ClockWentBackwards);
            return Err(TimerError::ClockWentBackwards);
        }
        self.last_now = Some(now_ms);
        let Some((slot, timer)) = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(slot, timer)| timer.map(|timer| (slot, timer)))
            .filter(|(_, timer)| timer.deadline <= now_ms)
            .min_by_key(|(_, timer)| timer.deadline)
        else {
            return Ok(None);
        };
        let missed = timer
            .period
            .map_or(0, |period| (now_ms - timer.deadline) / period);
        let next = timer.period.and_then(|period| {
            missed
                .checked_add(1)
                .and_then(|steps| steps.checked_mul(period))
                .and_then(|advance| timer.deadline.checked_add(advance))
                .map(|deadline| Timer {
                    deadline,
                    period: Some(period),
                })
        });
        self.slots[slot] = next;
        Ok(Some(Expiration {
            slot,
            deadline_ms: timer.deadline,
            missed,
            rescheduled: next.is_some(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_due_timers_and_coalesces_without_phase_drift() {
        let mut timers = Timers::<3>::new();
        timers.arm(2, 10, Some(5)).unwrap();
        timers.arm(1, 10, None).unwrap();
        timers.arm(0, 12, None).unwrap();
        assert_eq!(timers.next_deadline(), Ok(Some(10)));
        assert_eq!(timers.poll(9), Ok(None));
        assert_eq!(
            timers.poll(22).unwrap().unwrap(),
            Expiration {
                slot: 1,
                deadline_ms: 10,
                missed: 0,
                rescheduled: false
            }
        );
        assert_eq!(
            timers.poll(22).unwrap().unwrap(),
            Expiration {
                slot: 2,
                deadline_ms: 10,
                missed: 2,
                rescheduled: true
            }
        );
        assert_eq!(timers.poll(22).unwrap().unwrap().slot, 0);
        assert_eq!(timers.next_deadline(), Ok(Some(25)));
        assert_eq!(timers.poll(22), Ok(None));
        assert_eq!(timers.poll(25).unwrap().unwrap().missed, 0);
        assert_eq!(timers.next_deadline(), Ok(Some(30)));
    }

    #[test]
    fn rejects_invalid_requests_and_latches_clock_regression() {
        let mut timers = Timers::<1>::new();
        timers.arm(0, 100, Some(10)).unwrap();
        assert_eq!(timers.arm(0, 0, Some(0)), Err(TimerError::ZeroPeriod));
        assert_eq!(timers.arm(1, 0, None), Err(TimerError::InvalidSlot));
        assert_eq!(timers.poll(99), Ok(None));
        assert_eq!(timers.poll(98), Err(TimerError::ClockWentBackwards));
        assert_eq!(timers.clock_fault(), Some(TimerError::ClockWentBackwards));
        assert_eq!(timers.next_deadline(), Err(TimerError::ClockWentBackwards));
        assert_eq!(timers.poll(100), Err(TimerError::ClockWentBackwards));
        assert_eq!(
            timers.arm(0, 100, None),
            Err(TimerError::ClockWentBackwards)
        );
        assert_eq!(timers.cancel(0), Err(TimerError::ClockWentBackwards));
        timers.clock_unavailable();
        assert_eq!(timers.clock_fault(), Some(TimerError::ClockWentBackwards));
        let mut replacement = Timers::<1>::new();
        replacement.arm(0, 100, None).unwrap();
        assert_eq!(replacement.poll(100).unwrap().unwrap().slot, 0);
        assert_eq!(replacement.cancel(0), Ok(false));
        assert_eq!(replacement.cancel(1), Err(TimerError::InvalidSlot));
        assert_eq!(Timers::<0>::new().next_deadline(), Ok(None));
    }

    #[test]
    fn unavailable_clock_never_looks_like_an_empty_table() {
        let mut timers = Timers::<1>::new();
        timers.arm(0, 100, None).unwrap();
        timers.clock_unavailable();
        assert_eq!(timers.clock_fault(), Some(TimerError::ClockUnavailable));
        assert_eq!(timers.next_deadline(), Err(TimerError::ClockUnavailable));
        assert_eq!(timers.poll(100), Err(TimerError::ClockUnavailable));
        assert_eq!(timers.arm(0, 200, None), Err(TimerError::ClockUnavailable));
    }

    #[test]
    fn exhausts_deadline_space_without_wrapping() {
        let mut timers = Timers::<2>::new();
        timers.arm(0, u64::MAX - 1, Some(1)).unwrap();
        let event = timers.poll(u64::MAX).unwrap().unwrap();
        assert_eq!(event.missed, 1);
        assert!(!event.rescheduled);
        timers.arm(1, 0, Some(1)).unwrap();
        let event = timers.poll(u64::MAX).unwrap().unwrap();
        assert_eq!(event.missed, u64::MAX);
        assert!(!event.rescheduled);
        assert_eq!(timers.next_deadline(), Ok(None));
    }
}
