mod appearance_persistence;
mod calibration;
mod fixtures;
mod input_file;
mod nmea_replay;
mod persistence;
mod platform;
mod trip_store;
mod virtual_platform;

use appearance_persistence::AppearancePersistence;
use axia_hal::{
    touch::{AffineTouchMapper, Axis, TouchMapper},
    Input, Platform,
};
use axia_kernel::{
    presentation::RetryDelay, timers::Timers, Iteration, Kernel,
    RetryIterationError as SimulatorIterationError,
};
use axia_render::Rect;
use axia_telemetry::{
    aggregate::Timed,
    arbitrate::{Error as SelectorError, Selection, Selector, SourceState},
    trip::{storage, ResumePolicy, Trip, TripMetrics},
    validation::{Bounds, RateError, SpeedRateLimit},
    Quality, Reading, Sample, Status, Telemetry,
};
use axia_ui::{Appearance, PointerGesture, Theme};
use chrono::{Datelike, Local, Timelike};
use minifb::{Key, KeyRepeat, MouseButton, MouseMode, Scale, Window, WindowOptions};
use persistence::Persistence;
use platform::{gesture_input, DesktopPlatform, FaultInjectingPresenter};
use std::path::PathBuf;
use trip_store::FileSlots;
use virtual_platform::VirtualPlatform;

enum PointerMap {
    Linear(TouchMapper),
    Affine(AffineTouchMapper),
}
impl PointerMap {
    fn map(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        match self {
            Self::Linear(mapper) => mapper.map(x, y),
            Self::Affine(mapper) => mapper.map(x, y),
        }
    }

    /// Validate window coordinates before float-to-integer conversion: Rust
    /// casts NaN to zero and saturates infinities, neither of which is a real
    /// pointer position. Fractional positions inside the window use the
    /// containing pixel, matching the previous conversion for valid inputs.
    fn map_mouse(&self, x: f32, y: f32) -> Option<(i32, i32)> {
        if !(0.0..platform::WIDTH as f32).contains(&x)
            || !(0.0..platform::HEIGHT as f32).contains(&y)
        {
            return None;
        }
        self.map(x as i32, y as i32)
    }
}

/// Preview a smaller visible region within the user-specified viewport.
struct ViewportPreview {
    base: Rect,
    inset: bool,
}
impl ViewportPreview {
    fn new(base: Rect) -> Self {
        Self { base, inset: false }
    }
    fn current(&self) -> Rect {
        if !self.inset {
            return self.base;
        }
        // The CLI has already checked that base lies within the window.
        let dx = self.base.w / 10;
        let dy = self.base.h / 10;
        Rect::new(
            self.base.x + dx as i32,
            self.base.y + dy as i32,
            self.base.w - 2 * dx,
            self.base.h - 2 * dy,
        )
    }
    fn toggle(&mut self) -> Rect {
        self.inset = !self.inset;
        self.current()
    }
}

struct Simulation {
    trip: Trip,
    replay: Option<nmea_replay::Replay>,
    timed_replay: Option<nmea_replay::TimedReplay>,
    replay_latency_ms: u64,
    speed_sources: Selector<u16, 2>,
    primary_speed_rate: Option<SpeedRateLimit>,
    last_speed_sources: [Option<Timed<Reading<u16>>>; 2],
    selected_speed_source: Option<usize>,
    selected_speed_at_ms: Option<u64>,
    speed_conflict_ms: Option<u64>,
    speed_offline: bool,
    speed_out_of_range: bool,
    backup_enabled: bool,
    engine_offline: bool,
    clock_offline: bool,
}
impl Simulation {
    fn new() -> Self {
        Self {
            trip: Trip::new(3_000),
            replay: None,
            timed_replay: None,
            replay_latency_ms: 0,
            speed_sources: Selector::new([3_000, 3_000]),
            primary_speed_rate: None,
            last_speed_sources: [None; 2],
            selected_speed_source: None,
            selected_speed_at_ms: None,
            speed_conflict_ms: None,
            speed_offline: false,
            speed_out_of_range: false,
            backup_enabled: false,
            engine_offline: false,
            clock_offline: false,
        }
    }
    fn reset_trip(&mut self) {
        self.trip.reset();
    }
    fn interrupt_trip_clock(&mut self) {
        self.trip.mark_clock_discontinuity();
    }
    fn has_replay(&self) -> bool {
        self.replay.is_some() || self.timed_replay.is_some()
    }
    fn timed_replay_due(&self, now_ms: u64) -> bool {
        self.timed_replay
            .as_ref()
            .and_then(|replay| replay.next_deadline())
            .is_some_and(|deadline| deadline <= now_ms)
    }
    #[cfg(test)]
    fn sample_at(&mut self, elapsed_ms: u64, now: chrono::DateTime<Local>) -> Telemetry {
        self.sample_at_with_replay(elapsed_ms, now, true)
    }
    fn sample_at_with_replay(
        &mut self,
        elapsed_ms: u64,
        now: chrono::DateTime<Local>,
        advance_replay: bool,
    ) -> Telemetry {
        let seconds = elapsed_ms / 1000;
        let wave = seconds % 80;
        let speed = (60 + if wave < 40 { wave } else { 80 - wave }) as u16;
        // Demonstration values only; this does not define a vehicle limit.
        let simulated_bounds = Bounds::new(0, 200).unwrap();
        let primary = if let Some(replay) = &mut self.timed_replay {
            if advance_replay {
                replay.next_due(elapsed_ms).and_then(|(event, received)| {
                    event.speed_update_at(received, elapsed_ms, self.replay_latency_ms)
                })
            } else {
                None
            }
        } else {
            match &mut self.replay {
                None => Some(Timed {
                    value: Reading::valid(speed),
                    captured_at_ms: elapsed_ms,
                }),
                Some(replay) if advance_replay => replay
                    .next_event()
                    .speed_update(elapsed_ms, self.replay_latency_ms),
                Some(_) => None,
            }
        };
        let primary = if self.speed_offline {
            Some(Timed {
                value: Reading::unavailable(if self.speed_out_of_range {
                    500
                } else {
                    primary.map_or(0, |reading| reading.value.value)
                }),
                captured_at_ms: elapsed_ms,
            })
        } else if self.speed_out_of_range {
            Some(Timed {
                value: Reading::valid(500),
                captured_at_ms: elapsed_ms,
            })
        } else {
            primary
        };
        let primary = primary
            .map(|reading| Timed {
                value: simulated_bounds.check(reading.value),
                ..reading
            })
            .map(|reading| {
                if let Some(limit) = &mut self.primary_speed_rate {
                    match limit.apply(reading, elapsed_ms) {
                        Ok(filtered) => filtered,
                        // The selector rejects the older capture without replacing
                        // a newer value; the filter has not changed its baseline.
                        Err(RateError::OldCapture) => reading,
                        Err(_) => Timed {
                            value: Reading {
                                value: reading.value.value,
                                quality: Quality::Invalid,
                            },
                            captured_at_ms: elapsed_ms,
                        },
                    }
                } else {
                    reading
                }
            });
        let source_values = [
            primary,
            Some(Timed {
                value: simulated_bounds.check(simulated_reading(speed, !self.backup_enabled)),
                captured_at_ms: elapsed_ms,
            }),
        ];
        let mut accepted = true;
        for (source, reading) in source_values.into_iter().enumerate() {
            let Some(reading) = reading else { continue };
            if self.last_speed_sources[source] == Some(reading) {
                continue;
            }
            match self
                .speed_sources
                .observe(source, reading, Some(elapsed_ms))
            {
                Ok(()) => self.last_speed_sources[source] = Some(reading),
                // A delayed older capture cannot change the source or hide a
                // newer backup; it also must not refresh the old reading.
                Err(SelectorError::OldOrDuplicateCapture) => {}
                Err(_) => {
                    // Conflicts and clock failures must invalidate selection.
                    accepted = false;
                }
            }
        }
        if !accepted {
            self.speed_conflict_ms = Some(
                self.speed_conflict_ms
                    .map_or(elapsed_ms, |old| old.max(elapsed_ms)),
            );
        }
        if self
            .speed_conflict_ms
            .is_some_and(|conflict| elapsed_ms <= conflict)
        {
            accepted = false;
        } else {
            self.speed_conflict_ms = None;
        }
        let selected = accepted
            .then(|| self.speed_sources.select(Some(elapsed_ms)))
            .and_then(Result::ok);
        let (speed_reading, speed_deadline) = match selected {
            Some(Selection::Reading {
                source,
                reading,
                deadline_ms,
            }) => {
                self.selected_speed_source = Some(source);
                self.selected_speed_at_ms = Some(reading.captured_at_ms);
                (reading.value, deadline_ms)
            }
            _ => {
                self.selected_speed_source = None;
                self.selected_speed_at_ms = None;
                (Reading::unavailable(speed), None)
            }
        };
        let trip = if self
            .trip
            .observe_until(elapsed_ms, speed_reading, speed_deadline)
            .is_ok()
        {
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
            } else if self.speed_offline
                || self.speed_out_of_range
                || self.clock_offline
                || (self.has_replay() && self.selected_speed_source != Some(0))
            {
                Status::Warning
            } else {
                Status::Normal
            },
        }
    }

    #[cfg(test)]
    fn sample_with_capture_at(&mut self, elapsed_ms: u64, now: chrono::DateTime<Local>) -> Sample {
        self.sample_with_capture_and_replay(elapsed_ms, now, true)
    }
    fn sample_with_capture_and_replay(
        &mut self,
        elapsed_ms: u64,
        now: chrono::DateTime<Local>,
        advance_replay: bool,
    ) -> Sample {
        let data = self.sample_at_with_replay(elapsed_ms, now, advance_replay);
        let mut sample = Sample::uniform(data, Some(elapsed_ms));
        sample.captured_at_ms.speed = self.selected_speed_at_ms;
        sample
    }
}
fn simulated_reading<T: Copy>(value: T, offline: bool) -> Reading<T> {
    if offline {
        Reading::unavailable(value)
    } else {
        Reading::valid(value)
    }
}

fn take_appearance_options(args: &mut Vec<String>) -> Result<Appearance, &'static str> {
    let mut appearance = Appearance::default();
    let mut night_seen = false;
    let mut contrast_seen = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--night" if !night_seen => {
                appearance.theme = Theme::Night;
                night_seen = true;
                args.remove(index);
            }
            "--high-contrast" if !contrast_seen => {
                appearance.high_contrast = true;
                contrast_seen = true;
                args.remove(index);
            }
            "--night" | "--high-contrast" => return Err("opção de aparência repetida"),
            _ => index += 1,
        }
    }
    Ok(appearance)
}

