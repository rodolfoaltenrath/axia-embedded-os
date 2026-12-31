//! Cooperative liveness policy for a platform-owned watchdog.
//!
//! This module neither configures nor feeds hardware. All participants and
//! callers must use the same monotonic clock and serialize access. A platform
//! must schedule its own evaluation at `next_deadline`, including during idle.
//! A progress report must follow completed useful work, not just task entry.
//! The owner must take the permit immediately before feeding, without allowing
//! concurrent changes or an unbounded delay between the check and feed. This
//! policy cannot detect dishonest reports or a stalled supervisor; those need
//! platform-specific fault containment and an independent hardware watchdog.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigurationError {
    NoParticipants,
    ZeroTimeout { participant: usize },
    DeadlineOverflow { participant: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    ClockUnavailable,
    ClockWentBackwards,
    DeadlineOverflow { participant: usize },
    Expired { participant: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidParticipant,
    Fault(Fault),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Every participant is within its deadline, but some have not progressed
    /// since the last permit (or since initialization).
    Waiting,
    /// A single permit may be consumed while all deadlines remain valid.
    Ready,
}

/// Fixed set of critical participants. Faults latch until a new instance is
/// constructed by the owner as part of an explicit recovery procedure.
///
/// Deadlines are exclusive: a report at the deadline is already too late.
/// The initial timeout starts at `now_ms`; initialization does not count as
/// progress. No permission can be obtained without a report from every task.
/// If evaluation is delayed past multiple deadlines, the earliest deadline is
/// reported; equal deadlines use the lowest participant index. This identifies
/// the first missed deadline, not necessarily the underlying cause of failure.
pub struct Supervisor<const N: usize> {
    timeout_ms: [u64; N],
    deadline_ms: [u64; N],
    progressed: [bool; N],
    last_now: u64,
    fault: Option<Fault>,
}

impl<const N: usize> Supervisor<N> {
    pub fn new(now_ms: u64, timeout_ms: [u64; N]) -> Result<Self, ConfigurationError> {
        if N == 0 {
            return Err(ConfigurationError::NoParticipants);
        }
        let mut deadline_ms = [0; N];
        for (participant, &timeout) in timeout_ms.iter().enumerate() {
            if timeout == 0 {
                return Err(ConfigurationError::ZeroTimeout { participant });
            }
            deadline_ms[participant] = now_ms
                .checked_add(timeout)
                .ok_or(ConfigurationError::DeadlineOverflow { participant })?;
        }
        Ok(Self {
            timeout_ms,
            deadline_ms,
            progressed: [false; N],
            last_now: now_ms,
            fault: None,
        })
    }

    /// The earliest deadline, or the latched fault. An owner must handle the
    /// error before waiting; a fault cannot be mistaken for an empty schedule.
    pub fn next_deadline(&self) -> Result<u64, Fault> {
        if let Some(fault) = self.fault {
            return Err(fault);
        }
        // Construction rejects zero participants and these arrays are private.
        Ok(*self.deadline_ms.iter().min().expect("participants"))
    }

    pub fn fault(&self) -> Option<Fault> {
        self.fault
    }

    fn observe(&mut self, now: Option<u64>) -> Result<u64, Fault> {
        if let Some(fault) = self.fault {
            return Err(fault);
        }
        let result = match now {
            None => Err(Fault::ClockUnavailable),
            Some(now) if now < self.last_now => Err(Fault::ClockWentBackwards),
            Some(now) => {
                self.last_now = now;
                match self
                    .deadline_ms
                    .iter()
                    .enumerate()
                    .filter(|&(_, &deadline)| now >= deadline)
                    .min_by_key(|&(_, &deadline)| deadline)
                {
                    Some((participant, _)) => Err(Fault::Expired { participant }),
                    None => Ok(now),
                }
            }
        };
        if let Err(fault) = result {
            self.fault = Some(fault);
        }
        result
    }

    /// Report one participant's completed work. A late report cannot erase
    /// any participant's failure, including its own.
    pub fn report(&mut self, participant: usize, now: Option<u64>) -> Result<(), Error> {
        let now = self.observe(now).map_err(Error::Fault)?;
        let timeout = *self
            .timeout_ms
            .get(participant)
            .ok_or(Error::InvalidParticipant)?;
        let Some(deadline) = now.checked_add(timeout) else {
            let fault = Fault::DeadlineOverflow { participant };
            self.fault = Some(fault);
            return Err(Error::Fault(fault));
        };
        self.deadline_ms[participant] = deadline;
        self.progressed[participant] = true;
        Ok(())
    }

    pub fn status(&mut self, now: Option<u64>) -> Result<Status, Fault> {
        self.observe(now)?;
        Ok(if self.progressed.iter().all(|&progress| progress) {
            Status::Ready
        } else {
            Status::Waiting
        })
    }

    /// Consume one permission, immediately before a platform attempts a feed.
    /// Returns false if at least one participant has not reported progress.
    /// A failed hardware feed must not be retried using the consumed permit.
    pub fn take_permit(&mut self, now: Option<u64>) -> Result<bool, Fault> {
        if self.status(now)? == Status::Waiting {
            return Ok(false);
        }
        self.progressed.fill(false);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_participants_must_progress_for_every_permit() {
        let mut s = Supervisor::new(100, [10, 30]).unwrap();
        assert_eq!(s.next_deadline(), Ok(110));
        assert_eq!(s.take_permit(Some(100)), Ok(false));
        s.report(0, Some(101)).unwrap();
        s.report(0, Some(102)).unwrap();
        assert_eq!(s.status(Some(102)), Ok(Status::Waiting));
        s.report(1, Some(105)).unwrap();
        assert_eq!(s.take_permit(Some(105)), Ok(true));
        assert_eq!(s.take_permit(Some(105)), Ok(false));
        s.report(1, Some(106)).unwrap();
        assert_eq!(s.status(Some(106)), Ok(Status::Waiting));
        s.report(0, Some(110)).unwrap();
        assert_eq!(s.take_permit(Some(110)), Ok(true));
        assert_eq!(s.next_deadline(), Ok(120));
    }

    #[test]
    fn expiry_latches_before_any_late_report_or_permit() {
        let mut s = Supervisor::new(0, [5, 9]).unwrap();
        s.report(1, Some(1)).unwrap();
        assert_eq!(
            s.report(0, Some(5)),
            Err(Error::Fault(Fault::Expired { participant: 0 }))
        );
        assert_eq!(
            s.take_permit(Some(2)),
            Err(Fault::Expired { participant: 0 })
        );
        assert_eq!(s.fault(), Some(Fault::Expired { participant: 0 }));
        assert_eq!(s.next_deadline(), Err(Fault::Expired { participant: 0 }));
    }

    #[test]
    fn delayed_evaluation_reports_the_earliest_missed_deadline() {
        for (timeouts, expected) in [
            ([30, 5, 20], 1),
            ([5, 30, 20], 0),
            ([20, 30, 5], 2),
            ([8, 5, 5], 1),
        ] {
            let mut s = Supervisor::new(100, timeouts).unwrap();
            assert_eq!(
                s.status(Some(140)),
                Err(Fault::Expired {
                    participant: expected
                })
            );
            assert_eq!(
                s.report(0, Some(141)),
                Err(Error::Fault(Fault::Expired {
                    participant: expected
                }))
            );
            assert_eq!(
                s.next_deadline(),
                Err(Fault::Expired {
                    participant: expected
                })
            );
        }
        let mut s = Supervisor::new(0, [10, 15]).unwrap();
        s.report(0, Some(9)).unwrap();
        assert_eq!(s.status(Some(20)), Err(Fault::Expired { participant: 1 }));
    }

    #[test]
    fn clock_errors_and_overflow_fail_closed() {
        let mut s = Supervisor::new(100, [10]).unwrap();
        assert_eq!(s.status(Some(101)), Ok(Status::Waiting));
        assert_eq!(
            s.report(0, Some(100)),
            Err(Error::Fault(Fault::ClockWentBackwards))
        );
        assert_eq!(s.status(Some(101)), Err(Fault::ClockWentBackwards));
        assert_eq!(s.next_deadline(), Err(Fault::ClockWentBackwards));
        let mut s = Supervisor::new(0, [1]).unwrap();
        assert_eq!(s.status(None), Err(Fault::ClockUnavailable));
        assert_eq!(s.status(Some(0)), Err(Fault::ClockUnavailable));
        assert_eq!(s.next_deadline(), Err(Fault::ClockUnavailable));
        let mut s = Supervisor::new(u64::MAX - 2, [2]).unwrap();
        assert_eq!(
            s.report(0, Some(u64::MAX - 1)),
            Err(Error::Fault(Fault::DeadlineOverflow { participant: 0 }))
        );
        assert_eq!(
            s.take_permit(Some(u64::MAX - 1)),
            Err(Fault::DeadlineOverflow { participant: 0 })
        );
        assert_eq!(
            s.next_deadline(),
            Err(Fault::DeadlineOverflow { participant: 0 })
        );
    }

    #[test]
    fn rejects_invalid_configuration_and_participant() {
        assert!(matches!(
            Supervisor::<0>::new(0, []),
            Err(ConfigurationError::NoParticipants)
        ));
        assert!(matches!(
            Supervisor::new(0, [2, 0]),
            Err(ConfigurationError::ZeroTimeout { participant: 1 })
        ));
        assert!(matches!(
            Supervisor::new(u64::MAX, [1]),
            Err(ConfigurationError::DeadlineOverflow { participant: 0 })
        ));
        let mut s = Supervisor::new(0, [10]).unwrap();
        assert_eq!(s.report(1, Some(1)), Err(Error::InvalidParticipant));
        assert_eq!(s.next_deadline(), Ok(10));
        assert_eq!(s.take_permit(Some(1)), Ok(false));
    }
}
