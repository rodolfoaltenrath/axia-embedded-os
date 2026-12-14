//! Cooperative appearance checkpoints for nonblocking platform transports.
//!
//! The caller serializes access, arranges wakeups and deadlines, and resets an
//! unsynchronized transport before starting another operation. Dropping an
//! in-flight operation does not cancel the underlying I/O. Slot isolation and
//! durable synchronization are required just as for the synchronous API.
use super::{decode, encode, select_records, Appearance, Checkpoint, Error, Record, RECORD_SIZE};
use core::task::Poll;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Read(usize),
    Write(usize, [u8; RECORD_SIZE]),
    Sync,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Response {
    Read([u8; RECORD_SIZE]),
    Done,
}
/// All methods must return promptly. `is_synchronized` is false from a
/// successful begin until completion, and true only when no stale reply can be
/// mistaken for a later operation. A successful sync covers all earlier writes.
pub trait AsyncSlots {
    type Error;
    fn is_synchronized(&self) -> bool;
    fn begin(&mut self, request: Request) -> Result<(), Self::Error>;
    fn poll(&mut self) -> Poll<Result<Response, Self::Error>>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Failure<E> {
    Storage(Error<E>),
    TransportUnsynchronized,
    Protocol,
    Finished,
}

#[derive(Clone, Copy)]
enum Phase {
    ReadFirst,
    ReadSecond,
    Write(usize, [u8; RECORD_SIZE], Checkpoint),
    Sync(Checkpoint),
    Finished,
}

/// One load or save. A save re-reads both slots before selecting a target;
/// create a fresh operation after any failure because writes may have landed.
pub struct Operation {
    phase: Phase,
    first: Record,
    desired: Option<Appearance>,
    in_flight: bool,
}
impl Operation {
    pub const fn load() -> Self {
        Self {
            phase: Phase::ReadFirst,
            first: Record::Empty,
            desired: None,
            in_flight: false,
        }
    }
    pub const fn save(appearance: Appearance) -> Self {
        Self {
            phase: Phase::ReadFirst,
            first: Record::Empty,
            desired: Some(appearance),
            in_flight: false,
        }
    }
    fn fail<E>(&mut self, error: Failure<E>) -> Poll<Result<Option<Checkpoint>, Failure<E>>> {
        self.phase = Phase::Finished;
        Poll::Ready(Err(error))
    }

