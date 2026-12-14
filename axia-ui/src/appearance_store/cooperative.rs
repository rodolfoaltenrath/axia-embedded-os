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