fn take_replay_interval(args: &mut Vec<String>, has_replay: bool) -> Result<u64, &'static str> {
    let Some(index) = args.iter().position(|arg| arg == "--nmea-interval-ms") else {
        return Ok(1_000);
    };
    if !has_replay {
        return Err("--nmea-interval-ms exige --nmea-replay");
    }
    if index + 1 >= args.len() {
        return Err("--nmea-interval-ms exige um valor entre 50 e 60000");
    }
    args.remove(index);
    let value: u64 = args
        .remove(index)
        .parse()
        .map_err(|_| "intervalo NMEA inválido")?;
    if !(50..=60_000).contains(&value) {
        return Err("intervalo NMEA deve estar entre 50 e 60000 ms");
    }
    if args.iter().any(|arg| arg == "--nmea-interval-ms") {
        return Err("--nmea-interval-ms informado mais de uma vez");
    }
    Ok(value)
}

fn take_replay_latency(args: &mut Vec<String>, has_replay: bool) -> Result<u64, &'static str> {
    let Some(index) = args.iter().position(|arg| arg == "--nmea-latency-ms") else {
        return Ok(0);
    };
    if !has_replay {
        return Err("--nmea-latency-ms exige --nmea-replay ou --nmea-timed-replay");
    }
    if index + 1 >= args.len() {
        return Err("--nmea-latency-ms exige um valor entre 0 e 60000");
    }
    args.remove(index);
    let value: u64 = args
        .remove(index)
        .parse()
        .map_err(|_| "atraso NMEA inválido")?;
    if value > 60_000 {
        return Err("atraso NMEA deve estar entre 0 e 60000 ms");
    }
    if args.iter().any(|arg| arg == "--nmea-latency-ms") {
        return Err("--nmea-latency-ms informado mais de uma vez");
    }
    Ok(value)
}

/// Explicit host-only journal operations; no fatal handler or device driver.
fn fault_journal_command(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    use axia_kernel::fault_record::{journal, FaultRecord};
    let usage = "uso: axia-simulator --fault-journal diretório inspect|clear|import arquivo|record código contexto0 contexto1 contexto2 contexto3";
    if args.len() < 3 {
        return Err(usage.into());
    }
    let mut retained = None;
    let record = match args[2].as_str() {
        "inspect" | "clear" if args.len() == 3 => None,
        "import" if args.len() == 4 => {
            use std::io::Read;
            let mut bytes = Vec::new();
            input_file::open(std::path::Path::new(&args[3]))?
                .take((axia_kernel::fault_record::RECORD_SIZE + 1) as u64)
                .read_to_end(&mut bytes)?;
            let bytes: [u8; axia_kernel::fault_record::RECORD_SIZE] = bytes
                .try_into()
                .map_err(|_| "diagnóstico retido deve conter exatamente 32 bytes")?;
            FaultRecord::decode(&bytes)
                .map_err(|error| format!("diagnóstico retido inválido: {error:?}"))?;
            retained = Some(bytes);
            None
        }
        "record" if args.len() == 8 => {
            let mut values = [0u32; 5];
            for (value, input) in values.iter_mut().zip(&args[3..]) {
                *value = input
                    .parse()
                    .map_err(|_| "código e contexto devem ser inteiros u32 decimais")?;
            }
            Some(FaultRecord {
                code: values[0],
                context: [values[1], values[2], values[3], values[4]],
            })
        }
        _ => return Err(usage.into()),
    };
    let mut store = FileSlots::open_fault(std::path::Path::new(&args[1]))?;
    let checkpoint = match args[2].as_str() {
        "inspect" => {
            journal::load(&mut store).map_err(|error| format!("falha no diagnóstico: {error:?}"))?
        }
        "clear" => Some(
            journal::clear(&mut store)
                .map_err(|error| format!("limpeza não confirmada: {error:?}"))?,
        ),
        "import" => Some(
            journal::import_retained(&mut store, retained.as_ref().expect("validated import"))
                .map_err(|error| format!("importação não confirmada: {error:?}"))?,
        ),
        "record" => {
            // Confirm redundancy before reporting success; failure is uncertain.
            journal::save(&mut store, record)
                .map_err(|error| format!("gravação não confirmada: {error:?}"))?;
            Some(
                journal::save(&mut store, record)
                    .map_err(|error| format!("gravação não confirmada: {error:?}"))?,
            )
        }
        _ => unreachable!(),
    };
    match checkpoint {
        None => println!("Diagnóstico: vazio"),
        Some(value) => {
            match value.record {
                None => println!("Diagnóstico: limpo"),
                Some(fault) => println!(
                    "Diagnóstico: código {}, contexto {} {} {} {}",
                    fault.code,
                    fault.context[0],
                    fault.context[1],
                    fault.context[2],
                    fault.context[3]
                ),
            }
            println!(
                "Geração: {}; redundante: {}; recuperado: {}",
                value.generation, value.redundant, value.recovered
            );
        }
    }
    Ok(())
}

fn source_state_label(state: SourceState) -> &'static str {
    match state {
        SourceState::NeverObserved => "sem captura",
        SourceState::InvalidatedByClock => "invalidada pelo relógio",
        SourceState::NonValid(Quality::Stale) => "qualidade desatualizada",
        SourceState::NonValid(Quality::Invalid) => "qualidade inválida",
        SourceState::NonValid(Quality::Unavailable) => "qualidade indisponível",
        SourceState::NonValid(Quality::Valid) => "qualidade válida",
        SourceState::Expired => "expirada",
        SourceState::BlockedByPublishedCapture => "captura antiga ou repetida",
        SourceState::Eligible => "elegível",
        SourceState::Selected => "selecionada",
    }
}

