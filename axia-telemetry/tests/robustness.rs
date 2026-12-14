//! Deterministic adversarial inputs for the decoders and a model check of the
//! trip accumulator. Seeds are fixed so a failure can be reproduced.
use axia_telemetry::nmea::{self, Receiver, ReceiverEvent};
use axia_telemetry::trip::storage::{self, Slots, RECORD_SIZE};
use axia_telemetry::trip::{ResumePolicy, Trip, TripError, TripState};
use axia_telemetry::{Quality, Reading};

/// xorshift64*: enough to vary test inputs, not a source of real randomness.
struct Random(u64);
impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }
}

fn sentence(knots: &str) -> Vec<u8> {
    let payload = format!("GPRMC,123519,A,4807.038,N,01131.000,E,{knots},084.4,230394,003.1,W");
    let checksum = payload.bytes().fold(0, |sum, byte| sum ^ byte);
    format!("${payload}*{checksum:02X}\r\n").into_bytes()
}

#[test]
fn no_single_byte_substitution_changes_a_decoded_speed() {
    let original = sentence("022.4");
    let expected = nmea::rmc_speed(&original).unwrap();
    assert_eq!(expected, Reading::valid(41));
    for index in 0..original.len() {
        for byte in 0..=u8::MAX {
            let mut changed = original.clone();
            changed[index] = byte;
            // Hex digits of the checksum may change case; everything else
            // must be rejected rather than decoded as another value.
            if let Ok(speed) = nmea::rmc_speed(&changed) {
                assert_eq!(speed, expected, "byte {index} = {byte:#04x}");
                assert!(
                    changed.eq_ignore_ascii_case(&original),
                    "byte {index} = {byte:#04x}"
                );
            }
        }
    }
}

#[test]
fn receiver_survives_noisy_streams_and_resynchronizes() {
    let intact = sentence("022.4");
    for seed in 1..=64 {
        let mut random = Random(seed);
        let mut receiver = Receiver::new(1_000).unwrap();
        let mut now = 0;
        let mut injected = 0;
        let mut decoded = 0;
        for _ in 0..200 {
            let chunk: Vec<u8> = match random.below(5) {
                0 => (0..random.below(120))
                    .map(|_| random.next() as u8)
                    .collect(),
                1 => intact[..random.below(intact.len() as u64) as usize].to_vec(),
                2 => {
                    let mut damaged = intact.clone();
                    let index = 1 + random.below(damaged.len() as u64 - 6) as usize;
                    damaged[index] ^= 1;
                    damaged
                }
                3 => vec![b'$'; random.below(100) as usize],
                _ => {
                    injected += 1;
                    intact.clone()
                }
            };
            let is_intact = chunk == intact;
            let before = decoded;
            for byte in chunk {
                now += random.below(3);
                if let Some(ReceiverEvent::Speed { reading, .. }) =
                    receiver.push(byte, Some(now)).unwrap()
                {
                    if reading.quality == Quality::Valid {
                        assert_eq!(reading.value, 41, "seed {seed}");
                        decoded += 1;
                    }
                }
            }
            // A complete sentence after any noise is delivered exactly once.
            if is_intact {
                assert_eq!(decoded, before + 1, "seed {seed}");
            }
        }
        assert!(decoded >= injected, "seed {seed}");
    }
}

#[derive(Clone)]
struct Memory([[u8; RECORD_SIZE]; 2]);
impl Slots for Memory {
    type Error = ();
    fn read(&mut self, slot: usize, data: &mut [u8; RECORD_SIZE]) -> Result<(), ()> {
        *data = self.0[slot];
        Ok(())
    }
    fn write(&mut self, slot: usize, data: &[u8; RECORD_SIZE]) -> Result<(), ()> {
        self.0[slot] = *data;
        Ok(())
    }
    fn sync(&mut self) -> Result<(), ()> {
        Ok(())
    }
}

#[test]
fn every_single_bit_flip_in_a_checkpoint_fails_closed() {
    let mut trip = Trip::new(60_000);
    trip.observe(0, Reading::valid(60)).unwrap();
    trip.observe(60_000, Reading::valid(60)).unwrap();
    let older = trip.snapshot();
    let mut store = Memory([[0xff; RECORD_SIZE]; 2]);
    storage::save(&mut store, older).unwrap();
    trip.observe(120_000, Reading::valid(60)).unwrap();
    storage::save(&mut store, trip.snapshot()).unwrap();

    for bit in 0..RECORD_SIZE * 8 {
        let mut damaged = store.clone();
        damaged.0[1][bit / 8] ^= 1 << (bit % 8);
        match storage::load(&mut damaged) {
            // The older slot is used and the loss of redundancy is reported.
            Ok(Some(checkpoint)) => {
                assert_eq!(checkpoint.state, older, "bit {bit}");
                assert!(checkpoint.recovered, "bit {bit}");
            }
            // A damaged version byte must not be silently discarded.
            Err(storage::Error::UnsupportedVersion) => {
                assert_eq!(bit / 8, 4, "bit {bit}")
            }
            other => panic!("bit {bit}: {other:?}"),
        }
    }
}