    /// Performs at most one begin or one poll. `Pending` requires the caller
    /// to schedule another poll, including when an operation is ready to start.
    /// A deadline/timeout policy belongs to the platform and must not reuse a
    /// transport with a pending or late reply. Success from `save` is returned
    /// only after the backend confirms synchronization.
    pub fn poll<S: AsyncSlots>(
        &mut self,
        slots: &mut S,
    ) -> Poll<Result<Option<Checkpoint>, Failure<S::Error>>> {
        if matches!(self.phase, Phase::Finished) {
            return Poll::Ready(Err(Failure::Finished));
        }
        if !self.in_flight {
            if !slots.is_synchronized() {
                return self.fail(Failure::TransportUnsynchronized);
            }
            let request = match self.phase {
                Phase::ReadFirst => Request::Read(0),
                Phase::ReadSecond => Request::Read(1),
                Phase::Write(slot, bytes, _) => Request::Write(slot, bytes),
                Phase::Sync(_) => Request::Sync,
                Phase::Finished => unreachable!(),
            };
            if let Err(error) = slots.begin(request) {
                return self.fail(Failure::Storage(Error::Io(error)));
            }
            if slots.is_synchronized() {
                return self.fail(Failure::Protocol);
            }
            self.in_flight = true;
            return Poll::Pending;
        }
        if slots.is_synchronized() {
            return self.fail(Failure::Protocol);
        }
        let response = match slots.poll() {
            Poll::Pending => {
                if slots.is_synchronized() {
                    return self.fail(Failure::Protocol);
                }
                return Poll::Pending;
            }
            Poll::Ready(Err(error)) => return self.fail(Failure::Storage(Error::Io(error))),
            Poll::Ready(Ok(response)) => response,
        };
        if !slots.is_synchronized() {
            return self.fail(Failure::Protocol);
        }
        self.in_flight = false;
        match (self.phase, response) {
            (Phase::ReadFirst, Response::Read(bytes)) => {
                self.first = decode(&bytes);
                if matches!(self.first, Record::Unsupported) {
                    return self.fail(Failure::Storage(Error::UnsupportedVersion));
                }
                self.phase = Phase::ReadSecond;
            }
            (Phase::ReadSecond, Response::Read(bytes)) => {
                let selected = match select_records([self.first, decode(&bytes)]) {
                    Ok(value) => value,
                    Err(error) => return self.fail(Failure::Storage(error)),
                };
                let Some(appearance) = self.desired else {
                    self.phase = Phase::Finished;
                    return Poll::Ready(Ok(selected.map(|(_, checkpoint)| checkpoint)));
                };
                let (slot, generation) = match selected {
                    None => (0, 1),
                    Some((slot, checkpoint)) => match checkpoint.generation.checked_add(1) {
                        Some(generation) => (1 - slot, generation),
                        None => return self.fail(Failure::Storage(Error::GenerationExhausted)),
                    },
                };
                let checkpoint = Checkpoint {
                    appearance,
                    generation,
                    recovered: false,
                    redundant: selected.is_some(),
                };
                self.phase = Phase::Write(slot, encode(appearance, generation), checkpoint);
            }
            (Phase::Write(_, _, checkpoint), Response::Done) => {
                self.phase = Phase::Sync(checkpoint)
            }
            (Phase::Sync(checkpoint), Response::Done) => {
                self.phase = Phase::Finished;
                return Poll::Ready(Ok(Some(checkpoint)));
            }
            _ => return self.fail(Failure::Protocol),
        }
        Poll::Pending
    }
}

/// Failures of a timed operation. After any error the operation is terminal;
/// an in-flight backend may still complete and must not be reused until the
/// platform has reinitialized it and reloaded both slots.
#[derive(Debug, PartialEq, Eq)]
pub enum TimedFailure<E> {
    Operation(Failure<E>),
    ClockUnavailable,
    ClockWentBackwards,
    DeadlineOverflow,
    Timeout,
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimedDeadline {
    /// The next poll starts a request or advances a completed phase.
    Ready,
    /// The in-flight request must be polled before this exclusive deadline.
    Waiting(u64),
    Finished,
}

/// Applies a per-request timeout to an appearance load or save. It never
/// cancels I/O and does not schedule a wakeup. The owner must supply a trusted
/// monotonic clock on every poll and wake for backend completion or deadline.
/// An unobserved completion at the deadline is treated as a timeout.
pub struct TimedOperation {
    operation: Operation,
    timeout_ms: u64,
    deadline: Option<u64>,
    last_now: Option<u64>,
    finished: bool,
}

impl TimedOperation {
    /// Reject a zero timeout and an already finished or in-flight operation.
    pub fn new(operation: Operation, timeout_ms: u64) -> Option<Self> {
        (timeout_ms != 0 && !operation.in_flight && !matches!(operation.phase, Phase::Finished))
            .then_some(Self {
                operation,
                timeout_ms,
                deadline: None,
                last_now: None,
                finished: false,
            })
    }

    pub fn deadline(&self) -> TimedDeadline {
        if self.finished {
            TimedDeadline::Finished
        } else if let Some(deadline) = self.deadline {
            TimedDeadline::Waiting(deadline)
        } else {
            TimedDeadline::Ready
        }
    }

