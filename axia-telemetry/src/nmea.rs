//! Bounded NMEA RMC ground-speed decoding, independent of any UART or receiver.
//!
//! This implements only GP/GN RMC through the optional NMEA 2.3 mode field.
//! Position and UTC syntax are checked, but their values, course, date and
//! later extensions are not interpreted. A valid
//! checksum and fix status do not prove accuracy, freshness or suitability
//! for a vehicle. The platform owns byte delivery, source selection, loss
//! reporting and trustworthy acquisition timestamps.
use crate::Reading;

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
