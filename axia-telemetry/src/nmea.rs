//! Bounded NMEA RMC ground-speed decoding, independent of any UART or receiver.
//!
//! This implements only GP/GN RMC through the optional NMEA 2.3 mode field.
//! Position and UTC syntax are checked, but their values, course, date and
//! later extensions are not interpreted. A valid
//! checksum and fix status do not prove accuracy, freshness or suitability
//! for a vehicle. The platform owns byte delivery, source selection, loss
//! reporting and trustworthy acquisition timestamps.
use crate::{aggregate::Timed, Quality, Reading};

pub mod speed_stream;

/// Maximum sentence length, including `$`, checksum and CRLF.
pub const MAX_SENTENCE: usize = 82;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Framing,
    TooLong,
    Interrupted,
    Checksum,
    Unsupported,
    InvalidStatus,
    InvalidFix,
    InvalidSpeed,
}

/// Only the speed field of supported RMC messages is decoded. Other standard
/// identifiers carry no decoded fields and must not refresh any reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sentence {
    Speed(Reading<u16>),
    Other,
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn valid_time(raw: &[u8]) -> bool {
    if raw.len() < 6 || !raw[..6].iter().all(u8::is_ascii_digit) {
        return false;
    }
    let pair = |at| (raw[at] - b'0') * 10 + raw[at + 1] - b'0';
    let (hour, minute, second) = (pair(0), pair(2), pair(4));
    if hour > 23 || minute > 59 || second > 60 || (second == 60 && (hour != 23 || minute != 59)) {
        return false;
    }
    raw.len() == 6 || (raw[6] == b'.' && raw.len() > 7 && raw[7..].iter().all(u8::is_ascii_digit))
}

fn valid_coordinate(raw: &[u8], direction: &[u8], degrees_digits: usize, max_degrees: u16) -> bool {
    let fixed = degrees_digits + 2;
    if raw.len() < fixed || !raw[..fixed].iter().all(u8::is_ascii_digit) {
        return false;
    }
    let direction_valid = if degrees_digits == 2 {
        matches!(direction, b"N" | b"S")
    } else {
        matches!(direction, b"E" | b"W")
    };
    if !direction_valid {
        return false;
    }
    let fraction = &raw[fixed..];
    if !fraction.is_empty()
        && (fraction[0] != b'.'
            || fraction.len() == 1
            || !fraction[1..].iter().all(u8::is_ascii_digit))
    {
        return false;
    }
    let degrees = raw[..degrees_digits]
        .iter()
        .fold(0u16, |value, digit| value * 10 + u16::from(*digit - b'0'));
    let minutes = (raw[degrees_digits] - b'0') * 10 + raw[degrees_digits + 1] - b'0';
    minutes < 60
        && degrees <= max_degrees
        && (degrees < max_degrees
            || (minutes == 0 && fraction.iter().skip(1).all(|&digit| digit == b'0')))
}

/// Decode a complete `$...*HH\r\n` sentence into whole km/h, rounded to the
/// nearest integer. `V`, missing speed, or a mode other than autonomous or
/// differential returns an unavailable reading. A missing mode is accepted
/// for legacy RMC; later navigation-status extensions are rejected. Malformed
/// or unsupported sentences return an error, never a valid speed.
///
/// On loss or rejected input, the caller must apply its own source-expiry or
/// invalidation policy; this function does not maintain a previous reading.
pub fn rmc_speed(sentence: &[u8]) -> Result<Reading<u16>, Error> {
    match decode(sentence)? {
        Sentence::Speed(speed) => Ok(speed),
        Sentence::Other => Err(Error::Unsupported),
    }
}

/// Check the frame and checksum before distinguishing supported RMC from
/// another five-letter identifier. Other messages' fields are not
/// validated. Unsupported RMC talkers or extensions remain errors.
pub fn decode(sentence: &[u8]) -> Result<Sentence, Error> {
    if sentence.len() > MAX_SENTENCE {
        return Err(Error::TooLong);
    }
    if sentence.len() < 7 || sentence[0] != b'$' || !sentence.ends_with(b"\r\n") {
        return Err(Error::Framing);
    }
    let star = sentence.len() - 5;
    if sentence[star] != b'*' {
        return Err(Error::Framing);
    }
    let payload = &sentence[1..star];
    if payload
        .iter()
        .any(|&b| !(0x20..=0x7e).contains(&b) || b == b'*' || b == b'$')
    {
        return Err(Error::Framing);
    }
    let expected = hex(sentence[star + 1])
        .zip(hex(sentence[star + 2]))
        .map(|(a, b)| (a << 4) | b)
        .ok_or(Error::Checksum)?;
    if payload.iter().fold(0, |sum, byte| sum ^ byte) != expected {
        return Err(Error::Checksum);
    }
    if payload.len() < 6 || payload[5] != b',' || !payload[..5].iter().all(u8::is_ascii_uppercase) {
        return Err(Error::Unsupported);
    }
    if &payload[2..5] != b"RMC" {
        return Ok(Sentence::Other);
    }
    if !matches!(&payload[..5], b"GPRMC" | b"GNRMC") {
        return Err(Error::Unsupported);
    }
    parse_rmc(payload).map(Sentence::Speed)
}

