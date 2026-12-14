//! Long accelerated run of the portable stack in logical time: wrapping
//! counter, failing sources, user input, presentation errors and trip
//! accumulation. It does not measure real time, memory leaks or hardware.
use axia_hal::clock::CounterClock;
use axia_hal::{Input, Platform};
use axia_kernel::boot_history::{History, RECORD_SIZE};
use axia_kernel::presentation::RetryDelay;
use axia_kernel::timers::Timers;
use axia_kernel::{ClockStatus, Kernel};
use axia_render::{Framebuffer, PixelFormat, Rect};
use axia_telemetry::aggregate::{Timed, Update};
use axia_telemetry::sources::{SourceTimeouts, Sources};
use axia_telemetry::trip::Trip;
use axia_telemetry::{Quality, Reading, Sample, Status};

const WIDTH: usize = 480;
const HEIGHT: usize = 272;
const STRIDE: usize = WIDTH * 2;

struct Random(u64);
impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) % limit
    }
}

/// `pixels` is the retained framebuffer; `screen` receives only presented
/// regions, like a display updated partially.
struct Board {
    pixels: Vec<u8>,
    screen: Vec<u8>,
    now: u64,
    input: Option<Input>,
    sample: Option<Sample>,
    fail_present: bool,
}
impl Platform for Board {
    type PresentError = ();
    fn poll_input(&mut self) -> Option<Input> {
        self.input.take()
    }
    fn take_telemetry(&mut self) -> Option<Sample> {
        self.sample.take()
    }
    fn monotonic_ms(&mut self) -> Option<u64> {
        Some(self.now)
    }
    fn framebuffer(&mut self) -> Framebuffer<'_> {
        Framebuffer::new(
            &mut self.pixels,
            WIDTH as u32,
            HEIGHT as u32,
            STRIDE,
            PixelFormat::Rgb565,
        )
        .unwrap()
    }
    fn present(&mut self) -> Result<(), ()> {
        self.present_damage(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32))
    }
    fn present_damage(&mut self, damage: Rect) -> Result<(), ()> {
        let area = damage.intersect(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32));
        for y in area.y as usize..area.y as usize + area.h as usize {
            let start = y * STRIDE + area.x as usize * 2;
            let end = start + area.w as usize * 2;
            self.screen[start..end].copy_from_slice(&self.pixels[start..end]);
            if self.fail_present {
                return Err(());
            }
        }
        if self.fail_present {
            Err(())
        } else {
            Ok(())
        }
    }
}

