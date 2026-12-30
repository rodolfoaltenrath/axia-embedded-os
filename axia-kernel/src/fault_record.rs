//! A compact, integrity-checked fatal diagnostic for platform-owned storage.
//!
//! The meaning of the code and context words belongs to the platform. This
//! format does not establish that memory is retained or that writes are atomic;
//! callers own the publication order, reset behavior and policy for corruption.

pub mod journal;

pub const RECORD_SIZE: usize = 32;
const MAGIC: [u8; 4] = *b"AXFD";
const VERSION: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FaultRecord {
    pub code: u32,
    pub context: [u32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Corrupt,
    UnsupportedVersion,
}

impl FaultRecord {
    pub fn encode(self) -> [u8; RECORD_SIZE] {
        let mut bytes = [0u8; RECORD_SIZE];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4] = VERSION;
        bytes[8..12].copy_from_slice(&self.code.to_le_bytes());
        for (index, word) in self.context.into_iter().enumerate() {
            let start = 12 + index * 4;
            bytes[start..start + 4].copy_from_slice(&word.to_le_bytes());
        }
        let checksum = crate::boot_history::crc32(&bytes[..28]);
        bytes[28..].copy_from_slice(&checksum.to_le_bytes());
        bytes
    }

    /// All-zero or otherwise unrecognized data is corrupt. The platform may
    /// treat a blank area as new only when it has independent reason to do so.
    pub fn decode(bytes: &[u8; RECORD_SIZE]) -> Result<Self, Error> {
        if bytes[..4] != MAGIC {
            return Err(Error::Corrupt);
        }
        if bytes[4] != VERSION {
            return Err(Error::UnsupportedVersion);
        }
        if bytes[5..8] != [0; 3]
            || crate::boot_history::crc32(&bytes[..28])
                != u32::from_le_bytes(bytes[28..32].try_into().unwrap())
        {
            return Err(Error::Corrupt);
        }
        let mut context = [0; 4];
        for (index, word) in context.iter_mut().enumerate() {
            let start = 12 + index * 4;
            *word = u32::from_le_bytes(bytes[start..start + 4].try_into().unwrap());
        }
        Ok(Self {
            code: u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            context,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_roundtrips_and_every_single_bit_change_is_rejected() {
        for record in [
            FaultRecord {
                code: 0,
                context: [0; 4],
            },
            FaultRecord {
                code: u32::MAX,
                context: [0, 1, 0x12345678, u32::MAX],
            },
        ] {
            let bytes = record.encode();
            assert_eq!(FaultRecord::decode(&bytes), Ok(record));
            for bit in 0..RECORD_SIZE * 8 {
                let mut corrupt = bytes;
                corrupt[bit / 8] ^= 1 << (bit % 8);
                assert!(FaultRecord::decode(&corrupt).is_err(), "bit {bit}");
            }
        }
        assert_eq!(FaultRecord::decode(&[0; RECORD_SIZE]), Err(Error::Corrupt));
    }

    #[test]
    fn interrupted_magic_last_publication_does_not_validate_partial_records() {
        let old = FaultRecord {
            code: 1,
            context: [3, 4, 5, 6],
        }
        .encode();
        let new = FaultRecord {
            code: 9,
            context: [8, 7, 6, 5],
        }
        .encode();
        let mut retained = old;
        retained[..4].fill(0);
        assert!(FaultRecord::decode(&retained).is_err());
        for index in 1..8 {
            retained[index * 4..index * 4 + 4].copy_from_slice(&new[index * 4..index * 4 + 4]);
            assert!(FaultRecord::decode(&retained).is_err());
        }
        retained[..4].copy_from_slice(&new[..4]);
        assert_eq!(FaultRecord::decode(&retained), FaultRecord::decode(&new));
    }
}
