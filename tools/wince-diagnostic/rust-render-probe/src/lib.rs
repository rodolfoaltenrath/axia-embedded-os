#![no_std]

use axia_render::{Color, Framebuffer, PixelFormat, Rect};
use core::{panic::PanicInfo, slice};

/// Draw using the project's real renderer into the caller's RGB565 buffer.
///
/// # Safety
/// `pixels` must address at least `len` writable bytes with exclusive access.
#[no_mangle]
pub unsafe extern "C" fn axia_render_probe(pixels: *mut u8, len: u32) -> u32 {
    if pixels.is_null() || len != 480 * 272 * 2 {
        return 0;
    }
    let data = slice::from_raw_parts_mut(pixels, len as usize);
    let Some(mut frame) = Framebuffer::new(data, 480, 272, 960, PixelFormat::Rgb565) else {
        return 0;
    };
    for (x, color) in [
        (0, Color(255, 0, 0)),
        (120, Color(0, 255, 0)),
        (240, Color(0, 0, 255)),
        (360, Color(255, 255, 255)),
    ] {
        frame.fill(Rect::new(x, 0, 120, 272), color);
    }
    0x4158_4652
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
