//! Optional two-slot persistence for appearance. The platform supplies isolated
//! slots and durability; this module performs no I/O or allocation itself.
use crate::{Appearance, Theme};

pub mod cooperative;

pub const RECORD_SIZE: usize = 36;

/// Slots must be independently writable. An unused slot reads as all 0xff;
/// `sync` must durably commit all preceding writes before reporting success.
pub trait Slots {
    type Error;
    fn read(&mut self, slot: usize, bytes: &mut [u8; RECORD_SIZE]) -> Result<(), Self::Error>;
    fn write(&mut self, slot: usize, bytes: &[u8; RECORD_SIZE]) -> Result<(), Self::Error>;
    fn sync(&mut self) -> Result<(), Self::Error>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Io(E),
    Corrupt,
    UnsupportedVersion,
    AmbiguousGeneration,
    GenerationExhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    pub appearance: Appearance,
    pub generation: u64,
    pub recovered: bool,
    pub redundant: bool,
}

/// Avoid repeated writes only after a successful synchronization with two
/// valid slots. Construct from `load` and keep exclusive ownership of that
/// same store. Any failed commit remains uncertain until a later commit
/// succeeds; reads alone cannot prove that earlier writes reached storage.
pub struct CheckpointWriter {
    last_synced: Option<Appearance>,
    uncertain: bool,
}
impl CheckpointWriter {
    pub fn new(checkpoint: Option<Checkpoint>) -> Self {
        Self {
            last_synced: checkpoint.map(|item| item.appearance),
            uncertain: checkpoint.is_some_and(|item| !item.redundant),
        }
    }

    pub fn is_uncertain(&self) -> bool {
        self.uncertain
    }

