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

/// QEMU test bridge; it does not establish execution permissions or cache state.
///
/// # Safety
/// The pointers must designate disjoint, valid regions of the given lengths;
/// destination must be writable and mapped at its current 32-bit address.
#[no_mangle]
pub unsafe extern "C" fn axia_qemu_load_image(
    packed: *const u8,
    packed_len: u32,
    destination: *mut u8,
    destination_len: u32,
) -> u32 {
    if packed.is_null() || destination.is_null() {
        return 0;
    }
    let packed = slice::from_raw_parts(packed, packed_len as usize);
    let buffer = slice::from_raw_parts_mut(destination, destination_len as usize);
    axia_image_loader::load(packed, buffer, destination as u32)
        .map(|image| image.entry)
        .unwrap_or(0)
}
#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
