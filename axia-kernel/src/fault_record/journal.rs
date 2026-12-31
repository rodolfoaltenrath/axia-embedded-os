//! Two-slot journal for the most recent diagnostic or an acknowledged clear.
//!
//! This synchronous protocol is not suitable for a fatal handler unless the
//! platform independently guarantees bounded, safe I/O in that context.
//! The slots must be isolated: interruption of one write or sync must not
//! damage the other. A successful sync must durably commit preceding writes.
//! After an I/O error, the platform must restore a known durable view before
//! any further operation (for example by recreating the transport and loading
//! durable storage, or successfully synchronizing all uncertain writes first).
//! Merely rereading a volatile cache is insufficient. The platform owns
//! exclusive access, recovery, power-loss semantics and scheduling.
use super::FaultRecord;

pub const RECORD_SIZE: usize = 40;
const MAGIC: [u8; 4] = *b"AXFJ";
const VERSION: u8 = 1;

pub trait Slots {
    type Error;
    /// An unused slot reads as all 0xff. After successful sync, reads must
    /// expose the synchronized contents. Never hide a read error as empty.
    fn read(&mut self, slot: usize, data: &mut [u8; RECORD_SIZE]) -> Result<(), Self::Error>;
    /// An error or interruption may leave this slot partially written.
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportError<E> {
    Retained(super::Error),
    Journal(Error<E>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    /// `None` is an explicit clear, not an empty or unreadable store.
    pub record: Option<FaultRecord>,
    pub generation: u64,
    /// The other slot was corrupt; the latest record was recovered.
    pub recovered: bool,
    /// Both slots held independently valid records with distinct generations.
    pub redundant: bool,
}

#[derive(Clone, Copy)]
enum Decoded {
    Empty,
    Corrupt,
    Unsupported,
    Valid {
        generation: u64,
        record: Option<FaultRecord>,
    },
}

fn encode(generation: u64, record: Option<FaultRecord>) -> [u8; RECORD_SIZE] {
    let mut out = [0; RECORD_SIZE];
    out[..4].copy_from_slice(&MAGIC);
    out[4] = VERSION;
    out[5] = u8::from(record.is_some());
    out[8..16].copy_from_slice(&generation.to_le_bytes());
    if let Some(record) = record {
        out[16..20].copy_from_slice(&record.code.to_le_bytes());
        for (index, value) in record.context.into_iter().enumerate() {
            let offset = 20 + index * 4;
            out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
    let checksum = crate::boot_history::crc32(&out[..36]);
    out[36..40].copy_from_slice(&checksum.to_le_bytes());
    out
}

fn decode(data: &[u8; RECORD_SIZE]) -> Decoded {
    if data.iter().all(|&byte| byte == 0xff) {
        return Decoded::Empty;
    }
    if data[..4] != MAGIC || data[4] == 0xff {
        return Decoded::Corrupt;
    }
    if data[4] != VERSION {
        return Decoded::Unsupported;
    }
    if data[5] > 1
        || data[6..8] != [0; 2]
        || crate::boot_history::crc32(&data[..36])
            != u32::from_le_bytes(data[36..40].try_into().unwrap())
    {
        return Decoded::Corrupt;
    }
    let generation = u64::from_le_bytes(data[8..16].try_into().unwrap());
    if generation == 0 {
        return Decoded::Corrupt;
    }
    let record = if data[5] == 0 {
        if data[16..36].iter().any(|&byte| byte != 0) {
            return Decoded::Corrupt;
        }
        None
    } else {
        let mut context = [0; 4];
        for (index, value) in context.iter_mut().enumerate() {
            let offset = 20 + index * 4;
            *value = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
        }
        Some(FaultRecord {
            code: u32::from_le_bytes(data[16..20].try_into().unwrap()),
            context,
        })
    };
    Decoded::Valid { generation, record }
}

fn read_slots<S: Slots>(slots: &mut S) -> Result<[Decoded; 2], Error<S::Error>> {
    let mut result = [Decoded::Empty; 2];
    for (index, entry) in result.iter_mut().enumerate() {
        let mut data = [0; RECORD_SIZE];
        slots.read(index, &mut data).map_err(Error::Io)?;
        *entry = decode(&data);
        if matches!(entry, Decoded::Unsupported) {
            return Err(Error::UnsupportedVersion);
        }
    }
    Ok(result)
}
fn select<E>(entries: [Decoded; 2]) -> Result<Option<(usize, Checkpoint)>, Error<E>> {
    match entries {
        [Decoded::Empty, Decoded::Empty] => Ok(None),
        [Decoded::Valid {
            generation: a,
            record: x,
        }, Decoded::Valid {
            generation: b,
            record: y,
        }] => {
            if a == b {
                return Err(Error::AmbiguousGeneration);
            }
            let (slot, generation, record) = if a > b { (0, a, x) } else { (1, b, y) };
            Ok(Some((
                slot,
                Checkpoint {
                    record,
                    generation,
                    recovered: false,
                    redundant: true,
                },
            )))
        }
        [Decoded::Valid { generation, record }, other]
        | [other, Decoded::Valid { generation, record }] => {
            let slot = usize::from(!matches!(entries[0], Decoded::Valid { .. }));
            Ok(Some((
                slot,
                Checkpoint {
                    record,
                    generation,
                    recovered: matches!(other, Decoded::Corrupt),
                    redundant: false,
                },
            )))
        }
        _ => Err(Error::Corrupt),
    }
}

/// Returns `None` only when both slots are explicitly empty. A clear is a
/// checkpoint with `record: None`. Corrupt-only and unsupported stores fail.
pub fn load<S: Slots>(slots: &mut S) -> Result<Option<Checkpoint>, Error<S::Error>> {
    Ok(select(read_slots(slots)?)?.map(|(_, checkpoint)| checkpoint))
}

/// Save a diagnostic or one clear marker. Errors after a write are uncertain:
/// restore a known durable view before retrying, then re-read both slots. A
/// single successful clear is not replicated and can reveal an older fault if
/// its slot is later lost.
pub fn save<S: Slots>(
    slots: &mut S,
    record: Option<FaultRecord>,
) -> Result<Checkpoint, Error<S::Error>> {
    let selected = select(read_slots(slots)?)?;
    let (target, generation) = match selected {
        None => (0, 1),
        Some((slot, checkpoint)) => (
            1 - slot,
            checkpoint
                .generation
                .checked_add(1)
                .ok_or(Error::GenerationExhausted)?,
        ),
    };
    slots
        .write(target, &encode(generation, record))
        .map_err(Error::Io)?;
    slots.sync().map_err(Error::Io)?;
    Ok(Checkpoint {
        record,
        generation,
        recovered: false,
        redundant: selected.is_some(),
    })
}

/// Confirm a clear only after both slots have received synchronized clear
/// markers. A failure leaves the result uncertain; restore a known durable
/// view and re-read before retrying. An already replicated clear is unchanged;
/// a partially replicated clear needs only one further commit. Exclusive
/// access and a known durable view are required throughout the operation.
pub fn clear<S: Slots>(slots: &mut S) -> Result<Checkpoint, Error<S::Error>> {
    ensure_replicated(slots, None)
}

// Establish the requested state in both slots, without confusing an older
// matching slot with the newest state. Check generation capacity before the
// first write so a known exhaustion cannot cause a partial change. I/O errors
// may still leave uncertain writes and require recovery as documented by save.
fn ensure_replicated<S: Slots>(
    slots: &mut S,
    record: Option<FaultRecord>,
) -> Result<Checkpoint, Error<S::Error>> {
    let entries = read_slots(slots)?;
    let selected = select(entries)?;
    let needed = match selected {
        Some((slot, checkpoint)) if checkpoint.record == record => {
            if matches!(entries[1 - slot], Decoded::Valid { record: other, .. } if other == record)
            {
                return Ok(checkpoint);
            }
            1
        }
        _ => 2,
    };
    let generation = selected.map_or(0, |(_, checkpoint)| checkpoint.generation);
    generation
        .checked_add(needed)
        .ok_or(Error::GenerationExhausted)?;
    if needed == 2 {
        save(slots, record)?;
    }
    save(slots, record)
}

/// Copy a validated retained fatal record to both journal slots. This never
/// modifies or acknowledges the source. The platform must provide a stable
/// snapshot, establish that it is the appropriate event to import, and only
/// acknowledge the same retained record after success and while excluding
/// concurrent publishers. If the newest checkpoint already matches, only
/// missing or different copies are repaired. Identical payloads do not provide
/// event identity: distinct events with identical data cannot be distinguished
/// and do not advance the generation. Callers requiring an event history need
/// a separate identity and journal. On I/O error, restore a known durable view
/// before retrying, as for `save`. This synchronous function is for a safe
/// service context, not an unbounded-I/O exception handler.
pub fn import_retained<S: Slots>(
    slots: &mut S,
    retained: &[u8; super::RECORD_SIZE],
) -> Result<Checkpoint, ImportError<S::Error>> {
    let record = FaultRecord::decode(retained).map_err(ImportError::Retained)?;
    ensure_replicated(slots, Some(record)).map_err(ImportError::Journal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy)]
    enum Failure {
        None,
        Read(usize),
        PartialWrite,
        SyncBeforeCommit,
        SyncAfterCommit,
    }
    struct Memory {
        durable: [[u8; RECORD_SIZE]; 2],
        pending: [[u8; RECORD_SIZE]; 2],
        failure: Failure,
    }
    impl Memory {
        fn new() -> Self {
            Self {
                durable: [[0xff; RECORD_SIZE]; 2],
                pending: [[0xff; RECORD_SIZE]; 2],
                failure: Failure::None,
            }
        }
        fn crash(&mut self) {
            self.pending = self.durable;
            self.failure = Failure::None;
        }
    }
    impl Slots for Memory {
        type Error = ();
        fn read(&mut self, slot: usize, out: &mut [u8; RECORD_SIZE]) -> Result<(), ()> {
            if matches!(self.failure, Failure::Read(failed) if failed == slot) {
                return Err(());
            }
            *out = self.pending[slot];
            Ok(())
        }
        fn write(&mut self, slot: usize, data: &[u8; RECORD_SIZE]) -> Result<(), ()> {
            if matches!(self.failure, Failure::PartialWrite) {
                self.pending[slot][..13].copy_from_slice(&data[..13]);
                self.durable[slot] = self.pending[slot];
                return Err(());
            }
            self.pending[slot] = *data;
            Ok(())
        }
        fn sync(&mut self) -> Result<(), ()> {
            if matches!(self.failure, Failure::SyncBeforeCommit) {
                return Err(());
            }
            self.durable = self.pending;
            if matches!(self.failure, Failure::SyncAfterCommit) {
                return Err(());
            }
            Ok(())
        }
    }
    fn fault(code: u32) -> FaultRecord {
        FaultRecord {
            code,
            context: [1, 2, 3, 4],
        }
    }

    #[test]
    fn saves_recovers_and_distinguishes_clear_from_empty() {
        let mut slots = Memory::new();
        assert_eq!(load(&mut slots), Ok(None));
        let first = save(&mut slots, Some(fault(10))).unwrap();
        assert!(!first.redundant);
        let second = save(&mut slots, Some(fault(11))).unwrap();
        assert_eq!(second.generation, 2);
        assert!(second.redundant);
        slots.durable[0][20] ^= 1;
        slots.crash();
        let recovered = load(&mut slots).unwrap().unwrap();
        assert_eq!(recovered.record, Some(fault(11)));
        assert!(recovered.recovered);
        assert!(!recovered.redundant);
        let repaired = save(&mut slots, Some(fault(12))).unwrap();
        assert!(repaired.redundant);
        assert!(!load(&mut slots).unwrap().unwrap().recovered);
        let cleared = clear(&mut slots).unwrap();
        assert_eq!(cleared.record, None);
        assert!(cleared.redundant);
        assert_eq!(load(&mut slots).unwrap().unwrap().record, None);
        for index in 0..2 {
            let mut copy = Memory {
                durable: slots.durable,
                pending: slots.durable,
                failure: Failure::None,
            };
            copy.durable[index][20] ^= 1;
            copy.crash();
            let remaining = load(&mut copy).unwrap().unwrap();
            assert_eq!(remaining.record, None);
            assert!(remaining.recovered);
        }
    }

    #[test]
    fn interrupted_writes_and_uncertain_sync_never_destroy_latest_confirmed_record() {
        for failure in [
            Failure::PartialWrite,
            Failure::SyncBeforeCommit,
            Failure::SyncAfterCommit,
        ] {
            let mut slots = Memory::new();
            save(&mut slots, Some(fault(1))).unwrap();
            save(&mut slots, Some(fault(2))).unwrap();
            slots.failure = failure;
            assert_eq!(save(&mut slots, Some(fault(3))), Err(Error::Io(())));
            slots.crash();
            let recovered = load(&mut slots).unwrap().unwrap().record;
            assert!(recovered == Some(fault(2)) || recovered == Some(fault(3)));
            assert_eq!(
                save(&mut slots, Some(fault(3))).unwrap().record,
                Some(fault(3))
            );
        }
    }

    #[test]
    fn interrupted_clear_requires_retry_before_both_slots_are_clear() {
        for failure in [
            Failure::PartialWrite,
            Failure::SyncBeforeCommit,
            Failure::SyncAfterCommit,
        ] {
            for fail_second in [false, true] {
                let mut slots = Memory::new();
                save(&mut slots, Some(fault(1))).unwrap();
                save(&mut slots, Some(fault(2))).unwrap();
                if fail_second {
                    save(&mut slots, None).unwrap();
                }
                slots.failure = failure;
                assert_eq!(save(&mut slots, None), Err(Error::Io(())));
                slots.crash();
                let current = load(&mut slots).unwrap().unwrap();
                assert!(current.record.is_none() || current.record == Some(fault(2)));
                clear(&mut slots).unwrap();
                for index in 0..2 {
                    let mut copy = Memory {
                        durable: slots.durable,
                        pending: slots.durable,
                        failure: Failure::None,
                    };
                    copy.durable[index][20] ^= 1;
                    copy.crash();
                    assert_eq!(load(&mut copy).unwrap().unwrap().record, None);
                }
            }
        }
    }

    #[test]
    fn clear_retries_only_the_missing_copy_and_preflights_generation_capacity() {
        let mut slots = Memory::new();
        save(&mut slots, Some(fault(1))).unwrap();
        save(&mut slots, Some(fault(2))).unwrap();
        let first_clear = save(&mut slots, None).unwrap();
        let complete = clear(&mut slots).unwrap();
        assert_eq!(complete.generation, first_clear.generation + 1);
        assert!(complete.redundant);
        let original = slots.durable;
        assert_eq!(clear(&mut slots), Ok(complete));
        assert_eq!(slots.durable, original);

        slots.durable[0][20] ^= 1;
        slots.crash();
        let repaired = clear(&mut slots).unwrap();
        assert_eq!(repaired.generation, complete.generation + 1);
        for index in 0..2 {
            let mut copy = Memory {
                durable: slots.durable,
                pending: slots.durable,
                failure: Failure::None,
            };
            copy.durable[index][20] ^= 1;
            copy.crash();
            assert_eq!(load(&mut copy).unwrap().unwrap().record, None);
        }

        slots.durable[0] = encode(u64::MAX - 1, Some(fault(1)));
        slots.durable[1] = encode(u64::MAX - 2, Some(fault(2)));
        slots.crash();
        let before = slots.durable;
        assert_eq!(clear(&mut slots), Err(Error::GenerationExhausted));
        assert_eq!(slots.durable, before);
        assert_eq!(slots.pending, before);
        slots.durable[0] = encode(u64::MAX - 1, None);
        slots.crash();
        assert_eq!(clear(&mut slots).unwrap().generation, u64::MAX);
        assert_eq!(clear(&mut slots).unwrap().generation, u64::MAX);
    }

    #[test]
    fn refuses_ambiguous_unsupported_corrupt_and_exhausted_records() {
        let mut slots = Memory::new();
        slots.pending[0] = encode(3, Some(fault(1)));
        slots.pending[1] = encode(3, Some(fault(2)));
        assert_eq!(load(&mut slots), Err(Error::AmbiguousGeneration));
        slots.pending[1][4] = VERSION + 1;
        assert_eq!(
            save(&mut slots, Some(fault(3))),
            Err(Error::UnsupportedVersion)
        );
        slots.pending[1] = [0xff; RECORD_SIZE];
        slots.pending[0] = encode(u64::MAX, Some(fault(1)));
        assert_eq!(
            save(&mut slots, Some(fault(3))),
            Err(Error::GenerationExhausted)
        );
        slots.pending[0] = [0; RECORD_SIZE];
        assert_eq!(load(&mut slots), Err(Error::Corrupt));
        assert_eq!(clear(&mut slots), Err(Error::Corrupt));
    }

    #[test]
    fn read_error_on_either_slot_never_starts_a_write() {
        let mut slots = Memory::new();
        save(&mut slots, Some(fault(1))).unwrap();
        save(&mut slots, Some(fault(2))).unwrap();
        let original = slots.durable;
        for index in 0..2 {
            slots.failure = Failure::Read(index);
            assert_eq!(load(&mut slots), Err(Error::Io(())));
            assert_eq!(save(&mut slots, Some(fault(3))), Err(Error::Io(())));
            assert_eq!(slots.pending, original);
            assert_eq!(slots.durable, original);
        }
    }

    #[test]
    fn import_requires_a_valid_retained_record_before_any_storage_io() {
        let mut slots = Memory::new();
        slots.failure = Failure::Read(0);
        let mut retained = fault(7).encode();
        retained[12] ^= 1;
        let unchanged = retained;
        assert_eq!(
            import_retained(&mut slots, &retained),
            Err(ImportError::Retained(super::super::Error::Corrupt))
        );
        assert_eq!(retained, unchanged);
        assert_eq!(slots.pending, [[0xff; RECORD_SIZE]; 2]);
    }

    #[test]
    fn repeated_retained_import_repairs_only_missing_or_different_copies() {
        struct Counted {
            memory: Memory,
            writes: usize,
            syncs: usize,
        }
        impl Slots for Counted {
            type Error = ();
            fn read(&mut self, slot: usize, data: &mut [u8; RECORD_SIZE]) -> Result<(), ()> {
                self.memory.read(slot, data)
            }
            fn write(&mut self, slot: usize, data: &[u8; RECORD_SIZE]) -> Result<(), ()> {
                self.writes += 1;
                self.memory.write(slot, data)
            }
            fn sync(&mut self) -> Result<(), ()> {
                self.syncs += 1;
                self.memory.sync()
            }
        }
        let mut slots = Counted {
            memory: Memory::new(),
            writes: 0,
            syncs: 0,
        };
        let retained = fault(99).encode();
        let first = import_retained(&mut slots, &retained).unwrap();
        assert_eq!((slots.writes, slots.syncs, first.generation), (2, 2, 2));
        assert_eq!(import_retained(&mut slots, &retained), Ok(first));
        assert_eq!((slots.writes, slots.syncs), (2, 2));

        slots.memory.durable[0][20] ^= 1;
        slots.memory.crash();
        let repaired = import_retained(&mut slots, &retained).unwrap();
        assert_eq!((slots.writes, slots.syncs, repaired.generation), (3, 3, 3));
        assert!(repaired.redundant);
        for slot in 0..2 {
            let mut copy = Memory {
                durable: slots.memory.durable,
                pending: slots.memory.durable,
                failure: Failure::None,
            };
            copy.durable[slot][20] ^= 1;
            copy.crash();
            assert_eq!(load(&mut copy).unwrap().unwrap().record, Some(fault(99)));
        }

        // A matching older slot must not conceal a different newest record.
        save(&mut slots, Some(fault(8))).unwrap();
        let before = slots.writes;
        let result = import_retained(&mut slots, &retained).unwrap();
        assert_eq!(slots.writes - before, 2);
        assert_eq!(result.record, Some(fault(99)));
        assert_eq!(import_retained(&mut slots, &retained).unwrap(), result);
    }

    #[test]
    fn complete_retained_import_does_not_require_a_new_generation() {
        let mut slots = Memory::new();
        slots.durable[0] = encode(u64::MAX - 1, Some(fault(99)));
        slots.durable[1] = encode(u64::MAX, Some(fault(99)));
        slots.crash();
        let checkpoint = import_retained(&mut slots, &fault(99).encode()).unwrap();
        assert_eq!(checkpoint.generation, u64::MAX);
        assert!(checkpoint.redundant);
        slots.durable[0] = encode(u64::MAX - 1, Some(fault(1)));
        slots.crash();
        assert_eq!(
            import_retained(&mut slots, &fault(99).encode()),
            Err(ImportError::Journal(Error::GenerationExhausted))
        );
    }

    #[test]
    fn interrupted_repair_preserves_the_latest_record_and_can_retry() {
        for failure in [
            Failure::PartialWrite,
            Failure::SyncBeforeCommit,
            Failure::SyncAfterCommit,
        ] {
            let mut slots = Memory::new();
            save(&mut slots, Some(fault(1))).unwrap();
            save(&mut slots, Some(fault(99))).unwrap();
            slots.failure = failure;
            assert_eq!(
                import_retained(&mut slots, &fault(99).encode()),
                Err(ImportError::Journal(Error::Io(())))
            );
            slots.crash();
            assert_eq!(load(&mut slots).unwrap().unwrap().record, Some(fault(99)));
            assert!(
                import_retained(&mut slots, &fault(99).encode())
                    .unwrap()
                    .redundant
            );
            for slot in 0..2 {
                let mut copy = Memory {
                    durable: slots.durable,
                    pending: slots.durable,
                    failure: Failure::None,
                };
                copy.durable[slot][20] ^= 1;
                copy.crash();
                assert_eq!(load(&mut copy).unwrap().unwrap().record, Some(fault(99)));
            }
        }
    }

    #[test]
    fn import_cannot_confirm_when_second_generation_is_exhausted() {
        let mut slots = Memory::new();
        slots.durable[0] = encode(u64::MAX - 1, Some(fault(1)));
        slots.crash();
        let source = fault(99).encode();
        let before = slots.durable;
        assert_eq!(
            import_retained(&mut slots, &source),
            Err(ImportError::Journal(Error::GenerationExhausted))
        );
        assert_eq!(source, fault(99).encode());
        assert_eq!(slots.durable, before);
        assert_eq!(slots.pending, before);
        assert_eq!(load(&mut slots).unwrap().unwrap().record, Some(fault(1)));
    }

    #[test]
    fn retained_import_is_replicated_and_failure_never_acknowledges_source() {
        struct FailSecondSync {
            slots: Memory,
            syncs: usize,
            commit: bool,
        }
        impl Slots for FailSecondSync {
            type Error = ();
            fn read(&mut self, slot: usize, out: &mut [u8; RECORD_SIZE]) -> Result<(), ()> {
                self.slots.read(slot, out)
            }
            fn write(&mut self, slot: usize, data: &[u8; RECORD_SIZE]) -> Result<(), ()> {
                self.slots.write(slot, data)
            }
            fn sync(&mut self) -> Result<(), ()> {
                self.syncs += 1;
                if self.syncs == 2 {
                    if self.commit {
                        self.slots.sync()?;
                    }
                    Err(())
                } else {
                    self.slots.sync()
                }
            }
        }
        let retained = fault(99).encode();
        for commit in [false, true] {
            let mut slots = Memory::new();
            save(&mut slots, Some(fault(1))).unwrap();
            save(&mut slots, Some(fault(2))).unwrap();
            let mut backend = FailSecondSync {
                slots,
                syncs: 0,
                commit,
            };
            assert_eq!(
                import_retained(&mut backend, &retained),
                Err(ImportError::Journal(Error::Io(())))
            );
            assert_eq!(retained, fault(99).encode());
            backend.slots.crash();
            assert_eq!(
                load(&mut backend.slots).unwrap().unwrap().record,
                Some(fault(99))
            );
            assert_eq!(
                import_retained(&mut backend.slots, &retained)
                    .unwrap()
                    .record,
                Some(fault(99))
            );
            for slot in 0..2 {
                let mut copy = Memory {
                    durable: backend.slots.durable,
                    pending: backend.slots.durable,
                    failure: Failure::None,
                };
                copy.durable[slot][20] ^= 1;
                copy.crash();
                assert_eq!(load(&mut copy).unwrap().unwrap().record, Some(fault(99)));
            }
        }
        let mut first_fails = Memory::new();
        save(&mut first_fails, Some(fault(1))).unwrap();
        save(&mut first_fails, Some(fault(2))).unwrap();
        first_fails.failure = Failure::PartialWrite;
        assert_eq!(
            import_retained(&mut first_fails, &retained),
            Err(ImportError::Journal(Error::Io(())))
        );
        assert_eq!(retained, fault(99).encode());
        first_fails.crash();
        assert_eq!(
            load(&mut first_fails).unwrap().unwrap().record,
            Some(fault(2))
        );
    }

    #[test]
    fn every_single_bit_change_is_detected_or_rejected_as_unsupported() {
        for record in [None, Some(fault(u32::MAX))] {
            let data = encode(1, record);
            assert!(matches!(decode(&data), Decoded::Valid { .. }));
            for bit in 0..RECORD_SIZE * 8 {
                let mut changed = data;
                changed[bit / 8] ^= 1 << (bit % 8);
                assert!(
                    !matches!(decode(&changed), Decoded::Valid { .. } | Decoded::Empty),
                    "bit {bit}"
                );
            }
        }
    }
}
