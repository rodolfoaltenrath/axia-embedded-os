//! Host-only comparison with the original per-pixel geometry.
use axia_render::{Color, Framebuffer, PixelFormat, Rect};
use std::hint::black_box;
use std::time::{Duration, Instant};

fn inside(x: i64, y: i64, bounds: (i64, i64, i64, i64), radius: i64) -> bool {
    let (left, top, right, bottom) = bounds;
    if x < left || x >= right || y < top || y >= bottom {
        return false;
    }
    let px = x * 2 + 1;
    let py = y * 2 + 1;
    let dx = if px < (left + radius) * 2 {
        (left + radius) * 2 - px
    } else if px > (right - radius) * 2 {
        px - (right - radius) * 2
    } else {
        0
    };
    let dy = if py < (top + radius) * 2 {
        (top + radius) * 2 - py
    } else if py > (bottom - radius) * 2 {
        py - (bottom - radius) * 2
    } else {
        0
    };
    dx * dx + dy * dy <= 4 * radius * radius
}

fn run(fast: bool, border: bool, bytes: &mut [u8], format: PixelFormat, bpp: usize) -> Duration {
    let mut fb = Framebuffer::new(bytes, 480, 272, 480 * bpp, format).unwrap();
    fb.set_clip(Rect::new(12, 8, 456, 256));
    let start = Instant::now();
    for i in 0..100 {
        let color = black_box(Color(i as u8, (i * 3) as u8, (i * 7) as u8));
        if fast {
            if border {
                fb.stroke_rounded(Rect::new(32, 16, 416, 240), 56, 10, color);
            } else {
                fb.fill_rounded(Rect::new(32, 16, 416, 240), 56, color);
            }
        } else {
            for y in 16..256i32 {
                for x in 32..448i32 {
                    if inside(i64::from(x), i64::from(y), (32, 16, 448, 256), 56)
                        && (!border || !inside(i64::from(x), i64::from(y), (42, 26, 438, 246), 46))
                    {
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
        for border in [false, true] {
            let mut fast = vec![0xa5; 480 * 272 * bpp];
            let mut reference = fast.clone();
            let fast_time = run(true, border, &mut fast, format, bpp);
            let reference_time = run(false, border, &mut reference, format, bpp);
            assert_eq!(fast, reference);
            println!("{name} {}: rows {fast_time:?}, pixel reference {reference_time:?} ({:.1}x); identical output",
                if border { "border" } else { "fill" }, reference_time.as_secs_f64() / fast_time.as_secs_f64());
        }
    }
}
