//! Host-only comparison against the previous per-pixel circle algorithm.
use axia_render::{Color, Framebuffer, PixelFormat, Rect};
use std::hint::black_box;
use std::time::{Duration, Instant};

fn run(fast: bool, bytes: &mut [u8], format: PixelFormat, bpp: usize) -> Duration {
    let mut fb = Framebuffer::new(bytes, 480, 272, 480 * bpp, format).unwrap();
    fb.set_clip(Rect::new(12, 8, 456, 256));
    let start = Instant::now();
    for i in 0..200 {
        let color = black_box(Color(i as u8, (i * 3) as u8, (i * 7) as u8));
        if fast {
            fb.circle(240, 136, 120, color);
        } else {
            for y in 16..=256i32 {
                for x in 120..=360i32 {
                    let dx = i128::from(x - 240);
                    let dy = i128::from(y - 136);
                    if dx * dx + dy * dy <= 120i128 * 120 {
                        fb.pixel(x, y, color);
                    }
                }
            }
        }
        black_box(&mut fb);
    }
    start.elapsed()
}

fn main() {
    for (name, format, bpp) in [
        ("RGB565", PixelFormat::Rgb565, 2),
        ("XRGB8888", PixelFormat::Xrgb8888, 4),
    ] {
        let mut fast = vec![0xa5; 480 * 272 * bpp];
        let mut reference = fast.clone();
        let fast_time = run(true, &mut fast, format, bpp);
        let reference_time = run(false, &mut reference, format, bpp);
        assert_eq!(fast, reference);
        println!(
            "{name}: circle {fast_time:?}, pixel reference {reference_time:?} ({:.1}x); identical output",
            reference_time.as_secs_f64() / fast_time.as_secs_f64()
        );
    }
}
