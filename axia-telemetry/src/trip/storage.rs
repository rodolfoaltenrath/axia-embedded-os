//! Versioned, checksummed trip checkpoints over two independently writable slots.
//!
//! This protocol requires the backend to isolate the slots: an interrupted
//! write or sync must not damage the other slot. `sync` must make all preceding
//! writes durable before it returns success. No physical backend is provided.
use super::{ResumePolicy, Trip, TripState};

pub mod cooperative;

pub const RECORD_SIZE: usize = 36;
const MAGIC: [u8; 4] = *b"AXTR";
const VERSION: u8 = 2;

pub trait Slots {
    type Error;
    /// An unused slot must read as all 0xff. Read errors must not be hidden.
    fn read(&mut self, slot: usize, data: &mut [u8; RECORD_SIZE]) -> Result<(), Self::Error>;
    /// Replace only this slot; it may be partially written on error or power loss.
    fn write(&mut self, slot: usize, data: &[u8; RECORD_SIZE]) -> Result<(), Self::Error>;
    fn sync(&mut self) -> Result<(), Self::Error>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error<E> {
    Io(E),
    Corrupt,
    UnsupportedVersion,
    AmbiguousGeneration,
    GenerationExhausted,
    InvalidState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    pub state: TripState,
    pub generation: u64,
    /// The other slot contained a corrupt record, so redundancy was lost.
    pub recovered: bool,
    /// Both slots contain valid records with distinct generations.
    pub redundant: bool,
}

/// Result of a checkpoint request. Unchanged state avoids another slot write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Commit {
    Unchanged,
    Saved(Checkpoint),
}

/// Avoid redundant writes while keeping failed commits explicitly uncertain.
///
/// Construct from the result of `load`, and use with that same exclusively
/// owned store. If a backend or another writer changes the slots independently,
/// discard this object and load again. A single valid slot requires a write to
/// establish redundancy even when the state itself has not changed.
pub struct CheckpointWriter {
    last_synced: Option<TripState>,
    uncertain: bool,
}
impl CheckpointWriter {
    pub fn new(checkpoint: Option<Checkpoint>) -> Self {
        Self {
            last_synced: checkpoint.map(|item| item.state),
            uncertain: checkpoint.is_some_and(|item| !item.redundant),
        }
    }

    /// An error or missing redundancy requires a successful write and sync
    /// before unchanged states can be skipped again. This is not a durability probe.
    pub fn is_uncertain(&self) -> bool {
        self.uncertain
    }

    pub fn commit<S: Slots>(
        &mut self,
        slots: &mut S,
        state: TripState,
    ) -> Result<Commit, Error<S::Error>> {
        if !self.uncertain && self.last_synced == Some(state) {
            return Ok(Commit::Unchanged);
        }
        self.force_commit(slots, state).map(Commit::Saved)
    }

    /// Explicitly write even an unchanged state, for example on user reset.
    pub fn force_commit<S: Slots>(
        &mut self,
        slots: &mut S,
        state: TripState,
    ) -> Result<Checkpoint, Error<S::Error>> {
        match save(slots, state) {
            Ok(checkpoint) => {
                self.last_synced = Some(state);
                self.uncertain = !checkpoint.redundant;
                Ok(checkpoint)
            }
            Err(error) => {
                // A failed write/sync might have reached storage. save() will
                // re-read both slots on the next attempt and sync a new record.
                self.uncertain = true;
                Err(error)
            }
        }
    }

    /// Confirm a user reset only after two successive synchronized records.
    /// If either write fails, the outcome is uncertain and the caller must
    /// report failure and retry; do not claim the reset is fully replicated.
    pub fn commit_reset<S: Slots>(&mut self, slots: &mut S) -> Result<Checkpoint, Error<S::Error>> {
        let reset = TripState::default();
        self.force_commit(slots, reset)?;
        self.force_commit(slots, reset)
    }
}

