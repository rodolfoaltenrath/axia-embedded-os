//! Platform-independent stabilization of a single digital input.
//!
//! The platform must deliver every relevant transition, or sample often enough
//! to justify assuming stability between samples. This type does not read a
//! pin, establish electrical safety, schedule polling, or synchronize access.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Unknown,
    Released,
    Pressed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    ClockUnavailable,
    ClockWentBackwards,
    DeadlineOverflow,
}

/// Stabilizes a single input without allocation. After startup or signal loss,
/// a stable release is required before a press can be accepted.
pub struct Debouncer {
    settle_ms: u64,
    state: State,
    candidate: Option<(bool, u64)>,
    last_now: Option<u64>,
    fault: Option<Fault>,
}
impl Debouncer {
    /// The caller supplies the interval in the same monotonic epoch as samples.
    /// A zero interval accepts a change immediately, but still requires release
    /// before the first press or after a missing input sample.
    pub const fn new(settle_ms: u64) -> Self {
        Self {
            settle_ms,
            state: State::Unknown,
            candidate: None,
            last_now: None,
            fault: None,
        }
    }

    /// A due deadline requires a fresh input read and another `sample` call;
    /// time passing alone cannot confirm that an input is still stable. Faults
    /// are returned explicitly and require a new instance in a trusted epoch.
    pub fn next_deadline(&self) -> Result<Option<u64>, Fault> {
        if let Some(fault) = self.fault {
            return Err(fault);
        }
        Ok(self.candidate.map(|(_, deadline)| deadline))
    }

    /// Sample the current input. `None` means the pin state is unavailable and
    /// immediately invalidates the stable state; it is not a release. A missing
    /// or regressing clock latches a fault and invalidates the stable state.
    pub fn sample(
        &mut self,
        now_ms: Option<u64>,
        raw_pressed: Option<bool>,
    ) -> Result<State, Fault> {
        if let Some(fault) = self.fault {
            return Err(fault);
        }
        let now = match now_ms {
            None => return Err(self.fail(Fault::ClockUnavailable)),
            Some(now) if self.last_now.is_some_and(|last| now < last) => {
                return Err(self.fail(Fault::ClockWentBackwards));
            }
            Some(now) => now,
        };
        self.last_now = Some(now);
        let Some(pressed) = raw_pressed else {
            self.state = State::Unknown;
            self.candidate = None;
            return Ok(self.state);
        };
        if self.state == State::Unknown && pressed {
            self.candidate = None;
            return Ok(self.state);
        }
        let desired = if pressed {
            State::Pressed
        } else {
            State::Released
        };
        if self.state == desired {
            self.candidate = None;
            return Ok(self.state);
        }
        let deadline = match self.candidate {
            Some((candidate, deadline)) if candidate == pressed => deadline,
            _ => match now.checked_add(self.settle_ms) {
                Some(deadline) => {
                    self.candidate = Some((pressed, deadline));
                    deadline
                }
                None => return Err(self.fail(Fault::DeadlineOverflow)),
            },
        };
        if now >= deadline {
            self.state = desired;
            self.candidate = None;
        }
        Ok(self.state)
    }

    fn fail(&mut self, fault: Fault) -> Fault {
        self.state = State::Unknown;
        self.candidate = None;
        self.fault = Some(fault);
        fault
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_release_and_filters_press_and_release_bounces() {
        let mut input = Debouncer::new(10);
        assert_eq!(input.sample(Some(0), Some(true)), Ok(State::Unknown));
        assert_eq!(input.next_deadline(), Ok(None));
        assert_eq!(input.sample(Some(1), Some(false)), Ok(State::Unknown));
        assert_eq!(input.next_deadline(), Ok(Some(11)));
        assert_eq!(input.sample(Some(5), Some(true)), Ok(State::Unknown));
        assert_eq!(input.sample(Some(6), Some(false)), Ok(State::Unknown));
        assert_eq!(input.sample(Some(15), Some(false)), Ok(State::Unknown));
        assert_eq!(input.sample(Some(16), Some(false)), Ok(State::Released));
        assert_eq!(input.sample(Some(20), Some(true)), Ok(State::Released));
        assert_eq!(input.sample(Some(25), Some(false)), Ok(State::Released));
        assert_eq!(input.sample(Some(26), Some(true)), Ok(State::Released));
        assert_eq!(input.sample(Some(36), Some(true)), Ok(State::Pressed));
        assert_eq!(input.sample(Some(40), Some(false)), Ok(State::Pressed));
        assert_eq!(input.sample(Some(42), Some(true)), Ok(State::Pressed));
        assert_eq!(input.sample(Some(43), Some(false)), Ok(State::Pressed));
        assert_eq!(input.sample(Some(53), Some(false)), Ok(State::Released));
        assert_eq!(input.next_deadline(), Ok(None));
    }

    #[test]
    fn missing_signal_cancels_state_and_requires_another_release() {
        let mut input = Debouncer::new(5);
        input.sample(Some(0), Some(false)).unwrap();
        input.sample(Some(5), Some(false)).unwrap();
        input.sample(Some(10), Some(true)).unwrap();
        assert_eq!(input.sample(Some(15), Some(true)), Ok(State::Pressed));
        assert_eq!(input.sample(Some(16), None), Ok(State::Unknown));
        assert_eq!(input.sample(Some(20), Some(true)), Ok(State::Unknown));
        assert_eq!(input.sample(Some(21), Some(false)), Ok(State::Unknown));
        assert_eq!(input.sample(Some(26), Some(false)), Ok(State::Released));
        assert_eq!(input.sample(Some(27), Some(true)), Ok(State::Released));
        assert_eq!(input.sample(Some(32), Some(true)), Ok(State::Pressed));
    }

    #[test]
    fn clock_errors_and_unrepresentable_deadlines_latch() {
        let mut input = Debouncer::new(1);
        input.sample(Some(10), Some(false)).unwrap();
        assert_eq!(
            input.sample(Some(9), Some(false)),
            Err(Fault::ClockWentBackwards)
        );
        assert_eq!(input.next_deadline(), Err(Fault::ClockWentBackwards));
        assert_eq!(
            input.sample(Some(20), Some(false)),
            Err(Fault::ClockWentBackwards)
        );
        let mut input = Debouncer::new(1);
        assert_eq!(input.sample(None, None), Err(Fault::ClockUnavailable));
        assert_eq!(input.next_deadline(), Err(Fault::ClockUnavailable));
        let mut input = Debouncer::new(2);
        assert_eq!(
            input.sample(Some(u64::MAX - 1), Some(false)),
            Err(Fault::DeadlineOverflow)
        );
        assert_eq!(input.next_deadline(), Err(Fault::DeadlineOverflow));
    }

    #[test]
    fn zero_interval_still_requires_release_before_press() {
        let mut input = Debouncer::new(0);
        assert_eq!(input.sample(Some(0), Some(true)), Ok(State::Unknown));
        assert_eq!(input.sample(Some(0), Some(false)), Ok(State::Released));
        assert_eq!(input.sample(Some(0), Some(true)), Ok(State::Pressed));
        assert_eq!(input.sample(Some(0), None), Ok(State::Unknown));
        assert_eq!(input.sample(Some(0), Some(true)), Ok(State::Unknown));
    }
}
