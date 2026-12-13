//! Cooperative, bounded checkpoint writes over a nonblocking slot backend.
//!
//! The caller owns scheduling, wakeups and serialization of all access to the
//! store. A backend must not wait for I/O completion in `begin` or `poll` and
//! must preserve the isolation and sync guarantees of `Slots`. The platform is
//! responsible for ensuring its device access itself does not block.
use super::{
    decode, encode, select, Checkpoint, CheckpointWriter, Decoded, Error, ResumePolicy, Trip,
    TripState, RECORD_SIZE,
};
use core::{cell::Cell, task::Poll};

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
pub trait AsyncSlots {
    type Error;
    /// True only when there is no outstanding operation or delayed response
    /// that could be confused with a subsequent request. Must be false after
    /// a successful `begin` and while `poll` returns `Pending`, and true after
    /// a successful `poll`. Checked before every request and after an error
    /// before reuse; a false value requires transport reinitialization.
    /// This concerns transport sequencing, not storage durability. If false
    /// after an error, the owner must reinitialize the transport and reload
    /// both slots. This query must not block or perform I/O.
    fn is_synchronized(&self) -> bool;
    /// Start one operation. There is at most one outstanding operation.
    fn begin(&mut self, request: Request, now_ms: u64) -> Result<(), Self::Error>;
    /// Return Pending until the outstanding operation finishes. The caller must
    /// arrange a wakeup for new input, completion or timeout.
    fn poll(&mut self, now_ms: u64) -> Poll<Result<Response, Self::Error>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimedError<E> {
    Backend(E),
    ClockWentBackwards,
    DeadlineOverflow,
    Timeout,
    NoOperation,
    Protocol,
    Faulted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimedDeadline {
    Idle,
    Active(u64),
    Faulted,
}

/// Bound each asynchronous operation in the caller's monotonic clock epoch.
/// The caller must poll on backend completion and at `deadline`, and must
/// report an unavailable clock with `clock_unavailable`. At the deadline, timeout takes
/// precedence over an unobserved completion. Timeout cannot cancel a request:
/// the owner must reinitialize the actual transport and reload the store.
/// A status or deadline query also latches a fault if the backend reports an
/// operation while idle, or no operation while one is active, even if the
/// backend later changes its report.
pub struct TimedSlots<S> {
    inner: S,
    timeout_ms: u64,
    deadline: Option<u64>,
    last_now: Option<u64>,
    faulted: bool,
    // Shared queries can observe a transport state inconsistent with our
    // operation. Preserve it even if the backend later changes its report.
    inconsistent_transport: Cell<bool>,
}
impl<S: AsyncSlots> TimedSlots<S> {
    /// Reject a zero timeout or a backend that is not initially synchronized.
    pub fn new(inner: S, timeout_ms: u64) -> Option<Self> {
        if timeout_ms == 0 || !inner.is_synchronized() {
            return None;
        }
        Some(Self {
            inner,
            timeout_ms,
            deadline: None,
            last_now: None,
            faulted: false,
            inconsistent_transport: Cell::new(false),
        })
    }

    pub fn deadline(&self) -> TimedDeadline {
        if self.faulted || self.inconsistent_transport.get() {
            TimedDeadline::Faulted
        } else if let Some(deadline) = self.deadline {
            let _ = self.is_synchronized();
            if self.inconsistent_transport.get() {
                TimedDeadline::Faulted
            } else {
                TimedDeadline::Active(deadline)
            }
        } else if !self.is_synchronized() {
            TimedDeadline::Faulted
        } else {
            TimedDeadline::Idle
        }
    }

    /// Latch loss of the caller's clock, whether idle or during an operation.
    /// This cannot cancel an in-flight request: discard this adapter,
    /// reinitialize the transport and reload the slots in a trusted epoch.
    /// Subsequent operations report `Faulted` and the deadline remains faulted.
    pub fn clock_unavailable(&mut self) {
        self.faulted = true;
    }

    fn observe(&mut self, now: u64) -> Result<(), TimedError<S::Error>> {
        if self.faulted || self.inconsistent_transport.get() {
            return Err(TimedError::Faulted);
        }
        if self.last_now.is_some_and(|last| now < last) {
            self.faulted = true;
            return Err(TimedError::ClockWentBackwards);
        }
        self.last_now = Some(now);
        Ok(())
    }
}
impl<S: AsyncSlots> AsyncSlots for TimedSlots<S> {
    type Error = TimedError<S::Error>;

    fn is_synchronized(&self) -> bool {
        if self.faulted || self.inconsistent_transport.get() {
            return false;
        }
        let synchronized = self.inner.is_synchronized();
        if synchronized == self.deadline.is_some() {
            self.inconsistent_transport.set(true);
            return false;
        }
        synchronized
    }

    fn begin(&mut self, request: Request, now_ms: u64) -> Result<(), Self::Error> {
        self.observe(now_ms)?;
        if self.deadline.is_some() {
            self.faulted = true;
            return Err(TimedError::Faulted);
        }
        if !self.inner.is_synchronized() {
            self.faulted = true;
            return Err(TimedError::Protocol);
        }
        let Some(deadline) = now_ms.checked_add(self.timeout_ms) else {
            self.faulted = true;
            return Err(TimedError::DeadlineOverflow);
        };
        if let Err(error) = self.inner.begin(request, now_ms) {
            self.faulted = !self.inner.is_synchronized();
            return Err(TimedError::Backend(error));
        }
        if self.inner.is_synchronized() {
            self.faulted = true;
            return Err(TimedError::Protocol);
        }
        self.deadline = Some(deadline);
        Ok(())
    }

    fn poll(&mut self, now_ms: u64) -> Poll<Result<Response, Self::Error>> {
        if let Err(error) = self.observe(now_ms) {
            return Poll::Ready(Err(error));
        }
        let Some(deadline) = self.deadline else {
            self.faulted = true;
            return Poll::Ready(Err(TimedError::NoOperation));
        };
        if now_ms >= deadline {
            self.faulted = true;
            return Poll::Ready(Err(TimedError::Timeout));
        }
        if self.inner.is_synchronized() {
            self.faulted = true;
            return Poll::Ready(Err(TimedError::Protocol));
        }
        match self.inner.poll(now_ms) {
            Poll::Pending if self.inner.is_synchronized() => {
                self.faulted = true;
                Poll::Ready(Err(TimedError::Protocol))
            }
            Poll::Pending => Poll::Pending,
            Poll::Ready(result) => {
                self.deadline = None;
                if !self.inner.is_synchronized() {
                    self.faulted = true;
                    if result.is_ok() {
                        return Poll::Ready(Err(TimedError::Protocol));
                    }
                }
                Poll::Ready(result.map_err(TimedError::Backend))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeginError {
    Busy,
    InvalidState,
    ProtocolDesynchronized,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure<E> {
    Storage(Error<E>),
    Protocol,
}

fn begin_operation<S: AsyncSlots>(
    slots: &mut S,
    request: Request,
    now: u64,
) -> Result<(), Failure<S::Error>> {
    if !slots.is_synchronized() {
        return Err(Failure::Protocol);
    }
    slots
        .begin(request, now)
        .map_err(|e| Failure::Storage(Error::Io(e)))?;
    if slots.is_synchronized() {
        Err(Failure::Protocol)
    } else {
        Ok(())
    }
}

fn poll_operation<S: AsyncSlots>(
    slots: &mut S,
    now: u64,
) -> Result<Option<Response>, Failure<S::Error>> {
    if slots.is_synchronized() {
        return Err(Failure::Protocol);
    }
    match slots.poll(now) {
        Poll::Pending if !slots.is_synchronized() => Ok(None),
        Poll::Pending => Err(Failure::Protocol),
        Poll::Ready(Ok(response)) if slots.is_synchronized() => Ok(Some(response)),
        Poll::Ready(Ok(_)) => Err(Failure::Protocol),
        Poll::Ready(Err(error)) => Err(Failure::Storage(Error::Io(error))),
    }
}

#[derive(Clone, Copy)]
struct ResetRequest {
    state: TripState,
    writes_left: u8,
}

#[derive(Clone, Copy)]
enum SaveKind {
    Periodic,
    Reset(ResetRequest),
}

/// The outcome of a successfully completed request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveOutcome {
    Periodic,
    ResetPending,
    ResetCommitted,
}

/// Coalesces periodic checkpoints while preserving reset priority. The owner
/// serializes access and drives `Writer` and retry timing separately. A reset
/// is confirmed only after two successful forced writes of the latest reset.
#[derive(Default)]
pub struct SaveQueue {
    reset: Option<ResetRequest>,
    checkpoint_due: bool,
    in_flight: Option<SaveKind>,
}
impl SaveQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Supersede any older reset, including one currently being written.
    pub fn request_reset(&mut self) {
        self.reset = Some(ResetRequest {
            state: TripState::default(),
            writes_left: 2,
        });
        self.checkpoint_due = false;
    }

    /// Request a checkpoint unless a reset still needs to be replicated.
    pub fn request_checkpoint(&mut self) {
        if !self.has_reset() {
            self.checkpoint_due = true;
        }
    }

    pub fn has_reset(&self) -> bool {
        self.reset.is_some() || matches!(self.in_flight, Some(SaveKind::Reset(_)))
    }

    /// Pending work excludes an operation already being processed by `Writer`.
    pub fn has_pending(&self) -> bool {
        self.reset.is_some() || self.checkpoint_due
    }

    /// Reserve the next request, returning its state and whether to force a
    /// write. `None` means no pending request or one is already in flight.
    /// The caller must call `finish` even if the writer skips an unchanged
    /// periodic snapshot, or rejects the request.
    pub fn next(&mut self, current: TripState) -> Option<(TripState, bool)> {
        if self.in_flight.is_some() {
            return None;
        }
        let (state, kind, force) = if let Some(reset) = self.reset.take() {
            (reset.state, SaveKind::Reset(reset), true)
        } else if core::mem::take(&mut self.checkpoint_due) {
            (current, SaveKind::Periodic, false)
        } else {
            return None;
        };
        self.in_flight = Some(kind);
        Some((state, force))
    }

    /// Resolve a reserved request. Failure requeues it unless superseded by a
    /// newer reset. `None` means no request was reserved or the request failed.
    pub fn finish(&mut self, success: bool) -> Option<SaveOutcome> {
        let kind = self.in_flight.take()?;
        if !success {
            match kind {
                SaveKind::Reset(reset) if self.reset.is_none() => self.reset = Some(reset),
                SaveKind::Periodic if self.reset.is_none() => self.checkpoint_due = true,
                _ => {}
            }
            return None;
        }
        match kind {
            SaveKind::Periodic => Some(SaveOutcome::Periodic),
            SaveKind::Reset(_) if self.reset.is_some() => Some(SaveOutcome::ResetPending),
            SaveKind::Reset(reset) if reset.writes_left > 1 => {
                self.reset = Some(ResetRequest {
                    writes_left: reset.writes_left - 1,
                    ..reset
                });
                Some(SaveOutcome::ResetPending)
            }
            SaveKind::Reset(_) => Some(SaveOutcome::ResetCommitted),
        }
    }
}

#[derive(Clone, Copy)]
enum LoadPhase {
    Start0,
    Read0,
    Start1,
    Read1,
    Finished,
}

/// One cooperative load. Failed or completed loaders are terminal; construct a
/// new backend and loader to retry an uncertain transport.
pub struct Loader {
    phase: LoadPhase,
    first: [u8; RECORD_SIZE],
}
impl Default for Loader {
    fn default() -> Self {
        Self::new()
    }
}
impl Loader {
    pub const fn new() -> Self {
        Self {
            phase: LoadPhase::Start0,
            first: [0; RECORD_SIZE],
        }
    }

    /// Perform at most one backend call, returning the same selection and
    /// error policy as `storage::load`. Calls after completion return Pending.
    pub fn poll<S: AsyncSlots>(
        &mut self,
        slots: &mut S,
        now_ms: u64,
    ) -> Poll<Result<Option<Checkpoint>, Failure<S::Error>>> {
        let result = match self.phase {
            LoadPhase::Start0 => begin_operation(slots, Request::Read(0), now_ms).map(|()| {
                self.phase = LoadPhase::Read0;
                None
            }),
            LoadPhase::Start1 => begin_operation(slots, Request::Read(1), now_ms).map(|()| {
                self.phase = LoadPhase::Read1;
                None
            }),
            LoadPhase::Read0 | LoadPhase::Read1 => match poll_operation(slots, now_ms) {
                Ok(None) => Ok(None),
                Err(error) => Err(error),
                Ok(Some(Response::Done)) => Err(Failure::Protocol),
                Ok(Some(Response::Read(data))) => {
                    let decoded = decode(&data);
                    if matches!(decoded, Decoded::Unsupported) {
                        Err(Failure::Storage(Error::UnsupportedVersion))
                    } else if matches!(self.phase, LoadPhase::Read0) {
                        self.first = data;
                        self.phase = LoadPhase::Start1;
                        Ok(None)
                    } else {
                        select([decode(&self.first), decoded])
                            .map(|result| Some(result.map(|(_, checkpoint)| checkpoint)))
                            .map_err(Failure::Storage)
                    }
                }
            },
            LoadPhase::Finished => return Poll::Pending,
        };
        match result {
            Ok(None) => Poll::Pending,
            Ok(Some(checkpoint)) => {
                self.phase = LoadPhase::Finished;
                Poll::Ready(Ok(checkpoint))
            }
            Err(error) => {
                self.phase = LoadPhase::Finished;
                Poll::Ready(Err(error))
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Phase {
    StartRead0,
    Read0,
    StartRead1,
    Read1,
    StartWrite,
    Write,
    StartSync,
    Sync,
}
struct Save {
    state: TripState,
    phase: Phase,
    records: [[u8; RECORD_SIZE]; 2],
    target: usize,
    generation: u64,
    redundant: bool,
}

/// One in-flight write; no state is considered durable until Sync succeeds.
pub struct Writer {
    policy: CheckpointWriter,
    save: Option<Save>,
    protocol_fault: bool,
}
impl Writer {
    /// `checkpoint` must be the result of loading this exclusively owned store.
    pub fn new(checkpoint: Option<Checkpoint>) -> Self {
        Self {
            policy: CheckpointWriter::new(checkpoint),
            save: None,
            protocol_fault: false,
        }
    }
    pub fn is_busy(&self) -> bool {
        self.save.is_some()
    }
    pub fn is_uncertain(&self) -> bool {
        self.policy.is_uncertain()
    }

    /// Begin saving a snapshot. `Ok(false)` means it is already synchronized
    /// with redundancy. Callers must retain and schedule changes arriving while
    /// busy; reset requests must not be discarded by later periodic snapshots.
    pub fn begin(&mut self, state: TripState, force: bool) -> Result<bool, BeginError> {
        if self.is_busy() {
            return Err(BeginError::Busy);
        }
        if self.protocol_fault {
            return Err(BeginError::ProtocolDesynchronized);
        }
        if Trip::restore(state, 0, ResumePolicy::Continuous).is_err() {
            return Err(BeginError::InvalidState);
        }
        if !force && !self.policy.uncertain && self.policy.last_synced == Some(state) {
            return Ok(false);
        }
        self.save = Some(Save {
            state,
            phase: Phase::StartRead0,
            records: [[0; RECORD_SIZE]; 2],
            target: 0,
            generation: 0,
            redundant: false,
        });
        Ok(true)
    }

    /// Make at most one backend call per invocation. Each request requires a
    /// synchronized backend before it begins. Times must use one trusted
    /// monotonic epoch. Errors clear the operation and mark the policy uncertain;
    /// a later begin always rereads both slots. A protocol mismatch or an I/O
    /// error leaving the backend desynchronized prevents reuse: reinitialize
    /// the backend and reload the store first.
    pub fn poll<S: AsyncSlots>(
        &mut self,
        slots: &mut S,
        now_ms: u64,
    ) -> Poll<Result<Checkpoint, Failure<S::Error>>> {
        let Some(save) = self.save.as_mut() else {
            return Poll::Pending;
        };
        let result = advance(save, slots, now_ms);
        match result {
            Ok(None) => Poll::Pending,
            Ok(Some(checkpoint)) => {
                self.policy.last_synced = Some(checkpoint.state);
                self.policy.uncertain = !checkpoint.redundant;
                self.save = None;
                Poll::Ready(Ok(checkpoint))
            }
            Err(error) => {
                self.policy.uncertain = true;
                if matches!(error, Failure::Protocol) || !slots.is_synchronized() {
                    self.protocol_fault = true;
                }
                self.save = None;
                Poll::Ready(Err(error))
            }
        }
    }
}

fn advance<S: AsyncSlots>(
    save: &mut Save,
    slots: &mut S,
    now: u64,
) -> Result<Option<Checkpoint>, Failure<S::Error>> {
    match save.phase {
        Phase::StartRead0 => {
            begin_operation(slots, Request::Read(0), now)?;
            save.phase = Phase::Read0;
        }
        Phase::Read0 => match poll_operation(slots, now)? {
            None => {}
            Some(Response::Read(data)) => {
                if matches!(decode(&data), Decoded::Unsupported) {
                    return Err(Failure::Storage(Error::UnsupportedVersion));
                }
                save.records[0] = data;
                save.phase = Phase::StartRead1;
            }
            Some(_) => return Err(Failure::Protocol),
        },
        Phase::StartRead1 => {
            begin_operation(slots, Request::Read(1), now)?;
            save.phase = Phase::Read1;
        }
        Phase::Read1 => match poll_operation(slots, now)? {
            None => {}
            Some(Response::Read(data)) => {
                save.records[1] = data;
                let records = [decode(&save.records[0]), decode(&save.records[1])];
                if records
                    .iter()
                    .any(|item| matches!(item, Decoded::Unsupported))
                {
                    return Err(Failure::Storage(Error::UnsupportedVersion));
                }
                let selected = select(records).map_err(Failure::Storage)?;
                save.redundant = selected.is_some();
                (save.target, save.generation) = match selected {
                    Some((slot, checkpoint)) => (
                        1 - slot,
                        checkpoint
                            .generation
                            .checked_add(1)
                            .ok_or(Failure::Storage(Error::GenerationExhausted))?,
                    ),
                    None => (0, 1),
                };
                save.phase = Phase::StartWrite;
            }
            Some(_) => return Err(Failure::Protocol),
        },
        Phase::StartWrite => {
            begin_operation(
                slots,
                Request::Write(save.target, encode(save.state, save.generation)),
                now,
            )?;
            save.phase = Phase::Write;
        }
        Phase::Write => match poll_operation(slots, now)? {
            None => {}
            Some(Response::Done) => save.phase = Phase::StartSync,
            Some(_) => return Err(Failure::Protocol),
        },
        Phase::StartSync => {
            begin_operation(slots, Request::Sync, now)?;
            save.phase = Phase::Sync;
        }
        Phase::Sync => match poll_operation(slots, now)? {
            None => {}
            Some(Response::Done) => {
                return Ok(Some(Checkpoint {
                    state: save.state,
                    generation: save.generation,
                    recovered: false,
                    redundant: save.redundant,
                }))
            }
            Some(_) => return Err(Failure::Protocol),
        },
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trip::storage::{load, Slots};

    struct Device {
        records: [[u8; RECORD_SIZE]; 2],
        pending: Option<Request>,
        delay: bool,
        fail_sync: bool,
        wrong_response: bool,
        writes: usize,
        reads: usize,
    }
    impl Device {
        fn new() -> Self {
            Self {
                records: [[0xff; RECORD_SIZE]; 2],
                pending: None,
                delay: false,
                fail_sync: false,
                wrong_response: false,
                writes: 0,
                reads: 0,
            }
        }
    }
    impl AsyncSlots for Device {
        type Error = ();
        fn is_synchronized(&self) -> bool {
            self.pending.is_none()
        }
        fn begin(&mut self, request: Request, _: u64) -> Result<(), ()> {
            assert!(self.pending.is_none());
            if matches!(request, Request::Read(_)) {
                self.reads += 1;
            }
            self.pending = Some(request);
            self.delay = true;
            Ok(())
        }
        fn poll(&mut self, _: u64) -> Poll<Result<Response, ()>> {
            if self.delay {
                self.delay = false;
                return Poll::Pending;
            }
            match self.pending.take().unwrap() {
                Request::Read(_) if self.wrong_response => Poll::Ready(Ok(Response::Done)),
                Request::Read(slot) => Poll::Ready(Ok(Response::Read(self.records[slot]))),
                Request::Write(slot, bytes) => {
                    self.records[slot] = bytes;
                    self.writes += 1;
                    Poll::Ready(Ok(Response::Done))
                }
                Request::Sync if self.fail_sync => Poll::Ready(Err(())),
                Request::Sync => Poll::Ready(Ok(Response::Done)),
            }
        }
    }
    impl Slots for Device {
        type Error = ();
        fn read(&mut self, slot: usize, data: &mut [u8; RECORD_SIZE]) -> Result<(), ()> {
            *data = self.records[slot];
            Ok(())
        }
        fn write(&mut self, slot: usize, data: &[u8; RECORD_SIZE]) -> Result<(), ()> {
            self.records[slot] = *data;
            Ok(())
        }
        fn sync(&mut self) -> Result<(), ()> {
            Ok(())
        }
    }
    fn finish(writer: &mut Writer, slots: &mut Device) -> Result<Checkpoint, Failure<()>> {
        for tick in 0..100 {
            if let Poll::Ready(result) = writer.poll(slots, tick) {
                return result;
            }
        }
        panic!("cooperative write did not finish")
    }
    fn finish_load(
        loader: &mut Loader,
        slots: &mut Device,
    ) -> Result<Option<Checkpoint>, Failure<()>> {
        for tick in 0..100 {
            if let Poll::Ready(result) = loader.poll(slots, tick) {
                return result;
            }
        }
        panic!("cooperative load did not finish")
    }
    fn state() -> TripState {
        TripState {
            elapsed_ms: 1_000,
            distance_mm: 10_000,
            remainder: 0,
            started: true,
            complete: true,
            elapsed_complete: true,
        }
    }

    #[test]
    fn timed_slots_rejects_new_request_if_idle_backend_becomes_unsynchronized() {
        let mut backend = TimedSlots::new(Device::new(), 5).unwrap();
        backend.inner.pending = Some(Request::Sync);
        assert_eq!(
            backend.begin(Request::Read(0), 1),
            Err(TimedError::Protocol)
        );
        assert_eq!(backend.inner.reads, 0);
        assert_eq!(backend.inner.pending, Some(Request::Sync));
        assert_eq!(backend.deadline(), TimedDeadline::Faulted);
        backend.inner.pending = None;
        assert!(!backend.is_synchronized());
        assert_eq!(backend.begin(Request::Read(0), 2), Err(TimedError::Faulted));
    }

    #[test]
    fn timed_slots_latches_desynchronization_seen_by_writer_before_begin() {
        let mut backend = TimedSlots::new(Device::new(), 5).unwrap();
        let mut writer = Writer::new(None);
        writer.begin(state(), true).unwrap();
        backend.inner.pending = Some(Request::Sync);
        assert_eq!(
            writer.poll(&mut backend, 1),
            Poll::Ready(Err(Failure::Protocol))
        );
        assert_eq!(backend.inner.reads, 0);
        backend.inner.pending = None;
        assert_eq!(backend.deadline(), TimedDeadline::Faulted);
        assert!(!backend.is_synchronized());
        assert_eq!(backend.begin(Request::Read(0), 2), Err(TimedError::Faulted));
        let mut loader = Loader::new();
        assert_eq!(
            loader.poll(&mut backend, 2),
            Poll::Ready(Err(Failure::Protocol))
        );
        assert_eq!(backend.inner.reads, 0);
    }

    #[test]
    fn timed_slots_latches_idle_desynchronization_on_deadline_query() {
        let mut backend = TimedSlots::new(Device::new(), 5).unwrap();
        backend.inner.pending = Some(Request::Sync);
        assert_eq!(backend.deadline(), TimedDeadline::Faulted);
        backend.inner.pending = None;
        assert_eq!(backend.deadline(), TimedDeadline::Faulted);
        assert_eq!(backend.begin(Request::Read(0), 2), Err(TimedError::Faulted));
    }

    #[test]
    fn timed_slots_latches_disappearing_operation_before_poll_or_on_query() {
        for request in [
            Request::Read(0),
            Request::Write(0, [0; RECORD_SIZE]),
            Request::Sync,
        ] {
            for query in 0..3 {
                let mut backend = TimedSlots::new(Device::new(), 10).unwrap();
                backend.begin(request, 0).unwrap();
                backend.inner.pending = None;
                backend.inner.delay = false; // A backend poll here would panic.
                match query {
                    0 => assert_eq!(backend.poll(1), Poll::Ready(Err(TimedError::Protocol))),
                    1 => {
                        assert!(!backend.is_synchronized());
                        assert_eq!(backend.poll(1), Poll::Ready(Err(TimedError::Faulted)));
                    }
                    _ => {
                        assert_eq!(backend.deadline(), TimedDeadline::Faulted);
                        assert_eq!(backend.poll(1), Poll::Ready(Err(TimedError::Faulted)));
                    }
                }
                // A backend reporting the operation again cannot clear the fault.
                backend.inner.pending = Some(request);
                assert_eq!(backend.deadline(), TimedDeadline::Faulted);
                assert!(!backend.is_synchronized());
                assert_eq!(backend.begin(Request::Sync, 2), Err(TimedError::Faulted));
            }
        }
    }

    #[test]
    fn timeout_still_precedes_an_unobserved_disappearing_operation() {
        let mut backend = TimedSlots::new(Device::new(), 5).unwrap();
        backend.begin(Request::Sync, 0).unwrap();
        backend.inner.pending = None;
        backend.inner.delay = false;
        assert_eq!(backend.poll(5), Poll::Ready(Err(TimedError::Timeout)));
        assert_eq!(backend.deadline(), TimedDeadline::Faulted);
    }

    #[test]
    fn cooperative_operations_do_not_poll_a_backend_that_lost_its_request() {
        for lost_at in 1..=2 {
            let mut backend = Device::new();
            let mut loader = Loader::new();
            let mut started = 0;
            loop {
                let was_pending = backend.pending.is_some();
                assert!(loader.poll(&mut backend, started as u64).is_pending());
                if !was_pending && backend.pending.is_some() {
                    started += 1;
                    if started == lost_at {
                        break;
                    }
                }
            }
            backend.pending = None;
            backend.delay = false; // A backend poll without a request would panic.
            assert_eq!(
                loader.poll(&mut backend, 10),
                Poll::Ready(Err(Failure::Protocol))
            );
        }

        for lost_at in 1..=4 {
            let mut backend = Device::new();
            let mut writer = Writer::new(None);
            writer.begin(state(), true).unwrap();
            let mut started = 0;
            loop {
                let was_pending = backend.pending.is_some();
                assert!(writer.poll(&mut backend, started as u64).is_pending());
                if !was_pending && backend.pending.is_some() {
                    started += 1;
                    if started == lost_at {
                        break;
                    }
                }
            }
            backend.pending = None;
            backend.delay = false;
            assert_eq!(
                writer.poll(&mut backend, 10),
                Poll::Ready(Err(Failure::Protocol))
            );
            assert!(writer.is_uncertain());
            assert_eq!(
                writer.begin(state(), true),
                Err(BeginError::ProtocolDesynchronized)
            );
        }
    }

    #[test]
    fn timed_slots_allows_unsynchronized_status_during_active_request() {
        let mut backend = TimedSlots::new(Device::new(), 5).unwrap();
        backend.begin(Request::Read(0), 1).unwrap();
        assert!(!backend.is_synchronized());
        assert_eq!(backend.deadline(), TimedDeadline::Active(6));
        assert_eq!(backend.poll(2), Poll::Pending);
        assert!(matches!(
            backend.poll(3),
            Poll::Ready(Ok(Response::Read(_)))
        ));
        assert!(backend.is_synchronized());
        assert_eq!(backend.deadline(), TimedDeadline::Idle);
        assert!(backend.begin(Request::Read(1), 4).is_ok());
    }

    #[test]
    fn unavailable_clock_faults_idle_transport_until_recreated() {
        let mut backend = TimedSlots::new(Device::new(), 5).unwrap();
        assert_eq!(backend.deadline(), TimedDeadline::Idle);
        backend.clock_unavailable();
        backend.clock_unavailable();
        assert_eq!(backend.deadline(), TimedDeadline::Faulted);
        assert!(!backend.is_synchronized());
        assert_eq!(backend.begin(Request::Read(0), 1), Err(TimedError::Faulted));
        assert_eq!(backend.poll(1), Poll::Ready(Err(TimedError::Faulted)));
        assert_eq!(backend.inner.reads, 0);
    }

    #[test]
    fn unavailable_clock_during_read_cannot_accept_a_late_response() {
        let mut backend = TimedSlots::new(Device::new(), 100).unwrap();
        let mut loader = Loader::new();
        assert!(loader.poll(&mut backend, 0).is_pending());
        backend.clock_unavailable();
        assert_eq!(
            loader.poll(&mut backend, 1),
            Poll::Ready(Err(Failure::Storage(Error::Io(TimedError::Faulted))))
        );
        assert_eq!(backend.inner.poll(2), Poll::Pending);
        assert!(matches!(
            backend.inner.poll(3),
            Poll::Ready(Ok(Response::Read(_)))
        ));
        assert!(!backend.is_synchronized());
        assert_eq!(
            Loader::new().poll(&mut backend, 4),
            Poll::Ready(Err(Failure::Protocol))
        );
    }

    #[test]
    fn unavailable_clock_during_write_or_sync_cannot_confirm_checkpoint() {
        for target in 0..2 {
            let mut backend = TimedSlots::new(Device::new(), 100).unwrap();
            let mut writer = Writer::new(None);
            writer.begin(state(), true).unwrap();
            let mut now = 0;
            loop {
                let phase = writer.save.as_ref().unwrap().phase;
                if matches!((target, phase), (0, Phase::Write) | (1, Phase::Sync)) {
                    break;
                }
                assert!(writer.poll(&mut backend, now).is_pending());
                now += 1;
                assert!(now < 50, "operation was not reached");
            }
            backend.clock_unavailable();
            assert_eq!(
                writer.poll(&mut backend, now),
                Poll::Ready(Err(Failure::Storage(Error::Io(TimedError::Faulted))))
            );
            assert!(writer.is_uncertain());
            assert_eq!(
                writer.begin(state(), true),
                Err(BeginError::ProtocolDesynchronized)
            );
            assert_eq!(backend.inner.poll(now + 1), Poll::Pending);
            assert_eq!(backend.inner.poll(now + 2), Poll::Ready(Ok(Response::Done)));
            assert!(!backend.is_synchronized());
            assert_eq!(backend.deadline(), TimedDeadline::Faulted);
            let mut replacement = Writer::new(None);
            replacement.begin(state(), true).unwrap();
            assert_eq!(
                replacement.poll(&mut backend, now + 3),
                Poll::Ready(Err(Failure::Protocol))
            );
        }
    }

    #[test]
    fn writer_rejects_desynchronization_before_each_new_operation() {
        for phase in 0..4 {
            let mut backend = Device::new();
            let mut writer = Writer::new(None);
            writer.begin(state(), true).unwrap();
            for now in 0..100 {
                let at_target = matches!(
                    (phase, writer.save.as_ref().unwrap().phase),
                    (0, Phase::StartRead0)
                        | (1, Phase::StartRead1)
                        | (2, Phase::StartWrite)
                        | (3, Phase::StartSync)
                );
                if at_target {
                    backend.pending = Some(Request::Sync);
                    let before = (backend.reads, backend.writes, backend.records);
                    assert_eq!(
                        writer.poll(&mut backend, now),
                        Poll::Ready(Err(Failure::Protocol))
                    );
                    assert_eq!((backend.reads, backend.writes, backend.records), before);
                    assert_eq!(backend.pending, Some(Request::Sync));
                    assert!(writer.is_uncertain());
                    backend.pending = None;
                    assert_eq!(
                        writer.begin(state(), true),
                        Err(BeginError::ProtocolDesynchronized)
                    );
                    break;
                }
                assert!(writer.poll(&mut backend, now).is_pending());
                assert!(now < 99, "phase was not reached");
            }
        }
    }

    #[test]
    fn loader_rejects_desynchronization_before_each_read() {
        for phase in 0..2 {
            let mut backend = Device::new();
            let mut loader = Loader::new();
            for now in 0..20 {
                let at_target = matches!(
                    (phase, loader.phase),
                    (0, LoadPhase::Start0) | (1, LoadPhase::Start1)
                );
                if at_target {
                    backend.pending = Some(Request::Sync);
                    let reads = backend.reads;
                    assert_eq!(
                        loader.poll(&mut backend, now),
                        Poll::Ready(Err(Failure::Protocol))
                    );
                    assert_eq!(backend.reads, reads);
                    assert_eq!(backend.pending, Some(Request::Sync));
                    backend.pending = None;
                    assert!(loader.poll(&mut backend, now + 1).is_pending());
                    break;
                }
                assert!(loader.poll(&mut backend, now).is_pending());
                assert!(now < 19, "phase was not reached");
            }
        }
    }

    #[test]
    fn timed_loader_stops_at_deadline_and_latches_uncertain_transport() {
        assert!(TimedSlots::new(Device::new(), 0).is_none());
        let mut backend = TimedSlots::new(Device::new(), 5).unwrap();
        let mut loader = Loader::new();
        assert!(loader.poll(&mut backend, 100).is_pending());
        assert_eq!(backend.deadline(), TimedDeadline::Active(105));
        assert!(loader.poll(&mut backend, 101).is_pending());
        assert!(loader.poll(&mut backend, 102).is_pending());
        assert_eq!(backend.deadline(), TimedDeadline::Idle);
        assert!(loader.poll(&mut backend, 102).is_pending());
        assert_eq!(backend.deadline(), TimedDeadline::Active(107));
        assert!(loader.poll(&mut backend, 103).is_pending());
        assert_eq!(
            loader.poll(&mut backend, 107),
            Poll::Ready(Err(Failure::Storage(Error::Io(TimedError::Timeout))))
        );
        assert_eq!(backend.deadline(), TimedDeadline::Faulted);
        assert!(!backend.is_synchronized());
        assert_eq!(
            backend.begin(Request::Read(0), 108),
            Err(TimedError::Faulted)
        );
    }

    #[test]
    fn timed_writer_never_reuses_a_transport_after_a_write_timeout() {
        let mut backend = TimedSlots::new(Device::new(), 5).unwrap();
        let mut writer = Writer::new(None);
        writer.begin(state(), false).unwrap();
        for now in [0, 1, 2, 2, 3, 4, 4, 5] {
            assert!(writer.poll(&mut backend, now).is_pending());
        }
        assert_eq!(backend.deadline(), TimedDeadline::Active(9));
        assert_eq!(
            writer.poll(&mut backend, 9),
            Poll::Ready(Err(Failure::Storage(Error::Io(TimedError::Timeout))))
        );
        assert!(writer.is_uncertain());
        assert_eq!(
            writer.begin(state(), false),
            Err(BeginError::ProtocolDesynchronized)
        );
        assert_eq!(backend.deadline(), TimedDeadline::Faulted);
        assert_eq!(backend.inner.records, [[0xff; RECORD_SIZE]; 2]);
        // The device may still complete the write after the timeout. Its
        // eventual response must not make this writer or transport reusable.
        assert_eq!(backend.inner.poll(10), Poll::Ready(Ok(Response::Done)));
        assert_ne!(backend.inner.records, [[0xff; RECORD_SIZE]; 2]);
        assert_eq!(backend.deadline(), TimedDeadline::Faulted);
        assert_eq!(
            writer.begin(state(), true),
            Err(BeginError::ProtocolDesynchronized)
        );
        assert_eq!(backend.begin(Request::Sync, 10), Err(TimedError::Faulted));
    }

    #[test]
    fn timed_writer_does_not_confirm_a_sync_that_times_out() {
        let mut backend = TimedSlots::new(Device::new(), 5).unwrap();
        let mut writer = Writer::new(None);
        writer.begin(state(), false).unwrap();
        for now in [0, 1, 2, 2, 3, 4, 4, 5, 6, 6, 7] {
            assert!(writer.poll(&mut backend, now).is_pending());
        }
        assert_eq!(backend.deadline(), TimedDeadline::Active(11));
        assert_eq!(
            writer.poll(&mut backend, 11),
            Poll::Ready(Err(Failure::Storage(Error::Io(TimedError::Timeout))))
        );
        assert!(writer.is_uncertain());
        assert_eq!(
            writer.begin(state(), true),
            Err(BeginError::ProtocolDesynchronized)
        );
        assert_eq!(backend.deadline(), TimedDeadline::Faulted);
        // A late sync confirmation cannot retroactively confirm the commit.
        assert_eq!(backend.inner.poll(12), Poll::Ready(Ok(Response::Done)));
        assert!(writer.is_uncertain());
        assert_eq!(
            writer.begin(state(), false),
            Err(BeginError::ProtocolDesynchronized)
        );
    }

    #[test]
    fn synchronized_backend_errors_can_be_retried_before_timeout() {
        let mut device = Device::new();
        device.fail_sync = true;
        let mut backend = TimedSlots::new(device, 5).unwrap();
        let mut writer = Writer::new(None);
        writer.begin(state(), false).unwrap();
        let error = loop {
            if let Poll::Ready(result) = writer.poll(&mut backend, 0) {
                break result;
            }
        };
        assert_eq!(
            error,
            Err(Failure::Storage(Error::Io(TimedError::Backend(()))))
        );
        assert!(writer.is_uncertain());
        assert_eq!(backend.deadline(), TimedDeadline::Idle);
        backend.inner.fail_sync = false;
        assert_eq!(writer.begin(state(), false), Ok(true));
        let saved = loop {
            if let Poll::Ready(result) = writer.poll(&mut backend, 1) {
                break result.unwrap();
            }
        };
        assert_eq!(saved.state, state());
    }

    #[test]
    fn timed_backend_latches_regression_and_deadline_overflow() {
        let mut backend = TimedSlots::new(Device::new(), 5).unwrap();
        backend.begin(Request::Read(0), 10).unwrap();
        assert_eq!(
            backend.poll(9),
            Poll::Ready(Err(TimedError::ClockWentBackwards))
        );
        assert_eq!(backend.deadline(), TimedDeadline::Faulted);
        assert_eq!(backend.poll(10), Poll::Ready(Err(TimedError::Faulted)));
        let mut backend = TimedSlots::new(Device::new(), 2).unwrap();
        assert_eq!(
            backend.begin(Request::Read(0), u64::MAX - 1),
            Err(TimedError::DeadlineOverflow)
        );
        assert_eq!(backend.deadline(), TimedDeadline::Faulted);
        assert!(!backend.is_synchronized());
    }

    #[test]
    fn timed_backend_latches_inconsistent_operation_states() {
        struct Inconsistent {
            mode: u8,
            pending: bool,
        }
        impl AsyncSlots for Inconsistent {
            type Error = ();
            fn is_synchronized(&self) -> bool {
                !self.pending
            }
            fn begin(&mut self, _: Request, _: u64) -> Result<(), ()> {
                self.pending = self.mode != 0;
                Ok(())
            }
            fn poll(&mut self, _: u64) -> Poll<Result<Response, ()>> {
                if self.mode == 1 {
                    self.pending = false;
                    Poll::Pending
                } else {
                    Poll::Ready(Ok(Response::Done))
                }
            }
        }
        for mode in 0..=2 {
            let mut backend = TimedSlots::new(
                Inconsistent {
                    mode,
                    pending: false,
                },
                5,
            )
            .unwrap();
            let begin = backend.begin(Request::Sync, 0);
            if mode == 0 {
                assert_eq!(begin, Err(TimedError::Protocol));
            } else {
                begin.unwrap();
                assert_eq!(backend.poll(1), Poll::Ready(Err(TimedError::Protocol)));
            }
            assert_eq!(backend.deadline(), TimedDeadline::Faulted);
            assert!(!backend.is_synchronized());
        }
    }

    #[test]
    fn queue_retries_and_prioritizes_the_latest_reset() {
        let mut queue = SaveQueue::new();
        queue.request_checkpoint();
        queue.request_checkpoint();
        assert_eq!(queue.next(state()), Some((state(), false)));
        assert_eq!(queue.next(state()), None);
        queue.request_reset();
        assert!(queue.has_reset());
        assert_eq!(queue.finish(false), None);
        assert_eq!(queue.next(state()), Some((TripState::default(), true)));
        queue.request_checkpoint(); // Must not supersede an in-flight reset.
        assert_eq!(queue.finish(true), Some(SaveOutcome::ResetPending));
        assert_eq!(queue.next(state()), Some((TripState::default(), true)));
        queue.request_reset(); // The previous reset is superseded mid-write.
        assert_eq!(queue.finish(true), Some(SaveOutcome::ResetPending));
        assert_eq!(queue.next(state()), Some((TripState::default(), true)));
        assert_eq!(queue.finish(false), None);
        assert_eq!(queue.next(state()), Some((TripState::default(), true)));
        assert_eq!(queue.finish(true), Some(SaveOutcome::ResetPending));
        assert_eq!(queue.next(state()), Some((TripState::default(), true)));
        assert_eq!(queue.finish(true), Some(SaveOutcome::ResetCommitted));
        assert!(!queue.has_reset());
        assert!(!queue.has_pending());
        assert_eq!(queue.next(state()), None);
        assert_eq!(queue.finish(true), None);
        queue.request_checkpoint();
        assert_eq!(queue.next(state()), Some((state(), false)));
        assert_eq!(queue.finish(false), None);
        assert_eq!(queue.next(state()), Some((state(), false)));
        assert_eq!(queue.finish(true), Some(SaveOutcome::Periodic));
    }

    #[test]
    fn queued_reset_survives_either_slot_corruption_after_commit() {
        let mut slots = Device::new();
        let mut writer = Writer::new(None);
        for _ in 0..2 {
            assert_eq!(writer.begin(state(), false), Ok(true));
            finish(&mut writer, &mut slots).unwrap();
        }
        let mut queue = SaveQueue::new();
        queue.request_reset();
        for expected in [SaveOutcome::ResetPending, SaveOutcome::ResetCommitted] {
            let (snapshot, force) = queue.next(state()).unwrap();
            assert!(writer.begin(snapshot, force).unwrap());
            finish(&mut writer, &mut slots).unwrap();
            assert_eq!(queue.finish(true), Some(expected));
        }
        for corrupt in 0..2 {
            let mut copy = Device::new();
            copy.records = slots.records;
            copy.records[corrupt][0] ^= 1;
            assert_eq!(
                load(&mut copy).unwrap().unwrap().state,
                TripState::default()
            );
        }
    }

    #[test]
    fn timeout_with_possible_late_response_requires_transport_reload() {
        struct LateResponse {
            pending: Option<Request>,
            begins: usize,
            fail_at: usize,
            records: [[u8; RECORD_SIZE]; 2],
        }
        impl AsyncSlots for LateResponse {
            type Error = ();
            fn is_synchronized(&self) -> bool {
                self.pending.is_none()
            }
            fn begin(&mut self, request: Request, _: u64) -> Result<(), ()> {
                self.begins += 1;
                self.pending = Some(request);
                Ok(())
            }
            fn poll(&mut self, _: u64) -> Poll<Result<Response, ()>> {
                if self.begins == self.fail_at {
                    // The peer might still complete the request after timeout.
                    return Poll::Ready(Err(()));
                }
                let response = match self.pending.take().unwrap() {
                    Request::Read(slot) => Response::Read(self.records[slot]),
                    Request::Write(slot, data) => {
                        self.records[slot] = data;
                        Response::Done
                    }
                    Request::Sync => Response::Done,
                };
                Poll::Ready(Ok(response))
            }
        }
        // Either read, write or sync can leave a response in flight.
        for fail_at in 1..=4 {
            let mut slots = LateResponse {
                pending: None,
                begins: 0,
                fail_at,
                records: [[0xff; RECORD_SIZE]; 2],
            };
            let mut writer = Writer::new(None);
            assert_eq!(writer.begin(state(), false), Ok(true));
            let result = loop {
                if let Poll::Ready(result) = writer.poll(&mut slots, 1) {
                    break result;
                }
            };
            assert_eq!(result, Err(Failure::Storage(Error::Io(()))));
            assert!(writer.is_uncertain());
            assert_eq!(
                writer.begin(state(), false),
                Err(BeginError::ProtocolDesynchronized)
            );
            assert_eq!(slots.begins, fail_at);
            // Clearing a backend flag later does not make an old writer trustworthy.
            slots.pending = None;
            assert!(slots.is_synchronized());
            assert_eq!(
                writer.begin(state(), true),
                Err(BeginError::ProtocolDesynchronized)
            );
        }
    }

    #[test]
    fn successful_reply_with_an_outstanding_operation_is_a_protocol_fault() {
        struct Inconsistent {
            pending: Option<Request>,
            count: usize,
            fail_at: usize,
        }
        impl AsyncSlots for Inconsistent {
            type Error = ();
            fn is_synchronized(&self) -> bool {
                self.pending.is_none()
            }
            fn begin(&mut self, request: Request, _: u64) -> Result<(), ()> {
                assert!(self.pending.is_none());
                self.pending = Some(request);
                self.count += 1;
                Ok(())
            }
            fn poll(&mut self, _: u64) -> Poll<Result<Response, ()>> {
                let request = self.pending.unwrap();
                let response = match request {
                    Request::Read(_) => Response::Read([0xff; RECORD_SIZE]),
                    Request::Write(..) | Request::Sync => Response::Done,
                };
                if self.count != self.fail_at {
                    self.pending = None;
                }
                Poll::Ready(Ok(response))
            }
        }
        for fail_at in 1..=4 {
            let mut backend = Inconsistent {
                pending: None,
                count: 0,
                fail_at,
            };
            let mut writer = Writer::new(None);
            assert_eq!(writer.begin(state(), false), Ok(true));
            let result = loop {
                if let Poll::Ready(result) = writer.poll(&mut backend, 0) {
                    break result;
                }
            };
            assert_eq!(result, Err(Failure::Protocol));
            assert!(writer.is_uncertain());
            assert_eq!(
                writer.begin(state(), true),
                Err(BeginError::ProtocolDesynchronized)
            );
            assert_eq!(backend.count, fail_at);
        }
        for fail_at in 1..=2 {
            let mut backend = Inconsistent {
                pending: None,
                count: 0,
                fail_at,
            };
            let mut loader = Loader::new();
            let result = loop {
                if let Poll::Ready(result) = loader.poll(&mut backend, 0) {
                    break result;
                }
            };
            assert_eq!(result, Err(Failure::Protocol));
            assert!(loader.poll(&mut backend, 1).is_pending());
            assert_eq!(backend.count, fail_at);
        }
    }

    #[test]
    fn vanished_operation_is_a_protocol_fault_instead_of_an_endless_wait() {
        struct Vanishing {
            pending: Option<Request>,
            count: usize,
            fail_at: usize,
            fail_on_begin: bool,
        }
        impl AsyncSlots for Vanishing {
            type Error = ();
            fn is_synchronized(&self) -> bool {
                self.pending.is_none()
            }
            fn begin(&mut self, request: Request, _: u64) -> Result<(), ()> {
                self.count += 1;
                if self.count != self.fail_at || !self.fail_on_begin {
                    self.pending = Some(request);
                }
                Ok(())
            }
            fn poll(&mut self, _: u64) -> Poll<Result<Response, ()>> {
                if self.count == self.fail_at {
                    self.pending = None;
                    return Poll::Pending;
                }
                let response = match self.pending.take().unwrap() {
                    Request::Read(_) => Response::Read([0xff; RECORD_SIZE]),
                    Request::Write(..) | Request::Sync => Response::Done,
                };
                Poll::Ready(Ok(response))
            }
        }
        for fail_on_begin in [true, false] {
            for fail_at in 1..=4 {
                let mut backend = Vanishing {
                    pending: None,
                    count: 0,
                    fail_at,
                    fail_on_begin,
                };
                let mut writer = Writer::new(None);
                assert_eq!(writer.begin(state(), false), Ok(true));
                let result = loop {
                    if let Poll::Ready(result) = writer.poll(&mut backend, 0) {
                        break result;
                    }
                };
                assert_eq!(result, Err(Failure::Protocol));
                assert!(writer.is_uncertain());
                assert_eq!(
                    writer.begin(state(), true),
                    Err(BeginError::ProtocolDesynchronized)
                );
                assert_eq!(backend.count, fail_at);
            }
            for fail_at in 1..=2 {
                let mut backend = Vanishing {
                    pending: None,
                    count: 0,
                    fail_at,
                    fail_on_begin,
                };
                let mut loader = Loader::new();
                let result = loop {
                    if let Poll::Ready(result) = loader.poll(&mut backend, 0) {
                        break result;
                    }
                };
                assert_eq!(result, Err(Failure::Protocol));
                assert!(loader.poll(&mut backend, 1).is_pending());
                assert_eq!(backend.count, fail_at);
            }
        }
    }

    #[test]
    fn yields_between_io_and_preserves_redundancy_and_uncertain_sync() {
        let mut slots = Device::new();
        let mut writer = Writer::new(None);
        assert_eq!(writer.begin(state(), false), Ok(true));
        assert_eq!(writer.begin(state(), false), Err(BeginError::Busy));
        assert_eq!(finish(&mut writer, &mut slots).unwrap().generation, 1);
        assert!(writer.is_uncertain());
        assert_eq!(writer.begin(state(), false), Ok(true));
        assert_eq!(finish(&mut writer, &mut slots).unwrap().generation, 2);
        assert!(!writer.is_uncertain());
        assert_eq!(writer.begin(state(), false), Ok(false));
        assert_eq!(slots.writes, 2);
        slots.fail_sync = true;
        assert_eq!(writer.begin(state(), true), Ok(true));
        assert_eq!(
            finish(&mut writer, &mut slots),
            Err(Failure::Storage(Error::Io(())))
        );
        assert!(writer.is_uncertain());
        slots.fail_sync = false;
        assert_eq!(writer.begin(state(), false), Ok(true));
        assert_eq!(finish(&mut writer, &mut slots).unwrap().generation, 4);
        assert_eq!(load(&mut slots).unwrap().unwrap().state, state());
        assert_eq!(writer.begin(state(), false), Ok(false));
    }

    #[test]
    fn rejects_invalid_state_and_unknown_record_without_writing() {
        let mut slots = Device::new();
        let mut writer = Writer::new(None);
        let mut invalid = state();
        invalid.remainder = 18;
        assert_eq!(writer.begin(invalid, false), Err(BeginError::InvalidState));
        slots.records[0][..4].copy_from_slice(b"AXTR");
        slots.records[0][4] = 99;
        assert_eq!(writer.begin(state(), false), Ok(true));
        assert_eq!(
            finish(&mut writer, &mut slots),
            Err(Failure::Storage(Error::UnsupportedVersion))
        );
        assert!(writer.is_uncertain());
        assert_eq!(slots.writes, 0);
        assert_eq!(slots.reads, 1);
    }

    #[test]
    fn mismatched_reply_requires_new_backend_and_reload() {
        let mut slots = Device::new();
        slots.wrong_response = true;
        let mut writer = Writer::new(None);
        assert_eq!(writer.begin(state(), false), Ok(true));
        assert_eq!(finish(&mut writer, &mut slots), Err(Failure::Protocol));
        assert!(writer.is_uncertain());
        assert_eq!(
            writer.begin(state(), true),
            Err(BeginError::ProtocolDesynchronized)
        );
        assert_eq!(slots.writes, 0);
    }

    #[test]
    fn cooperative_load_matches_sync_selection_and_stops_on_bad_response() {
        let mut slots = Device::new();
        assert_eq!(finish_load(&mut Loader::new(), &mut slots), Ok(None));
        super::super::save(&mut slots, state()).unwrap();
        let expected = load(&mut slots).unwrap();
        assert_eq!(finish_load(&mut Loader::new(), &mut slots), Ok(expected));
        slots.records[1][0] = 0;
        let expected = load(&mut slots).unwrap();
        assert!(expected.unwrap().recovered);
        assert_eq!(finish_load(&mut Loader::new(), &mut slots), Ok(expected));
        slots.wrong_response = true;
        let mut loader = Loader::new();
        assert_eq!(finish_load(&mut loader, &mut slots), Err(Failure::Protocol));
        assert!(loader.poll(&mut slots, 100).is_pending());
    }

    #[test]
    fn cooperative_load_rejects_unsupported_corrupt_and_ambiguous_records() {
        let mut slots = Device::new();
        slots.records[0][..4].copy_from_slice(b"AXTR");
        slots.records[0][4] = 99;
        assert_eq!(
            finish_load(&mut Loader::new(), &mut slots),
            Err(Failure::Storage(Error::UnsupportedVersion))
        );
        assert_eq!(slots.reads, 1);
        slots.records = [[0; RECORD_SIZE]; 2];
        assert_eq!(
            finish_load(&mut Loader::new(), &mut slots),
            Err(Failure::Storage(Error::Corrupt))
        );
        slots.records = [[0xff; RECORD_SIZE]; 2];
        super::super::save(&mut slots, state()).unwrap();
        slots.records[1] = slots.records[0];
        assert_eq!(
            finish_load(&mut Loader::new(), &mut slots),
            Err(Failure::Storage(Error::AmbiguousGeneration))
        );
        assert_eq!(slots.writes, 0);
    }

    #[test]
    fn writer_recovers_from_each_backend_failure_without_losing_last_checkpoint() {
        struct FaultDevice {
            records: [[u8; RECORD_SIZE]; 2],
            pending: Option<Request>,
            fail_call: Option<usize>,
            calls: usize,
        }
        impl FaultDevice {
            fn fault(&mut self) -> bool {
                let fail = self.fail_call == Some(self.calls);
                self.calls += 1;
                fail
            }
        }
        impl AsyncSlots for FaultDevice {
            type Error = ();
            fn is_synchronized(&self) -> bool {
                self.pending.is_none()
            }
            fn begin(&mut self, request: Request, _: u64) -> Result<(), ()> {
                assert!(self.pending.is_none());
                if self.fault() {
                    return Err(());
                }
                self.pending = Some(request);
                Ok(())
            }
            fn poll(&mut self, _: u64) -> Poll<Result<Response, ()>> {
                let request = self.pending.take().unwrap();
                if self.fault() {
                    if let Request::Write(slot, data) = request {
                        // A failed write can already have damaged its target.
                        self.records[slot][..12].copy_from_slice(&data[..12]);
                    }
                    return Poll::Ready(Err(()));
                }
                Poll::Ready(Ok(match request {
                    Request::Read(slot) => Response::Read(self.records[slot]),
                    Request::Write(slot, data) => {
                        self.records[slot] = data;
                        Response::Done
                    }
                    Request::Sync => Response::Done,
                }))
            }
        }

        let mut initial = Device::new();
        super::super::save(&mut initial, state()).unwrap();
        super::super::save(&mut initial, state()).unwrap();
        let prior = load(&mut initial).unwrap();
        let mut next = state();
        next.elapsed_ms += 1_000;
        next.distance_mm += 10_000;
        // The four operations each have a begin and completion call.
        for failed_call in 0..8 {
            let mut device = FaultDevice {
                records: initial.records,
                pending: None,
                fail_call: Some(failed_call),
                calls: 0,
            };
            let mut writer = Writer::new(prior);
            assert_eq!(writer.begin(next, false), Ok(true));
            let failure = loop {
                let before = device.calls;
                let result = writer.poll(&mut device, 0);
                assert!(device.calls - before <= 1);
                if let Poll::Ready(result) = result {
                    break result;
                }
            };
            assert_eq!(failure, Err(Failure::Storage(Error::Io(()))));
            assert!(writer.is_uncertain());
            // An error response is terminal for this simulated operation, so
            // retrying is safe after re-reading the same isolated slots.
            assert!(device.pending.is_none());
            let mut observer = Device::new();
            observer.records = device.records;
            let visible = load(&mut observer).unwrap().unwrap().state;
            assert!(visible == state() || visible == next);
            device.fail_call = None;
            assert_eq!(writer.begin(next, false), Ok(true));
            let saved = loop {
                let before = device.calls;
                let result = writer.poll(&mut device, 1);
                assert!(device.calls - before <= 1);
                if let Poll::Ready(result) = result {
                    break result.unwrap();
                }
            };
            assert_eq!(saved.state, next);
            assert!(saved.redundant);
            assert!(!writer.is_uncertain());
            observer.records = device.records;
            assert_eq!(load(&mut observer).unwrap().unwrap().state, next);
        }
    }
}