/// Exercise the same replay and source-selection path with bounded virtual
/// frames. This does not open a window, sleep, or represent real-time timing.
fn run_timed_nmea(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let usage = "uso: axia-simulator --run-timed-nmea arquivo --duration-ms duração [--frame-ms período] [--sample-ms período] [--nmea-latency-ms idade] [--speed-rate-limit N] [--render]";
    if args.len() < 2 {
        return Err(usage.into());
    }
    let mut options = args[2..].to_vec();
    let duration_index = options
        .iter()
        .position(|arg| arg == "--duration-ms")
        .ok_or(usage)?;
    if duration_index + 1 >= options.len() {
        return Err(usage.into());
    }
    options.remove(duration_index);
    let duration: u64 = options
        .remove(duration_index)
        .parse()
        .map_err(|_| "duração inválida")?;
    let frame_ms = if let Some(index) = options.iter().position(|arg| arg == "--frame-ms") {
        if index + 1 >= options.len() {
            return Err(usage.into());
        }
        options.remove(index);
        options
            .remove(index)
            .parse::<u64>()
            .map_err(|_| "período de quadro inválido")?
    } else {
        34
    };
    if !(1..=1_000).contains(&frame_ms) {
        return Err("período de quadro deve estar entre 1 e 1000 ms".into());
    }
    let sample_ms = if let Some(index) = options.iter().position(|arg| arg == "--sample-ms") {
        if index + 1 >= options.len() {
            return Err(usage.into());
        }
        options.remove(index);
        options
            .remove(index)
            .parse::<u64>()
            .map_err(|_| "período de amostra inválido")?
    } else {
        1_000
    };
    if !(1..=60_000).contains(&sample_ms) {
        return Err("período de amostra deve estar entre 1 e 60000 ms".into());
    }
    let speed_rate = if let Some(index) = options.iter().position(|arg| arg == "--speed-rate-limit")
    {
        if index + 1 >= options.len() {
            return Err(usage.into());
        }
        options.remove(index);
        Some(
            options
                .remove(index)
                .parse::<u32>()
                .map_err(|_| "limite de variação de velocidade inválido")?,
        )
    } else {
        None
    };
    let render = if let Some(index) = options.iter().position(|arg| arg == "--render") {
        options.remove(index);
        true
    } else {
        false
    };
    let frames = duration
        .checked_div(frame_ms)
        .and_then(|n| n.checked_add(1))
        .filter(|&n| n <= 100_000)
        .ok_or("cenário excede 100000 quadros")?;
    if render && frames > 5_000 {
        return Err("renderização excede 5000 quadros".into());
    }
    let latency = take_replay_latency(&mut options, true)?;
    if !options.is_empty() {
        return Err(usage.into());
    }
    let replay = nmea_replay::TimedReplay::load(std::path::Path::new(&args[1]))?;
    let mut simulation = Simulation::new();
    simulation.timed_replay = Some(replay);
    simulation.replay_latency_ms = latency;
    simulation.primary_speed_rate = speed_rate.map(SpeedRateLimit::new);
    let mut timers = Timers::<1>::new();
    timers
        .arm(0, 0, Some(sample_ms))
        .map_err(|_| "temporizador inválido")?;
    let clock = Local::now();
    let mut events = 0u64;
    let mut samples = 0u64;
    let mut valid = 0u64;
    let mut last_sample_ms = 0;
    let mut last_speed = None;
    let mut virtual_display = render.then(|| {
        (
            Kernel::new(Rect::new(
                0,
                0,
                platform::WIDTH as u32,
                platform::HEIGHT as u32,
            )),
            VirtualPlatform::new(),
        )
    });
    for frame in 0..frames {
        let now = frame * frame_ms;
        let sample_due = timers
            .poll(now)
            .map_err(|_| "falha no temporizador virtual")?
            .is_some();
        let replay_due = simulation.timed_replay_due(now);
        if replay_due {
            events += 1;
        }
        if sample_due || replay_due {
            let sample = simulation.sample_with_capture_and_replay(now, clock, replay_due);
            if let Some((_, platform)) = &mut virtual_display {
                platform.sample = Some(sample);
            }
            samples += 1;
            last_sample_ms = now;
            if sample.data.speed.quality == Quality::Valid {
                valid += 1;
                last_speed = Some(sample.data.speed.value);
            } else {
                last_speed = None;
            }
        }
        if let Some((kernel, platform)) = &mut virtual_display {
            platform.now_ms = now;
            kernel
                .run_once(platform)
                .expect("virtual presentation cannot fail");
        }
    }
    let trip = simulation.trip.snapshot();
    println!("Quadros: {frames}; amostras: {samples}; entradas processadas: {events}");
    println!(
        "Velocidade válida em {valid} amostras; indisponível em {}",
        samples - valid
    );
    match last_speed {
        Some(speed) => println!("Última amostra: {last_sample_ms} ms; velocidade: {speed} km/h"),
        None => println!("Última amostra: {last_sample_ms} ms; velocidade: indisponível"),
    }
    let primary_state = simulation
        .speed_sources
        .source_state(0)
        .expect("primary source exists");
    let backup_state = simulation
        .speed_sources
        .source_state(1)
        .expect("backup source exists");
    println!(
        "Fontes na última amostra ({last_sample_ms} ms): principal {}; reserva {}",
        source_state_label(primary_state),
        source_state_label(backup_state)
    );
    println!(
        "Viagem iniciada: {}; distância: {} mm; distância completa: {}; tempo completo: {}",
        trip.started, trip.distance_mm, trip.complete, trip.elapsed_complete
    );
    println!(
        "Entradas pendentes: {}",
        simulation
            .timed_replay
            .as_ref()
            .and_then(|replay| replay.next_deadline())
            .is_some()
    );
    if let Some((kernel, _)) = virtual_display {
        let quality = match kernel.telemetry().speed.quality {
            Quality::Valid => "válida",
            Quality::Stale => "desatualizada",
            Quality::Invalid => "inválida",
            Quality::Unavailable => "indisponível",
        };
        let diagnostics = kernel.diagnostics();
        println!("Qualidade da velocidade no painel: {quality}; renderizações: {}; apresentações em memória: {}", diagnostics.renders, diagnostics.presentations);
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "--run-timed-nmea") {
        return run_timed_nmea(&args);
    }
    if args.first().is_some_and(|arg| arg == "--fault-journal") {
        return fault_journal_command(&args);
    }
    if args
        .first()
        .is_some_and(|arg| arg == "--inspect-nmea-stream")
    {
        if args.len() != 2 {
            return Err("uso: axia-simulator --inspect-nmea-stream arquivo".into());
        }
        nmea_replay::Inspection::from_stream(nmea_replay::Replay::load(std::path::Path::new(
            &args[1],
        ))?)
        .print_stream();
        return Ok(());
    }
    if args.first().is_some_and(|arg| arg == "--inspect-nmea") {
        if args.len() != 2 {
            return Err("uso: axia-simulator --inspect-nmea arquivo".into());
        }
        nmea_replay::Inspection::from_replay(nmea_replay::Replay::load(std::path::Path::new(
            &args[1],
        ))?)
        .print();
        return Ok(());
    }
    if args.first().is_some_and(|arg| {
        arg == "--export-fixtures"
            || arg == "--export-visual-matrix"
            || arg == "--export-viewport-matrix"
    }) {
        if args.len() != 2 {
            return Err(
                "uso: axia-simulator --export-fixtures|--export-visual-matrix|--export-viewport-matrix diretório".into(),
            );
        }
        if args[0] == "--export-fixtures" {
            fixtures::export(std::path::Path::new(&args[1]))?;
        } else if args[0] == "--export-visual-matrix" {
            fixtures::export_visual_matrix(std::path::Path::new(&args[1]))?;
        } else {
            fixtures::export_viewport_matrix(std::path::Path::new(&args[1]))?;
        }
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
    let calibration_path =
        if let Some(index) = args.iter().position(|arg| arg == "--touch-calibration") {
            if index + 1 >= args.len() {
                return Err("--touch-calibration exige um arquivo".into());
            }
            args.remove(index);
            Some(PathBuf::from(args.remove(index)))
        } else {
            None
        };
    let replay_path = if let Some(index) = args.iter().position(|arg| arg == "--nmea-replay") {
        if index + 1 >= args.len() {
            return Err("--nmea-replay exige um arquivo".into());
        }
        args.remove(index);
        Some(PathBuf::from(args.remove(index)))
    } else {
        None
    };
    let timed_replay_path =
        if let Some(index) = args.iter().position(|arg| arg == "--nmea-timed-replay") {
            if index + 1 >= args.len() {
                return Err("--nmea-timed-replay exige um arquivo".into());
            }
            args.remove(index);
            Some(PathBuf::from(args.remove(index)))
        } else {
            None
        };
    if replay_path.is_some() && timed_replay_path.is_some() {
        return Err("escolha apenas um modo de reprodução NMEA".into());
    }
    let replay_interval = take_replay_interval(&mut args, replay_path.is_some())?;
    let replay_latency = take_replay_latency(
        &mut args,
        replay_path.is_some() || timed_replay_path.is_some(),
    )?;
    let appearance_path =
        if let Some(index) = args.iter().position(|arg| arg == "--appearance-store") {
            if index + 1 >= args.len() {
                return Err("--appearance-store exige um diretório".into());
            }
            args.remove(index);
            Some(PathBuf::from(args.remove(index)))
        } else {
            None
        };
    let override_night = args.iter().any(|arg| arg == "--night");
    let override_contrast = args.iter().any(|arg| arg == "--high-contrast");
    let overrides = take_appearance_options(&mut args)?;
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
        return Err("uso: axia-simulator [--night] [--high-contrast] [--appearance-store diretório] [--trip-store diretório] [--touch-calibration arquivo] [--nmea-replay arquivo | --nmea-timed-replay arquivo] [--nmea-interval-ms milissegundos] [--nmea-latency-ms milissegundos] [x y largura altura]".into());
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
    let pointer_map = match calibration_path {
        Some(path) => PointerMap::Affine(calibration::load(&path, Rect::new(0, 0, 480, 272))?),
        None => PointerMap::Linear(
            TouchMapper::new(
                Axis { start: 0, end: 479 },
                Axis { start: 0, end: 271 },
                Rect::new(0, 0, 480, 272),
                false,
            )
            .expect("calibração da janela válida"),
        ),
    };
    let mut simulation = Simulation::new();
    simulation.replay_latency_ms = replay_latency;
    simulation.replay = replay_path
        .as_deref()
        .map(nmea_replay::Replay::load)
        .transpose()?;
    simulation.timed_replay = timed_replay_path
        .as_deref()
        .map(nmea_replay::TimedReplay::load)
        .transpose()?;
    if simulation.has_replay() {
        eprintln!("Axia: velocidade primária usa reprodução NMEA; os tempos são simulados.");
    }
    let mut appearance_store = appearance_path
        .as_deref()
        .map(FileSlots::open_appearance)
        .transpose()?;
    let saved_appearance = appearance_store
        .as_mut()
        .map(axia_ui::appearance_store::load)
        .transpose()
        .map_err(|error| format!("falha ao carregar aparência: {error:?}"))?
        .flatten();
    if saved_appearance.is_some_and(|checkpoint| checkpoint.recovered) {
        eprintln!("Axia: aparência recuperada de um registro anterior; o outro está corrompido.");
    }
    let mut appearance =
        saved_appearance.map_or(Appearance::default(), |checkpoint| checkpoint.appearance);
    if override_night {
        appearance.theme = overrides.theme;
    }
    if override_contrast {
        appearance.high_contrast = overrides.high_contrast;
    }
    let mut appearance_persistence =
        appearance_store.map(|slots| AppearancePersistence::new(slots, saved_appearance));
    let mut appearance_failed = false;
    let mut store = store_path.as_deref().map(FileSlots::open).transpose()?;
    let checkpoint = if let Some(store) = &mut store {
        storage::load(store).map_err(|error| format!("falha ao carregar viagem: {error:?}"))?
    } else {
        None
    };
    if let Some(checkpoint) = checkpoint {
        if checkpoint.recovered {
            eprintln!(
                "Viagem recuperada de um checkpoint anterior; um dos registros está corrompido."
            );
        }
        simulation.trip = Trip::restore(checkpoint.state, 3_000, ResumePolicy::Unknown)
            .map_err(|error| format!("estado de viagem inválido: {error:?}"))?;
        eprintln!("Viagem restaurada; distância, tempo e média estão desatualizados porque o intervalo desligado é desconhecido.");
    }
    let mut persistence = store.map(|store| Persistence::new(store, checkpoint));
    let mut persistence_failed = false;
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
    let mut platform = DesktopPlatform::new(FaultInjectingPresenter::new(window));
    let mut kernel = Kernel::new(viewport);
    kernel.set_appearance(appearance);
    let mut presentation_retry = RetryDelay::new(500).unwrap();
    let mut viewport_preview = ViewportPreview::new(viewport);
    const SAMPLE: usize = 0;
    const CHECKPOINT: usize = 1;
    const APPEARANCE: usize = 2;
    const REPLAY: usize = 3;
    let mut timers = Timers::<4>::new();
    timers.arm(SAMPLE, 0, Some(1_000)).unwrap();
    if simulation.replay.is_some() {
        timers.arm(REPLAY, 0, Some(replay_interval)).unwrap();
    }
    timers.arm(CHECKPOINT, 10_000, Some(10_000)).unwrap();
    timers.arm(APPEARANCE, 10_000, Some(10_000)).unwrap();
    let mut pointer = PointerGesture::default();
    let mut reported_dropped_inputs = 0;
    let mut presentation_failed = false;
    while platform.presenter.is_open() && !platform.presenter.is_key_down(Key::Escape) {
        let mut refresh_requested = false;
        for key in platform.presenter.get_keys_pressed(KeyRepeat::No) {
            match key {
                Key::Right => platform.enqueue(Input::Next),
                Key::Left => platform.enqueue(Input::Previous),
                Key::Key1 => platform.enqueue(Input::Home),
                Key::Key2 => platform.enqueue(Input::Engine),
                Key::Key3 => platform.enqueue(Input::Trip),
                Key::Home => platform.enqueue(Input::Home),
                Key::N => platform.enqueue(Input::ToggleTheme),
                Key::H => platform.enqueue(Input::ToggleContrast),
                Key::F => kernel.set_viewport(viewport_preview.toggle()),
                Key::P => {
                    let interrupted = platform.presenter.toggle_interruption();
                    if interrupted {
                        // Trigger a presentation even if the dashboard is idle.
                        kernel.invalidate_framebuffer();
                    }
                    eprintln!("Axia: interrupção simulada de apresentação: {interrupted}");
                }
                Key::D => {
                    let d = kernel.diagnostics();
                    eprintln!("Axia: iterações={}, entradas={}, limite de entradas={}, amostras={}, renderizações={}, apresentações={}, falhas de apresentação={}, esperas={}, falhas de espera={}",
                        d.iterations, d.inputs, d.input_limit_hits, d.telemetry_samples, d.renders,
                        d.presentations, d.presentation_errors, d.wait_calls, d.wait_errors);
                    let source = match simulation.selected_speed_source {
                        Some(0) if simulation.has_replay() => "principal (reprodução NMEA)",
                        Some(0) => "principal",
                        Some(1) => "reserva",
                        _ => "indisponível",
                    };
                    eprintln!("Axia: fonte de velocidade simulada: {source}");
                    eprintln!("Axia: entradas descartadas: {}", platform.dropped_inputs());
                    eprintln!(
                        "Axia: interrupção simulada de apresentação: {}",
                        platform.presenter.interrupted()
                    );
                    if let Some(store) = &persistence {
                        eprintln!(
                            "Axia: persistência requer atenção: {}",
                            store.needs_attention()
                        );
                    }
                }
                Key::V => {
                    simulation.speed_offline = !simulation.speed_offline;
                    refresh_requested = true;
                }
                Key::I => {
                    simulation.speed_out_of_range = !simulation.speed_out_of_range;
                    refresh_requested = true;
                }
                Key::B => {
                    simulation.backup_enabled = !simulation.backup_enabled;
                    refresh_requested = true;
                }
                Key::M => {
                    simulation.engine_offline = !simulation.engine_offline;
                    refresh_requested = true;
                }
                Key::C => {
                    simulation.clock_offline = !simulation.clock_offline;
                    refresh_requested = true;
                }
                Key::T => {
                    simulation.interrupt_trip_clock();
                    refresh_requested = true;
                }
                Key::R => {
                    simulation.reset_trip();
                    if let Some(store) = &mut persistence {
                        store.request_reset();
                        attempt_checkpoint(
                            store,
                            simulation.trip.snapshot(),
                            &mut persistence_failed,
                        );
                        let deadline = platform
                            .now_ms()
                            .checked_add(10_000)
                            .ok_or("relógio do simulador esgotado")?;
                        timers.arm(CHECKPOINT, deadline, Some(10_000)).unwrap();
                    }
                    refresh_requested = true;
                }
                _ => {}
            }
        }
        let active = platform.presenter.is_active();
        let mouse_down = platform.presenter.get_mouse_down(MouseButton::Left);
        let position = platform
            .presenter
            .get_mouse_pos(MouseMode::Discard)
            .and_then(|(x, y)| pointer_map.map_mouse(x, y));
        if let Some(event) =
            pointer.sample(viewport_preview.current(), active, mouse_down, position)
        {
            platform.enqueue(gesture_input(event));
        }
        if platform.take_input_loss() {
            pointer.cancel();
        }
        if platform.dropped_inputs() != reported_dropped_inputs {
            reported_dropped_inputs = platform.dropped_inputs();
            eprintln!(
                "Axia: fila de entrada cheia; entradas descartadas: {reported_dropped_inputs}"
            );
        }
        // Bound work per frame even if a callback takes longer than its period.
        let mut sample_due = false;
        let mut replay_due = false;
        let mut appearance_due = false;
        for _ in 0..4 {
            let Some(expired) = timers
                .poll(platform.now_ms())
                .map_err(|error| format!("falha no relógio do simulador: {error:?}"))?
            else {
                break;
            };
            if !expired.rescheduled {
                return Err("relógio do simulador esgotado".into());
            }
            match expired.slot {
                SAMPLE => {
                    sample_due = true;
                }
                CHECKPOINT => {
                    if let Some(store) = &mut persistence {
                        attempt_checkpoint(
                            store,
                            simulation.trip.snapshot(),
                            &mut persistence_failed,
                        );
                    }
                }
                APPEARANCE => appearance_due = true,
                REPLAY => replay_due = true,
                _ => unreachable!(),
            }
        }
        let timed_due = simulation.timed_replay_due(platform.now_ms());
        if sample_due || replay_due || timed_due || refresh_requested {
            let captured_at = platform.now_ms();
            let sample = simulation.sample_with_capture_and_replay(
                captured_at,
                Local::now(),
                replay_due || timed_due,
            );
            platform.set_telemetry(sample);
        }
        update_local_warning(
            &mut kernel,
            &platform,
            persistence
                .as_ref()
                .is_some_and(Persistence::needs_attention)
                || appearance_persistence
                    .as_ref()
                    .is_some_and(AppearancePersistence::needs_attention),
        );
        loop {
            let iteration = match simulator_iteration(
                &mut kernel,
                &mut platform,
                &mut presentation_retry,
            ) {
                Ok(iteration) => iteration,
                Err(SimulatorIterationError::Present { error, retry_fault }) => {
                    if let Some(fault) = retry_fault {
                        return Err(format!("falha ao apresentar quadro: {error}; falha no relógio de apresentação: {fault:?}").into());
                    }
                    if !presentation_failed {
                        eprintln!("Axia: falha ao apresentar quadro; novas tentativas a cada 500 ms: {error}");
                        presentation_failed = true;
                    }
                    platform.presenter.update();
                    break;
                }
                Err(SimulatorIterationError::Clock(error)) => {
                    return Err(format!(
                        "falha no relógio de apresentação do simulador: {error:?}"
                    )
                    .into());
                }
            };
            if iteration.presented && presentation_failed {
                eprintln!("Axia: apresentação recuperada.");
                presentation_failed = false;
            }
            if !iteration.presented {
                // The host still needs its event pump even when the renderer is idle.
                platform.presenter.update();
            }
            if !iteration.more_input_possible {
                break;
            }
        }
        if appearance_due {
            if let Some(store) = &mut appearance_persistence {
                match store.checkpoint(kernel.appearance()) {
                    Ok(()) => {
                        if appearance_failed {
                            eprintln!("Axia: persistência da aparência restabelecida.");
                        }
                        appearance_failed = false;
                    }
                    Err(error) => {
                        if !appearance_failed {
                            eprintln!("Axia: falha ao salvar aparência; nova tentativa na próxima verificação: {error:?}");
                        }
                        appearance_failed = true;
                    }
                }
            }
        }
    }
    let appearance_result = if let Some(store) = &mut appearance_persistence {
        store
            .checkpoint(kernel.appearance())
            .map_err(|error| format!("falha ao salvar aparência ao fechar: {error:?}"))
    } else {
        Ok(())
    };
    let trip_result = if let Some(store) = &mut persistence {
        store
            .checkpoint(simulation.trip.snapshot())
            .map_err(|error| format!("falha ao salvar viagem ao fechar: {error:?}"))
    } else {
        Ok(())
    };
    match (appearance_result, trip_result) {
        (Err(appearance), Err(trip)) => return Err(format!("{appearance}; {trip}").into()),
        (Err(error), _) | (_, Err(error)) => return Err(error.into()),
        _ => {}
    }
    Ok(())
}

fn simulator_iteration<P: Platform>(
    kernel: &mut Kernel,
    platform: &mut P,
    retry: &mut RetryDelay,
) -> Result<Iteration, SimulatorIterationError<P::PresentError>> {
    kernel.run_once_with_retry(platform, retry)
}

fn update_local_warning<P>(
    kernel: &mut Kernel,
    platform: &DesktopPlatform<P>,
    storage_fault: bool,
) {
    kernel.set_local_warning(storage_fault || platform.dropped_inputs() != 0);
}

fn attempt_checkpoint(
    store: &mut Persistence<FileSlots>,
    state: axia_telemetry::trip::TripState,
    failed: &mut bool,
) {
    match store.checkpoint(state) {
        Ok(()) => {
            if *failed {
                eprintln!("Axia: persistência da viagem restabelecida.");
                *failed = false;
            }
        }
        Err(error) => {
            *failed = true;
            eprintln!(
                "Axia: viagem ainda não salva ({error:?}); nova tentativa na próxima verificação periódica."
            );
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn startup_appearance_options_are_composable_and_reject_duplicates() {
        use super::*;
        let mut args = ["12", "--night", "20", "--high-contrast", "200", "100"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            take_appearance_options(&mut args),
            Ok(Appearance {
                theme: Theme::Night,
                high_contrast: true
            })
        );
        assert_eq!(args, ["12", "20", "200", "100"]);
        assert_eq!(
            take_appearance_options(&mut vec!["--night".into(), "--night".into()]),
            Err("opção de aparência repetida")
        );
        assert_eq!(
            take_appearance_options(&mut vec![
                "--high-contrast".into(),
                "--high-contrast".into()
            ]),
            Err("opção de aparência repetida")
        );
        assert_eq!(
            take_appearance_options(&mut vec![]),
            Ok(Appearance::default())
        );
    }
    use super::*;
    use axia_kernel::presentation::RetryFault;
    #[test]
    fn failed_presentation_is_delayed_while_input_and_telemetry_continue() {
        use axia_render::{Framebuffer, PixelFormat};
        use std::collections::VecDeque;

        struct Display {
            framebuffer: Vec<u8>,
            screen: Vec<u8>,
            inputs: VecDeque<Input>,
            sample: Option<Sample>,
            now: Option<u64>,
            attempts: usize,
            failures: usize,
        }
        impl Platform for Display {
            type PresentError = ();
            fn poll_input(&mut self) -> Option<Input> {
                self.inputs.pop_front()
            }
            fn take_telemetry(&mut self) -> Option<Sample> {
                self.sample.take()
            }
            fn monotonic_ms(&mut self) -> Option<u64> {
                self.now
            }
            fn framebuffer(&mut self) -> Framebuffer<'_> {
                Framebuffer::new(
                    &mut self.framebuffer,
                    480,
                    272,
                    480 * 4,
                    PixelFormat::Xrgb8888,
                )
                .unwrap()
            }
            fn present(&mut self) -> Result<(), ()> {
                self.attempts += 1;
                if self.failures > 0 {
                    self.failures -= 1;
                    // Simulate a presentation that takes 30 ms before failing.
                    self.now = self.now.map(|now| now + 30);
                    return Err(());
                }
                self.screen.copy_from_slice(&self.framebuffer);
                Ok(())
            }
        }
        let mut display = Display {
            framebuffer: vec![0; 480 * 272 * 4],
            screen: vec![0; 480 * 272 * 4],
            inputs: VecDeque::new(),
            sample: None,
            now: Some(0),
            attempts: 0,
            failures: 2,
        };
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        let mut retry = RetryDelay::new(500).unwrap();
        assert!(matches!(
            simulator_iteration(&mut kernel, &mut display, &mut retry),
            Err(SimulatorIterationError::Present {
                error: (),
                retry_fault: None
            })
        ));
        assert_eq!(retry.deadline(), Ok(Some(530)));
        display.inputs.push_back(Input::Engine);
        display.sample = Some(Sample::uniform(Telemetry::default(), Some(30)));
        let deferred = simulator_iteration(&mut kernel, &mut display, &mut retry)
            .unwrap_or_else(|_| panic!("deferred iteration failed"));
        assert_eq!(deferred.inputs, 1);
        assert!(deferred.received_telemetry && !deferred.presented);
        assert_eq!(kernel.screen(), axia_ui::Screen::Engine);
        assert_eq!(display.attempts, 1);
        display.now = Some(529);
        simulator_iteration(&mut kernel, &mut display, &mut retry)
            .unwrap_or_else(|_| panic!("early retry"));
        assert_eq!(display.attempts, 1);
        display.now = Some(530);
        assert!(matches!(
            simulator_iteration(&mut kernel, &mut display, &mut retry),
            Err(SimulatorIterationError::Present {
                error: (),
                retry_fault: None
            })
        ));
        assert_eq!(retry.deadline(), Ok(Some(1_060)));
        display.inputs.push_back(Input::Trip);
        simulator_iteration(&mut kernel, &mut display, &mut retry)
            .unwrap_or_else(|_| panic!("deferred iteration failed"));
        display.now = Some(1_060);
        let recovered = simulator_iteration(&mut kernel, &mut display, &mut retry)
            .unwrap_or_else(|_| panic!("recovery failed"));
        assert!(recovered.presented);
        assert_eq!(kernel.screen(), axia_ui::Screen::Trip);
        assert_eq!(display.screen, display.framebuffer);
        assert_eq!(retry.deadline(), Ok(None));
        display.now = None;
        assert!(matches!(
            simulator_iteration(&mut kernel, &mut display, &mut retry),
            Err(SimulatorIterationError::Clock(RetryFault::ClockUnavailable))
        ));
        assert_eq!(display.attempts, 3);
    }
    #[test]
    fn simulated_clock_discontinuity_keeps_trip_incomplete_until_reset() {
        let mut simulation = Simulation::new();
        let now = Local::now();
        simulation.sample_at(1_000, now);
        simulation.sample_at(2_000, now);
        let before = simulation.trip.snapshot();
        simulation.interrupt_trip_clock();
        let interrupted = simulation.sample_at(3_000, now);
        assert_eq!(simulation.trip.snapshot().distance_mm, before.distance_mm);
        assert_eq!(simulation.trip.snapshot().elapsed_ms, before.elapsed_ms);
        assert_eq!(interrupted.elapsed_seconds.quality, Quality::Stale);
        let resumed = simulation.sample_at(4_000, now);
        assert_eq!(
            simulation.trip.snapshot().elapsed_ms,
            before.elapsed_ms + 1_000
        );
        assert_eq!(resumed.distance_tenths.quality, Quality::Stale);
        assert_eq!(resumed.average_tenths.quality, Quality::Stale);
        simulation.reset_trip();
        let fresh = simulation.sample_at(5_000, now);
        assert_eq!(fresh.elapsed_seconds.quality, Quality::Valid);
        assert_eq!(fresh.distance_tenths.quality, Quality::Valid);
    }
    #[test]
    fn lost_input_latches_warning_and_keeps_navigation_available() {
        #[derive(Default)]
        struct Capture(Vec<u32>);
        impl platform::Presenter for Capture {
            type Error = ();
            fn present(&mut self, pixels: &[u32]) -> Result<(), ()> {
                self.0 = pixels.to_vec();
                Ok(())
            }
        }
        let viewport = Rect::new(0, 0, 480, 272);
        let mut platform = DesktopPlatform::new(Capture::default());
        let mut kernel = Kernel::new(viewport);
        let data = Telemetry {
            status: Status::Normal,
            ..Telemetry::default()
        };
        platform.set_telemetry(Sample::uniform(data, Some(platform.now_ms())));
        update_local_warning(&mut kernel, &platform, false);
        kernel.run_once(&mut platform).unwrap();
        let normal = platform.presenter.0.clone();
        update_local_warning(&mut kernel, &platform, true);
        kernel.run_once(&mut platform).unwrap();
        assert_ne!(platform.presenter.0, normal);
        update_local_warning(&mut kernel, &platform, false);
        kernel.run_once(&mut platform).unwrap();
        assert_eq!(platform.presenter.0, normal);
        for _ in 0..64 {
            platform.enqueue(Input::Home);
        }
        platform.enqueue(Input::Trip);
        assert_eq!(platform.dropped_inputs(), 1);
        update_local_warning(&mut kernel, &platform, false);
        kernel.run_once(&mut platform).unwrap();
        kernel.run_once(&mut platform).unwrap();
        assert_eq!(kernel.screen(), axia_ui::Screen::Home);
        assert_ne!(platform.presenter.0, normal);

        let mut expected = DesktopPlatform::new(Capture::default());
        let mut reference = Kernel::new(viewport);
        expected.set_telemetry(Sample::uniform(data, Some(expected.now_ms())));
        reference.set_local_warning(true);
        reference.run_once(&mut expected).unwrap();
        assert_eq!(platform.presenter.0, expected.presenter.0);

        platform.enqueue(Input::Engine);
        update_local_warning(&mut kernel, &platform, true);
        kernel.run_once(&mut platform).unwrap();
        assert_eq!(kernel.screen(), axia_ui::Screen::Engine);
        update_local_warning(&mut kernel, &platform, false);
        platform.enqueue(Input::Home);
        kernel.run_once(&mut platform).unwrap();
        assert_eq!(platform.presenter.0, expected.presenter.0);
    }
    #[test]
    fn out_of_range_simulated_speed_uses_backup_or_marks_trip_incomplete() {
        let mut simulation = Simulation::new();
        let now = Local::now();
        simulation.sample_at(0, now);
        simulation.backup_enabled = true;
        simulation.speed_out_of_range = true;
        let backup = simulation.sample_at(1000, now);
        assert_eq!(backup.speed, Reading::valid(61));
        assert_eq!(simulation.selected_speed_source, Some(1));
        assert_eq!(backup.status, Status::Warning);
        simulation.backup_enabled = false;
        let lost = simulation.sample_at(2000, now);
        assert_eq!(lost.speed.quality, Quality::Unavailable);
        assert_eq!(lost.distance_tenths.quality, Quality::Stale);
        simulation.speed_out_of_range = false;
        let recovered = simulation.sample_at(3000, now);
        assert_eq!(recovered.speed, Reading::valid(63));
        assert_eq!(recovered.status, Status::Normal);
        assert_eq!(recovered.distance_tenths.quality, Quality::Stale);
    }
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
    fn delayed_sampling_does_not_integrate_past_source_expiry() {
        let now = Local::now();
        let mut simulation = Simulation::new();
        simulation.trip = Trip::new(10_000);
        simulation.sample_at(0, now);
        simulation.sample_at(4_000, now);
        let trip = simulation.trip.snapshot();
        assert_eq!(trip.elapsed_ms, 4_000);
        assert_eq!(trip.distance_mm, 0);
        assert!(!trip.complete);
        assert!(trip.elapsed_complete);
        simulation.sample_at(5_000, now);
        assert!(simulation.trip.snapshot().distance_mm > 0);
    }

    #[test]
    fn replay_latency_keeps_capture_time_and_cannot_bridge_expiry() {
        let valid = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        let mut bytes = valid.to_vec();
        bytes.extend_from_slice(valid);
        let mut simulation = Simulation::new();
        simulation.replay = Some(nmea_replay::Replay::from_bytes(bytes));
        simulation.replay_latency_ms = 2_500;
        let now = Local::now();
        let first = simulation.sample_with_capture_and_replay(4_000, now, true);
        assert_eq!(first.data.speed, Reading::valid(41));
        assert_eq!(first.captured_at_ms.speed, Some(1_500));
        let before_expiry = simulation.sample_with_capture_and_replay(4_499, now, false);
        assert_eq!(before_expiry.captured_at_ms.speed, Some(1_500));
        let distance = simulation.trip.snapshot().distance_mm;
        assert!(distance > 0);
        let expired = simulation.sample_with_capture_and_replay(4_500, now, false);
        assert_eq!(expired.data.speed.quality, Quality::Unavailable);
        assert_eq!(expired.data.status, Status::Warning);
        let recovered = simulation.sample_with_capture_and_replay(6_000, now, true);
        assert_eq!(recovered.data.speed, Reading::valid(41));
        assert_eq!(recovered.captured_at_ms.speed, Some(3_500));
        assert_eq!(recovered.data.distance_tenths.quality, Quality::Stale);
        assert_eq!(simulation.trip.snapshot().distance_mm, distance);
    }

    #[test]
    fn replay_latency_before_epoch_or_at_expiry_never_invents_fresh_speed() {
        let valid = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        for (time, latency) in [(0, 1), (4_000, 3_000), (4_000, 3_001)] {
            let mut simulation = Simulation::new();
            simulation.replay = Some(nmea_replay::Replay::from_bytes(valid.to_vec()));
            simulation.replay_latency_ms = latency;
            let sample = simulation.sample_with_capture_and_replay(time, Local::now(), true);
            assert_eq!(
                sample.data.speed.quality,
                Quality::Unavailable,
                "{time}, {latency}"
            );
            assert_eq!(sample.captured_at_ms.speed, None);
            assert!(!simulation.trip.snapshot().started);
        }
    }

    #[test]
    fn delayed_primary_cannot_replace_newer_backup_until_a_newer_capture() {
        let valid = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        let mut bytes = valid.to_vec();
        bytes.extend_from_slice(valid);
        bytes.extend_from_slice(valid);
        let mut simulation = Simulation::new();
        simulation.replay = Some(nmea_replay::Replay::from_bytes(bytes));
        simulation.replay_latency_ms = 2_500;
        simulation.backup_enabled = true;
        let now = Local::now();
        let backup = simulation.sample_with_capture_and_replay(1_000, now, true);
        assert_eq!(simulation.selected_speed_source, Some(1));
        assert_eq!(backup.captured_at_ms.speed, Some(1_000));
        let still_backup = simulation.sample_with_capture_and_replay(3_000, now, true);
        assert_eq!(simulation.selected_speed_source, Some(1));
        assert_eq!(still_backup.captured_at_ms.speed, Some(3_000));
        let primary = simulation.sample_with_capture_and_replay(6_000, now, true);
        assert_eq!(simulation.selected_speed_source, Some(0));
        assert_eq!(primary.data.speed, Reading::valid(41));
        assert_eq!(primary.captured_at_ms.speed, Some(3_500));
    }

    #[test]
    fn replay_drives_speed_and_trip_without_inventing_distance_across_fix_loss() {
        let valid = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        let no_fix = b"$GPRMC,123519,V,,,,,,,230394,,,N*51\r\n";
        let mut bytes = Vec::new();
        bytes.extend_from_slice(valid);
        bytes.extend_from_slice(no_fix);
        bytes.extend_from_slice(valid);
        let mut simulation = Simulation::new();
        simulation.replay = Some(nmea_replay::Replay::from_bytes(bytes));
        let now = Local::now();
        let initial = simulation.sample_at(0, now);
        assert_eq!(initial.speed, Reading::valid(41));
        assert_eq!(initial.status, Status::Normal);
        let lost = simulation.sample_at(1_000, now);
        assert_eq!(lost.speed.quality, Quality::Unavailable);
        assert_eq!(lost.status, Status::Warning);
        let recovered = simulation.sample_at(2_000, now);
        assert_eq!(recovered.speed, Reading::valid(41));
        assert_eq!(recovered.status, Status::Normal);
        assert_eq!(simulation.trip.snapshot().distance_mm, 0);
        assert_eq!(recovered.distance_tenths.quality, Quality::Stale);
        let end = simulation.sample_at(3_000, now);
        assert_eq!(end.speed.quality, Quality::Unavailable);
        assert_eq!(end.status, Status::Warning);
    }

    #[test]
    fn replay_does_not_advance_when_controls_request_an_early_sample() {
        let valid = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        let no_fix = b"$GPRMC,123519,V,,,,,,,230394,,,N*51\r\n";
        let mut bytes = valid.to_vec();
        bytes.extend_from_slice(no_fix);
        bytes.extend_from_slice(valid);
        let mut simulation = Simulation::new();
        simulation.replay = Some(nmea_replay::Replay::from_bytes(bytes));
        let now = Local::now();

        let initial = simulation.sample_with_capture_and_replay(0, now, true);
        assert_eq!(initial.data.speed, Reading::valid(41));
        assert_eq!(initial.captured_at_ms.speed, Some(0));
        simulation.backup_enabled = true;
        let early = simulation.sample_with_capture_and_replay(400, now, false);
        assert_eq!(early.data.speed, Reading::valid(41));
        assert_eq!(early.captured_at_ms.speed, Some(0));
        simulation.engine_offline = true;
        assert_eq!(
            simulation
                .sample_with_capture_and_replay(800, now, false)
                .data
                .speed,
            Reading::valid(41)
        );

        let lost = simulation.sample_with_capture_and_replay(1_000, now, true);
        assert_eq!(simulation.selected_speed_source, Some(1));
        assert_ne!(lost.data.speed, Reading::valid(41));
        simulation.backup_enabled = false;
        let unavailable = simulation.sample_with_capture_and_replay(1_200, now, false);
        assert_eq!(unavailable.data.speed.quality, Quality::Unavailable);
        let recovered = simulation.sample_with_capture_and_replay(2_000, now, true);
        assert_eq!(recovered.data.speed, Reading::valid(41));
        assert_eq!(recovered.captured_at_ms.speed, Some(2_000));
        assert_eq!(simulation.selected_speed_source, Some(0));
        assert_eq!(recovered.data.distance_tenths.quality, Quality::Stale);
    }

    #[test]
    fn repeated_control_refreshes_do_not_keep_a_replay_capture_fresh() {
        let valid = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        let mut bytes = valid.to_vec();
        bytes.extend_from_slice(valid);
        let mut simulation = Simulation::new();
        simulation.replay = Some(nmea_replay::Replay::from_bytes(bytes));
        let now = Local::now();
        assert_eq!(
            simulation
                .sample_with_capture_and_replay(0, now, true)
                .data
                .speed,
            Reading::valid(41)
        );
        for time in [500, 1_500, 2_999] {
            let reading = simulation.sample_with_capture_and_replay(time, now, false);
            assert_eq!(reading.data.speed, Reading::valid(41));
            assert_eq!(reading.captured_at_ms.speed, Some(0));
        }
        let expired = simulation.sample_with_capture_and_replay(3_000, now, false);
        assert_eq!(expired.data.speed.quality, Quality::Unavailable);
        assert_eq!(expired.captured_at_ms.speed, None);
        let fresh = simulation.sample_with_capture_and_replay(3_001, now, true);
        assert_eq!(fresh.data.speed, Reading::valid(41));
        assert_eq!(fresh.captured_at_ms.speed, Some(3_001));
        assert_eq!(fresh.data.distance_tenths.quality, Quality::Stale);
    }

    #[test]
    fn replay_failure_can_use_simulated_backup_and_then_recover() {
        let valid = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        let mut bytes = Vec::new();
        bytes.extend_from_slice(valid);
        bytes.extend_from_slice(b"$GPRMC,broken*00\r\n");
        bytes.extend_from_slice(valid);
        let mut simulation = Simulation::new();
        simulation.replay = Some(nmea_replay::Replay::from_bytes(bytes));
        simulation.backup_enabled = true;
        let now = Local::now();
        assert_eq!(simulation.sample_at(0, now).speed, Reading::valid(41));
        let fallback = simulation.sample_at(1_000, now);
        assert_eq!(fallback.speed, Reading::valid(61));
        assert_eq!(simulation.selected_speed_source, Some(1));
        assert_eq!(fallback.status, Status::Warning);
        let recovered = simulation.sample_at(2_000, now);
        assert_eq!(recovered.speed, Reading::valid(41));
        assert_eq!(simulation.selected_speed_source, Some(0));
        assert_eq!(recovered.status, Status::Normal);
    }

    #[test]
    fn other_nmea_sentences_do_not_refresh_speed_capture() {
        let valid = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        let other = b"$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n";
        let mut bytes = valid.to_vec();
        for _ in 0..3 {
            bytes.extend_from_slice(other);
        }
        let mut simulation = Simulation::new();
        simulation.replay = Some(nmea_replay::Replay::from_bytes(bytes));
        let mut freshness = axia_telemetry::Freshness::new(5_000);
        let now = Local::now();
        for time in [0, 1_000, 2_000] {
            let sample = simulation.sample_with_capture_at(time, now);
            assert_eq!(sample.data.speed, Reading::valid(41));
            assert_eq!(sample.captured_at_ms.speed, Some(0));
            assert_eq!(sample.data.status, Status::Normal);
            freshness.observe(sample);
            assert_eq!(freshness.update(Some(time)).speed, Reading::valid(41));
            assert_eq!(freshness.deadline_ms(), Some(5_000));
        }
        let expired = simulation.sample_with_capture_at(3_000, now);
        assert_eq!(expired.data.speed.quality, Quality::Unavailable);
        assert_eq!(expired.captured_at_ms.speed, None);
        assert_eq!(expired.data.status, Status::Warning);
        assert!(simulation.trip.snapshot().distance_mm > 0);
        assert_eq!(expired.data.distance_tenths.quality, Quality::Stale);
        freshness.observe(expired);
        assert_eq!(
            freshness.update(Some(3_000)).speed.quality,
            Quality::Unavailable
        );
    }
    #[test]
    fn replay_switches_to_backup_when_only_other_sentences_continue() {
        let valid = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        let other = b"$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n";
        let mut bytes = valid.to_vec();
        for _ in 0..3 {
            bytes.extend_from_slice(other);
        }
        let mut simulation = Simulation::new();
        simulation.replay = Some(nmea_replay::Replay::from_bytes(bytes));
        simulation.backup_enabled = true;
        let now = Local::now();
        for time in [0, 1_000, 2_000] {
            assert_eq!(
                simulation.sample_with_capture_at(time, now).data.speed,
                Reading::valid(41)
            );
        }
        let fallback = simulation.sample_with_capture_at(3_000, now);
        assert_eq!(fallback.data.speed, Reading::valid(63));
        assert_eq!(fallback.captured_at_ms.speed, Some(3_000));
        assert_eq!(simulation.selected_speed_source, Some(1));
        assert_eq!(fallback.data.status, Status::Warning);
        assert_eq!(fallback.data.distance_tenths.quality, Quality::Valid);
    }

    #[test]
    fn replay_mixed_stream_preserves_capture_and_invalidates_each_loss() {
        let valid = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        let other = b"$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n";
        let broken = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*00\r\n";
        let no_fix = b"$GPRMC,123519,V,,,,,,,230394,,,N*51\r\n";
        let mut bytes = Vec::new();
        for line in [
            &valid[..],
            &other[..],
            &broken[..],
            &valid[..],
            &no_fix[..],
            &valid[..],
        ] {
            bytes.extend_from_slice(line);
        }
        let mut simulation = Simulation::new();
        simulation.replay = Some(nmea_replay::Replay::from_bytes(bytes));
        let now = Local::now();
        let initial = simulation.sample_with_capture_at(0, now);
        assert_eq!(initial.data.speed, Reading::valid(41));
        assert_eq!(initial.captured_at_ms.speed, Some(0));
        let other = simulation.sample_with_capture_at(1_000, now);
        assert_eq!(other.data.speed, Reading::valid(41));
        assert_eq!(other.captured_at_ms.speed, Some(0));
        let before_loss = simulation.trip.snapshot().distance_mm;
        let checksum = simulation.sample_with_capture_at(2_000, now);
        assert_eq!(checksum.data.speed.quality, Quality::Unavailable);
        assert_eq!(checksum.data.distance_tenths.quality, Quality::Stale);
        let recovered = simulation.sample_with_capture_at(3_000, now);
        assert_eq!(recovered.data.speed, Reading::valid(41));
        assert_eq!(recovered.captured_at_ms.speed, Some(3_000));
        assert_eq!(simulation.trip.snapshot().distance_mm, before_loss);
        let no_fix = simulation.sample_with_capture_at(4_000, now);
        assert_eq!(no_fix.data.speed.quality, Quality::Unavailable);
        let recovered = simulation.sample_with_capture_at(5_000, now);
        assert_eq!(recovered.data.speed, Reading::valid(41));
        assert_eq!(recovered.captured_at_ms.speed, Some(5_000));
        let end = simulation.sample_with_capture_at(6_000, now);
        assert_eq!(end.data.speed.quality, Quality::Unavailable);
        assert_eq!(end.data.distance_tenths.quality, Quality::Stale);
        assert_eq!(simulation.trip.snapshot().distance_mm, before_loss);
    }

    #[test]
    fn independent_replay_interval_handles_mixed_sentences_and_missed_periods() {
        const REPLAY_SLOT: usize = 1;
        let valid = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        let other = b"$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n";
        let no_fix = b"$GPRMC,123519,V,,,,,,,230394,,,N*51\r\n";
        let mut bytes = Vec::new();
        for line in [&valid[..], &other[..], &no_fix[..], &valid[..]] {
            bytes.extend_from_slice(line);
        }
        let mut simulation = Simulation::new();
        simulation.replay = Some(nmea_replay::Replay::from_bytes(bytes));
        let mut timers = Timers::<2>::new();
        timers.arm(0, 0, Some(1_000)).unwrap();
        timers.arm(REPLAY_SLOT, 0, Some(250)).unwrap();
        let now = Local::now();
        let mut capture = |time, force| {
            let mut sample_due = false;
            let mut replay_due = false;
            while let Some(expired) = timers.poll(time).unwrap() {
                sample_due |= expired.slot == 0;
                replay_due |= expired.slot == REPLAY_SLOT;
            }
            (sample_due || replay_due || force)
                .then(|| simulation.sample_with_capture_and_replay(time, now, replay_due))
        };
        let first = capture(0, false).unwrap();
        assert_eq!(first.data.speed, Reading::valid(41));
        assert_eq!(first.captured_at_ms.speed, Some(0));
        assert!(capture(125, false).is_none());
        let other = capture(250, false).unwrap();
        assert_eq!(other.data.speed, Reading::valid(41));
        assert_eq!(other.captured_at_ms.speed, Some(0));
        // Refreshing controls must not consume the next line.
        assert_eq!(capture(300, true).unwrap().data.speed, Reading::valid(41));
        // A late poll coalesces missed periods, consuming only the no-fix line.
        assert_eq!(
            capture(900, false).unwrap().data.speed.quality,
            Quality::Unavailable
        );
        let recovered = capture(1_000, false).unwrap();
        assert_eq!(recovered.data.speed, Reading::valid(41));
        assert_eq!(recovered.captured_at_ms.speed, Some(1_000));
        assert_eq!(recovered.data.distance_tenths.quality, Quality::Stale);
    }

    #[test]
    fn timed_replay_keeps_schedule_and_trip_gaps_without_refreshing_old_speed() {
        let valid = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        let mut bytes = b"0 ".to_vec();
        bytes.extend_from_slice(valid);
        bytes.extend_from_slice(b"1000 $GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n2000 $GPRMC,123519,V,,,,,,,230394,,,N*51\r\n5000 ");
        bytes.extend_from_slice(valid);
        let mut simulation = Simulation::new();
        simulation.timed_replay = Some(nmea_replay::TimedReplay::parse(bytes.clone()).unwrap());
        let now = Local::now();
        let first = simulation.sample_with_capture_and_replay(0, now, true);
        assert_eq!(first.data.speed, Reading::valid(41));
        assert_eq!(first.captured_at_ms.speed, Some(0));
        let other = simulation.sample_with_capture_and_replay(1_000, now, true);
        assert_eq!(other.data.speed, Reading::valid(41));
        assert_eq!(other.captured_at_ms.speed, Some(0));
        let gap = simulation.sample_with_capture_and_replay(2_000, now, true);
        assert_eq!(gap.data.speed.quality, Quality::Unavailable);
        let recovered = simulation.sample_with_capture_and_replay(5_000, now, true);
        assert_eq!(recovered.data.speed, Reading::valid(41));
        assert_eq!(recovered.captured_at_ms.speed, Some(5_000));
        assert_eq!(recovered.data.distance_tenths.quality, Quality::Stale);
        let ended = simulation.sample_with_capture_and_replay(5_001, now, true);
        assert_eq!(ended.data.speed, Reading::valid(41));
        assert_eq!(
            simulation.timed_replay.as_ref().unwrap().next_deadline(),
            None
        );
        let expired = simulation.sample_with_capture_and_replay(8_000, now, true);
        assert_eq!(expired.data.speed.quality, Quality::Unavailable);

        let mut delayed = Simulation::new();
        delayed.timed_replay = Some(nmea_replay::TimedReplay::parse(bytes).unwrap());
        let late = delayed.sample_with_capture_and_replay(4_000, now, true);
        assert_eq!(late.data.speed.quality, Quality::Unavailable);
        assert_eq!(late.captured_at_ms.speed, None);
        // No control-driven refresh may consume the next scheduled line.
        delayed.sample_with_capture_and_replay(4_001, now, false);
        assert_eq!(
            delayed.timed_replay.as_ref().unwrap().next_deadline(),
            Some(1_000)
        );
    }

    #[test]
    fn timed_replay_can_signal_loss_then_resume() {
        let valid = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        let mut bytes = b"0 ".to_vec();
        bytes.extend_from_slice(valid);
        bytes.extend_from_slice(b"1000 !loss\r\n2000 ");
        bytes.extend_from_slice(valid);
        let mut simulation = Simulation::new();
        simulation.timed_replay = Some(nmea_replay::TimedReplay::parse(bytes).unwrap());
        let now = Local::now();
        assert_eq!(
            simulation
                .sample_with_capture_and_replay(0, now, true)
                .data
                .speed,
            Reading::valid(41)
        );
        assert_eq!(
            simulation
                .sample_with_capture_and_replay(1_000, now, true)
                .data
                .speed
                .quality,
            Quality::Unavailable
        );
        let recovered = simulation.sample_with_capture_and_replay(2_000, now, true);
        assert_eq!(recovered.data.speed, Reading::valid(41));
        assert_eq!(recovered.data.distance_tenths.quality, Quality::Stale);
    }

    #[test]
    fn rate_limited_primary_uses_backup_and_recovers_on_a_new_capture() {
        let sentence = |speed: &str| {
            let payload =
                format!("GPRMC,123519,A,4807.038,N,01131.000,E,{speed},084.4,230394,003.1,W");
            let checksum = payload.bytes().fold(0, |sum, byte| sum ^ byte);
            format!("${payload}*{checksum:02X}\r\n")
        };
        let normal = sentence("022.4");
        let jump = sentence("100.0");
        let bytes = format!("0 {normal}1000 {jump}2000 {normal}").into_bytes();
        let mut simulation = Simulation::new();
        simulation.timed_replay = Some(nmea_replay::TimedReplay::parse(bytes).unwrap());
        simulation.primary_speed_rate = Some(SpeedRateLimit::new(10));
        simulation.backup_enabled = true;
        let now = Local::now();
        assert_eq!(
            simulation
                .sample_with_capture_and_replay(0, now, true)
                .data
                .speed,
            Reading::valid(41)
        );
        assert_eq!(simulation.selected_speed_source, Some(0));
        assert_eq!(
            simulation
                .sample_with_capture_and_replay(1000, now, true)
                .data
                .speed,
            Reading::valid(61)
        );
        assert_eq!(simulation.selected_speed_source, Some(1));
        assert_eq!(
            simulation.speed_sources.source_state(0),
            Ok(SourceState::NonValid(Quality::Invalid))
        );
        assert_eq!(
            simulation
                .sample_with_capture_and_replay(2000, now, true)
                .data
                .speed,
            Reading::valid(41)
        );
        assert_eq!(simulation.selected_speed_source, Some(0));
    }

    #[test]
    fn virtual_framebuffer_renders_speed_expiry_without_another_sample() {
        let mut simulation = Simulation::new();
        simulation.timed_replay = Some(
            nmea_replay::TimedReplay::parse(
                b"500 $GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n"
                    .to_vec(),
            )
            .unwrap(),
        );
        let mut platform = VirtualPlatform::new();
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        platform.now_ms = 500;
        platform.sample = Some(simulation.sample_with_capture_and_replay(500, Local::now(), true));
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        assert_eq!(kernel.telemetry().speed, Reading::valid(41));
        let speed_pixels = |pixels: &[u8]| -> Vec<u8> {
            (102..185)
                .flat_map(|y| {
                    pixels[(y * 480 + 14) * 4..(y * 480 + 192) * 4]
                        .iter()
                        .copied()
                })
                .collect()
        };
        let before = speed_pixels(&platform.pixels);
        platform.now_ms = 5_499;
        assert!(!kernel.run_once(&mut platform).unwrap().received_telemetry);
        assert_eq!(kernel.telemetry().speed.quality, Quality::Valid);
        platform.now_ms = 5_500;
        let iteration = kernel.run_once(&mut platform).unwrap();
        assert!(!iteration.received_telemetry);
        assert!(iteration.rendered);
        assert_eq!(kernel.telemetry().speed.quality, Quality::Stale);
        assert_ne!(speed_pixels(&platform.pixels), before);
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
    fn backup_speed_takes_over_and_primary_recovers() {
        let mut simulation = Simulation::new();
        let now = Local::now();
        simulation.sample_at(0, now);
        assert_eq!(simulation.selected_speed_source, Some(0));
        simulation.backup_enabled = true;
        simulation.sample_at(1_000, now);
        assert_eq!(simulation.selected_speed_source, Some(0));
        simulation.speed_offline = true;
        let fallback = simulation.sample_at(2_000, now);
        assert_eq!(simulation.selected_speed_source, Some(1));
        assert_eq!(fallback.speed.quality, Quality::Valid);
        assert_eq!(fallback.distance_tenths.quality, Quality::Valid);
        assert_eq!(fallback.status, Status::Warning);
        simulation.speed_offline = false;
        let recovered = simulation.sample_at(3_000, now);
        assert_eq!(simulation.selected_speed_source, Some(0));
        assert_eq!(recovered.status, Status::Normal);
        simulation.backup_enabled = false;
        simulation.speed_offline = true;
        let outage = simulation.sample_at(4_000, now);
        assert_eq!(simulation.selected_speed_source, None);
        assert_eq!(outage.speed.quality, Quality::Unavailable);
        assert_eq!(outage.distance_tenths.quality, Quality::Stale);
    }

    #[test]
    fn conflicting_speed_update_cannot_be_revalidated_in_same_millisecond() {
        let mut simulation = Simulation::new();
        let now = Local::now();
        simulation.backup_enabled = true;
        simulation.sample_at(100, now);
        simulation.speed_offline = true;
        assert_eq!(
            simulation.sample_at(100, now).speed.quality,
            Quality::Unavailable
        );
        simulation.speed_offline = false;
        assert_eq!(
            simulation.sample_at(100, now).speed.quality,
            Quality::Unavailable
        );
        assert_eq!(simulation.selected_speed_source, None);
        assert_eq!(simulation.sample_at(101, now).speed.quality, Quality::Valid);
        assert_eq!(simulation.selected_speed_source, Some(0));
        assert_eq!(
            simulation.trip.metrics().distance_tenths.quality,
            Quality::Stale
        );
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
    fn held_pointer_at_start_cannot_navigate_until_released_and_pressed_again() {
        #[derive(Default)]
        struct Headless;
        impl platform::Presenter for Headless {
            type Error = ();
            fn present(&mut self, _: &[u32]) -> Result<(), ()> {
                Ok(())
            }
        }
        let viewport = Rect::new(0, 0, 480, 272);
        let mut pointer = PointerGesture::default();
        let mut platform = DesktopPlatform::new(Headless);
        let mut kernel = Kernel::new(viewport);
        pointer.sample(viewport, true, true, Some((350, 130)));
        if let Some(event) = pointer.sample(viewport, true, false, Some((100, 130))) {
            platform.enqueue(gesture_input(event));
        }
        kernel.run_once(&mut platform).unwrap();
        assert_eq!(kernel.screen(), axia_ui::Screen::Home);
        pointer.sample(viewport, true, true, Some((350, 130)));
        let event = pointer
            .sample(viewport, true, false, Some((100, 130)))
            .unwrap();
        platform.enqueue(gesture_input(event));
        kernel.run_once(&mut platform).unwrap();
        assert_eq!(kernel.screen(), axia_ui::Screen::Engine);
    }

    #[test]
    fn lost_command_cancels_active_swipe_without_discarding_accepted_commands() {
        #[derive(Default)]
        struct Headless;
        impl platform::Presenter for Headless {
            type Error = ();
            fn present(&mut self, _: &[u32]) -> Result<(), ()> {
                Ok(())
            }
        }
        let viewport = Rect::new(0, 0, 480, 272);
        let mut pointer = PointerGesture::default();
        let mut platform = DesktopPlatform::new(Headless);
        let mut kernel = Kernel::new(viewport);
        pointer.sample(viewport, true, false, Some((350, 130)));
        pointer.sample(viewport, true, true, Some((350, 130)));
        for _ in 0..64 {
            platform.enqueue(Input::Home);
        }
        platform.enqueue(Input::Trip);
        assert_eq!(platform.dropped_inputs(), 1);
        if platform.take_input_loss() {
            pointer.cancel();
        }
        assert!(pointer
            .sample(viewport, true, true, Some((100, 130)))
            .is_none());
        assert!(pointer
            .sample(viewport, true, false, Some((100, 130)))
            .is_none());
        assert_eq!(kernel.run_once(&mut platform).unwrap().inputs, 32);
        assert_eq!(kernel.run_once(&mut platform).unwrap().inputs, 32);
        assert_eq!(kernel.screen(), axia_ui::Screen::Home);
        pointer.sample(viewport, true, true, Some((350, 130)));
        let event = pointer
            .sample(viewport, true, false, Some((100, 130)))
            .unwrap();
        platform.enqueue(gesture_input(event));
        kernel.run_once(&mut platform).unwrap();
        assert_eq!(kernel.screen(), axia_ui::Screen::Engine);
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
        let mut pointer = PointerGesture::default();
        let viewport = Rect::new(0, 0, 480, 272);
        let (x, y) = mapper.map(1000, 1000).unwrap();
        assert!(pointer
            .sample(viewport, true, false, Some((x, y)))
            .is_none());
        assert!(pointer.sample(viewport, true, true, Some((x, y))).is_none());
        let (x, y) = mapper.map(3000, 1000).unwrap();
        assert!(matches!(
            pointer.sample(viewport, true, false, Some((x, y))),
            Some(axia_ui::Event::Next)
        ));
        assert_eq!(mapper.map(4001, 1000), None);
    }

    #[test]
    fn mouse_coordinates_are_validated_before_either_calibration() {
        use axia_hal::touch::CalibrationPoint;
        let output = Rect::new(0, 0, 480, 272);
        let linear = PointerMap::Linear(
            TouchMapper::new(
                Axis { start: 0, end: 479 },
                Axis { start: 0, end: 271 },
                output,
                false,
            )
            .unwrap(),
        );
        let point = |raw, pixel| CalibrationPoint { raw, pixel };
        let affine = PointerMap::Affine(
            AffineTouchMapper::new(
                [
                    point((0, 0), (0, 0)),
                    point((479, 0), (479, 0)),
                    point((0, 271), (0, 271)),
                ],
                output,
            )
            .unwrap(),
        );
        for mapper in [&linear, &affine] {
            assert_eq!(mapper.map_mouse(0.0, 0.0), Some((0, 0)));
            assert_eq!(mapper.map_mouse(479.9, 271.9), Some((479, 271)));
            for (x, y) in [
                (f32::NAN, 1.0),
                (1.0, f32::NAN),
                (f32::INFINITY, 1.0),
                (1.0, f32::NEG_INFINITY),
                (-0.1, 1.0),
                (1.0, -0.1),
                (480.0, 1.0),
                (1.0, 272.0),
                (f32::MAX, 1.0),
            ] {
                assert_eq!(mapper.map_mouse(x, y), None, "({x}, {y})");
            }
            let mut pointer = PointerGesture::default();
            pointer.sample(output, true, false, mapper.map_mouse(350.0, 130.0));
            pointer.sample(output, true, true, mapper.map_mouse(350.0, 130.0));
            assert!(pointer
                .sample(output, true, true, mapper.map_mouse(f32::NAN, 130.0))
                .is_none());
            assert!(pointer
                .sample(output, true, false, mapper.map_mouse(100.0, 130.0))
                .is_none());
            pointer.sample(output, true, true, mapper.map_mouse(350.0, 130.0));
            assert!(matches!(
                pointer.sample(output, true, false, mapper.map_mouse(100.0, 130.0)),
                Some(axia_ui::Event::Next)
            ));
        }
    }

    #[test]
    fn skew_calibration_drives_navigation_and_rejects_outside_gestures() {
        #[derive(Default)]
        struct Headless;
        impl platform::Presenter for Headless {
            type Error = ();
            fn present(&mut self, _: &[u32]) -> Result<(), ()> {
                Ok(())
            }
        }
        let viewport = Rect::new(0, 0, 480, 272);
        let config = "axia-touch-v1\npoint 100 200 0 0\npoint 1100 300 479 0\npoint 200 2200 0 271\ncheck 650 1250 240 136\ntolerance 0\n";
        let mapper = PointerMap::Affine(calibration::parse(config, viewport).unwrap());
        let mut pointer = PointerGesture::default();
        let mut platform = DesktopPlatform::new(Headless);
        let mut kernel = Kernel::new(viewport);
        pointer.sample(viewport, true, false, mapper.map(900, 1275));
        pointer.sample(viewport, true, true, mapper.map(900, 1275));
        assert!(pointer
            .sample(viewport, true, true, mapper.map(99, 200))
            .is_none());
        assert!(pointer
            .sample(viewport, true, false, mapper.map(400, 1225))
            .is_none());
        kernel.run_once(&mut platform).unwrap();
        assert_eq!(kernel.screen(), axia_ui::Screen::Home);
        pointer.sample(viewport, true, true, mapper.map(900, 1275));
        let event = pointer
            .sample(viewport, true, false, mapper.map(400, 1225))
            .unwrap();
        platform.enqueue(gesture_input(event));
        kernel.run_once(&mut platform).unwrap();
        assert_eq!(kernel.screen(), axia_ui::Screen::Engine);
    }

    #[test]
    fn debounced_signal_loss_cancels_swipe_until_a_new_release_and_press() {
        use axia_hal::button::{Debouncer, State};
        let viewport = Rect::new(0, 0, 480, 272);
        let mut input = Debouncer::new(10);
        let mut pointer = PointerGesture::default();
        let mut sample = |time, raw, position| {
            let state = input.sample(Some(time), raw).unwrap();
            pointer.sample(
                viewport,
                state != State::Unknown,
                state == State::Pressed,
                position,
            )
        };
        assert!(sample(0, Some(false), Some((350, 130))).is_none());
        assert!(sample(10, Some(false), Some((350, 130))).is_none());
        assert!(sample(20, Some(true), Some((350, 130))).is_none());
        assert!(sample(30, Some(true), Some((350, 130))).is_none());
        assert!(sample(40, None, None).is_none());
        assert!(sample(50, Some(true), Some((100, 130))).is_none());
        assert!(sample(60, Some(false), Some((100, 130))).is_none());
        assert!(sample(70, Some(false), Some((100, 130))).is_none());
        assert!(sample(80, Some(true), Some((350, 130))).is_none());
        assert!(sample(90, Some(true), Some((350, 130))).is_none());
        assert!(sample(100, Some(false), Some((100, 130))).is_none());
        assert!(matches!(
            sample(110, Some(false), Some((100, 130))),
            Some(axia_ui::Event::Next)
        ));
    }

    #[test]
    fn viewport_preview_preserves_custom_bounds_and_handles_small_regions() {
        let base = Rect::new(20, 30, 200, 100);
        let mut preview = ViewportPreview::new(base);
        assert_eq!(preview.current(), base);
        assert_eq!(preview.toggle(), Rect::new(40, 40, 160, 80));
        assert_eq!(preview.toggle(), base);
        let tiny = Rect::new(479, 271, 1, 1);
        let mut preview = ViewportPreview::new(tiny);
        assert_eq!(preview.toggle(), tiny);
    }

    #[test]
    fn viewport_change_cancels_active_swipe_and_renders_new_area() {
        use axia_ui::Screen;

        #[derive(Default)]
        struct Capture(Vec<u32>);
        impl platform::Presenter for Capture {
            type Error = ();
            fn present(&mut self, pixels: &[u32]) -> Result<(), ()> {
                self.0 = pixels.to_vec();
                Ok(())
            }
        }

        let base = Rect::new(0, 0, 480, 272);
        let mut preview = ViewportPreview::new(base);
        let mut kernel = Kernel::new(base);
        let mut platform = DesktopPlatform::new(Capture::default());
        kernel.run_once(&mut platform).unwrap();
        let full = platform.presenter.0.clone();

        let mut pointer = PointerGesture::default();
        pointer.sample(preview.current(), true, false, Some((350, 130)));
        assert!(pointer
            .sample(preview.current(), true, true, Some((350, 130)))
            .is_none());
        kernel.set_viewport(preview.toggle());
        assert!(pointer
            .sample(preview.current(), true, false, Some((100, 130)))
            .is_none());
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        assert_eq!(kernel.screen(), Screen::Home);
        assert_ne!(platform.presenter.0, full);

        assert!(pointer
            .sample(preview.current(), true, true, Some((350, 130)))
            .is_none());
        let event = pointer
            .sample(preview.current(), true, false, Some((100, 130)))
            .unwrap();
        platform.enqueue(gesture_input(event));
        kernel.run_once(&mut platform).unwrap();
        assert_eq!(kernel.screen(), Screen::Engine);
        kernel.set_viewport(preview.toggle());
        kernel.run_once(&mut platform).unwrap();

        let mut reference = DesktopPlatform::new(Capture::default());
        let mut fresh_kernel = Kernel::new(base);
        reference.enqueue(Input::Engine);
        fresh_kernel.run_once(&mut reference).unwrap();
        assert_eq!(platform.presenter.0, reference.presenter.0);
    }
}
