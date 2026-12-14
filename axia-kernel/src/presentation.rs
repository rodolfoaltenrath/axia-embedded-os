//! Optional retry timing for a platform whose presentation can fail.
//!
//! The caller owns the clock, retry attempts, other wakeup deadlines and
//! synchronization with interrupts. This policy does not perform I/O.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryFault {
    ClockUnavailable,
    ClockWentBackwards,
    DeadlineOverflow,
}

/// Fixed delay between failed presentation attempts. Clock faults are latched:
/// create a new policy only after the platform establishes a trustworthy epoch.
pub struct RetryDelay {
    interval_ms: u64,
    deadline: Option<u64>,
    last_now: Option<u64>,
    fault: Option<RetryFault>,
}

impl RetryDelay {
    /// A zero interval would permit an unbounded retry loop and is rejected.
    pub fn new(interval_ms: u64) -> Option<Self> {
        (interval_ms != 0).then_some(Self {
            interval_ms,
            deadline: None,
            last_now: None,
            fault: None,
        })
    }

    fn clock(&mut self, now: Option<u64>) -> Result<u64, RetryFault> {
        if let Some(fault) = self.fault {
            return Err(fault);
        }
        let value = match now {
            None => Err(RetryFault::ClockUnavailable),
            Some(value) if self.last_now.is_some_and(|last| value < last) => {
                Err(RetryFault::ClockWentBackwards)
            }
            Some(value) => Ok(value),
        };
        match value {
            Ok(value) => {
                self.last_now = Some(value);
                Ok(value)
            }
            Err(fault) => {
                self.fault = Some(fault);
                Err(fault)
            }
        }
    }

    /// Whether the caller may attempt presentation at this instant.
    pub fn ready(&mut self, now: Option<u64>) -> Result<bool, RetryFault> {
        let now = self.clock(now)?;
        Ok(self.deadline.is_none_or(|deadline| now >= deadline))
    }

    /// Start another delay after a failed attempt. The caller must not report
    /// success before the platform has accepted the entire pending region.
    pub fn failed(&mut self, now: Option<u64>) -> Result<(), RetryFault> {
        let now = self.clock(now)?;
        match now.checked_add(self.interval_ms) {
            Some(deadline) => {
                self.deadline = Some(deadline);
                Ok(())
            }
            None => {
                self.fault = Some(RetryFault::DeadlineOverflow);
                Err(RetryFault::DeadlineOverflow)
            }
        }
    }

    /// Clear the delay following a successful presentation. Does not clear a
    /// latched clock fault or start a new clock epoch.
    pub fn succeeded(&mut self) {
        self.deadline = None;
    }

    /// A fault is not an absent deadline and must be handled by the caller.
    pub fn deadline(&self) -> Result<Option<u64>, RetryFault> {
        self.fault.map_or(Ok(self.deadline), Err)
    }

    /// Share a clock fault detected by the kernel's independent high-water
    /// mark. An earlier fault always remains authoritative.
    pub(crate) fn latch_clock_fault(&mut self, fault: RetryFault) {
        if self.fault.is_none() {
            self.fault = Some(fault);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_failures_and_accepts_exact_deadline() {
        assert!(RetryDelay::new(0).is_none());
        let mut retry = RetryDelay::new(20).unwrap();
        assert_eq!(retry.ready(Some(100)), Ok(true));
        retry.failed(Some(100)).unwrap();
        assert_eq!(retry.deadline(), Ok(Some(120)));
        assert_eq!(retry.ready(Some(119)), Ok(false));
        assert_eq!(retry.ready(Some(120)), Ok(true));
        retry.failed(Some(120)).unwrap();
        assert_eq!(retry.deadline(), Ok(Some(140)));
        retry.succeeded();
        assert_eq!(retry.deadline(), Ok(None));
        assert_eq!(retry.ready(Some(120)), Ok(true));
    }

    #[test]
    fn clock_faults_and_overflow_do_not_become_an_empty_schedule() {
        let mut retry = RetryDelay::new(5).unwrap();
        retry.failed(Some(10)).unwrap();
        assert_eq!(retry.ready(None), Err(RetryFault::ClockUnavailable));
        retry.succeeded();
        assert_eq!(retry.deadline(), Err(RetryFault::ClockUnavailable));
        assert_eq!(retry.ready(Some(20)), Err(RetryFault::ClockUnavailable));

        let mut retry = RetryDelay::new(5).unwrap();
        retry.failed(Some(10)).unwrap();
        assert_eq!(retry.ready(Some(9)), Err(RetryFault::ClockWentBackwards));
        assert_eq!(retry.deadline(), Err(RetryFault::ClockWentBackwards));

        let mut retry = RetryDelay::new(5).unwrap();
        assert_eq!(
            retry.failed(Some(u64::MAX - 4)),
            Err(RetryFault::DeadlineOverflow)
        );
        assert_eq!(retry.deadline(), Err(RetryFault::DeadlineOverflow));
    }
}
