//! Host-only dashboard comparison; this does not predict target performance.
use std::hint::black_box;
use std::time::{Duration, Instant};

use axia_render::{Framebuffer, PixelFormat, Rect};
use axia_telemetry::{Reading, Status, Telemetry};
use axia_ui::{Dashboard, Event, Screen};

const WIDTH: usize = 480;
const HEIGHT: usize = 272;
const ITERATIONS: usize = 151;

fn initial_sample() -> Telemetry {
    Telemetry {
        speed: Reading::valid(60),
        rpm: Reading::valid(2_000),
        elapsed_seconds: Reading::valid(0),
        status: Status::Normal,
        ..Telemetry::default()
    }
}

fn advance(sample: &mut Telemetry, screen: Screen, iteration: usize) {
    match screen {
        Screen::Home => sample.speed = Reading::valid(60 + ((iteration + 1) % 2) as u16),
        Screen::Engine => sample.rpm = Reading::valid(2_000 + ((iteration + 1) % 2) as u16),
        Screen::Trip => {
            sample.elapsed_seconds = Reading::valid((((iteration + 1) % 2) * 60) as u32)
        }
    }
}

fn dashboard(screen: Screen, viewport: Rect, sample: Telemetry) -> Dashboard {
    let mut dashboard = Dashboard::new(viewport);
    dashboard.event(Event::Select(screen));
    dashboard.update(sample);
    dashboard
}

fn framebuffer(bytes: &mut [u8], format: PixelFormat, stride: usize) -> Framebuffer<'_> {
    Framebuffer::new(bytes, WIDTH as u32, HEIGHT as u32, stride, format).unwrap()
}

// Check each intermediate frame separately from timing, including row padding.
fn verify(screen: Screen, viewport: Rect, format: PixelFormat, stride: usize, bpp: usize) {
    let len = stride * (HEIGHT - 1) + WIDTH * bpp;
    let mut partial = vec![0xa5; len];
    let mut full = partial.clone();
    let mut sample = initial_sample();
    let mut partial_dashboard = dashboard(screen, viewport, sample);
    let mut full_dashboard = dashboard(screen, viewport, sample);
    partial_dashboard
        .render_damage(&mut framebuffer(&mut partial, format, stride))
        .unwrap();
    full_dashboard
        .render_damage(&mut framebuffer(&mut full, format, stride))
        .unwrap();
    assert_eq!(partial, full, "initial frame for {screen:?}, {viewport:?}");
    for iteration in 0..ITERATIONS {
        advance(&mut sample, screen, iteration);
        partial_dashboard.update(sample);
        full_dashboard.update(sample);
        full_dashboard.invalidate_framebuffer();
        partial_dashboard
            .render_damage(&mut framebuffer(&mut partial, format, stride))
            .expect("changed field must redraw");
        full_dashboard
            .render_damage(&mut framebuffer(&mut full, format, stride))
            .expect("full frame must redraw");
        assert_eq!(
            partial, full,
            "frame {iteration} for {screen:?}, {viewport:?}"
        );
        for row in 0..HEIGHT - 1 {
            assert!(
                partial[row * stride + WIDTH * bpp..(row + 1) * stride]
                    .iter()
                    .all(|&byte| byte == 0xa5),
                "padding changed on row {row}"
            );
        }
    }
}

fn run(
    screen: Screen,
    viewport: Rect,
    format: PixelFormat,
    stride: usize,
    full: bool,
    pixels: &mut [u8],
) -> (Duration, u64) {
    let mut fb = framebuffer(pixels, format, stride);
    let mut sample = initial_sample();
    let mut dashboard = dashboard(screen, viewport, sample);
    dashboard.render_damage(&mut fb).unwrap();
    let mut total_area = 0u64;
    let start = Instant::now();
    for iteration in 0..ITERATIONS {
        advance(&mut sample, screen, iteration);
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
    for (name, format, bpp) in [
        ("RGB565", PixelFormat::Rgb565, 2),
        ("XRGB8888", PixelFormat::Xrgb8888, 4),
    ] {
        // Padding and the absent final-row padding exercise a supported layout.
        let stride = WIDTH * bpp + 8;
        let len = stride * (HEIGHT - 1) + WIDTH * bpp;
        for (viewport_name, viewport) in [
            ("inteiro", Rect::new(0, 0, 480, 272)),
            ("recuado", Rect::new(40, 26, 400, 220)),
        ] {
            for screen in [Screen::Home, Screen::Engine, Screen::Trip] {
                verify(screen, viewport, format, stride, bpp);
                let mut partial = vec![0xa5; len];
                let mut full = partial.clone();
                let (partial_time, partial_area) =
                    run(screen, viewport, format, stride, false, &mut partial);
                let (full_time, full_area) = run(screen, viewport, format, stride, true, &mut full);
                assert_eq!(
                    partial, full,
                    "timed final frames differ for {screen:?}, {viewport:?}"
                );
                println!("{name} {viewport_name} {screen:?}: parcial {partial_time:?}, completo {full_time:?}; área média {}/{} pixels; {ITERATIONS} quadros conferidos", partial_area / ITERATIONS as u64, full_area / ITERATIONS as u64);
            }
        }
    }
}
