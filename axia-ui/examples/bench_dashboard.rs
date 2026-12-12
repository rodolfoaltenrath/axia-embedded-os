//! Host-only dashboard comparison; this does not predict target performance.
use std::hint::black_box;
use std::time::{Duration, Instant};

use axia_render::{Framebuffer, PixelFormat, Rect};
use axia_telemetry::{Reading, Status, Telemetry};
use axia_ui::{Dashboard, Event, Screen};

const WIDTH: usize = 480;
const HEIGHT: usize = 272;
const ITERATIONS: usize = 151;

fn run(screen: Screen, full: bool, pixels: &mut [u8]) -> (Duration, u64) {
    let mut fb = Framebuffer::new(
        pixels,
        WIDTH as u32,
        HEIGHT as u32,
        WIDTH * 2,
        PixelFormat::Rgb565,
    )
    .unwrap();
    let mut dashboard = Dashboard::new(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32));
    dashboard.event(Event::Select(screen));
    let mut sample = Telemetry {
        speed: Reading::valid(60),
        rpm: Reading::valid(2_000),
        elapsed_seconds: Reading::valid(0),
        status: Status::Normal,
        ..Telemetry::default()
    };
    dashboard.update(sample);
    dashboard.render_damage(&mut fb).unwrap();
    let mut total_area = 0u64;
    let start = Instant::now();
    for iteration in 0..ITERATIONS {
        match screen {
            Screen::Home => sample.speed = Reading::valid(60 + ((iteration + 1) % 2) as u16),
            Screen::Engine => sample.rpm = Reading::valid(2_000 + ((iteration + 1) % 2) as u16),
            Screen::Trip => {
                sample.elapsed_seconds = Reading::valid((((iteration + 1) % 2) * 60) as u32)
            }
        }
        dashboard.update(black_box(sample));
        if full {
            dashboard.invalidate_framebuffer();
        }
        let damage = dashboard
            .render_damage(&mut fb)
            .expect("changed field must redraw");
        assert!(damage.w > 0 && damage.h > 0);
        total_area += u64::from(damage.w) * u64::from(damage.h);
        black_box(&mut fb);
    }
    (start.elapsed(), total_area)
}

fn main() {
    for screen in [Screen::Home, Screen::Engine, Screen::Trip] {
        let mut partial = vec![0; WIDTH * HEIGHT * 2];
        let mut full = partial.clone();
        let (partial_time, partial_area) = run(screen, false, &mut partial);
        let (full_time, full_area) = run(screen, true, &mut full);
        assert_eq!(
            partial, full,
            "partial and full frames differ for {screen:?}"
        );
        println!(
            "{screen:?}: parcial {partial_time:?}, completo {full_time:?}; área média {}/{} pixels; quadros finais iguais",
            partial_area / ITERATIONS as u64,
            full_area / ITERATIONS as u64,
        );
    }
}
