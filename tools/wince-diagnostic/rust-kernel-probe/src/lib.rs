#![no_std]
use axia_hal::{Input, Platform};
use axia_kernel::Kernel;
use axia_render::{Framebuffer, PixelFormat, Rect};
use axia_telemetry::Sample;
use core::{convert::Infallible, panic::PanicInfo, slice};
struct MemoryPlatform<'a> {
    pixels: &'a mut [u8],
}
impl Platform for MemoryPlatform<'_> {
    type PresentError = Infallible;
    fn poll_input(&mut self) -> Option<Input> {
        None
    }
    fn take_telemetry(&mut self) -> Option<Sample> {
        None
    }
    fn monotonic_ms(&mut self) -> Option<u64> {
        Some(0)
    }
    fn framebuffer(&mut self) -> Framebuffer<'_> {
        Framebuffer::new(self.pixels, 480, 272, 960, PixelFormat::Rgb565).unwrap()
    }
    fn present(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}
/// # Safety
/// The pointer must refer to `len` writable bytes, exclusively borrowed.
#[no_mangle]
pub unsafe extern "C" fn axia_kernel_probe(pixels: *mut u8, len: u32) -> u32 {
    if pixels.is_null() || len != 480 * 272 * 2 {
        return 0;
    }
    let mut platform = MemoryPlatform {
        pixels: slice::from_raw_parts_mut(pixels, len as usize),
    };
    let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
    let Ok(iteration) = kernel.run_once(&mut platform);
    if iteration.rendered && iteration.presented {
        0x4158_4b52
    } else {
        0
    }
}
#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
