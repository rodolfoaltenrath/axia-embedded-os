//! Integrity-checked startup history for a platform-owned retention area.
//!
//! This records incomplete initialization, not the cause of a reset and not
//! failures after readiness. The platform owns storage, ordering, atomicity,
//! reset/power-loss semantics, and the decision to trust or initialize it.
//! A corrupt or unsupported record must not silently become a fresh history.
//! Version 3 distinguishes an in-flight retry. A version 2 Starting record
//! with prior failures is ambiguous and migrates conservatively as a retry.

pub const RECORD_SIZE: usize = 16;
const MAGIC: [u8; 4] = *b"AXBH";
const VERSION: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Starting,
    Ready,
    Recovery,
    RetryAuthorized,
    /// An authorized retry is running but has not confirmed readiness.
    RetryStarting,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootMode {
    Normal,
    Recovery,
    Retry,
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
    fn valid(self) -> bool {
        self.generation != 0
            && !(self.phase == Phase::Ready && self.failed_starts != 0)
            && !(matches!(
                self.phase,
                Phase::Recovery | Phase::RetryAuthorized | Phase::RetryStarting
            ) && self.failed_starts == 0)
    }
    /// Construct the next record and decision. Persist the returned record
    /// before starting the application, so an authorized retry cannot be
    /// reused after an interrupted attempt. `None` is allowed only when the
    /// platform explicitly establishes a fresh retention area. Recovery is
    /// latched regardless of a later threshold change until authorized.
    pub fn begin(previous: Option<Self>, threshold: u16) -> Result<(Self, BootMode), Error> {
        if threshold == 0 {
            return Err(Error::InvalidTransition);
        }
        let (mut history, retry) = match previous {
            None => (
                Self {
                    generation: 1,
                    failed_starts: 0,
                    phase: Phase::Starting,
                },
                false,
            ),
            Some(previous) if !previous.valid() => return Err(Error::Corrupt),
            Some(previous) => (
                Self {
                    generation: previous
                        .generation
                        .checked_add(1)
                        .ok_or(Error::GenerationExhausted)?,
                    failed_starts: match previous.phase {
                        Phase::Starting | Phase::RetryStarting => {
                            previous.failed_starts.saturating_add(1)
                        }
                        Phase::Ready => 0,
                        Phase::Recovery | Phase::RetryAuthorized => previous.failed_starts,
                    },
                    phase: if previous.phase == Phase::RetryAuthorized {
                        Phase::RetryStarting
                    } else {
                        Phase::Starting
                    },
                },
                previous.phase == Phase::RetryAuthorized,
            ),
        };
        let mode = if retry {
            BootMode::Retry
        } else if previous
            .is_some_and(|entry| matches!(entry.phase, Phase::Recovery | Phase::RetryStarting))
            || history.failed_starts >= threshold
        {
            history.phase = Phase::Recovery;
            BootMode::Recovery
        } else {
            BootMode::Normal
        };
        Ok((history, mode))
    }

    /// Permit precisely one boot attempt without erasing the failure count.
    /// Persist this transition before resetting or starting that attempt.
    pub fn authorize_retry(self) -> Result<Self, Error> {
        if self.phase != Phase::Recovery || !self.valid() {
            return Err(Error::InvalidTransition);
        }
        Ok(Self {
            generation: self
                .generation
                .checked_add(1)
                .ok_or(Error::GenerationExhausted)?,
            failed_starts: self.failed_starts,
            phase: Phase::RetryAuthorized,
        })
    }

    /// Call only after the platform's actual startup and stabilization checks.
    /// This does not classify later resets as clean or identify their cause.
    pub fn ready(self) -> Result<Self, Error> {
        if !matches!(self.phase, Phase::Starting | Phase::RetryStarting) || !self.valid() {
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

    pub fn encode(self) -> Result<[u8; RECORD_SIZE], Error> {
        if !self.valid() {
            return Err(Error::Corrupt);
        }
        let mut out = [0; RECORD_SIZE];
        out[..4].copy_from_slice(&MAGIC);
        out[4] = VERSION;
        out[5] = match self.phase {
            Phase::Starting => 0,
            Phase::Ready => 1,
            Phase::Recovery => 2,
            Phase::RetryAuthorized => 3,
            Phase::RetryStarting => 4,
        };
        out[6..8].copy_from_slice(&self.failed_starts.to_le_bytes());
        out[8..12].copy_from_slice(&self.generation.to_le_bytes());
        let checksum = crc32(&out[..12]);
        out[12..16].copy_from_slice(&checksum.to_le_bytes());
        Ok(out)
    }

    /// Decode and migrate legacy records. A version 2 `Starting` record with
    /// prior failures may be an interrupted retry, so it is treated as
    /// `RetryStarting`; `begin` will enter recovery even if the threshold rose.
    pub fn decode(bytes: &[u8; RECORD_SIZE]) -> Result<Self, Error> {
        if bytes[..4] != MAGIC {
            return Err(Error::Corrupt);
        }
        if !(1..=VERSION).contains(&bytes[4]) {
            return Err(Error::UnsupportedVersion);
        }
        if bytes[5]
            > match bytes[4] {
                1 => 1,
                2 => 3,
                _ => 4,
            }
            || crc32(&bytes[..12]) != u32::from_le_bytes(bytes[12..16].try_into().unwrap())
        {
            return Err(Error::Corrupt);
        }
        let value = Self {
            generation: u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            failed_starts: u16::from_le_bytes(bytes[6..8].try_into().unwrap()),
            phase: match bytes[5] {
                0 if bytes[4] == 2 && u16::from_le_bytes(bytes[6..8].try_into().unwrap()) != 0 => {
                    Phase::RetryStarting
                }
                0 => Phase::Starting,
                1 => Phase::Ready,
                2 => Phase::Recovery,
                3 => Phase::RetryAuthorized,
                _ => Phase::RetryStarting,
            },
        };
        if !value.valid() {
            return Err(Error::Corrupt);
        }
        Ok(value)
    }
}

pub(crate) fn crc32(bytes: &[u8]) -> u32 {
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
        let (first, mode) = History::begin(None, 2).unwrap();
        assert_eq!(mode, BootMode::Normal);
        let (second, mode) = History::begin(Some(first), 2).unwrap();
        assert_eq!(mode, BootMode::Normal);
        assert_eq!(second.failed_starts, 1);
        let (third, mode) = History::begin(Some(second), 2).unwrap();
        assert_eq!(mode, BootMode::Recovery);
        let (fourth, mode) = History::begin(Some(third), 2).unwrap();
        assert_eq!(mode, BootMode::Recovery);
        assert_eq!(fourth.failed_starts, 2);
        assert_eq!(
            History::begin(Some(fourth), u16::MAX).unwrap().1,
            BootMode::Recovery
        );
        assert!(first.authorize_retry().is_err());
        assert!(fourth.ready().is_err());
        let retry = fourth.authorize_retry().unwrap();
        assert_eq!(retry.phase, Phase::RetryAuthorized);
        assert_eq!(History::decode(&retry.encode().unwrap()), Ok(retry));
        let (attempt, mode) = History::begin(Some(retry), 2).unwrap();
        assert_eq!(mode, BootMode::Retry);
        assert_eq!(attempt.phase, Phase::RetryStarting);
        assert_eq!(attempt.failed_starts, 2);
        let (after_failure, mode) = History::begin(Some(attempt), 2).unwrap();
        assert_eq!(mode, BootMode::Recovery);
        assert_eq!(after_failure.failed_starts, 3);
        let (attempt, _) =
            History::begin(Some(after_failure.authorize_retry().unwrap()), 2).unwrap();
        let ready = attempt.ready().unwrap();
        assert_eq!(ready.failed_starts, 0);
        assert_eq!(ready.phase, Phase::Ready);
        let (next, mode) = History::begin(Some(ready), 2).unwrap();
        assert_eq!(mode, BootMode::Normal);
        assert_eq!(next.failed_starts, 0);
        assert!(ready.ready().is_err());
    }

    #[test]
    fn failed_retry_returns_to_recovery_even_if_threshold_increases() {
        let first = History::begin(None, 1).unwrap().0;
        let recovery = History::begin(Some(first), 1).unwrap().0;
        let authorized = recovery.authorize_retry().unwrap();
        let (attempt, mode) = History::begin(Some(authorized), u16::MAX).unwrap();
        assert_eq!(mode, BootMode::Retry);
        assert_eq!(History::decode(&attempt.encode().unwrap()), Ok(attempt));
        let (failed, mode) = History::begin(Some(attempt), u16::MAX).unwrap();
        assert_eq!(mode, BootMode::Recovery);
        assert_eq!(failed.failed_starts, recovery.failed_starts + 1);
        let (retry, _) = History::begin(Some(failed.authorize_retry().unwrap()), u16::MAX).unwrap();
        let ready = retry.ready().unwrap();
        assert_eq!(
            History::begin(Some(ready), u16::MAX).unwrap().1,
            BootMode::Normal
        );
        assert!(History {
            phase: Phase::RetryStarting,
            failed_starts: 0,
            ..retry
        }
        .encode()
        .is_err());
    }

    #[test]
    fn reads_legacy_recovery_records_but_rejects_new_phase_in_old_versions() {
        let record = History {
            generation: 7,
            failed_starts: 2,
            phase: Phase::RetryAuthorized,
        };
        let mut bytes = record.encode().unwrap();
        bytes[4] = 2;
        let checksum = crc32(&bytes[..12]);
        bytes[12..].copy_from_slice(&checksum.to_le_bytes());
        assert_eq!(History::decode(&bytes), Ok(record));
        let (attempt, mode) =
            History::begin(Some(History::decode(&bytes).unwrap()), u16::MAX).unwrap();
        assert_eq!(mode, BootMode::Retry);
        assert_eq!(attempt.phase, Phase::RetryStarting);
        let mut older = attempt.encode().unwrap();
        older[4] = 2;
        let checksum = crc32(&older[..12]);
        older[12..].copy_from_slice(&checksum.to_le_bytes());
        assert_eq!(History::decode(&older), Err(Error::Corrupt));
    }

    #[test]
    fn ambiguous_v2_start_enters_recovery_even_after_threshold_increases() {
        fn legacy_start(failed_starts: u16, version: u8) -> [u8; RECORD_SIZE] {
            let mut bytes = History {
                generation: 7,
                failed_starts,
                phase: Phase::Starting,
            }
            .encode()
            .unwrap();
            bytes[4] = version;
            let checksum = crc32(&bytes[..12]);
            bytes[12..].copy_from_slice(&checksum.to_le_bytes());
            bytes
        }
        // V2 did not record whether this was a normal boot or a retry. In
        // both cases require a new explicit authorization after the reset.
        let decoded = History::decode(&legacy_start(2, 2)).unwrap();
        assert_eq!(decoded.phase, Phase::RetryStarting);
        let (recovery, mode) = History::begin(Some(decoded), u16::MAX).unwrap();
        assert_eq!(mode, BootMode::Recovery);
        assert_eq!(recovery.failed_starts, 3);
        let retry = recovery.authorize_retry().unwrap();
        assert_eq!(
            History::begin(Some(retry), u16::MAX).unwrap().1,
            BootMode::Retry
        );

        let fresh = History::decode(&legacy_start(0, 2)).unwrap();
        assert_eq!(fresh.phase, Phase::Starting);
        assert_eq!(
            History::begin(Some(fresh), u16::MAX).unwrap().1,
            BootMode::Normal
        );
        // V1 had no authorized retries, so its starting state is unambiguous.
        let old = History::decode(&legacy_start(2, 1)).unwrap();
        assert_eq!(old.phase, Phase::Starting);
        assert_eq!(
            History::begin(Some(old), u16::MAX).unwrap().1,
            BootMode::Normal
        );
    }

    #[test]
    fn checksum_detects_corruption_and_torn_replacements() {
        let a = History::begin(None, 2).unwrap().0;
        let b = History::begin(Some(a), 2).unwrap().0;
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
        let mut data = History::begin(None, 2).unwrap().0.encode().unwrap();
        data[4] = VERSION + 1;
        assert_eq!(History::decode(&data), Err(Error::UnsupportedVersion));
        let maximum = History {
            generation: u32::MAX,
            failed_starts: u16::MAX,
            phase: Phase::Starting,
        };
        assert_eq!(
            History::begin(Some(maximum), 2),
            Err(Error::GenerationExhausted)
        );
        assert_eq!(maximum.ready(), Err(Error::GenerationExhausted));
        let saturated = History {
            generation: 1,
            ..maximum
        };
        assert_eq!(
            History::begin(Some(saturated), 2).unwrap().0.failed_starts,
            u16::MAX
        );
        assert!(History {
            phase: Phase::Ready,
            ..saturated
        }
        .encode()
        .is_err());
        assert_eq!(History::begin(None, 0), Err(Error::InvalidTransition));
        let mut v1 = History::begin(None, 2).unwrap().0.encode().unwrap();
        v1[4] = 1;
        let checksum = crc32(&v1[..12]);
        v1[12..].copy_from_slice(&checksum.to_le_bytes());
        assert_eq!(History::decode(&v1).unwrap().phase, Phase::Starting);
        let (next, mode) = History::begin(Some(History::decode(&v1).unwrap()), 2).unwrap();
        assert_eq!(mode, BootMode::Normal);
        assert_eq!(next.failed_starts, 1);
        v1[5] = 2;
        let checksum = crc32(&v1[..12]);
        v1[12..].copy_from_slice(&checksum.to_le_bytes());
        assert_eq!(History::decode(&v1), Err(Error::Corrupt));
    }
}