fn parse_rmc(payload: &[u8]) -> Result<Reading<u16>, Error> {
    let mut fields: [&[u8]; 13] = [&[]; 13];
    let mut count = 0;
    for field in payload.split(|&byte| byte == b',') {
        let Some(slot) = fields.get_mut(count) else {
            return Err(Error::Unsupported);
        };
        *slot = field;
        count += 1;
    }
    if count < 10 || count == 11 {
        return Err(Error::Unsupported);
    }
    match fields[2] {
        b"V" => return Ok(Reading::unavailable(0)),
        b"A" => {}
        _ => return Err(Error::InvalidStatus),
    }
    if count == 13 && !matches!(fields[12], b"A" | b"D") {
        return Ok(Reading::unavailable(0));
    }
    if fields[7].is_empty() {
        return Ok(Reading::unavailable(0));
    }
    if !valid_time(fields[1])
        || !valid_coordinate(fields[3], fields[4], 2, 90)
        || !valid_coordinate(fields[5], fields[6], 3, 180)
    {
        return Err(Error::InvalidFix);
    }
    let mut value = 0u64;
    let mut scale = 1u64;
    let mut decimal = false;
    let mut digits = 0usize;
    let mut fractional = 0usize;
    for &byte in fields[7] {
        if byte == b'.' && !decimal && digits != 0 {
            decimal = true;
            continue;
        }
        if !byte.is_ascii_digit() {
            return Err(Error::InvalidSpeed);
        }
        digits += 1;
        if decimal {
            fractional += 1;
            if fractional > 6 {
                return Err(Error::InvalidSpeed);
            }
            scale *= 10;
        }
        value = value
            .checked_mul(10)
            .and_then(|n| n.checked_add(u64::from(byte - b'0')))
            .ok_or(Error::InvalidSpeed)?;
    }
    if digits == 0 || (decimal && fractional == 0) {
        return Err(Error::InvalidSpeed);
    }
    // One knot is exactly 1.852 km/h. Keep integer arithmetic until rounding.
    let denominator = 1_000 * scale;
    let kmh = value
        .checked_mul(1_852)
        .and_then(|n| n.checked_add(denominator / 2))
        .ok_or(Error::InvalidSpeed)?
        / denominator;
    Ok(Reading::valid(
        u16::try_from(kmh).map_err(|_| Error::InvalidSpeed)?,
    ))
}

/// Incremental bounded framing. `$` starts or resynchronizes a sentence;
/// overflow and interrupted frames are reported once and never emitted as data.
pub struct Framer {
    buffer: [u8; MAX_SENTENCE],
    len: usize,
}
impl Default for Framer {
    fn default() -> Self {
        Self::new()
    }
}
impl Framer {
    pub const fn new() -> Self {
        Self {
            buffer: [0; MAX_SENTENCE],
            len: 0,
        }
    }

    /// Reset after a UART overflow, disconnect or other known byte loss; the
    /// caller must independently invalidate or expire the previous reading.
    pub fn reset(&mut self) {
        self.len = 0;
    }

    /// End a finite input stream. A partial sentence is rejected and discarded;
    /// bytes received after this call start a new stream. This is not a
    /// substitute for reporting transport loss to a live receiver.
    pub fn finish(&mut self) -> Option<Error> {
        let incomplete = self.len != 0;
        self.reset();
        incomplete.then_some(Error::Framing)
    }

    /// Compatibility form for RMC-only consumers; other messages are reported
    /// as unsupported. Use `push_sentence` for a mixed stream.
    pub fn push(&mut self, byte: u8) -> Option<Result<Reading<u16>, Error>> {
        self.push_sentence(byte).map(|result| {
            result.and_then(|sentence| match sentence {
                Sentence::Speed(speed) => Ok(speed),
                Sentence::Other => Err(Error::Unsupported),
            })
        })
    }

