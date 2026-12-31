//! File-based test input; this never opens a device or supplies live GPS time.
use std::io::{self, Read};
use std::path::Path;

use axia_telemetry::{aggregate::Timed, nmea, Reading};

const MAX_BYTES: u64 = 65_536;

pub struct Replay {
    bytes: Vec<u8>,
    cursor: usize,
}

struct TimedLine {
    at_ms: u64,
    start: usize,
    end: usize,
}

/// Prevalidated, bounded schedule. Times are milliseconds in the simulator's
/// epoch, not proof of when any physical measurement occurred.
pub struct TimedReplay {
    bytes: Vec<u8>,
    lines: Vec<TimedLine>,
    cursor: usize,
}

impl TimedReplay {
    pub fn load(path: &Path) -> io::Result<Self> {
        Self::parse(Replay::load(path)?.bytes)
    }

    pub(crate) fn parse(bytes: Vec<u8>) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "agenda NMEA inválida");
        let mut lines: Vec<TimedLine> = Vec::new();
        let mut start = 0;
        while start < bytes.len() {
            let end = start
                + bytes[start..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .ok_or_else(invalid)?
                + 1;
            let line = &bytes[start..end];
            if !line.ends_with(b"\r\n") {
                return Err(invalid());
            }
            let separator = line.iter().position(|&b| b == b' ').ok_or_else(invalid)?;
            let time = &line[..separator];
            if time.is_empty() || !time.iter().all(u8::is_ascii_digit) || separator + 3 > line.len()
            {
                return Err(invalid());
            }
            let at_ms = std::str::from_utf8(time)
                .map_err(|_| invalid())?
                .parse::<u64>()
                .map_err(|_| invalid())?;
            if lines.last().is_some_and(|previous| at_ms < previous.at_ms) {
                return Err(invalid());
            }
            lines.push(TimedLine {
                at_ms,
                start: start + separator + 1,
                end,
            });
            start = end;
        }
        Ok(Self {
            bytes,
            lines,
            cursor: 0,
        })
    }

    /// At EOF no event is invented; the existing source deadline still applies.
    pub fn next_deadline(&self) -> Option<u64> {
        self.lines.get(self.cursor).map(|line| line.at_ms)
    }

    /// Consume at most one due item so a delayed host cannot block a frame.
    pub fn next_due(&mut self, now: u64) -> Option<(Event, u64)> {
        if self.next_deadline()? > now {
            return None;
        }
        let line = self.lines.get(self.cursor)?;
        self.cursor += 1;
        let content = &self.bytes[line.start..line.end];
        let event = if content == b"!loss\r\n" {
            Event::End
        } else {
            match nmea::decode(content) {
                Ok(nmea::Sentence::Speed(speed)) => Event::Speed(speed),
                Ok(nmea::Sentence::Other) => Event::Other,
                Err(error) => Event::Invalid(error),
            }
        };
        Some((event, line.at_ms))
    }
}

/// Aggregate only; source sentences, positions and fix times are not retained
/// in the report. Each entry is a line or framing event, depending on the
/// inspection mode, and is not necessarily a GPS sample.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Inspection {
    pub lines: u32,
    pub valid_speed: u32,
    pub unavailable_speed: u32,
    pub other: u32,
    pub invalid: u32,
    pub checksum_errors: u32,
    pub framing_errors: u32,
    pub unsupported: u32,
    pub invalid_content: u32,
    pub min_speed_kmh: Option<u16>,
    pub max_speed_kmh: Option<u16>,
}

impl Inspection {
    pub fn from_replay(mut replay: Replay) -> Self {
        let mut report = Self::default();
        loop {
            let event = replay.next_event();
            if event == Event::End {
                break;
            }
            report.record(event);
        }
        report
    }

    /// Inspect the byte stream with the same bounded framer used by the
    /// receiver. Noise outside a sentence is ignored; no byte timestamps or
    /// transport-loss information can be inferred from a file.
    pub fn from_stream(replay: Replay) -> Self {
        let mut report = Self::default();
        let mut framer = nmea::Framer::new();
        for byte in replay.bytes {
            if let Some(result) = framer.push_sentence(byte) {
                report.record(match result {
                    Ok(nmea::Sentence::Speed(reading)) => Event::Speed(reading),
                    Ok(nmea::Sentence::Other) => Event::Other,
                    Err(error) => Event::Invalid(error),
                });
            }
        }
        if let Some(error) = framer.finish() {
            report.record(Event::Invalid(error));
        }
        report
    }

    fn record(&mut self, event: Event) {
        match event {
            Event::End => {}
            Event::Speed(reading) => {
                self.lines += 1;
                if reading.quality == axia_telemetry::Quality::Valid {
                    self.valid_speed += 1;
                    self.min_speed_kmh = Some(
                        self.min_speed_kmh
                            .map_or(reading.value, |n| n.min(reading.value)),
                    );
                    self.max_speed_kmh = Some(
                        self.max_speed_kmh
                            .map_or(reading.value, |n| n.max(reading.value)),
                    );
                } else {
                    self.unavailable_speed += 1;
                }
            }
            Event::Other => {
                self.lines += 1;
                self.other += 1;
            }
            Event::Invalid(error) => {
                self.lines += 1;
                self.invalid += 1;
                match error {
                    nmea::Error::Checksum => self.checksum_errors += 1,
                    nmea::Error::Framing | nmea::Error::TooLong | nmea::Error::Interrupted => {
                        self.framing_errors += 1
                    }
                    nmea::Error::Unsupported => self.unsupported += 1,
                    nmea::Error::InvalidStatus
                    | nmea::Error::InvalidFix
                    | nmea::Error::InvalidSpeed => self.invalid_content += 1,
                }
            }
        }
    }

