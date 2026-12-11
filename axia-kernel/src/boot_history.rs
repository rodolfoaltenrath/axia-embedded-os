//! Integrity-checked startup history for a platform-owned retention area.
//!
//! This records incomplete initialization, not the cause of a reset and not
//! failures after readiness. The platform owns storage, ordering, atomicity,
//! reset/power-loss semantics, and the decision to trust or initialize it.
//! A corrupt or unsupported record must not silently become a fresh history.

pub const RECORD_SIZE: usize = 16;
const MAGIC: [u8; 4] = *b"AXBH";
const VERSION: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Starting,
    Ready,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct History {
    pub generation: u32,
    pub failed_starts: u16,
    pub phase: Phase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Corrupt,
    UnsupportedVersion,
    GenerationExhausted,
    InvalidTransition,
}

impl History {
    /// Construct the next startup record. `None` must only be supplied when
    /// the platform has explicitly established a fresh retention area.
    pub fn begin(previous: Option<Self>) -> Result<Self, Error> {
        match previous {
            None => Ok(Self {
                generation: 1,
                failed_starts: 0,
                phase: Phase::Starting,
            }),
            Some(previous)
                if previous.generation == 0
                    || (previous.phase == Phase::Ready && previous.failed_starts != 0) =>
            {
                Err(Error::Corrupt)
            }
            Some(previous) => Ok(Self {
                generation: previous
                    .generation
                    .checked_add(1)
                    .ok_or(Error::GenerationExhausted)?,
                failed_starts: if previous.phase == Phase::Starting {
                    previous.failed_starts.saturating_add(1)
                } else {
                    0
                },
                phase: Phase::Starting,
            }),
        }
    }

    /// Call only after the platform's actual startup and stabilization checks.
    /// This does not classify later resets as clean or identify their cause.
    pub fn ready(self) -> Result<Self, Error> {
        if self.phase != Phase::Starting || self.generation == 0 {
            return Err(Error::InvalidTransition);
        }
        Ok(Self {
            generation: self
                .generation
                .checked_add(1)
                .ok_or(Error::GenerationExhausted)?,
            failed_starts: 0,
            phase: Phase::Ready,
        })
    }

    /// A zero threshold is intentionally invalid rather than disabling safety.
    pub fn recovery_required(self, threshold: u16) -> Result<bool, Error> {
        if threshold == 0
            || self.generation == 0
            || (self.phase == Phase::Ready && self.failed_starts != 0)
        {
            return Err(Error::InvalidTransition);
        }
        Ok(self.failed_starts >= threshold)
    }

    pub fn encode(self) -> Result<[u8; RECORD_SIZE], Error> {
        if self.generation == 0 || (self.phase == Phase::Ready && self.failed_starts != 0) {
            return Err(Error::Corrupt);
        }
        let mut out = [0; RECORD_SIZE];
        out[..4].copy_from_slice(&MAGIC);
        out[4] = VERSION;
        out[5] = u8::from(self.phase == Phase::Ready);
        out[6..8].copy_from_slice(&self.failed_starts.to_le_bytes());
        out[8..12].copy_from_slice(&self.generation.to_le_bytes());
        let checksum = crc32(&out[..12]);
        out[12..16].copy_from_slice(&checksum.to_le_bytes());
        Ok(out)
    }

    pub fn decode(bytes: &[u8; RECORD_SIZE]) -> Result<Self, Error> {
        if bytes[..4] != MAGIC {
            return Err(Error::Corrupt);
        }
        if bytes[4] != VERSION {
            return Err(Error::UnsupportedVersion);
        }
        if bytes[5] > 1
            || crc32(&bytes[..12]) != u32::from_le_bytes(bytes[12..16].try_into().unwrap())
        {
            return Err(Error::Corrupt);
        }
        let value = Self {
            generation: u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            failed_starts: u16::from_le_bytes(bytes[6..8].try_into().unwrap()),
            phase: if bytes[5] == 0 {
                Phase::Starting
            } else {
                Phase::Ready
            },
        };
        if value.generation == 0 || (value.phase == Phase::Ready && value.failed_starts != 0) {
            return Err(Error::Corrupt);
        }
        Ok(value)
    }
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_incomplete_boots_enter_recovery_until_explicit_ready() {
        let first = History::begin(None).unwrap();
        assert!(!first.recovery_required(2).unwrap());
        let second = History::begin(Some(first)).unwrap();
        assert_eq!(second.failed_starts, 1);
        let third = History::begin(Some(second)).unwrap();
        assert!(third.recovery_required(2).unwrap());
        let fourth = History::begin(Some(third)).unwrap();
        assert!(fourth.recovery_required(2).unwrap());
        let ready = fourth.ready().unwrap();
        assert_eq!(ready.failed_starts, 0);
        assert_eq!(ready.phase, Phase::Ready);
        let next = History::begin(Some(ready)).unwrap();
        assert!(!next.recovery_required(2).unwrap());
        assert_eq!(next.failed_starts, 0);
        assert!(ready.ready().is_err());
        assert!(next.recovery_required(0).is_err());
    }

    #[test]
    fn checksum_detects_corruption_and_torn_replacements() {
        let a = History::begin(None).unwrap();
        let b = History::begin(Some(a)).unwrap();
        let a_bytes = a.encode().unwrap();
        let b_bytes = b.encode().unwrap();
        assert_eq!(History::decode(&a_bytes), Ok(a));
        assert_eq!(History::decode(&b_bytes), Ok(b));
        for bit in 0..RECORD_SIZE * 8 {
            let mut damaged = a_bytes;
            damaged[bit / 8] ^= 1 << (bit % 8);
            assert_ne!(History::decode(&damaged), Ok(a));
            assert_ne!(History::decode(&damaged), Ok(b));
        }
        for cutoff in 0..=RECORD_SIZE {
            let mut torn = a_bytes;
            torn[..cutoff].copy_from_slice(&b_bytes[..cutoff]);
            if let Ok(value) = History::decode(&torn) {
                assert!(value == a || value == b);
            }
        }
    }

    #[test]
    fn unknown_data_and_exhaustion_fail_closed() {
        assert_eq!(History::decode(&[0; RECORD_SIZE]), Err(Error::Corrupt));
        let mut data = History::begin(None).unwrap().encode().unwrap();
        data[4] = 2;
        assert_eq!(History::decode(&data), Err(Error::UnsupportedVersion));
        let maximum = History {
            generation: u32::MAX,
            failed_starts: u16::MAX,
            phase: Phase::Starting,
        };
        assert_eq!(
            History::begin(Some(maximum)),
            Err(Error::GenerationExhausted)
        );
        assert_eq!(maximum.ready(), Err(Error::GenerationExhausted));
        let saturated = History {
            generation: 1,
            ..maximum
        };
        assert_eq!(
            History::begin(Some(saturated)).unwrap().failed_starts,
            u16::MAX
        );
        assert!(History {
            phase: Phase::Ready,
            ..saturated
        }
        .encode()
        .is_err());
    }
}