/// The documented rules restated over an exact accumulator in 1/18 mm, so the
/// split millimetre and remainder arithmetic is checked independently.
#[derive(Clone, Copy, Default)]
struct Model {
    anchor: Option<(u64, Option<u16>, Option<u64>)>,
    started: bool,
    elapsed: u64,
    distance_18: u128,
    incomplete: bool,
    elapsed_incomplete: bool,
    faulted: bool,
}
impl Model {
    fn discontinuity(&mut self) {
        self.anchor = None;
        self.faulted = false;
        if self.started {
            self.incomplete = true;
            self.elapsed_incomplete = true;
        }
    }
    fn observe(
        &mut self,
        now: u64,
        speed: Option<u16>,
        deadline: Option<u64>,
        max_gap: u64,
    ) -> Result<(), TripError> {
        let expired = speed.is_some() && deadline.is_some_and(|deadline| now >= deadline);
        let speed = if expired { None } else { speed };
        let deadline = speed.and(deadline);
        let rejected = if expired {
            Err(TripError::InvalidSpeedDeadline)
        } else {
            Ok(())
        };
        if self.faulted {
            return Err(TripError::ClockWentBackwards);
        }
        let Some((then, previous, valid_until)) = self.anchor else {
            self.anchor = Some((now, speed, deadline));
            if speed.is_some() {
                self.started = true;
            } else if self.started {
                self.incomplete = true;
            }
            return rejected;
        };
        if now < then {
            self.discontinuity();
            self.faulted = true;
            return Err(TripError::ClockWentBackwards);
        }
        if now == then {
            if previous == speed {
                let earliest = [valid_until, deadline].into_iter().flatten().min();
                self.anchor = Some((then, previous, earliest));
                return rejected;
            }
            self.incomplete |= self.started;
            self.anchor = Some((then, None, None));
            return rejected.and(Err(TripError::ConflictingSample));
        }
        let previous = previous.filter(|_| valid_until.is_none_or(|until| now <= until));
        if !self.started {
            self.started = speed.is_some();
        } else {
            self.elapsed += now - then;
            match (previous, speed) {
                (Some(previous), Some(_)) if now - then <= max_gap => {
                    self.distance_18 += u128::from(previous) * 5 * u128::from(now - then);
                }
                _ => self.incomplete = true,
            }
        }
        self.anchor = Some((now, speed, deadline));
        rejected
    }
    fn state(&self) -> TripState {
        TripState {
            elapsed_ms: self.elapsed,
            distance_mm: u64::try_from(self.distance_18 / 18).unwrap(),
            remainder: (self.distance_18 % 18) as u8,
            started: self.started,
            complete: !self.incomplete,
            elapsed_complete: !self.elapsed_incomplete,
        }
    }
}

#[test]
fn trip_matches_the_model_through_faults_resets_and_restarts() {
    const MAX_GAP: u64 = 5_000;
    for seed in 1..=300 {
        let mut random = Random(seed);
        let mut trip = Trip::new(MAX_GAP);
        let mut model = Model::default();
        let mut store = Memory([[0xff; RECORD_SIZE]; 2]);
        let mut now = 0u64;
        for step in 0..1_000 {
            let context = format!("seed {seed}, step {step}");
            match random.below(40) {
                0 => {
                    trip.reset();
                    model = Model::default();
                }
                1 => {
                    trip.mark_clock_discontinuity();
                    model.discontinuity();
                    now = random.below(1_000);
                }
                2 => {
                    storage::save(&mut store, trip.snapshot()).expect(&context);
                    let checkpoint = storage::load(&mut store).unwrap().unwrap();
                    let unknown = random.below(2) == 0;
                    let policy = if unknown {
                        ResumePolicy::Unknown
                    } else {
                        ResumePolicy::Continuous
                    };
                    trip = Trip::restore(checkpoint.state, MAX_GAP, policy).expect(&context);
                    model.anchor = None;
                    model.faulted = false;
                    if unknown && model.started {
                        model.incomplete = true;
                        model.elapsed_incomplete = true;
                    }
                }
                _ => {
                    now = match random.below(20) {
                        0 => now,
                        1 => now.saturating_sub(random.below(3_000)),
                        2 => now + MAX_GAP,
                        3 => now + MAX_GAP + 1,
                        _ => now + random.below(1_500),
                    };
                    let speed = (random.below(8) != 0).then(|| random.below(260) as u16);
                    let deadline = (random.below(3) == 0)
                        .then(|| (now + random.below(2_000)).saturating_sub(100));
                    let reading = speed.map_or(Reading::unavailable(0), Reading::valid);
                    assert_eq!(
                        trip.observe_until(now, reading, deadline),
                        model.observe(now, speed, deadline, MAX_GAP),
                        "{context}"
                    );
                }
            }
            assert_eq!(trip.snapshot(), model.state(), "{context}");
        }
    }
}
