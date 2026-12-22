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

/// Arguments for the QEMU-only non-returning transfer experiment.
#[cfg(target_arch = "arm")]
#[repr(C)]
pub struct QemuHandoff {
    pub pixels: *mut u8,
    pub reference: *const u8,
    pub stack_bottom: *const u32,
    pub stack_top: u32,
    pub expected_sctlr: u32,
    pub image_start: u32,
    pub image_end: u32,
}

/// QEMU-only entry point; semihosting reports success without returning.
///
/// # Safety
/// The caller must supply valid, disjoint framebuffer and reference regions,
/// a readable stack sentinel, and an exclusive, correctly mapped stack.
#[cfg(target_arch = "arm")]
#[no_mangle]
pub unsafe extern "C" fn axia_qemu_handoff_entry(context: *const QemuHandoff) -> ! {
    use core::arch::asm;

    let cpsr: u32;
    let sctlr: u32;
    let sp: u32;
    let pc: u32;
    asm!(
        "mrs {cpsr}, cpsr",
        "mrc p15, 0, {sctlr}, c1, c0, 0",
        "mov {sp}, sp",
        "adr {pc}, .",
        cpsr = out(reg) cpsr,
        sctlr = out(reg) sctlr,
        sp = out(reg) sp,
        pc = out(reg) pc,
        options(nomem, nostack, preserves_flags),
    );
    let context = &*context;
    let bottom = context.stack_bottom as u32;
    let observed_sctlr = sctlr & ((1 << 12) | (1 << 2) | 1);
    let state_matches = observed_sctlr == context.expected_sctlr;
    let address_matches = (context.image_start..context.image_end).contains(&pc);
    let mut valid = cpsr & 0xc0 == 0xc0 // IRQ and FIQ masked
        && cpsr & 0x1f != 0x10 // privileged mode
        && state_matches
        && address_matches
        && sp > bottom + 4
        && sp <= context.stack_top
        && context.stack_bottom.read_volatile() == 0x19a2_5c67;
    const FRAME_BYTES: usize = 480 * 272 * 2;
    if valid {
        valid = axia_kernel_probe(context.pixels, FRAME_BYTES as u32) == 0x4158_4b52;
    }
    if valid {
        let pixels = slice::from_raw_parts(context.pixels, FRAME_BYTES);
        let reference = slice::from_raw_parts(context.reference, FRAME_BYTES);
        valid = pixels == reference && context.stack_bottom.read_volatile() == 0x19a2_5c67;
    }
    let message: &[u8] = if valid {
        b"AXIA: handoff frame and state OK\n\0"
    } else if cpsr & 0x80 == 0 {
        b"AXIA: handoff rejected unmasked IRQ\n\0"
    } else if !state_matches {
        b"AXIA: handoff rejected MMU/cache state\n\0"
    } else if !address_matches {
        b"AXIA: handoff rejected execution address\n\0"
    } else {
        b"AXIA: handoff validation failed\n\0"
    };
    asm!("svc #0x123456", in("r0") 4u32, in("r1") message.as_ptr(), options(nostack));
    let reason = if valid { 0x20026u32 } else { 0x20023u32 };
    asm!("svc #0x123456", in("r0") 0x18u32, in("r1") reason, options(nostack));
    loop {
        core::hint::spin_loop();
    }
}
#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