    pub fn poll<S: AsyncSlots>(
        &mut self,
        slots: &mut S,
        now_ms: Option<u64>,
    ) -> Poll<Result<Option<Checkpoint>, TimedFailure<S::Error>>> {
        if self.finished {
            return Poll::Ready(Err(TimedFailure::Finished));
        }
        let now = match now_ms {
            None => {
                self.finished = true;
                return Poll::Ready(Err(TimedFailure::ClockUnavailable));
            }
            Some(now) if self.last_now.is_some_and(|last| now < last) => {
                self.finished = true;
                return Poll::Ready(Err(TimedFailure::ClockWentBackwards));
            }
            Some(now) => now,
        };
        self.last_now = Some(now);
        if self.deadline.is_some_and(|deadline| now >= deadline) {
            self.finished = true;
            return Poll::Ready(Err(TimedFailure::Timeout));
        }
        // Check representability before starting the next request; never issue
        // an operation which cannot be assigned a deadline.
        let next_deadline = if self.operation.in_flight {
            self.deadline
        } else {
            match now.checked_add(self.timeout_ms) {
                Some(deadline) => Some(deadline),
                None => {
                    self.finished = true;
                    return Poll::Ready(Err(TimedFailure::DeadlineOverflow));
                }
            }
        };
        match self.operation.poll(slots) {
            Poll::Pending => {
                self.deadline = if self.operation.in_flight {
                    next_deadline
                } else {
                    None
                };
                Poll::Pending
            }
            Poll::Ready(result) => {
                self.finished = true;
                self.deadline = None;
                Poll::Ready(result.map_err(TimedFailure::Operation))
            }
        }
    }
}

/// Progress visible to the application; a loaded preference may be superseded
/// by a local request made while the read was pending.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoordinatorEvent {
    Loaded(Appearance),
    Saved(Checkpoint),
    Idle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoordinatorDeadline {
    Idle,
    Ready,
    Waiting(u64),
    Faulted,
}

#[derive(Clone, Copy)]
enum CoordinatorPhase {
    Loading,
    Idle,
    Saving,
    Faulted,
}

/// Coordinates one appearance journal on an exclusively owned async backend.
/// The application supplies scheduling and decides when to request a save;
/// changes made during loading or a pending save are coalesced to the latest
/// request. A failure stops the coordinator: reset the transport and use
/// `after_failure` to re-read storage before attempting another write.
pub struct Coordinator {
    phase: CoordinatorPhase,
    operation: Option<TimedOperation>,
    timeout_ms: u64,
    desired: Appearance,
    checkpoint: Option<Checkpoint>,
    requested: bool,
    changed_during_load: bool,
    last_now: Option<u64>,
    uncertain: bool,
}

impl Coordinator {
    pub fn new(default: Appearance, timeout_ms: u64) -> Option<Self> {
        Some(Self {
            phase: CoordinatorPhase::Loading,
            operation: Some(TimedOperation::new(Operation::load(), timeout_ms)?),
            timeout_ms,
            desired: default,
            checkpoint: None,
            requested: false,
            changed_during_load: false,
            last_now: None,
            uncertain: false,
        })
    }

    /// Re-read after an uncertain write or sync. The owner must first reset the
    /// backend and then request the desired appearance. A successful read does
    /// not prove that a previously failed sync made data durable, so the next
    /// request cannot be skipped even if both records appear valid.
    pub fn after_failure(default: Appearance, timeout_ms: u64) -> Option<Self> {
        let mut coordinator = Self::new(default, timeout_ms)?;
        coordinator.uncertain = true;
        Some(coordinator)
    }

    /// Request persistence of the current choice, superseding older requests.
    /// A request during load also prevents restored data overriding the choice.
    pub fn request(&mut self, appearance: Appearance) {
        self.desired = appearance;
        self.requested = true;
        if matches!(self.phase, CoordinatorPhase::Loading) {
            self.changed_during_load = true;
        }
    }

    pub fn appearance(&self) -> Appearance {
        self.desired
    }

    /// Exclusive ownership spans the whole load or save, including gaps
    /// between requests. Faults keep ownership until the platform discards
    /// this coordinator and reinitializes the transport.
    pub fn holds_transport(&self) -> bool {
        !matches!(self.phase, CoordinatorPhase::Idle)
    }

