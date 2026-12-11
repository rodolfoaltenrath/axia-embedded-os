mod fixtures;
mod platform;
mod trip_store;

use axia_hal::{
    touch::{Axis, TouchMapper},
    Input,
};
use axia_kernel::{timers::Timers, Kernel};
use axia_render::Rect;
use axia_telemetry::{
    trip::{storage, ResumePolicy, Trip, TripMetrics},
    Quality, Reading, Status, Telemetry, TelemetrySource,
};
use axia_ui::Swipe;
use chrono::{Datelike, Local, Timelike};
use minifb::{Key, KeyRepeat, MouseButton, MouseMode, Scale, Window, WindowOptions};
use platform::{gesture_input, DesktopPlatform};
use std::path::PathBuf;
use std::time::Instant;
use trip_store::FileSlots;

struct Simulation {
    start: Instant,
    trip: Trip,
    speed_offline: bool,
    engine_offline: bool,
    clock_offline: bool,
}
impl Simulation {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            trip: Trip::new(3_000),
            speed_offline: false,
            engine_offline: false,
            clock_offline: false,
        }
    }
    fn reset_trip(&mut self) {
        self.trip.reset();
    }
    fn elapsed_ms(&self) -> u64 {
        self.start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
    }
    fn sample_at(&mut self, elapsed_ms: u64, now: chrono::DateTime<Local>) -> Telemetry {
        let seconds = elapsed_ms / 1000;
        let wave = seconds % 80;
        let speed = (60 + if wave < 40 { wave } else { 80 - wave }) as u16;
        let speed_reading = if self.speed_offline {
            Reading::unavailable(speed)
        } else {
            Reading::valid(speed)
        };
        let trip = if self.trip.observe(elapsed_ms, speed_reading).is_ok() {
            self.trip.metrics()
        } else {
            TripMetrics {
                distance_tenths: Reading {
                    value: 0,
                    quality: Quality::Invalid,
                },
                elapsed_seconds: Reading {
                    value: 0,
                    quality: Quality::Invalid,
                },
                average_tenths: Reading {
                    value: 0,
                    quality: Quality::Invalid,
                },
            }
        };
        Telemetry {
            speed: speed_reading,
            rpm: simulated_reading(1600 + speed * 12, self.engine_offline),
            engine_temp: simulated_reading((85 + seconds % 8) as i16, self.engine_offline),
            voltage_tenths: simulated_reading((139 + seconds % 5) as u16, self.engine_offline),
            outside_temp: Reading::valid(24),
            distance_tenths: trip.distance_tenths,
            elapsed_seconds: trip.elapsed_seconds,
            average_tenths: trip.average_tenths,
            day: now.day() as u8,
            month: now.month() as u8,
            year: now.year() as u16,
            hour: now.hour() as u8,
            minute: now.minute() as u8,
            clock_quality: if self.clock_offline {
                Quality::Unavailable
            } else {
                Quality::Valid
            },
            status: if self.engine_offline {
                Status::Unavailable
            } else if self.speed_offline || self.clock_offline {
                Status::Warning
            } else {
                Status::Normal
            },
        }
    }
}
fn simulated_reading<T: Copy>(value: T, offline: bool) -> Reading<T> {
    if offline {
        Reading::unavailable(value)
    } else {
        Reading::valid(value)
    }
}
impl TelemetrySource for Simulation {
    fn sample(&mut self) -> Telemetry {
        self.sample_at(self.elapsed_ms(), Local::now())
    }
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "--export-fixtures") {
        if args.len() != 2 {
            return Err("uso: axia-simulator --export-fixtures diretório".into());
        }
        fixtures::export(std::path::Path::new(&args[1]))?;
        return Ok(());
    }
    let store_path = if let Some(index) = args.iter().position(|arg| arg == "--trip-store") {
        if index + 1 >= args.len() {
            return Err("--trip-store exige um diretório".into());
        }
        args.remove(index);
        Some(PathBuf::from(args.remove(index)))
    } else {
        None
    };
    let viewport = if args.len() == 4 {
        Rect::new(
            args[0].parse()?,
            args[1].parse()?,
            args[2].parse()?,
            args[3].parse()?,
        )
    } else if args.is_empty() {
        Rect::new(0, 0, 480, 272)
    } else {
        return Err("uso: axia-simulator [--trip-store diretório] [x y largura altura]".into());
    };
    if viewport.x < 0
        || viewport.y < 0
        || viewport.w == 0
        || viewport.h == 0
        || viewport.x as u64 + viewport.w as u64 > 480
        || viewport.y as u64 + viewport.h as u64 > 272
    {
        return Err("viewport deve estar dentro de 480 × 272".into());
    }
    let mut simulation = Simulation::new();
    let mut store = store_path.as_deref().map(FileSlots::open).transpose()?;
    if let Some(store) = &mut store {
        if let Some(checkpoint) =
            storage::load(store).map_err(|error| format!("falha ao carregar viagem: {error:?}"))?
        {
            if checkpoint.recovered {
                eprintln!("Viagem recuperada de um checkpoint anterior; um dos registros está corrompido.");
            }
            simulation.trip = Trip::restore(checkpoint.state, 3_000, ResumePolicy::Unknown)
                .map_err(|error| format!("estado de viagem inválido: {error:?}"))?;
            eprintln!("Viagem restaurada; distância, tempo e média estão desatualizados porque o intervalo desligado é desconhecido.");
        }
    }
    let mut window = Window::new(
        "Axia — simulador de telemetria",
        480,
        272,
        WindowOptions {
            resize: false,
            scale: Scale::X2,
            ..WindowOptions::default()
        },
    )?;
    window.set_target_fps(30);
    let mut platform = DesktopPlatform::new(window);
    let mut kernel = Kernel::new(viewport);
    const SAMPLE: usize = 0;
    const CHECKPOINT: usize = 1;
    let mut timers = Timers::<2>::new();
    timers.arm(SAMPLE, 0, Some(1_000)).unwrap();
    timers.arm(CHECKPOINT, 10_000, Some(10_000)).unwrap();
    let mut swipe = Swipe::default();
    let pointer_map = TouchMapper::new(
        Axis { start: 0, end: 479 },
        Axis { start: 0, end: 271 },
        Rect::new(0, 0, 480, 272),
        false,
    )
    .expect("calibração da janela válida");
    let mut mouse_was_down = false;
    while platform.presenter.is_open() && !platform.presenter.is_key_down(Key::Escape) {
        for key in platform.presenter.get_keys_pressed(KeyRepeat::No) {
            match key {
                Key::Right => platform.push(Input::Next)?,
                Key::Left => platform.push(Input::Previous)?,
                Key::Key1 => platform.push(Input::Home)?,
                Key::Key2 => platform.push(Input::Engine)?,
                Key::Key3 => platform.push(Input::Trip)?,
                Key::Home => platform.push(Input::Home)?,
                Key::N => platform.push(Input::ToggleTheme)?,
                Key::D => {
                    let d = kernel.diagnostics();
                    eprintln!("Axia: iterações={}, entradas={}, limite de entradas={}, amostras={}, renderizações={}, apresentações={}, falhas de apresentação={}, esperas={}, falhas de espera={}",
                        d.iterations, d.inputs, d.input_limit_hits, d.telemetry_samples, d.renders,
                        d.presentations, d.presentation_errors, d.wait_calls, d.wait_errors);
                }
                Key::V => {
                    simulation.speed_offline = !simulation.speed_offline;
                    timers
                        .arm(SAMPLE, simulation.elapsed_ms(), Some(1_000))
                        .unwrap();
                }
                Key::M => {
                    simulation.engine_offline = !simulation.engine_offline;
                    timers
                        .arm(SAMPLE, simulation.elapsed_ms(), Some(1_000))
                        .unwrap();
                }
                Key::C => {
                    simulation.clock_offline = !simulation.clock_offline;
                    timers
                        .arm(SAMPLE, simulation.elapsed_ms(), Some(1_000))
                        .unwrap();
                }
                Key::R => {
                    simulation.reset_trip();
                    if let Some(store) = &mut store {
                        storage::save(store, simulation.trip.snapshot()).map_err(|error| {
                            format!("falha ao salvar reinício da viagem: {error:?}")
                        })?;
                        let deadline = simulation
                            .elapsed_ms()
                            .checked_add(10_000)
                            .ok_or("relógio do simulador esgotado")?;
                        timers.arm(CHECKPOINT, deadline, Some(10_000)).unwrap();
                    }
                    timers
                        .arm(SAMPLE, simulation.elapsed_ms(), Some(1_000))
                        .unwrap();
                }
                _ => {}
            }
        }
        let mouse_down = platform.presenter.get_mouse_down(MouseButton::Left);
        let position = platform
            .presenter
            .get_mouse_pos(MouseMode::Discard)
            .and_then(|(x, y)| pointer_map.map(x as i32, y as i32));
        if mouse_down && !mouse_was_down {
            if let Some((x, y)) = position {
                swipe.begin(viewport, x, y);
            }
        } else if !mouse_down && mouse_was_down {
            if let Some((x, y)) = position {
                if let Some(event) = swipe.end(viewport, x, y) {
                    platform.push(gesture_input(event))?;
                }
            } else {
                swipe.cancel();
            }
        }
        mouse_was_down = mouse_down;
        // Bound work per frame even if a callback takes longer than its period.
        for _ in 0..2 {
            let Some(expired) = timers
                .poll(simulation.elapsed_ms())
                .map_err(|error| format!("falha no relógio do simulador: {error:?}"))?
            else {
                break;
            };
            if !expired.rescheduled {
                return Err("relógio do simulador esgotado".into());
            }
            match expired.slot {
                SAMPLE => platform.set_telemetry(simulation.sample()),
                CHECKPOINT => {
                    if let Some(store) = &mut store {
                        storage::save(store, simulation.trip.snapshot())
                            .map_err(|error| format!("falha ao salvar viagem: {error:?}"))?;
                    }
                }
                _ => unreachable!(),
            }
        }
        loop {
            let iteration = kernel.run_once(&mut platform)?;
            if !iteration.presented {
                // The host still needs its event pump even when the renderer is idle.
                platform.presenter.update();
            }
            if !iteration.more_input_possible {
                break;
            }
        }
    }
    if let Some(store) = &mut store {
        storage::save(store, simulation.trip.snapshot())
            .map_err(|error| format!("falha ao salvar viagem ao fechar: {error:?}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn simulated_trip_accumulates_and_resets() {
        let mut simulation = Simulation::new();
        let now = Local::now();
        let first = simulation.sample_at(0, now);
        assert_eq!(first.distance_tenths, Reading::valid(0));
        assert_eq!(first.average_tenths.quality, Quality::Unavailable);
        for second in 1..=60 {
            simulation.sample_at(second * 1000, now);
        }
        let trip = simulation.sample_at(60_000, now);
        assert_eq!(trip.elapsed_seconds, Reading::valid(60));
        assert!(trip.distance_tenths.value > 0);
        assert_eq!(trip.distance_tenths.quality, Quality::Valid);
        assert!(trip.average_tenths.value > 0);
        simulation.reset_trip();
        let reset = simulation.sample_at(61_000, now);
        assert_eq!(reset.distance_tenths, Reading::valid(0));
        assert_eq!(reset.elapsed_seconds, Reading::valid(0));
        assert_eq!(reset.average_tenths.quality, Quality::Unavailable);
    }
    #[test]
    fn speed_outage_does_not_invent_distance_and_restoration_requires_reset() {
        let mut simulation = Simulation::new();
        let now = Local::now();
        simulation.sample_at(0, now);
        simulation.sample_at(1000, now);
        let before = simulation.trip.snapshot().distance_mm;
        simulation.speed_offline = true;
        let offline = simulation.sample_at(2000, now);
        assert_eq!(offline.speed.quality, Quality::Unavailable);
        assert_eq!(offline.rpm.quality, Quality::Valid);
        assert_eq!(offline.status, Status::Warning);
        assert_eq!(offline.distance_tenths.quality, Quality::Stale);
        assert_eq!(offline.elapsed_seconds, Reading::valid(2));
        simulation.sample_at(3000, now);
        simulation.speed_offline = false;
        let resumed = simulation.sample_at(4000, now);
        assert_eq!(resumed.speed.quality, Quality::Valid);
        assert_eq!(simulation.trip.snapshot().distance_mm, before);
        assert_eq!(resumed.average_tenths.quality, Quality::Stale);
        simulation.reset_trip();
        assert_eq!(
            simulation.sample_at(5000, now).distance_tenths,
            Reading::valid(0)
        );
    }

    #[test]
    fn same_timestamp_speed_outage_cannot_invent_trip_distance() {
        let mut simulation = Simulation::new();
        let now = Local::now();
        simulation.sample_at(0, now);
        simulation.sample_at(1_000, now);
        let distance = simulation.trip.snapshot().distance_mm;
        simulation.speed_offline = true;
        let conflicting = simulation.sample_at(1_000, now);
        assert_eq!(conflicting.distance_tenths.quality, Quality::Invalid);
        simulation.speed_offline = false;
        let recovered = simulation.sample_at(2_000, now);
        assert_eq!(simulation.trip.snapshot().distance_mm, distance);
        assert_eq!(recovered.distance_tenths.quality, Quality::Stale);
        assert_eq!(recovered.elapsed_seconds, Reading::valid(2));
    }

    #[test]
    fn simulated_engine_and_clock_failures_are_independent_and_recoverable() {
        let mut simulation = Simulation::new();
        let now = Local::now();
        simulation.sample_at(0, now);
        simulation.engine_offline = true;
        let engine = simulation.sample_at(1000, now);
        assert_eq!(engine.speed.quality, Quality::Valid);
        assert_eq!(engine.rpm.quality, Quality::Unavailable);
        assert_eq!(engine.engine_temp.quality, Quality::Unavailable);
        assert_eq!(engine.voltage_tenths.quality, Quality::Unavailable);
        assert_eq!(engine.status, Status::Unavailable);
        assert_eq!(engine.clock_quality, Quality::Valid);
        simulation.clock_offline = true;
        simulation.engine_offline = false;
        let clock = simulation.sample_at(2000, now);
        assert_eq!(clock.rpm.quality, Quality::Valid);
        assert_eq!(clock.status, Status::Warning);
        assert_eq!(clock.clock_quality, Quality::Unavailable);
        assert_eq!(clock.distance_tenths.quality, Quality::Valid);
        simulation.clock_offline = false;
        assert_eq!(
            simulation.sample_at(3000, now).clock_quality,
            Quality::Valid
        );
    }

    #[test]
    fn calibrated_pointer_drives_swipe_in_viewport_coordinates() {
        let mapper = TouchMapper::new(
            Axis {
                start: 4000,
                end: 0,
            },
            Axis {
                start: 0,
                end: 2000,
            },
            Rect::new(0, 0, 480, 272),
            false,
        )
        .unwrap();
        let mut swipe = Swipe::default();
        let viewport = Rect::new(0, 0, 480, 272);
        let (x, y) = mapper.map(1000, 1000).unwrap();
        swipe.begin(viewport, x, y);
        let (x, y) = mapper.map(3000, 1000).unwrap();
        assert!(matches!(
            swipe.end(viewport, x, y),
            Some(axia_ui::Event::Next)
        ));
        assert_eq!(mapper.map(4001, 1000), None);
    }
}