    pub fn print(&self) {
        self.print_with_label("Linhas", "Linhas rejeitadas");
    }

    pub fn print_stream(&self) {
        self.print_with_label("Eventos", "Ocorrencias rejeitadas");
    }

    fn print_with_label(&self, label: &str, rejected_label: &str) {
        println!("{label}: {}", self.lines);
        println!("Velocidade valida: {}", self.valid_speed);
        println!("Velocidade indisponivel: {}", self.unavailable_speed);
        println!("Outras sentencas verificadas: {}", self.other);
        println!(
            "{rejected_label}: {} (checksum: {}, formato: {}, nao suportadas: {}, conteudo: {})",
            self.invalid,
            self.checksum_errors,
            self.framing_errors,
            self.unsupported,
            self.invalid_content
        );
        match (self.min_speed_kmh, self.max_speed_kmh) {
            (Some(min), Some(max)) => println!("Velocidade observada: {min} a {max} km/h"),
            _ => println!("Velocidade observada: indisponivel"),
        }
    }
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
    pub fn speed_update(self, simulated_ms: u64, latency_ms: u64) -> Option<Timed<Reading<u16>>> {
        self.speed_update_at(simulated_ms, simulated_ms, latency_ms)
    }
    /// Preserve a scheduled receipt time even if processing occurs later.
    pub fn speed_update_at(
        self,
        received_ms: u64,
        observed_ms: u64,
        latency_ms: u64,
    ) -> Option<Timed<Reading<u16>>> {
        let event = match self {
            Self::Speed(reading) => nmea::ReceiverEvent::Speed {
                reading,
                first_byte_ms: received_ms,
                last_byte_ms: received_ms,
            },
            Self::Other => nmea::ReceiverEvent::Other,
            Self::Invalid(error) => nmea::ReceiverEvent::Rejected(error),
            Self::End => nmea::ReceiverEvent::InputLost,
        };
        event.speed_update(received_ms.checked_sub(latency_ms), observed_ms)
    }
}
impl Replay {
    #[cfg(test)]
    pub(crate) fn from_bytes(bytes: Vec<u8>) -> Self {
        Self { bytes, cursor: 0 }
    }
    pub fn load(path: &Path) -> io::Result<Self> {
        let mut bytes = Vec::new();
        crate::input_file::open(path)?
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

    fn frame(payload: &str) -> String {
        let checksum = payload.bytes().fold(0, |sum, byte| sum ^ byte);
        format!("${payload}*{checksum:02X}\r\n")
    }

    #[test]
    fn timed_schedule_preserves_order_receipt_and_explicit_loss() {
        let valid = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        let mut input = b"100 ".to_vec();
        input.extend_from_slice(valid);
        input.extend_from_slice(b"250 $GPRMC,broken*00\r\n300 !loss\r\n");
        let mut replay = TimedReplay::parse(input).unwrap();
        assert_eq!(replay.next_deadline(), Some(100));
        assert_eq!(replay.next_due(99), None);
        let (first, received) = replay.next_due(200).unwrap();
        assert_eq!(received, 100);
        assert_eq!(
            first.speed_update_at(received, 200, 25),
            Some(Timed {
                value: Reading::valid(41),
                captured_at_ms: 75
            })
        );
        assert!(matches!(
            replay.next_due(250),
            Some((Event::Invalid(nmea::Error::Checksum), 250))
        ));
        assert_eq!(replay.next_due(300), Some((Event::End, 300)));
        assert_eq!(replay.next_deadline(), None);
        assert_eq!(replay.next_due(999), None);
    }

    #[test]
    fn timed_schedule_rejects_bad_times_before_playback() {
        for bytes in [
            &b"x $broken\r\n"[..],
            &b"-1 $broken\r\n"[..],
            &b"18446744073709551616 $broken\r\n"[..],
            &b"2 $x\r\n1 $y\r\n"[..],
            &b"1 $x\n"[..],
            &b"1 $x"[..],
            &b"1$x\r\n"[..],
        ] {
            assert!(TimedReplay::parse(bytes.to_vec()).is_err(), "{bytes:?}");
        }
        let mut equal = TimedReplay::parse(b"5 $x\r\n5 $y\r\n".to_vec()).unwrap();
        assert!(equal.next_due(5).is_some());
        assert!(equal.next_due(5).is_some());
        let mut empty = TimedReplay::parse(Vec::new()).unwrap();
        assert_eq!(empty.next_deadline(), None);
        assert_eq!(empty.next_due(0), None);
    }

    #[test]
    fn inspection_separates_unsupported_and_malformed_fixes_without_inventing_speed() {
        let mut input = String::new();
        for payload in [
            "GARMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W",
            "GPRMC,123519,A,9907.038,N,01131.000,E,022.4,084.4,230394,003.1,W",
            "GPRMC,123519,A,4807.038,N,01131.000,E,fast,084.4,230394,003.1,W",
        ] {
            input.push_str(&frame(payload));
        }
        let report = Inspection::from_replay(Replay::from_bytes(input.into_bytes()));
        assert_eq!(report.lines, 3);
        assert_eq!(report.invalid, 3);
        assert_eq!(report.unsupported, 1);
        assert_eq!(report.invalid_content, 2);
        assert_eq!(report.min_speed_kmh, None);
        assert_eq!(report.max_speed_kmh, None);
    }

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