#[derive(Clone, Copy)]
enum Decoded {
    Empty,
    Valid { generation: u64, state: TripState },
    Corrupt,
    Unsupported,
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    !crc
}

fn encode(state: TripState, generation: u64) -> [u8; RECORD_SIZE] {
    let mut out = [0; RECORD_SIZE];
    out[..4].copy_from_slice(&MAGIC);
    out[4] = VERSION;
    out[5] = u8::from(state.started)
        | (u8::from(state.complete) << 1)
        | (u8::from(state.elapsed_complete) << 2);
    out[6] = state.remainder;
    out[8..16].copy_from_slice(&generation.to_le_bytes());
    out[16..24].copy_from_slice(&state.elapsed_ms.to_le_bytes());
    out[24..32].copy_from_slice(&state.distance_mm.to_le_bytes());
    let crc = crc32(&out[..32]);
    out[32..].copy_from_slice(&crc.to_le_bytes());
    out
}

fn decode(bytes: &[u8; RECORD_SIZE]) -> Decoded {
    if bytes.iter().all(|&b| b == 0xff) {
        return Decoded::Empty;
    }
    if bytes[..4] != MAGIC {
        return Decoded::Corrupt;
    }
    // An erased version byte can result from an interrupted initial write.
    if bytes[4] == 0xff {
        return Decoded::Corrupt;
    }
    if bytes[4] != 1 && bytes[4] != VERSION {
        return Decoded::Unsupported;
    }
    let checksum = u32::from_le_bytes(bytes[32..36].try_into().unwrap());
    let flags_mask = if bytes[4] == 1 { 3 } else { 7 };
    if checksum != crc32(&bytes[..32]) || bytes[5] & !flags_mask != 0 || bytes[7] != 0 {
        return Decoded::Corrupt;
    }
    let generation = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
    let state = TripState {
        elapsed_ms: u64::from_le_bytes(bytes[16..24].try_into().unwrap()),
        distance_mm: u64::from_le_bytes(bytes[24..32].try_into().unwrap()),
        remainder: bytes[6],
        started: bytes[5] & 1 != 0,
        complete: bytes[5] & 2 != 0,
        // Version 1 did not record elapsed-time certainty. If distance was
        // incomplete, a previous reboot may have caused that, so fail closed.
        elapsed_complete: if bytes[4] == 1 {
            bytes[5] & 2 != 0
        } else {
            bytes[5] & 4 != 0
        },
    };
    if generation == 0 || Trip::restore(state, 0, ResumePolicy::Continuous).is_err() {
        Decoded::Corrupt
    } else {
        Decoded::Valid { generation, state }
    }
}

fn inspect<S: Slots>(slots: &mut S) -> Result<[Decoded; 2], Error<S::Error>> {
    let mut records = [Decoded::Empty; 2];
    for (index, record) in records.iter_mut().enumerate() {
        let mut bytes = [0; RECORD_SIZE];
        slots.read(index, &mut bytes).map_err(Error::Io)?;
        *record = decode(&bytes);
        if matches!(record, Decoded::Unsupported) {
            return Err(Error::UnsupportedVersion);
        }
    }
    Ok(records)
}

fn select<E>(records: [Decoded; 2]) -> Result<Option<(usize, Checkpoint)>, Error<E>> {
    match records {
        [Decoded::Empty, Decoded::Empty] => Ok(None),
        [Decoded::Valid {
            generation: a,
            state: x,
        }, Decoded::Valid {
            generation: b,
            state: y,
        }] => {
            if a == b {
                return Err(Error::AmbiguousGeneration);
            }
            let (slot, generation, state) = if a > b { (0, a, x) } else { (1, b, y) };
            Ok(Some((
                slot,
                Checkpoint {
                    state,
                    generation,
                    recovered: false,
                    redundant: true,
                },
            )))
        }
        [Decoded::Valid { generation, state }, other]
        | [other, Decoded::Valid { generation, state }] => {
            let slot = if matches!(records[0], Decoded::Valid { .. }) {
                0
            } else {
                1
            };
            Ok(Some((
                slot,
                Checkpoint {
                    state,
                    generation,
                    recovered: matches!(other, Decoded::Corrupt),
                    redundant: false,
                },
            )))
        }
        _ => Err(Error::Corrupt),
    }
}