    /// `None` means no write was needed. A single valid slot is rewritten to
    /// restore redundancy even if the appearance has not changed.
    pub fn commit<S: Slots>(
        &mut self,
        slots: &mut S,
        appearance: Appearance,
    ) -> Result<Option<Checkpoint>, Error<S::Error>> {
        if !self.uncertain && self.last_synced == Some(appearance) {
            return Ok(None);
        }
        match save(slots, appearance) {
            Ok(checkpoint) => {
                self.last_synced = Some(appearance);
                self.uncertain = !checkpoint.redundant;
                Ok(Some(checkpoint))
            }
            Err(error) => {
                self.uncertain = true;
                Err(error)
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Record {
    Empty,
    Corrupt,
    Unsupported,
    Valid(Appearance, u64),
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

fn encode(appearance: Appearance, generation: u64) -> [u8; RECORD_SIZE] {
    let mut bytes = [0; RECORD_SIZE];
    bytes[..4].copy_from_slice(b"AXAP");
    bytes[4] = 1;
    bytes[5] =
        u8::from(appearance.theme == Theme::Night) | (u8::from(appearance.high_contrast) << 1);
    bytes[8..16].copy_from_slice(&generation.to_le_bytes());
    let checksum = crc32(&bytes[..32]);
    bytes[32..].copy_from_slice(&checksum.to_le_bytes());
    bytes
}

fn decode(bytes: &[u8; RECORD_SIZE]) -> Record {
    if bytes.iter().all(|&byte| byte == 0xff) {
        return Record::Empty;
    }
    if &bytes[..4] != b"AXAP" || bytes[4] == 0xff {
        return Record::Corrupt;
    }
    if bytes[4] != 1 {
        return Record::Unsupported;
    }
    if bytes[5] & !3 != 0
        || bytes[6..8] != [0; 2]
        || bytes[16..32] != [0; 16]
        || u32::from_le_bytes(bytes[32..36].try_into().unwrap()) != crc32(&bytes[..32])
    {
        return Record::Corrupt;
    }
    let generation = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
    if generation == 0 {
        return Record::Corrupt;
    }
    Record::Valid(
        Appearance {
            theme: if bytes[5] & 1 != 0 {
                Theme::Night
            } else {
                Theme::Day
            },
            high_contrast: bytes[5] & 2 != 0,
        },
        generation,
    )
}

fn select<S: Slots>(slots: &mut S) -> Result<Option<(usize, Checkpoint)>, Error<S::Error>> {
    let mut records = [Record::Empty; 2];
    for (index, record) in records.iter_mut().enumerate() {
        let mut bytes = [0; RECORD_SIZE];
        slots.read(index, &mut bytes).map_err(Error::Io)?;
        *record = decode(&bytes);
        if matches!(record, Record::Unsupported) {
            return Err(Error::UnsupportedVersion);
        }
    }
    select_records(records)
}

fn select_records<E>(records: [Record; 2]) -> Result<Option<(usize, Checkpoint)>, Error<E>> {
    if records
        .iter()
        .any(|record| matches!(record, Record::Unsupported))
    {
        return Err(Error::UnsupportedVersion);
    }
    let (slot, appearance, generation, recovered, redundant) = match records {
        [Record::Empty, Record::Empty] => return Ok(None),
        [Record::Valid(a, x), Record::Valid(b, y)] => {
            if x == y {
                return Err(Error::AmbiguousGeneration);
            }
            if x > y {
                (0, a, x, false, true)
            } else {
                (1, b, y, false, true)
            }
        }
        [Record::Valid(a, x), other] => (0, a, x, matches!(other, Record::Corrupt), false),
        [other, Record::Valid(a, x)] => (1, a, x, matches!(other, Record::Corrupt), false),
        _ => return Err(Error::Corrupt),
    };
    Ok(Some((
        slot,
        Checkpoint {
            appearance,
            generation,
            recovered,
            redundant,
        },
    )))
}

pub fn load<S: Slots>(slots: &mut S) -> Result<Option<Checkpoint>, Error<S::Error>> {
    Ok(select(slots)?.map(|(_, checkpoint)| checkpoint))
}

/// Write the inactive slot and sync. Re-reads both slots on every call because
/// an earlier failed write or sync may have changed storage.
pub fn save<S: Slots>(
    slots: &mut S,
    appearance: Appearance,
) -> Result<Checkpoint, Error<S::Error>> {
    let previous = select(slots)?;
    let (slot, generation) = match previous {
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
        .write(slot, &encode(appearance, generation))
        .map_err(Error::Io)?;
    slots.sync().map_err(Error::Io)?;
    Ok(Checkpoint {
        appearance,
        generation,
        recovered: false,
        redundant: previous.is_some(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Memory {
        slots: [[u8; RECORD_SIZE]; 2],
        fail_after: Option<usize>,
        fail_sync: bool,
    }
    impl Default for Memory {
        fn default() -> Self {
            Self {
                slots: [[0xff; RECORD_SIZE]; 2],
                fail_after: None,
                fail_sync: false,
            }
        }
    }
    impl Slots for Memory {
        type Error = ();
        fn read(&mut self, slot: usize, bytes: &mut [u8; RECORD_SIZE]) -> Result<(), ()> {
            *bytes = self.slots[slot];
            Ok(())
        }
        fn write(&mut self, slot: usize, bytes: &[u8; RECORD_SIZE]) -> Result<(), ()> {
            let length = self.fail_after.unwrap_or(RECORD_SIZE);
            self.slots[slot][..length].copy_from_slice(&bytes[..length]);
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
    #[test]
    fn saves_recovers_and_preserves_the_other_slot_on_interruption() {
        let mut store = Memory::default();
        let day = Appearance::default();
        let night = Appearance {
            theme: Theme::Night,
            high_contrast: true,
        };
        assert_eq!(load(&mut store), Ok(None));
        assert!(!save(&mut store, day).unwrap().redundant);
        assert!(save(&mut store, night).unwrap().redundant);
        for count in 0..RECORD_SIZE {
            let mut interrupted = Memory {
                slots: store.slots,
                fail_after: Some(count),
                fail_sync: false,
            };
            assert_eq!(save(&mut interrupted, day), Err(Error::Io(())));
            assert_eq!(load(&mut interrupted).unwrap().unwrap().appearance, night);
        }
        store.fail_sync = true;
        assert_eq!(save(&mut store, day), Err(Error::Io(())));
        store.fail_sync = false;
        assert_eq!(load(&mut store).unwrap().unwrap().appearance, day);
        assert_eq!(save(&mut store, night).unwrap().generation, 4);
        store.slots[1][10] ^= 1;
        let loaded = load(&mut store).unwrap().unwrap();
        assert!(loaded.recovered);
        assert_eq!(loaded.appearance, day);
    }
    #[test]
    fn refuses_ambiguous_unsupported_and_corrupt_records() {
        let mut store = Memory {
            slots: [encode(Appearance::default(), 1); 2],
            ..Memory::default()
        };
        assert_eq!(load(&mut store), Err(Error::AmbiguousGeneration));
        store.slots[1][4] = 2;
        assert_eq!(
            save(&mut store, Appearance::default()),
            Err(Error::UnsupportedVersion)
        );
        store.slots = [[0; RECORD_SIZE]; 2];
        assert_eq!(load(&mut store), Err(Error::Corrupt));
        store.slots = [encode(Appearance::default(), u64::MAX), [0xff; RECORD_SIZE]];
        assert_eq!(
            save(&mut store, Appearance::default()),
            Err(Error::GenerationExhausted)
        );
    }

    #[test]
    fn writer_repairs_redundancy_and_retries_after_uncertain_sync() {
        let mut store = Memory::default();
        let day = Appearance::default();
        let night = Appearance {
            theme: Theme::Night,
            high_contrast: true,
        };
        let mut writer = CheckpointWriter::new(None);
        assert_eq!(
            writer.commit(&mut store, day).unwrap().unwrap().generation,
            1
        );
        assert!(writer.is_uncertain());
        assert_eq!(
            writer.commit(&mut store, day).unwrap().unwrap().generation,
            2
        );
        assert!(!writer.is_uncertain());
        assert_eq!(writer.commit(&mut store, day).unwrap(), None);
        store.fail_sync = true;
        assert_eq!(writer.commit(&mut store, night), Err(Error::Io(())));
        assert!(writer.is_uncertain());
        assert_eq!(load(&mut store).unwrap().unwrap().appearance, night);
        store.fail_sync = false;
        assert_eq!(
            writer
                .commit(&mut store, night)
                .unwrap()
                .unwrap()
                .generation,
            4
        );
        assert!(!writer.is_uncertain());
        assert_eq!(writer.commit(&mut store, night).unwrap(), None);
    }
}
