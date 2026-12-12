//! Host-only comparison of mask composition with the per-pixel reference.
use axia_render::{Color, Framebuffer, PixelFormat, Rect};
use std::hint::black_box;
use std::time::{Duration, Instant};

fn run(fast: bool, bytes: &mut [u8], format: PixelFormat, bpp: usize, mask: &[u8]) -> Duration {
    let mut fb = Framebuffer::new(bytes, 480, 272, 480 * bpp, format).unwrap();
    fb.set_clip(Rect::new(12, 8, 456, 256));
    let start = Instant::now();
    for i in 0..500 {
        let color = black_box(Color(i as u8, (i * 3) as u8, (i * 7) as u8));
        if fast {
            fb.blit_mask(100, 80, (128, 64), 128, black_box(mask), color)
                .unwrap();
        } else {
            for y in 0..64 {
                for x in 0..128 {
                    fb.blend_pixel(100 + x as i32, 80 + y as i32, color, mask[y * 128 + x]);
                }
            }
        }
        black_box(&mut fb);
    }
    start.elapsed()
}

fn main() {
    let mask: Vec<u8> = (0..128 * 64)
        .map(|i| match i % 3 {
            0 => 0,
            1 => 255,
            _ => (i * 37) as u8,
        })
        .collect();
    for (name, format, bpp) in [
        ("RGB565", PixelFormat::Rgb565, 2),
        ("XRGB8888", PixelFormat::Xrgb8888, 4),
    ] {
        let mut fast = vec![0xa5; 480 * 272 * bpp];
        let mut reference = fast.clone();
        let fast_time = run(true, &mut fast, format, bpp, &mask);
        let reference_time = run(false, &mut reference, format, bpp, &mask);
        assert_eq!(fast, reference);
        println!("{name}: mask {fast_time:?}, pixel reference {reference_time:?} ({:.1}x); identical output",
            reference_time.as_secs_f64() / fast_time.as_secs_f64());
    }
}
