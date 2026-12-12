//! File-based test input; this never opens a device or supplies live GPS time.
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use axia_telemetry::{aggregate::Timed, nmea, Reading};

const MAX_BYTES: u64 = 65_536;

pub struct Replay {
    bytes: Vec<u8>,
    cursor: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Speed(Reading<u16>),
    Other,
    Invalid(nmea::Error),
    End,
}
impl Event {
    /// The replay's timestamps describe the simulation, never a GPS fix.
    pub fn speed_update(self, simulated_ms: u64) -> Option<Timed<Reading<u16>>> {
        let event = match self {
            Self::Speed(reading) => nmea::ReceiverEvent::Speed {
                reading,
                first_byte_ms: simulated_ms,
            },
            Self::Other => nmea::ReceiverEvent::Other,
            Self::Invalid(error) => nmea::ReceiverEvent::Rejected(error),
            Self::End => nmea::ReceiverEvent::InputLost,
        };
        event.speed_update(Some(simulated_ms), simulated_ms)
    }
}
impl Replay {
    #[cfg(test)]
    pub(crate) fn from_bytes(bytes: Vec<u8>) -> Self {
        Self { bytes, cursor: 0 }
    }
    pub fn load(path: &Path) -> io::Result<Self> {
        if !fs::metadata(path)?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "reprodução NMEA exige um arquivo regular",
            ));
        }
        let mut bytes = Vec::new();
        File::open(path)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "arquivo NMEA excede 65536 bytes",
            ));
        }
        Ok(Self { bytes, cursor: 0 })
    }

    /// Consume one line per simulated sample. A non-RMC sentence with valid
    /// framing, checksum and identifier is ignored without validating its
    /// fields. Malformed or unsupported RMC data reports invalid input.
    pub fn next_event(&mut self) -> Event {
        if self.cursor == self.bytes.len() {
            return Event::End;
        }
        let remaining = &self.bytes[self.cursor..];
        let length = remaining
            .iter()
            .position(|&byte| byte == b'\n')
            .map_or(remaining.len(), |index| index + 1);
        let line = &remaining[..length];
        self.cursor += length;
        match nmea::decode(line) {
            Ok(nmea::Sentence::Speed(speed)) => Event::Speed(speed),
            Ok(nmea::Sentence::Other) => Event::Other,
            Err(error) => Event::Invalid(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_invalid_void_and_end_are_independent_samples() {
        let mut replay = Replay {
            bytes: b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n$GPRMC,broken*00\r\n$GPRMC,123519,V,,,,,,,230394,,,N*51\r\n".to_vec(),
            cursor: 0,
        };
        assert_eq!(replay.next_event(), Event::Speed(Reading::valid(41)));
        assert_eq!(replay.next_event(), Event::Invalid(nmea::Error::Checksum));
        assert_eq!(replay.next_event(), Event::Speed(Reading::unavailable(0)));
        assert_eq!(replay.next_event(), Event::End);
    }

    #[test]
    fn oversized_or_incomplete_line_cannot_contaminate_the_next_sample() {
        let mut bytes = vec![b'X'; nmea::MAX_SENTENCE + 1];
        bytes.push(b'\n');
        bytes.extend_from_slice(
            b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n",
        );
        bytes.extend_from_slice(b"$GPRMC,incomplete");
        let mut replay = Replay::from_bytes(bytes);
        assert_eq!(replay.next_event(), Event::Invalid(nmea::Error::TooLong));
        assert_eq!(replay.next_event(), Event::Speed(Reading::valid(41)));
        assert_eq!(replay.next_event(), Event::Invalid(nmea::Error::Framing));
        assert_eq!(replay.next_event(), Event::End);
    }

    #[test]
    fn only_verified_non_rmc_sentences_are_ignored() {
        let mut replay = Replay::from_bytes(b"$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*00\r\n".to_vec());
        assert_eq!(replay.next_event(), Event::Other);
        assert_eq!(replay.next_event(), Event::Invalid(nmea::Error::Checksum));
        assert_eq!(replay.next_event(), Event::End);
    }
}