#[test]
fn days_of_logical_operation_keep_time_display_and_trip_consistent() {
    const FREQUENCY: u32 = 1_000_000;
    const MAX_GAP: u64 = 2_000;
    const TIMEOUT: u64 = 1_500;
    let mut random = Random(0x41_58_49_41);
    let mut counter = u32::MAX - 5_000;
    let mut elapsed_ticks = 0u64;
    let mut wraps = 0;
    let mut clock = CounterClock::new(32, FREQUENCY, 2_000_000_000).unwrap();
    clock.sample(counter).unwrap();

    let mut board = Board {
        pixels: vec![0; STRIDE * HEIGHT],
        screen: vec![0x5a; STRIDE * HEIGHT],
        now: 0,
        input: None,
        sample: None,
        fail_present: false,
    };
    let mut kernel = Kernel::with_telemetry_timeout(Rect::new(0, 41, 480, 190), TIMEOUT);
    let mut sources = Sources::new(SourceTimeouts::uniform([TIMEOUT, TIMEOUT]));
    let mut trip = Trip::new(MAX_GAP);
    let mut timers: Timers<1> = Timers::new();
    timers.arm(0, 1_000, Some(1_000)).unwrap();
    let mut periods = 0u64;
    let mut previous_distance = 0;
    let mut previous_elapsed = 0;
    let mut failures = 0;
    let mut presented = 0;
    let mut deferred = 0;
    let mut retry = RetryDelay::new(1_000).unwrap();

    for step in 0..8_000 {
        // Mostly short steps, with occasional silences of up to half an hour.
        let delta_ms = if random.below(50) == 0 {
            random.below(30 * 60 * 1_000)
        } else {
            1 + random.below(900)
        };
        let ticks = delta_ms * u64::from(FREQUENCY) / 1_000 + random.below(1_000);
        elapsed_ticks += ticks;
        let next = counter.wrapping_add(ticks as u32);
        wraps += u32::from(next < counter);
        counter = next;
        let now = clock.sample(counter).unwrap();
        assert_eq!(
            now,
            elapsed_ticks * 1_000 / u64::from(FREQUENCY),
            "step {step}"
        );
        board.now = now;

        // Each speed source is silent part of the time.
        for source in 0..2 {
            if random.below(3) != 0 {
                let update = Update {
                    speed: Some(Timed {
                        value: Reading::valid(random.below(200) as u16),
                        captured_at_ms: now,
                    }),
                    rpm: Some(Timed {
                        value: Reading::valid(random.below(7_000) as u16),
                        captured_at_ms: now,
                    }),
                    status: Some(Timed {
                        value: Status::Normal,
                        captured_at_ms: now,
                    }),
                    ..Update::default()
                };
                sources.observe(source, update, Some(now)).unwrap();
            }
        }
        let evaluation = sources.evaluate(Some(now));
        assert!(!evaluation.clock_error, "step {step}");
        let speed = evaluation.sample.data.speed;
        match evaluation.sample.captured_at_ms.speed {
            Some(captured) => assert!(now - captured < TIMEOUT, "step {step}"),
            None => assert_ne!(speed.quality, Quality::Valid, "step {step}"),
        }
        trip.observe_until(now, speed, evaluation.speed_deadline_ms)
            .unwrap();
        let state = trip.snapshot();
        assert!(state.distance_mm >= previous_distance, "step {step}");
        assert!(state.elapsed_ms >= previous_elapsed, "step {step}");
        // 200 km/h is the fastest speed fed above.
        assert!(
            u128::from(state.distance_mm) * 18 <= u128::from(state.elapsed_ms) * 1_000,
            "step {step}"
        );
        previous_distance = state.distance_mm;
        previous_elapsed = state.elapsed_ms;

        while let Some(expiration) = timers.poll(now).unwrap() {
            periods += 1 + expiration.missed;
        }
        assert_eq!(periods, now / 1_000, "step {step}");

        board.sample = Some(evaluation.sample);
        board.input = match random.below(20) {
            0 => Some(Input::Next),
            1 => Some(Input::Previous),
            2 => Some(Input::ToggleTheme),
            3 => Some(Input::ToggleContrast),
            _ => None,
        };
        board.fail_present = random.below(25) == 0;
        if !retry.ready(Some(now)).unwrap() {
            let iteration = kernel.run_once_deferred(&mut board);
            assert_eq!(iteration.clock_status, ClockStatus::Available);
            assert!(!iteration.presented && kernel.presentation_pending());
            deferred += 1;
            continue;
        }
        match kernel.run_once(&mut board) {
            Ok(iteration) => {
                if iteration.presented {
                    retry.succeeded();
                }
                assert_eq!(iteration.clock_status, ClockStatus::Available);
                presented += u32::from(iteration.presented);
                assert!(
                    board.screen == board.pixels,
                    "step {step}: display differs from the retained frame"
                );
                assert!(
                    iteration
                        .next_telemetry_deadline_ms
                        .is_none_or(|deadline| deadline > now),
                    "step {step}"
                );
            }
            Err(()) => {
                failures += 1;
                retry.failed(Some(now)).unwrap();
            }
        }
    }
    // Guard against a schedule that silently stops exercising the paths.
    assert!(board.now > 24 * 60 * 60 * 1_000, "{}", board.now);
    assert!(wraps > 20, "{wraps}");
    assert!(
        failures > 100 && presented > 3_000 && deferred > 100,
        "{failures} {presented} {deferred}"
    );
}

#[test]
fn every_single_bit_flip_in_a_boot_record_is_rejected() {
    let (first, _) = History::begin(None, 2).unwrap();
    let (second, _) = History::begin(Some(first), 2).unwrap();
    let record: [u8; RECORD_SIZE] = second.encode().unwrap();
    assert_eq!(History::decode(&record), Ok(second));
    for bit in 0..RECORD_SIZE * 8 {
        let mut damaged = record;
        damaged[bit / 8] ^= 1 << (bit % 8);
        assert!(History::decode(&damaged).is_err(), "bit {bit}");
    }
}