    pub fn needs_attention(&self) -> bool {
        self.uncertain
            || matches!(self.phase, CoordinatorPhase::Faulted)
            || self.checkpoint.is_some_and(|item| !item.redundant)
    }

    pub fn deadline(&self) -> CoordinatorDeadline {
        if matches!(self.phase, CoordinatorPhase::Faulted) {
            return CoordinatorDeadline::Faulted;
        }
        match self.operation.as_ref().map(TimedOperation::deadline) {
            Some(TimedDeadline::Waiting(deadline)) => CoordinatorDeadline::Waiting(deadline),
            Some(TimedDeadline::Ready) => CoordinatorDeadline::Ready,
            Some(TimedDeadline::Finished) => CoordinatorDeadline::Faulted,
            None if self.requested => CoordinatorDeadline::Ready,
            None => CoordinatorDeadline::Idle,
        }
    }

    /// At most one begin or poll reaches the backend in one call. Even if a
    /// request is skipped as unchanged, its prior checkpoint must be redundant.
    pub fn poll<S: AsyncSlots>(
        &mut self,
        slots: &mut S,
        now_ms: Option<u64>,
    ) -> Poll<Result<CoordinatorEvent, TimedFailure<S::Error>>> {
        if matches!(self.phase, CoordinatorPhase::Faulted) {
            return Poll::Ready(Err(TimedFailure::Finished));
        }
        let now = match now_ms {
            None => {
                self.phase = CoordinatorPhase::Faulted;
                self.operation = None;
                return Poll::Ready(Err(TimedFailure::ClockUnavailable));
            }
            Some(now) if self.last_now.is_some_and(|last| now < last) => {
                self.phase = CoordinatorPhase::Faulted;
                self.operation = None;
                return Poll::Ready(Err(TimedFailure::ClockWentBackwards));
            }
            Some(now) => now,
        };
        self.last_now = Some(now);
        if matches!(self.phase, CoordinatorPhase::Idle) {
            if !self.requested {
                return Poll::Ready(Ok(CoordinatorEvent::Idle));
            }
            if !self.uncertain
                && self.checkpoint.is_some_and(|checkpoint| {
                    checkpoint.redundant && checkpoint.appearance == self.desired
                })
            {
                self.requested = false;
                return Poll::Ready(Ok(CoordinatorEvent::Idle));
            }
            self.requested = false;
            self.operation = TimedOperation::new(Operation::save(self.desired), self.timeout_ms);
            self.phase = CoordinatorPhase::Saving;
        }
        let result = self
            .operation
            .as_mut()
            .expect("active operation")
            .poll(slots, Some(now));
        match result {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => {
                self.operation = None;
                self.phase = CoordinatorPhase::Faulted;
                Poll::Ready(Err(error))
            }
            Poll::Ready(Ok(checkpoint)) => {
                self.operation = None;
                match self.phase {
                    CoordinatorPhase::Loading => {
                        self.checkpoint = checkpoint;
                        if !self.changed_during_load {
                            if let Some(checkpoint) = checkpoint {
                                self.desired = checkpoint.appearance;
                            }
                        }
                        if checkpoint.is_some_and(|item| !item.redundant) {
                            self.requested = true;
                        }
                        self.phase = CoordinatorPhase::Idle;
                        Poll::Ready(Ok(CoordinatorEvent::Loaded(self.desired)))
                    }
                    CoordinatorPhase::Saving => {
                        let checkpoint = checkpoint.expect("save yields checkpoint");
                        self.checkpoint = Some(checkpoint);
                        self.uncertain = false;
                        if !checkpoint.redundant || checkpoint.appearance != self.desired {
                            self.requested = true;
                        }
                        self.phase = CoordinatorPhase::Idle;
                        Poll::Ready(Ok(CoordinatorEvent::Saved(checkpoint)))
                    }
                    _ => unreachable!(),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Theme;

    struct Backend {
        slots: [[u8; RECORD_SIZE]; 2],
        request: Option<Request>,
        pending_once: bool,
        fail_sync: bool,
        corrupt_response: bool,
        calls: usize,
    }
    impl Default for Backend {
        fn default() -> Self {
            Self {
                slots: [[0xff; RECORD_SIZE]; 2],
                request: None,
                pending_once: false,
                fail_sync: false,
                corrupt_response: false,
                calls: 0,
            }
        }
    }
    impl AsyncSlots for Backend {
        type Error = ();
        fn is_synchronized(&self) -> bool {
            self.request.is_none()
        }
        fn begin(&mut self, request: Request) -> Result<(), ()> {
            assert!(self.request.is_none());
            self.calls += 1;
            self.request = Some(request);
            self.pending_once = true;
            Ok(())
        }
        fn poll(&mut self) -> Poll<Result<Response, ()>> {
            self.calls += 1;
            if self.pending_once {
                self.pending_once = false;
                return Poll::Pending;
            }
            let request = self.request.take().unwrap();
            if self.corrupt_response {
                return Poll::Ready(Ok(Response::Done));
            }
            Poll::Ready(match request {
                Request::Read(slot) => Ok(Response::Read(self.slots[slot])),
                Request::Write(slot, bytes) => {
                    self.slots[slot] = bytes;
                    Ok(Response::Done)
                }
                Request::Sync if self.fail_sync => Err(()),
                Request::Sync => Ok(Response::Done),
            })
        }
    }
    fn finish(
        operation: &mut Operation,
        slots: &mut Backend,
    ) -> Result<Option<Checkpoint>, Failure<()>> {
        for _ in 0..30 {
            let calls = slots.calls;
            let result = operation.poll(slots);
            assert!(slots.calls - calls <= 1, "one backend action per poll");
            if let Poll::Ready(result) = result {
                return result;
            }
        }
        panic!("operation did not complete");
    }

    #[test]
    fn timed_save_load_and_per_request_deadlines() {
        let mut slots = Backend::default();
        let expected = Appearance {
            theme: Theme::Night,
            high_contrast: true,
        };
        let mut save = TimedOperation::new(Operation::save(expected), 10).unwrap();
        let mut saved = None;
        for now in 0..30 {
            let calls = slots.calls;
            if let Poll::Ready(result) = save.poll(&mut slots, Some(now)) {
                saved = result.unwrap();
                break;
            }
            assert!(slots.calls - calls <= 1);
        }
        assert_eq!(saved.unwrap().appearance, expected);
        assert_eq!(save.deadline(), TimedDeadline::Finished);
        assert_eq!(
            save.poll(&mut slots, Some(50)),
            Poll::Ready(Err(TimedFailure::Finished))
        );
        let mut load = TimedOperation::new(Operation::load(), 10).unwrap();
        let mut loaded = None;
        for now in 50..80 {
            if let Poll::Ready(result) = load.poll(&mut slots, Some(now)) {
                loaded = result.unwrap();
                break;
            }
        }
        assert_eq!(loaded.unwrap().appearance, expected);
    }

    #[test]
    fn timeout_on_each_request_rejects_late_success_without_polling_backend() {
        for target in 0..4 {
            let mut slots = Backend::default();
            let mut save = TimedOperation::new(Operation::save(Appearance::default()), 10).unwrap();
            let mut now = 0;
            // Each request requires one begin, one pending poll, one result.
            for _ in 0..target {
                for _ in 0..3 {
                    assert_eq!(save.poll(&mut slots, Some(now)), Poll::Pending);
                    now += 1;
                }
            }
            assert_eq!(save.deadline(), TimedDeadline::Ready);
            assert_eq!(save.poll(&mut slots, Some(now)), Poll::Pending);
            assert_eq!(save.deadline(), TimedDeadline::Waiting(now + 10));
            let calls = slots.calls;
            assert_eq!(
                save.poll(&mut slots, Some(now + 10)),
                Poll::Ready(Err(TimedFailure::Timeout))
            );
            assert_eq!(slots.calls, calls);
            assert!(!slots.is_synchronized());
            assert_eq!(slots.poll(), Poll::Pending);
            assert!(matches!(slots.poll(), Poll::Ready(Ok(_))));
            assert_eq!(
                save.poll(&mut slots, Some(now + 11)),
                Poll::Ready(Err(TimedFailure::Finished))
            );
            assert_eq!(save.deadline(), TimedDeadline::Finished);
        }
    }

    #[test]
    fn timed_operation_latches_clock_faults_and_rejects_inflight_or_overflow() {
        assert!(TimedOperation::new(Operation::load(), 0).is_none());
        let mut slots = Backend::default();
        let mut inflight = Operation::load();
        assert_eq!(inflight.poll(&mut slots), Poll::Pending);
        assert!(TimedOperation::new(inflight, 10).is_none());
        let mut slots = Backend::default();
        let mut overflow = TimedOperation::new(Operation::load(), 10).unwrap();
        assert_eq!(
            overflow.poll(&mut slots, Some(u64::MAX - 9)),
            Poll::Ready(Err(TimedFailure::DeadlineOverflow))
        );
        assert_eq!(slots.calls, 0);
        for (time, expected) in [
            (None, TimedFailure::ClockUnavailable),
            (Some(99), TimedFailure::ClockWentBackwards),
        ] {
            let mut slots = Backend::default();
            let mut operation = TimedOperation::new(Operation::load(), 10).unwrap();
            assert_eq!(operation.poll(&mut slots, Some(100)), Poll::Pending);
            assert_eq!(operation.poll(&mut slots, time), Poll::Ready(Err(expected)));
            assert!(!slots.is_synchronized());
            assert_eq!(
                operation.poll(&mut slots, Some(101)),
                Poll::Ready(Err(TimedFailure::Finished))
            );
        }
    }

    #[test]
    fn coordinator_preserves_changes_during_load_and_saves_latest_during_sync() {
        let mut slots = Backend::default();
        let old = Appearance::default();
        let night = Appearance {
            theme: Theme::Night,
            high_contrast: false,
        };
        let latest = Appearance {
            theme: Theme::Night,
            high_contrast: true,
        };
        finish(&mut Operation::save(old), &mut slots).unwrap();
        finish(&mut Operation::save(old), &mut slots).unwrap();
        let mut coordinator = Coordinator::new(old, 100).unwrap();
        assert!(coordinator.holds_transport());
        assert_eq!(coordinator.poll(&mut slots, Some(0)), Poll::Pending);
        coordinator.request(night);
        let mut now = 1;
        loop {
            let before = slots.calls;
            let result = coordinator.poll(&mut slots, Some(now));
            assert!(slots.calls - before <= 1);
            now += 1;
            if let Poll::Ready(Ok(CoordinatorEvent::Loaded(value))) = result {
                assert_eq!(value, night);
                break;
            }
            assert!(now < 50);
        }
        assert_eq!(coordinator.deadline(), CoordinatorDeadline::Ready);
        assert!(!coordinator.holds_transport());
        loop {
            assert_eq!(coordinator.poll(&mut slots, Some(now)), Poll::Pending);
            now += 1;
            if matches!(slots.request, Some(Request::Sync)) {
                assert!(coordinator.holds_transport());
                break;
            }
            assert!(now < 100);
        }
        coordinator.request(latest);
        let mut saved = 0;
        loop {
            let result = coordinator.poll(&mut slots, Some(now));
            now += 1;
            if matches!(result, Poll::Ready(Ok(CoordinatorEvent::Saved(_)))) {
                saved += 1;
            }
            if matches!(coordinator.deadline(), CoordinatorDeadline::Idle) {
                break;
            }
            assert!(now < 150);
        }
        assert_eq!(saved, 2);
        assert_eq!(coordinator.appearance(), latest);
        assert_eq!(
            finish(&mut Operation::load(), &mut slots)
                .unwrap()
                .unwrap()
                .appearance,
            latest
        );
        let calls = slots.calls;
        coordinator.request(latest);
        assert_eq!(
            coordinator.poll(&mut slots, Some(now)),
            Poll::Ready(Ok(CoordinatorEvent::Idle))
        );
        assert_eq!(slots.calls, calls);
    }

    #[test]
    fn coordinator_repairs_a_single_slot_and_latches_uncertain_failures() {
        let mut slots = Backend::default();
        let appearance = Appearance {
            theme: Theme::Night,
            high_contrast: true,
        };
        finish(&mut Operation::save(appearance), &mut slots).unwrap();
        let mut coordinator = Coordinator::new(Appearance::default(), 100).unwrap();
        let mut loaded = false;
        let mut repaired = false;
        for now in 0..50 {
            match coordinator.poll(&mut slots, Some(now)) {
                Poll::Ready(Ok(CoordinatorEvent::Loaded(value))) => {
                    assert_eq!(value, appearance);
                    loaded = true;
                }
                Poll::Ready(Ok(CoordinatorEvent::Saved(checkpoint))) => {
                    assert!(checkpoint.redundant);
                    repaired = true;
                    break;
                }
                Poll::Pending => {}
                _ => panic!("unexpected coordinator result"),
            }
        }
        assert!(loaded && repaired);
        assert_eq!(coordinator.deadline(), CoordinatorDeadline::Idle);
        assert_eq!(
            coordinator.poll(&mut slots, Some(0)),
            Poll::Ready(Err(TimedFailure::ClockWentBackwards))
        );
        assert_eq!(coordinator.deadline(), CoordinatorDeadline::Faulted);
        assert!(coordinator.holds_transport());

        let mut slots = Backend::default();
        let mut coordinator = Coordinator::new(appearance, 5).unwrap();
        assert_eq!(coordinator.poll(&mut slots, Some(100)), Poll::Pending);
        coordinator.request(Appearance::default());
        assert_eq!(
            coordinator.poll(&mut slots, Some(105)),
            Poll::Ready(Err(TimedFailure::Timeout))
        );
        assert_eq!(coordinator.appearance(), Appearance::default());
        assert_eq!(coordinator.deadline(), CoordinatorDeadline::Faulted);
        assert!(coordinator.holds_transport());
        assert_eq!(
            coordinator.poll(&mut slots, Some(106)),
            Poll::Ready(Err(TimedFailure::Finished))
        );
        assert!(!slots.is_synchronized());
    }

    #[test]
    fn coordinator_resynchronizes_matching_records_after_uncertain_sync() {
        let mut slots = Backend::default();
        let old = Appearance::default();
        let desired = Appearance {
            theme: Theme::Night,
            high_contrast: true,
        };
        finish(&mut Operation::save(old), &mut slots).unwrap();
        finish(&mut Operation::save(old), &mut slots).unwrap();
        let mut coordinator = Coordinator::new(old, 100).unwrap();
        let mut now = 0;
        loop {
            if matches!(
                coordinator.poll(&mut slots, Some(now)),
                Poll::Ready(Ok(CoordinatorEvent::Loaded(_)))
            ) {
                break;
            }
            now += 1;
            assert!(now < 50);
        }
        now += 1;
        coordinator.request(desired);
        slots.fail_sync = true;
        loop {
            let result = coordinator.poll(&mut slots, Some(now));
            now += 1;
            if matches!(
                result,
                Poll::Ready(Err(TimedFailure::Operation(Failure::Storage(
                    Error::Io(())
                ))))
            ) {
                break;
            }
            assert!(now < 100);
        }
        assert!(coordinator.needs_attention());
        assert_eq!(
            finish(&mut Operation::load(), &mut slots)
                .unwrap()
                .unwrap()
                .appearance,
            desired
        );
        // This synthetic backend has completed its error response. A platform
        // must still reset a real transport before creating the recovery.
        slots.fail_sync = false;
        let mut recovered = Coordinator::after_failure(desired, 100).unwrap();
        recovered.request(desired);
        assert!(recovered.needs_attention());
        let calls = slots.calls;
        let mut saved = false;
        loop {
            match recovered.poll(&mut slots, Some(now)) {
                Poll::Ready(Ok(CoordinatorEvent::Saved(checkpoint))) => {
                    assert_eq!(checkpoint.appearance, desired);
                    saved = true;
                }
                Poll::Pending | Poll::Ready(Ok(CoordinatorEvent::Loaded(_))) => {}
                _ => panic!("unexpected recovery result"),
            }
            now += 1;
            if recovered.deadline() == CoordinatorDeadline::Idle {
                break;
            }
            assert!(now < 150);
        }
        assert!(saved);
        assert!(!recovered.needs_attention());
        assert!(slots.calls > calls);
    }
    #[test]
    fn cooperative_save_and_load_survive_pending_and_repair_corruption() {
        let mut slots = Backend::default();
        let day = Appearance::default();
        let night = Appearance {
            theme: Theme::Night,
            high_contrast: true,
        };
        assert_eq!(finish(&mut Operation::load(), &mut slots), Ok(None));
        assert!(
            !finish(&mut Operation::save(day), &mut slots)
                .unwrap()
                .unwrap()
                .redundant
        );
        assert!(
            finish(&mut Operation::save(night), &mut slots)
                .unwrap()
                .unwrap()
                .redundant
        );
        slots.slots[1][8] ^= 1;
        let recovered = finish(&mut Operation::load(), &mut slots).unwrap().unwrap();
        assert!(recovered.recovered);
        assert_eq!(recovered.appearance, day);
        let repaired = finish(&mut Operation::save(night), &mut slots)
            .unwrap()
            .unwrap();
        assert!(repaired.redundant);
        assert_eq!(
            finish(&mut Operation::load(), &mut slots)
                .unwrap()
                .unwrap()
                .appearance,
            night
        );
    }
    #[test]
    fn failed_sync_requires_reload_and_unfinished_operation_cannot_be_reused() {
        let mut slots = Backend::default();
        let mut save = Operation::save(Appearance::default());
        slots.fail_sync = true;
        assert_eq!(
            finish(&mut save, &mut slots),
            Err(Failure::Storage(Error::Io(())))
        );
        assert_eq!(save.poll(&mut slots), Poll::Ready(Err(Failure::Finished)));
        slots.fail_sync = false;
        // A failed sync may already have stored the record; a new operation
        // re-reads before choosing the other slot and synchronizing both.
        let retry = finish(&mut Operation::save(Appearance::default()), &mut slots)
            .unwrap()
            .unwrap();
        assert_eq!(retry.generation, 2);
        assert!(retry.redundant);
        assert_eq!(Operation::load().poll(&mut slots), Poll::Pending);
        assert_eq!(
            Operation::load().poll(&mut slots),
            Poll::Ready(Err(Failure::TransportUnsynchronized))
        );
    }
    #[test]
    fn rejects_wrong_responses_and_unknown_versions_before_writing() {
        let mut slots = Backend {
            corrupt_response: true,
            ..Backend::default()
        };
        assert_eq!(
            finish(&mut Operation::save(Appearance::default()), &mut slots),
            Err(Failure::Protocol)
        );
        assert_eq!(slots.slots, [[0xff; RECORD_SIZE]; 2]);
        slots.corrupt_response = false;
        slots.slots[0][..5].copy_from_slice(b"AXAP\x02");
        assert_eq!(
            finish(&mut Operation::save(Appearance::default()), &mut slots),
            Err(Failure::Storage(Error::UnsupportedVersion))
        );
        assert_eq!(slots.slots[1], [0xff; RECORD_SIZE]);
    }
}
