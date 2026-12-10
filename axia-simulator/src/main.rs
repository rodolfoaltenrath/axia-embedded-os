mod platform;
mod trip_store;

use axia_hal::Input;
use axia_kernel::Kernel;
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
use std::time::{Duration, Instant};
use trip_store::FileSlots;

struct Simulation {
    start: Instant,
    trip: Trip,
}
impl Simulation {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            trip: Trip::new(3_000),
        }
    }
    fn reset_trip(&mut self) {
        self.trip.reset();
    }
    fn sample_at(&mut self, elapsed_ms: u64, now: chrono::DateTime<Local>) -> Telemetry {
        let seconds = elapsed_ms / 1000;
        let wave = seconds % 80;
        let speed = (60 + if wave < 40 { wave } else { 80 - wave }) as u16;
        let trip = if self.trip.observe(elapsed_ms, Reading::valid(speed)).is_ok() {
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
            speed: Reading::valid(speed),
            rpm: Reading::valid(1600 + speed * 12),
            engine_temp: Reading::valid((85 + seconds % 8) as i16),
            voltage_tenths: Reading::valid((139 + seconds % 5) as u16),
            outside_temp: Reading::valid(24),
            distance_tenths: trip.distance_tenths,
            elapsed_seconds: trip.elapsed_seconds,
            average_tenths: trip.average_tenths,
            day: now.day() as u8,
            month: now.month() as u8,
            year: now.year() as u16,
            hour: now.hour() as u8,
            minute: now.minute() as u8,
            clock_quality: Quality::Valid,
            status: Status::Normal,
        }
    }
}
impl TelemetrySource for Simulation {
    fn sample(&mut self) -> Telemetry {
        let elapsed_ms = self.start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        self.sample_at(elapsed_ms, Local::now())
    }
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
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
    let mut next_sample = Instant::now();
    let mut next_checkpoint = Instant::now() + Duration::from_secs(10);
    let mut swipe = Swipe::default();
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
                Key::R => {
                    simulation.reset_trip();
                    if let Some(store) = &mut store {
                        storage::save(store, simulation.trip.snapshot()).map_err(|error| {
                            format!("falha ao salvar reinício da viagem: {error:?}")
                        })?;
                        next_checkpoint = Instant::now() + Duration::from_secs(10);
                    }
                    next_sample = Instant::now();
                }
                _ => {}
            }
        }
        let mouse_down = platform.presenter.get_mouse_down(MouseButton::Left);
        let position = platform
            .presenter
            .get_mouse_pos(MouseMode::Discard)
            .map(|(x, y)| (x as i32, y as i32));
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
        if Instant::now() >= next_sample {
            next_sample = Instant::now() + Duration::from_secs(1);
            platform.set_telemetry(simulation.sample());
        }
        if Instant::now() >= next_checkpoint {
            if let Some(store) = &mut store {
                storage::save(store, simulation.trip.snapshot())
                    .map_err(|error| format!("falha ao salvar viagem: {error:?}"))?;
            }
            next_checkpoint = Instant::now() + Duration::from_secs(10);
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
}