/// Load the newest valid checkpoint, or report an empty store explicitly.
pub fn load<S: Slots>(slots: &mut S) -> Result<Option<Checkpoint>, Error<S::Error>> {
    Ok(select(inspect(slots)?)?.map(|(_, checkpoint)| checkpoint))
}

/// Write the inactive slot then synchronize. After any error, re-read before
/// retrying: the write may have reached storage despite an error response.
pub fn save<S: Slots>(slots: &mut S, state: TripState) -> Result<Checkpoint, Error<S::Error>> {
    if Trip::restore(state, 0, ResumePolicy::Continuous).is_err() {
        return Err(Error::InvalidState);
    }
    let selected = select(inspect(slots)?)?;
    let redundant = selected.is_some();
    let (target, generation) = match selected {
        Some((slot, checkpoint)) => (
            1 - slot,
            checkpoint
                .generation
                .checked_add(1)
                .ok_or(Error::GenerationExhausted)?,
        ),
        None => (0, 1),
    };
    slots
        .write(target, &encode(state, generation))
        .map_err(Error::Io)?;
    slots.sync().map_err(Error::Io)?;
    Ok(Checkpoint {
        state,
        generation,
        recovered: false,
        redundant,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Memory {
        slots: [[u8; RECORD_SIZE]; 2],
        fail_after: Option<usize>,
        fail_sync: bool,
        fail_read: bool,
    }
    impl Default for Memory {
        fn default() -> Self {
            Self {
                slots: [[0xff; RECORD_SIZE]; 2],
                fail_after: None,
                fail_sync: false,
                fail_read: false,
            }
        }
    }
    impl Slots for Memory {
        type Error = ();
        fn read(&mut self, slot: usize, data: &mut [u8; RECORD_SIZE]) -> Result<(), ()> {
            if self.fail_read {
                return Err(());
            }
            *data = self.slots[slot];
            Ok(())
        }
        fn write(&mut self, slot: usize, data: &[u8; RECORD_SIZE]) -> Result<(), ()> {
            let count = self.fail_after.unwrap_or(RECORD_SIZE);
            self.slots[slot][..count].copy_from_slice(&data[..count]);
            if self.fail_after.is_some() {
                Err(())
            } else {
                Ok(())
            }
        }
        fn sync(&mut self) -> Result<(), ()> {
            if self.fail_sync {
                Err(())
            } else {
                Ok(())
            }
        }
    }
    fn state(distance_mm: u64) -> TripState {
        TripState {
            elapsed_ms: 1_000,
            distance_mm,
            remainder: 3,
            started: true,
            complete: true,
            elapsed_complete: true,
        }
    }

    #[test]
    fn checkpoint_writer_skips_unchanged_but_forces_and_recovers_uncertain_commits() {
        let mut store = Memory::default();
        let mut writer = CheckpointWriter::new(load(&mut store).unwrap());
        let value = state(10);
        assert!(matches!(
            writer.commit(&mut store, value),
            Ok(Commit::Saved(Checkpoint { generation: 1, .. }))
        ));
        let single = load(&mut store).unwrap().unwrap();
        assert_eq!(single.generation, 1);
        assert!(!single.redundant && !single.recovered);
        assert!(writer.is_uncertain());
        assert!(CheckpointWriter::new(Some(single)).is_uncertain());
        assert!(matches!(
            writer.commit(&mut store, value),
            Ok(Commit::Saved(Checkpoint {
                generation: 2,
                redundant: true,
                ..
            }))
        ));
        assert!(!writer.is_uncertain());
        assert_eq!(writer.commit(&mut store, value), Ok(Commit::Unchanged));
        assert_eq!(
            writer.force_commit(&mut store, value).unwrap().generation,
            3
        );

        store.fail_after = Some(12);
        assert_eq!(writer.force_commit(&mut store, value), Err(Error::Io(())));
        assert!(writer.is_uncertain());
        store.fail_after = None;
        assert!(matches!(
            writer.commit(&mut store, value),
            Ok(Commit::Saved(Checkpoint { generation: 4, .. }))
        ));
        assert!(!writer.is_uncertain());
        assert_eq!(writer.commit(&mut store, value), Ok(Commit::Unchanged));

        store.fail_sync = true;
        assert_eq!(writer.force_commit(&mut store, value), Err(Error::Io(())));
        assert!(writer.is_uncertain());
        store.fail_sync = false;
        // The failed sync left a valid newer record visible, but it must not be
        // assumed durable: another successful write and sync are required.
        assert!(matches!(
            writer.commit(&mut store, value),
            Ok(Commit::Saved(Checkpoint { generation: 6, .. }))
        ));
        assert!(!writer.is_uncertain());
    }

    #[test]
    fn checkpoint_writer_repairs_a_recovered_slot_even_when_state_is_unchanged() {
        let mut store = Memory::default();
        save(&mut store, state(10)).unwrap();
        store.slots[1][0] = 0;
        let recovered = load(&mut store).unwrap().unwrap();
        assert!(recovered.recovered);
        assert!(!recovered.redundant);
        let mut writer = CheckpointWriter::new(Some(recovered));
        assert!(writer.is_uncertain());
        assert!(matches!(
            writer.commit(&mut store, recovered.state),
            Ok(Commit::Saved(Checkpoint { generation: 2, .. }))
        ));
        assert!(!load(&mut store).unwrap().unwrap().recovered);
        assert!(load(&mut store).unwrap().unwrap().redundant);
        assert_eq!(
            writer.commit(&mut store, recovered.state),
            Ok(Commit::Unchanged)
        );
    }

    #[test]
    fn acknowledged_reset_survives_corruption_of_either_slot() {
        let mut store = Memory::default();
        save(&mut store, state(10)).unwrap();
        save(&mut store, state(20)).unwrap();
        let mut writer = CheckpointWriter::new(load(&mut store).unwrap());
        let reset = writer.commit_reset(&mut store).unwrap();
        assert_eq!(reset.generation, 4);
        assert!(reset.redundant);
        for slot in 0..2 {
            let mut damaged = Memory {
                slots: store.slots,
                ..Memory::default()
            };
            damaged.slots[slot][0] ^= 1;
            let recovered = load(&mut damaged).unwrap().unwrap();
            assert!(recovered.recovered);
            assert_eq!(recovered.state, TripState::default());
        }
    }

    #[test]
    fn incomplete_reset_is_reported_and_retry_replicates_both_slots() {
        struct FailSecond {
            inner: Memory,
            writes: usize,
        }
        impl Slots for FailSecond {
            type Error = ();
            fn read(&mut self, slot: usize, data: &mut [u8; RECORD_SIZE]) -> Result<(), ()> {
                self.inner.read(slot, data)
            }
            fn write(&mut self, slot: usize, data: &[u8; RECORD_SIZE]) -> Result<(), ()> {
                self.writes += 1;
                if self.writes == 2 {
                    self.inner.slots[slot][..12].copy_from_slice(&data[..12]);
                    return Err(());
                }
                self.inner.write(slot, data)
            }
            fn sync(&mut self) -> Result<(), ()> {
                self.inner.sync()
            }
        }
        let mut store = FailSecond {
            inner: Memory::default(),
            writes: 0,
        };
        save(&mut store.inner, state(10)).unwrap();
        save(&mut store.inner, state(20)).unwrap();
        let mut writer = CheckpointWriter::new(load(&mut store).unwrap());
        assert_eq!(writer.commit_reset(&mut store), Err(Error::Io(())));
        assert!(writer.is_uncertain());
        assert_eq!(
            load(&mut store).unwrap().unwrap().state,
            TripState::default()
        );
        writer.commit_reset(&mut store).unwrap();
        assert!(!writer.is_uncertain());
        for slot in &store.inner.slots {
            assert!(
                matches!(decode(slot), Decoded::Valid { state, .. } if state == TripState::default())
            );
        }
    }

    #[test]
    fn checkpoint_preserves_ambiguous_distance_quality() {
        use crate::{Quality, Reading};
        let mut trip = Trip::new(10_000);
        trip.observe(0, Reading::valid(36)).unwrap();
        trip.observe(1_000, Reading::valid(36)).unwrap();
        assert_eq!(
            trip.observe(1_000, Reading::unavailable(0)),
            Err(super::super::TripError::ConflictingSample)
        );
        let mut store = Memory::default();
        save(&mut store, trip.snapshot()).unwrap();
        let checkpoint = load(&mut store).unwrap().unwrap();
        let restored = Trip::restore(checkpoint.state, 10_000, ResumePolicy::Continuous).unwrap();
        assert_eq!(restored.metrics().distance_tenths.quality, Quality::Stale);
        assert_eq!(restored.metrics().elapsed_seconds, Reading::valid(1));
    }

    #[test]
    fn checkpoint_preserves_interrupted_clock_quality() {
        use crate::{Quality, Reading};
        let mut trip = Trip::new(10_000);
        trip.observe(0, Reading::valid(36)).unwrap();
        trip.observe(1_000, Reading::valid(36)).unwrap();
        assert_eq!(
            trip.observe(999, Reading::valid(36)),
            Err(super::super::TripError::ClockWentBackwards)
        );
        let mut store = Memory::default();
        save(&mut store, trip.snapshot()).unwrap();
        let checkpoint = load(&mut store).unwrap().unwrap();
        let mut restored =
            Trip::restore(checkpoint.state, 10_000, ResumePolicy::Continuous).unwrap();
        assert_eq!(restored.metrics().distance_tenths.quality, Quality::Stale);
        assert_eq!(restored.metrics().elapsed_seconds.quality, Quality::Stale);
        restored.observe(0, Reading::valid(36)).unwrap();
        restored.observe(1_000, Reading::valid(36)).unwrap();
        assert_eq!(restored.snapshot().distance_mm, 20_000);
        assert_eq!(restored.snapshot().elapsed_ms, 2_000);
        assert_eq!(restored.metrics().average_tenths.quality, Quality::Stale);
    }

    #[test]
    fn writes_alternating_slots_and_restores_conservatively() {
        let mut store = Memory::default();
        assert_eq!(load(&mut store), Ok(None));
        assert_eq!(save(&mut store, state(10)).unwrap().generation, 1);
        assert_eq!(save(&mut store, state(20)).unwrap().generation, 2);
        assert_eq!(save(&mut store, state(30)).unwrap().generation, 3);
        let checkpoint = load(&mut store).unwrap().unwrap();
        assert_eq!(checkpoint.state, state(30));
        assert!(!checkpoint.recovered);
        let trip = Trip::restore(checkpoint.state, 1_000, ResumePolicy::Unknown).unwrap();
        assert!(!trip.snapshot().complete);
    }

    #[test]
    fn interrupted_writes_never_lose_the_prior_valid_slot() {
        for count in 0..RECORD_SIZE {
            let mut store = Memory::default();
            save(&mut store, state(10)).unwrap();
            store.fail_after = Some(count);
            assert_eq!(save(&mut store, state(20)), Err(Error::Io(())));
            store.fail_after = None;
            let checkpoint = load(&mut store).unwrap().unwrap();
            assert_eq!(checkpoint.state, state(10));
            assert_eq!(checkpoint.recovered, count > 0);
            assert_eq!(save(&mut store, state(30)).unwrap().generation, 2);
        }
    }

    #[test]
    fn interruption_while_reusing_a_slot_keeps_the_newest_previous_checkpoint() {
        for count in 0..RECORD_SIZE {
            let mut store = Memory::default();
            save(&mut store, state(10)).unwrap();
            save(&mut store, state(20)).unwrap();
            store.fail_after = Some(count);
            assert_eq!(save(&mut store, state(30)), Err(Error::Io(())));
            store.fail_after = None;
            let checkpoint = load(&mut store).unwrap().unwrap();
            assert_eq!(checkpoint.state, state(20));
            assert_eq!(checkpoint.generation, 2);
        }
    }

    #[test]
    fn sync_failure_is_uncertain_and_must_be_reloaded() {
        let mut store = Memory::default();
        save(&mut store, state(10)).unwrap();
        store.fail_sync = true;
        assert_eq!(save(&mut store, state(20)), Err(Error::Io(())));
        store.fail_sync = false;
        assert_eq!(load(&mut store).unwrap().unwrap().state, state(20));
        assert_eq!(save(&mut store, state(30)).unwrap().generation, 3);
    }

    #[test]
    fn corruption_and_io_fail_closed_without_erasing_evidence() {
        let mut store = Memory::default();
        save(&mut store, state(10)).unwrap();
        save(&mut store, state(20)).unwrap();
        store.slots[1][20] ^= 1;
        let recovered = load(&mut store).unwrap().unwrap();
        assert_eq!(recovered.state, state(10));
        assert!(recovered.recovered);
        store.fail_read = true;
        assert_eq!(load(&mut store), Err(Error::Io(())));
        assert_eq!(save(&mut store, state(30)), Err(Error::Io(())));
        store.fail_read = false;
        store.slots[0][20] ^= 1;
        assert_eq!(load(&mut store), Err(Error::Corrupt));
        assert_eq!(save(&mut store, state(30)), Err(Error::Corrupt));
    }

    #[test]
    fn unsupported_ambiguous_invalid_and_exhausted_states_are_rejected() {
        let mut store = Memory::default();
        store.slots[0] = encode(state(10), 1);
        store.slots[0][4] = 3;
        assert_eq!(load(&mut store), Err(Error::UnsupportedVersion));
        assert_eq!(save(&mut store, state(20)), Err(Error::UnsupportedVersion));
        store.slots[0] = encode(state(10), 1);
        store.slots[1] = encode(state(20), 1);
        assert_eq!(load(&mut store), Err(Error::AmbiguousGeneration));
        store.slots[1] = [0xff; RECORD_SIZE];
        store.slots[0] = encode(state(10), u64::MAX);
        assert_eq!(save(&mut store, state(20)), Err(Error::GenerationExhausted));
        let mut invalid = state(1);
        invalid.remainder = 18;
        assert_eq!(save(&mut store, invalid), Err(Error::InvalidState));
    }

    #[test]
    fn crc32_uses_standard_ieee_vector() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn migrates_version_one_conservatively_and_writes_version_two() {
        for complete in [true, false] {
            let mut store = Memory::default();
            let mut original = state(42);
            original.complete = complete;
            let mut old = encode(original, 7);
            old[4] = 1;
            old[5] &= 3;
            let checksum = crc32(&old[..32]);
            old[32..].copy_from_slice(&checksum.to_le_bytes());
            store.slots[0] = old;
            let checkpoint = load(&mut store).unwrap().unwrap();
            assert_eq!(checkpoint.generation, 7);
            assert_eq!(checkpoint.state.complete, complete);
            assert_eq!(checkpoint.state.elapsed_complete, complete);
            save(&mut store, checkpoint.state).unwrap();
            assert_eq!(store.slots[1][4], 2);
            assert_eq!(load(&mut store).unwrap().unwrap().state, checkpoint.state);
        }
    }
}