    pub fn push_sentence(&mut self, byte: u8) -> Option<Result<Sentence, Error>> {
        if byte == b'$' {
            let interrupted = self.len != 0;
            self.buffer[0] = byte;
            self.len = 1;
            return interrupted.then_some(Err(Error::Interrupted));
        }
        if self.len == 0 {
            return None;
        }
        if self.len == MAX_SENTENCE {
            self.reset();
            return Some(Err(Error::TooLong));
        }
        if (byte < b' ' && byte != b'\r' && byte != b'\n')
            || (self.buffer[self.len - 1] == b'\r' && byte != b'\n')
        {
            self.reset();
            return Some(Err(Error::Framing));
        }
        self.buffer[self.len] = byte;
        self.len += 1;
        if byte != b'\n' {
            return None;
        }
        let result = decode(&self.buffer[..self.len]);
        self.reset();
        Some(result)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiverFault {
    ClockUnavailable,
    ClockWentBackwards,
    DeadlineOverflow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiverEvent {
    /// First-byte time describes transport receipt, not measurement time.
    Speed {
        reading: Reading<u16>,
        first_byte_ms: u64,
        /// Receipt time of the final byte; neither time is a fix timestamp.
        last_byte_ms: u64,
    },
    Other,
    Rejected(Error),
    FrameTimeout,
    InputLost,
}

impl ReceiverEvent {
    /// Conservative mapping to a speed-source update. A valid speed requires
    /// an independently established measurement time in the same clock epoch,
    /// no later than first-byte receipt; first-byte receipt must be no later
    /// than last-byte receipt, and completion must precede observation. This
    /// conservatively assumes the reported fix was acquired
    /// before transmission. Receipt alone does not establish measurement time.
    /// Missing or inconsistent times, unavailable readings, rejected frames,
    /// timeouts and input loss invalidate speed at
    /// the observation time; unrelated sentences do not refresh it.
    ///
    /// The caller must establish that `observed_at_ms` is trustworthy, feed
    /// the result to the source selector and evaluate it, and propagate clock
    /// faults separately. This policy cannot prove sensor accuracy or age.
    pub fn speed_update(
        self,
        measured_at_ms: Option<u64>,
        observed_at_ms: u64,
    ) -> Option<Timed<Reading<u16>>> {
        match self {
            Self::Other => None,
            Self::Speed {
                reading,
                first_byte_ms,
                last_byte_ms,
            } if reading.quality == Quality::Valid => {
                match measured_at_ms.filter(|&time| {
                    time <= first_byte_ms
                        && first_byte_ms <= last_byte_ms
                        && last_byte_ms <= observed_at_ms
                }) {
                    Some(captured_at_ms) => Some(Timed {
                        value: reading,
                        captured_at_ms,
                    }),
                    None => Some(Timed {
                        value: Reading::unavailable(0),
                        captured_at_ms: observed_at_ms,
                    }),
                }
            }
            _ => Some(Timed {
                value: Reading::unavailable(0),
                captured_at_ms: observed_at_ms,
            }),
        }
    }
}

/// Bounded NMEA framing with a platform-provided monotonic receipt clock.
/// This does not read a UART, wake a CPU, or establish fix acquisition time.
pub struct Receiver {
    framer: Framer,
    frame_timeout_ms: u64,
    started_at: Option<u64>,
    deadline: Option<u64>,
    last_now: Option<u64>,
    fault: Option<ReceiverFault>,
}
impl Receiver {
    /// Timeout is exclusive: a byte at the deadline is too late. A zero
    /// timeout cannot receive a sentence and is rejected.
    pub fn new(frame_timeout_ms: u64) -> Option<Self> {
        (frame_timeout_ms != 0).then_some(Self {
            framer: Framer::new(),
            frame_timeout_ms,
            started_at: None,
            deadline: None,
            last_now: None,
            fault: None,
        })
    }

    /// A fault is not an empty schedule. Recover by coordinating consumers
    /// and constructing a new receiver in a trusted clock epoch.
    pub fn next_deadline(&self) -> Result<Option<u64>, ReceiverFault> {
        self.fault.map_or(Ok(self.deadline), Err)
    }

    fn clear_frame(&mut self) {
        self.framer.reset();
        self.started_at = None;
        self.deadline = None;
    }

    fn observe_clock(&mut self, now: Option<u64>) -> Result<u64, ReceiverFault> {
        if let Some(fault) = self.fault {
            return Err(fault);
        }
        let result = match now {
            None => Err(ReceiverFault::ClockUnavailable),
            Some(now) if self.last_now.is_some_and(|last| now < last) => {
                Err(ReceiverFault::ClockWentBackwards)
            }
            Some(now) => Ok(now),
        };
        match result {
            Ok(now) => {
                self.last_now = Some(now);
                Ok(now)
            }
            Err(fault) => {
                self.clear_frame();
                self.fault = Some(fault);
                Err(fault)
            }
        }
    }

    /// Notify loss, overflow or disconnect. This discards any partial frame,
    /// but does not itself invalidate a previously published speed or clear a
    /// clock fault; the application must propagate the loss to its source.
    pub fn input_lost(&mut self) -> ReceiverEvent {
        self.clear_frame();
        ReceiverEvent::InputLost
    }

    /// Call at `next_deadline`, even if no new byte arrives. The platform is
    /// responsible for arranging a wakeup and reporting the event upstream.
    pub fn expire(&mut self, now: Option<u64>) -> Result<Option<ReceiverEvent>, ReceiverFault> {
        let now = self.observe_clock(now)?;
        if self.deadline.is_some_and(|deadline| now >= deadline) {
            self.clear_frame();
            Ok(Some(ReceiverEvent::FrameTimeout))
        } else {
            Ok(None)
        }
    }

    /// Feed one byte with a monotonic receipt time. Buffered input must carry
    /// trustworthy timestamps from the platform; the time it is dequeued is
    /// not proof of when it arrived. The first-byte receipt time is not proof
    /// of when the receiver measured speed or of the fix's age.
    pub fn push(
        &mut self,
        byte: u8,
        now: Option<u64>,
    ) -> Result<Option<ReceiverEvent>, ReceiverFault> {
        let now = self.observe_clock(now)?;
        let expired = self.deadline.is_some_and(|deadline| now >= deadline);
        if expired {
            self.clear_frame();
        }
        if byte == b'$' {
            let Some(deadline) = now.checked_add(self.frame_timeout_ms) else {
                self.clear_frame();
                self.fault = Some(ReceiverFault::DeadlineOverflow);
                return Err(ReceiverFault::DeadlineOverflow);
            };
            let event = self.framer.push_sentence(byte);
            self.started_at = Some(now);
            self.deadline = Some(deadline);
            return Ok(if expired {
                Some(ReceiverEvent::FrameTimeout)
            } else {
                event.map(|result| match result {
                    Err(error) => ReceiverEvent::Rejected(error),
                    Ok(_) => unreachable!(),
                })
            });
        }
        if expired {
            return Ok(Some(ReceiverEvent::FrameTimeout));
        }
        let Some(result) = self.framer.push_sentence(byte) else {
            return Ok(None);
        };
        let start = self.started_at.take();
        self.deadline = None;
        Ok(Some(match result {
            Ok(Sentence::Speed(reading)) => ReceiverEvent::Speed {
                reading,
                first_byte_ms: start.expect("framer starts with a timestamp"),
                last_byte_ms: now,
            },
            Ok(Sentence::Other) => ReceiverEvent::Other,
            Err(error) => ReceiverEvent::Rejected(error),
        }))
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::{
        aggregate::{Timed, Update},
        sources::{SourceTimeouts, Sources},
        trip::Trip,
        Quality,
    };
    use std::{format, string::String, vec::Vec};

    #[test]
    fn finish_reports_partial_frames_once_and_allows_a_new_stream() {
        let mut framer = Framer::new();
        assert_eq!(framer.finish(), None);
        for &byte in b"$GPRMC,partial" {
            assert_eq!(framer.push_sentence(byte), None);
        }
        assert_eq!(framer.finish(), Some(Error::Framing));
        assert_eq!(framer.finish(), None);
        let sentence = frame("GPGGA,123519");
        let mut event = None;
        for byte in sentence.bytes() {
            event = framer.push_sentence(byte).or(event);
        }
        assert_eq!(event, Some(Ok(Sentence::Other)));
        assert_eq!(framer.finish(), None);
    }

    fn frame(payload: &str) -> String {
        let checksum = payload.bytes().fold(0, |sum, byte| sum ^ byte);
        format!("${payload}*{checksum:02X}\r\n")
    }

    fn rmc(status: &str, speed: &str, mode: &str) -> String {
        frame(&format!(
            "GPRMC,123519,{status},4807.038,N,01131.000,E,{speed},084.4,230394,003.1,W,{mode}"
        ))
    }

    #[test]
    fn speed_policy_requires_measurement_time_and_preserves_other_messages() {
        let speed = ReceiverEvent::Speed {
            reading: Reading::valid(41),
            first_byte_ms: 95,
            last_byte_ms: 99,
        };
        assert_eq!(
            speed.speed_update(Some(90), 100),
            Some(Timed {
                value: Reading::valid(41),
                captured_at_ms: 90,
            })
        );
        for measured in [None, Some(96), Some(100), Some(101)] {
            assert_eq!(
                speed.speed_update(measured, 100),
                Some(Timed {
                    value: Reading::unavailable(0),
                    captured_at_ms: 100,
                })
            );
        }
        assert_eq!(
            ReceiverEvent::Speed {
                reading: Reading::valid(41),
                first_byte_ms: 101,
                last_byte_ms: 101
            }
            .speed_update(Some(90), 100),
            Some(Timed {
                value: Reading::unavailable(0),
                captured_at_ms: 100
            })
        );
        assert_eq!(
            speed.speed_update(Some(95), 100).unwrap().captured_at_ms,
            95
        );
        for (start, end, observed) in [(95, 101, 100), (95, 94, 100)] {
            let event = ReceiverEvent::Speed {
                reading: Reading::valid(41),
                first_byte_ms: start,
                last_byte_ms: end,
            };
            assert_eq!(
                event.speed_update(Some(90), observed),
                Some(Timed {
                    value: Reading::unavailable(0),
                    captured_at_ms: observed,
                })
            );
        }
        assert_eq!(
            speed.speed_update(Some(90), 99).unwrap().value,
            Reading::valid(41)
        );
        assert_eq!(ReceiverEvent::Other.speed_update(None, 100), None);
        for event in [
            ReceiverEvent::Speed {
                reading: Reading::unavailable(99),
                first_byte_ms: 95,
                last_byte_ms: 99,
            },
            ReceiverEvent::Rejected(Error::Checksum),
            ReceiverEvent::FrameTimeout,
            ReceiverEvent::InputLost,
        ] {
            assert_eq!(
                event.speed_update(Some(90), 100),
                Some(Timed {
                    value: Reading::unavailable(0),
                    captured_at_ms: 100,
                })
            );
        }
    }

    #[test]
    fn speed_policy_invalidates_unknown_time_and_allows_fallback() {
        let mut sources = Sources::new(SourceTimeouts::uniform([100, 100]));
        let event = ReceiverEvent::Speed {
            reading: Reading::valid(41),
            first_byte_ms: 95,
            last_byte_ms: 99,
        };
        let update = |speed| Update {
            speed,
            ..Update::default()
        };
        sources
            .observe(0, update(event.speed_update(Some(90), 100)), Some(100))
            .unwrap();
        sources
            .observe(
                1,
                update(Some(Timed {
                    value: Reading::valid(30),
                    captured_at_ms: 100,
                })),
                Some(100),
            )
            .unwrap();
        let selected = sources.evaluate(Some(100));
        assert_eq!(selected.sources.speed, Some(0));
        assert_eq!(selected.sample.captured_at_ms.speed, Some(90));
        sources
            .observe(
                0,
                update(ReceiverEvent::Other.speed_update(None, 101)),
                Some(101),
            )
            .unwrap();
        assert_eq!(sources.evaluate(Some(101)).sources.speed, Some(0));
        sources
            .observe(0, update(event.speed_update(Some(101), 102)), Some(102))
            .unwrap();
        let fallback = sources.evaluate(Some(102));
        assert_eq!(fallback.sources.speed, Some(1));
        assert_eq!(fallback.sample.data.speed, Reading::valid(30));
        assert_eq!(fallback.sample.captured_at_ms.speed, Some(100));

        let mut same_tick = Sources::new(SourceTimeouts::uniform([100]));
        let event = ReceiverEvent::Speed {
            reading: Reading::valid(41),
            first_byte_ms: 100,
            last_byte_ms: 100,
        };
        same_tick
            .observe(0, update(event.speed_update(Some(100), 100)), Some(100))
            .unwrap();
        assert_eq!(
            same_tick.evaluate(Some(100)).sample.data.speed,
            Reading::valid(41)
        );
        same_tick
            .observe(0, update(event.speed_update(None, 100)), Some(100))
            .unwrap();
        assert_eq!(
            same_tick.evaluate(Some(100)).sample.data.speed.quality,
            Quality::Unavailable
        );
    }

    #[test]
    fn verified_rmc_decodes_ground_speed_and_preserves_no_fix() {
        let example = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        assert_eq!(rmc_speed(example), Ok(Reading::valid(41)));
        let multi =
            b"$GNRMC,204520.00,A,5109.0262239,N,11401.8407338,W,0.004,102.3,130522,0.0,E,D*3B\r\n";
        assert_eq!(rmc_speed(multi), Ok(Reading::valid(0)));
        assert_eq!(
            rmc_speed(rmc("A", "1", "A").as_bytes()),
            Ok(Reading::valid(2))
        );
        assert_eq!(
            rmc_speed(rmc("A", "1.25", "D").as_bytes()),
            Ok(Reading::valid(2))
        );
        assert_eq!(
            rmc_speed(rmc("A", "0.269978", "A").as_bytes()),
            Ok(Reading::valid(0))
        );
        assert_eq!(
            rmc_speed(rmc("A", "0.270000", "A").as_bytes()),
            Ok(Reading::valid(1))
        );
        assert_eq!(
            rmc_speed(rmc("V", "", "N").as_bytes()),
            Ok(Reading::unavailable(0))
        );
        assert_eq!(
            rmc_speed(rmc("A", "", "A").as_bytes()),
            Ok(Reading::unavailable(0))
        );
        for mode in ["N", "E", "M", "S", "", "?"] {
            assert_eq!(
                rmc_speed(rmc("A", "50", mode).as_bytes()),
                Ok(Reading::unavailable(0))
            );
        }
    }

    #[test]
    fn rejects_bad_checksums_malformed_and_unsupported_frames() {
        let mut corrupt = rmc("A", "10", "A").into_bytes();
        corrupt[10] ^= 1;
        assert_eq!(rmc_speed(&corrupt), Err(Error::Checksum));
        assert_eq!(rmc_speed(b"$GPRMC*00\n"), Err(Error::Framing));
        assert_eq!(
            rmc_speed(frame("GPVTG,1").as_bytes()),
            Err(Error::Unsupported)
        );
        assert_eq!(
            rmc_speed(frame("GPRMC,1,A,2,N,3,E,1,4,5,").as_bytes()),
            Err(Error::Unsupported)
        );
        assert_eq!(
            rmc_speed(frame("GPRMC,1,A,2,N,3,E,1,4,5,,,A,V").as_bytes()),
            Err(Error::Unsupported)
        );
        assert_eq!(
            rmc_speed(rmc("?", "1", "A").as_bytes()),
            Err(Error::InvalidStatus)
        );
        for speed in ["-1", ".5", "1.", "1e2", "1.0000001", "40000"] {
            assert_eq!(
                rmc_speed(rmc("A", speed, "A").as_bytes()),
                Err(Error::InvalidSpeed),
                "{speed}"
            );
        }
        assert_eq!(
            rmc_speed(frame("GPRMC,123519,A,4807,N,01131,E,18446744073709551616,1,1").as_bytes()),
            Err(Error::InvalidSpeed)
        );
    }

    #[test]
    fn invalid_fix_coordinates_or_time_cannot_produce_valid_speed() {
        for payload in [
            "GPRMC,246000,A,4807,N,01131,E,10,0,010100",
            "GPRMC,235960,A,9060,N,01131,E,10,0,010100",
            "GPRMC,120000,A,9000.001,N,01131,E,10,0,010100",
            "GPRMC,120000,A,4807,N,18000.1,E,10,0,010100",
            "GPRMC,120000,A,4807,X,01131,E,10,0,010100",
            "GPRMC,120000,A,,N,01131,E,10,0,010100",
            "GPRMC,120000,A,4807.,N,01131,E,10,0,010100",
        ] {
            assert_eq!(
                rmc_speed(frame(payload).as_bytes()),
                Err(Error::InvalidFix),
                "{payload}"
            );
        }
        let boundary = frame("GPRMC,235960,A,9000.000,N,18000.000,W,10,0,010100");
        assert_eq!(rmc_speed(boundary.as_bytes()), Ok(Reading::valid(19)));
    }

    #[test]
    fn fixed_point_conversion_matches_reference_across_fractional_knots() {
        for milli_knots in (0u64..=100_000).step_by(37) {
            let speed = format!("{}.{:03}", milli_knots / 1_000, milli_knots % 1_000);
            let expected = ((u128::from(milli_knots) * 1_852 + 500_000) / 1_000_000) as u16;
            assert_eq!(
                rmc_speed(rmc("A", &speed, "A").as_bytes()),
                Ok(Reading::valid(expected))
            );
        }
    }

    #[test]
    fn stream_resynchronizes_and_never_emits_partial_or_oversized_data() {
        let message = rmc("A", "10", "A");
        let mut stream = Framer::new();
        for &byte in b"noise$GPR" {
            assert!(stream.push(byte).is_none());
        }
        assert_eq!(stream.push(b'$'), Some(Err(Error::Interrupted)));
        let mut output = Vec::new();
        for &byte in &message.as_bytes()[1..] {
            if let Some(value) = stream.push(byte) {
                output.push(value);
            }
        }
        assert_eq!(output, [Ok(Reading::valid(19))]);
        assert!(stream.push(b'$').is_none());
        for _ in 1..MAX_SENTENCE {
            assert!(stream.push(b'X').is_none());
        }
        assert_eq!(stream.push(b'X'), Some(Err(Error::TooLong)));
        assert!(stream.push(b'\n').is_none());
        assert!(stream.push(b'$').is_none());
        assert!(stream.push(b'\r').is_none());
        assert_eq!(stream.push(b'X'), Some(Err(Error::Framing)));
        for &byte in b"$GPR" {
            stream.push(byte);
        }
        stream.reset();
        let decoded: Vec<_> = message
            .bytes()
            .filter_map(|byte| stream.push(byte))
            .collect();
        assert_eq!(decoded, [Ok(Reading::valid(19))]);
    }

    #[test]
    fn mixed_stream_distinguishes_other_sentences_from_unsupported_rmc() {
        let speed = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        let other = b"$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n";
        let unsupported = frame("GLRMC,123519,A,4807,N,01131,E,10,0,010100");
        assert_eq!(decode(other), Ok(Sentence::Other));
        assert_eq!(rmc_speed(other), Err(Error::Unsupported));
        assert_eq!(decode(unsupported.as_bytes()), Err(Error::Unsupported));
        let mut damaged = other.to_vec();
        damaged[10] ^= 1;
        assert_eq!(decode(&damaged), Err(Error::Checksum));
        let mut framer = Framer::new();
        let mut results = Vec::new();
        for byte in speed
            .iter()
            .chain(other)
            .chain(unsupported.as_bytes())
            .copied()
        {
            if let Some(result) = framer.push_sentence(byte) {
                results.push(result);
            }
        }
        assert_eq!(
            results,
            [
                Ok(Sentence::Speed(Reading::valid(41))),
                Ok(Sentence::Other),
                Err(Error::Unsupported)
            ]
        );
    }

    #[test]
    fn receiver_reports_first_byte_time_without_treating_it_as_fix_time() {
        let message = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        let mut receiver = Receiver::new(100).unwrap();
        assert_eq!(receiver.push(message[0], Some(100)), Ok(None));
        assert_eq!(receiver.next_deadline(), Ok(Some(200)));
        let mut event = None;
        for &byte in &message[1..] {
            if let Some(value) = receiver.push(byte, Some(199)).unwrap() {
                event = Some(value);
            }
        }
        assert_eq!(
            event,
            Some(ReceiverEvent::Speed {
                reading: Reading::valid(41),
                first_byte_ms: 100,
                last_byte_ms: 199
            })
        );
        let event = event.unwrap();
        assert_eq!(
            event.speed_update(Some(90), 198),
            Some(Timed {
                value: Reading::unavailable(0),
                captured_at_ms: 198,
            })
        );
        assert_eq!(
            event.speed_update(Some(90), 199),
            Some(Timed {
                value: Reading::valid(41),
                captured_at_ms: 90,
            })
        );
        assert_eq!(receiver.next_deadline(), Ok(None));
        assert_eq!(receiver.expire(Some(200)), Ok(None));
    }

    #[test]
    fn receiver_times_out_partial_frames_and_resynchronizes_on_a_new_start() {
        let message = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        let mut receiver = Receiver::new(10).unwrap();
        assert_eq!(receiver.push(b'$', Some(0)), Ok(None));
        assert_eq!(receiver.push(b'G', Some(1)), Ok(None));
        assert_eq!(receiver.expire(Some(9)), Ok(None));
        // The byte both exposes the expired frame and starts the next one.
        assert_eq!(
            receiver.push(b'$', Some(10)),
            Ok(Some(ReceiverEvent::FrameTimeout))
        );
        assert_eq!(receiver.next_deadline(), Ok(Some(20)));
        let mut event = None;
        for &byte in &message[1..] {
            if let Some(value) = receiver.push(byte, Some(11)).unwrap() {
                event = Some(value);
            }
        }
        assert_eq!(
            event,
            Some(ReceiverEvent::Speed {
                reading: Reading::valid(41),
                first_byte_ms: 10,
                last_byte_ms: 11
            })
        );
        assert_eq!(receiver.push(b'$', Some(12)), Ok(None));
        assert_eq!(
            receiver.expire(Some(22)),
            Ok(Some(ReceiverEvent::FrameTimeout))
        );
        assert_eq!(receiver.next_deadline(), Ok(None));
        assert_eq!(receiver.expire(Some(23)), Ok(None));
    }

    #[test]
    fn receiver_reports_interruption_loss_and_latched_clock_failures() {
        assert!(Receiver::new(0).is_none());
        let mut receiver = Receiver::new(10).unwrap();
        assert_eq!(receiver.push(b'$', Some(5)), Ok(None));
        assert_eq!(
            receiver.push(b'$', Some(6)),
            Ok(Some(ReceiverEvent::Rejected(Error::Interrupted)))
        );
        assert_eq!(receiver.next_deadline(), Ok(Some(16)));
        assert_eq!(receiver.input_lost(), ReceiverEvent::InputLost);
        assert_eq!(receiver.next_deadline(), Ok(None));
        assert_eq!(receiver.push(b'G', Some(7)), Ok(None));
        assert_eq!(
            receiver.push(b'$', None),
            Err(ReceiverFault::ClockUnavailable)
        );
        assert_eq!(
            receiver.next_deadline(),
            Err(ReceiverFault::ClockUnavailable)
        );
        assert_eq!(
            receiver.push(b'$', Some(8)),
            Err(ReceiverFault::ClockUnavailable)
        );
        assert_eq!(receiver.input_lost(), ReceiverEvent::InputLost);
        assert_eq!(
            receiver.next_deadline(),
            Err(ReceiverFault::ClockUnavailable)
        );

        let mut receiver = Receiver::new(10).unwrap();
        receiver.push(b'$', Some(10)).unwrap();
        assert_eq!(
            receiver.expire(Some(9)),
            Err(ReceiverFault::ClockWentBackwards)
        );
        assert_eq!(
            receiver.next_deadline(),
            Err(ReceiverFault::ClockWentBackwards)
        );
        let mut receiver = Receiver::new(10).unwrap();
        assert_eq!(
            receiver.push(b'$', Some(u64::MAX - 9)),
            Err(ReceiverFault::DeadlineOverflow)
        );
        assert_eq!(
            receiver.next_deadline(),
            Err(ReceiverFault::DeadlineOverflow)
        );
    }

    #[test]
    fn receiver_other_and_invalid_frames_never_emit_speed() {
        let good_other = b"$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n";
        let mut broken = good_other.to_vec();
        broken[10] ^= 1;
        let mut receiver = Receiver::new(10).unwrap();
        let events: Vec<_> = good_other
            .iter()
            .copied()
            .filter_map(|byte| receiver.push(byte, Some(1)).unwrap())
            .collect();
        assert_eq!(events, [ReceiverEvent::Other]);
        let events: Vec<_> = broken
            .iter()
            .copied()
            .filter_map(|byte| receiver.push(byte, Some(2)).unwrap())
            .collect();
        assert_eq!(events, [ReceiverEvent::Rejected(Error::Checksum)]);
    }

    #[test]
    fn receiver_loss_can_invalidate_a_source_without_confusing_receipt_and_capture() {
        let message = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        let mut receiver = Receiver::new(50).unwrap();
        let mut event = None;
        for &byte in message {
            if let Some(value) = receiver.push(byte, Some(100)).unwrap() {
                event = Some(value);
            }
        }
        let Some(ReceiverEvent::Speed {
            reading,
            first_byte_ms,
            last_byte_ms,
        }) = event
        else {
            panic!("missing speed");
        };
        assert_eq!((first_byte_ms, last_byte_ms), (100, 100));
        // This fixture independently establishes that the measurement was at
        // 90. A physical platform must establish that relationship itself.
        let mut sources = Sources::new(SourceTimeouts::uniform([1_000]));
        sources
            .observe(
                0,
                Update {
                    speed: Some(Timed {
                        value: reading,
                        captured_at_ms: 90,
                    }),
                    ..Update::default()
                },
                Some(100),
            )
            .unwrap();
        let initial = sources.evaluate(Some(100));
        assert_eq!(initial.sample.captured_at_ms.speed, Some(90));
        assert_eq!(initial.next_deadline_ms, Some(1_090));
        let mut trip = Trip::new(1_000);
        trip.observe(100, initial.sample.data.speed).unwrap();
        assert_eq!(receiver.input_lost(), ReceiverEvent::InputLost);
        // The application publishes an unavailable state on loss rather than
        // treating the receipt timestamp as a fresh sensor measurement.
        sources
            .observe(
                0,
                Update {
                    speed: Some(Timed {
                        value: Reading::unavailable(0),
                        captured_at_ms: 200,
                    }),
                    ..Update::default()
                },
                Some(200),
            )
            .unwrap();
        let lost = sources.evaluate(Some(200));
        assert_eq!(lost.sample.data.speed.quality, Quality::Unavailable);
        trip.observe(200, lost.sample.data.speed).unwrap();
        assert_eq!(trip.snapshot().distance_mm, 0);
        assert_eq!(trip.metrics().distance_tenths.quality, Quality::Stale);
    }

    #[test]
    fn loss_of_fix_disables_speed_and_does_not_invent_trip_distance() {
        let mut sources = Sources::new(SourceTimeouts::uniform([2_000]));
        let mut trip = Trip::new(2_000);
        let update = |at, raw: &str| Update {
            speed: Some(Timed {
                value: rmc_speed(raw.as_bytes()).unwrap(),
                captured_at_ms: at,
            }),
            ..Update::default()
        };
        sources
            .observe(0, update(1_000, &rmc("A", "10", "A")), Some(1_000))
            .unwrap();
        trip.observe(1_000, sources.evaluate(Some(1_000)).sample.data.speed)
            .unwrap();
        sources
            .observe(0, update(2_000, &rmc("V", "", "N")), Some(2_000))
            .unwrap();
        let lost = sources.evaluate(Some(2_000));
        assert_eq!(lost.sample.data.speed.quality, Quality::Unavailable);
        trip.observe(2_000, lost.sample.data.speed).unwrap();
        assert_eq!(trip.snapshot().distance_mm, 0);
        sources
            .observe(0, update(3_000, &rmc("A", "10", "A")), Some(3_000))
            .unwrap();
        trip.observe(3_000, sources.evaluate(Some(3_000)).sample.data.speed)
            .unwrap();
        assert_eq!(trip.snapshot().distance_mm, 0);
        assert_eq!(trip.metrics().distance_tenths.quality, Quality::Stale);
    }

    #[test]
    fn rejected_sentence_does_not_refresh_source_and_speed_expires() {
        let mut sources = Sources::new(SourceTimeouts::uniform([2_000]));
        let valid = rmc("A", "10", "A");
        let mut corrupt = valid.as_bytes().to_vec();
        corrupt[10] ^= 1;
        let speed = rmc_speed(valid.as_bytes()).unwrap();
        sources
            .observe(
                0,
                Update {
                    speed: Some(Timed {
                        value: speed,
                        captured_at_ms: 1_000,
                    }),
                    ..Update::default()
                },
                Some(1_000),
            )
            .unwrap();
        let first = sources.evaluate(Some(1_000));
        assert_eq!(first.next_deadline_ms, Some(3_000));
        assert_eq!(rmc_speed(&corrupt), Err(Error::Checksum));
        // The caller declines to publish the corrupt sentence. The earlier
        // reading remains usable only until its original deadline.
        let still_fresh = sources.evaluate(Some(2_000));
        assert_eq!(still_fresh.sample.data.speed, Reading::valid(19));
        assert_eq!(still_fresh.next_deadline_ms, Some(3_000));
        let expired = sources.evaluate(Some(3_000));
        assert_eq!(expired.sample.data.speed.quality, Quality::Unavailable);
    }
}
