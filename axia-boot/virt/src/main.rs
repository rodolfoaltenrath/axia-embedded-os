#![no_std]
#![no_main]

#[cfg(not(axia_qemu_armv7a))]
compile_error!("axia-qemu-virt requires --target armv7a-none-eabi");

use axia_hal::{Input, Platform};
use axia_kernel::Kernel;
use axia_render::{Framebuffer, PixelFormat, Rect};
use axia_telemetry::Sample;
use core::{
    arch::{asm, global_asm},
    convert::Infallible,
    panic::PanicInfo,
};

#[cfg(feature = "smoke")]
#[path = "../../stack_probe.rs"]
mod stack_probe;

// QEMU loads this ELF into RAM and enters in A32 state. This initializes only
// the test image's stack and BSS; it is not a boot sequence for the target device.
global_asm!(
    r#"
    .syntax unified
    .arm
    .section .text.boot, "ax"
    .global _start
    .type _start, %function
_start:
    cpsid if
    .if {probe}
    ldr r0, =__stack_bottom
    ldr r1, =__stack_top
    ldr r2, =0xa5a5a5a5
3:
    cmp r0, r1
    strlo r2, [r0], #4
    blo 3b
    .endif
    ldr sp, =__stack_top
    ldr r0, =__bss_start
    ldr r1, =__bss_end
    .if {probe}
    ldr r3, =BSS_PROBE
    mov r2, #0xa5
    str r2, [r3]
    .endif
    mov r2, #0
1:
    cmp r0, r1
    strlo r2, [r0], #4
    blo 1b
    bl rust_main
2:
    wfi
    b 2b
"#,
    probe = const cfg!(feature = "smoke") as u8,
);

const WIDTH: usize = 480;
const HEIGHT: usize = 272;
// Exercise non-tight line pitch without allocating padding after the last row.
const ROW_BYTES: usize = WIDTH * 2;
const STRIDE: usize = ROW_BYTES + 8;
const PIXEL_BYTES: usize = (HEIGHT - 1) * STRIDE + ROW_BYTES;
static mut PIXELS: [u8; PIXEL_BYTES] = [0; PIXEL_BYTES];
#[no_mangle]
static mut BSS_PROBE: u32 = 0;
extern "C" {
    static __stack_bottom: u8;
    static __stack_top: u8;
}

// Semihosting is exclusively for QEMU test output, not a hardware driver.
fn write0(message: &[u8]) {
    debug_assert_eq!(message.last(), Some(&0));
    // SAFETY: QEMU semihosting uses SVC with r0=SYS_WRITE0 and r1 pointing to
    // a NUL-terminated buffer, read synchronously by the test host.
    unsafe {
        asm!("svc #0x123456", inout("r0") 4u32 => _, in("r1") message.as_ptr(), options(nostack));
    }
}
#[cfg(feature = "smoke")]
fn exit(success: bool) -> ! {
    let reason = if success { 0x20026u32 } else { 0x20023u32 };
    // SAFETY: QEMU implements Arm semihosting SYS_EXIT for this test image.
    unsafe {
        asm!("svc #0x123456", inout("r0") 0x18u32 => _, in("r1") reason, options(nostack));
    }
    loop {
        core::hint::spin_loop();
    }
}

struct MemoryPlatform<'a> {
    pixels: &'a mut [u8],
    input: Option<Input>,
}
impl Platform for MemoryPlatform<'_> {
    type PresentError = Infallible;
    fn poll_input(&mut self) -> Option<Input> {
        self.input.take()
    }
    fn take_telemetry(&mut self) -> Option<Sample> {
        None
    }
    fn monotonic_ms(&mut self) -> Option<u64> {
        None
    }
    fn framebuffer(&mut self) -> Framebuffer<'_> {
        Framebuffer::new(
            self.pixels,
            WIDTH as u32,
            HEIGHT as u32,
            STRIDE,
            PixelFormat::Rgb565,
        )
        .expect("framebuffer")
    }
    fn present(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

#[no_mangle]
extern "C" fn rust_main() -> ! {
    // SAFETY: startup clears BSS and calls this entry once on the sole QEMU CPU,
    // with interrupts disabled. No other references to these statics are created.
    let pixels = unsafe { &mut *core::ptr::addr_of_mut!(PIXELS) };
    // SAFETY: this volatile read verifies startup initialized the dedicated BSS probe.
    if unsafe { core::ptr::read_volatile(core::ptr::addr_of!(BSS_PROBE)) } != 0 {
        panic!("BSS");
    }
    let mut platform = MemoryPlatform {
        pixels,
        input: None,
    };
    let mut kernel = Kernel::new(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32));
    let first = kernel.run_once(&mut platform).unwrap();
    if !first.rendered || !first.presented {
        panic!("initial render");
    }
    let before = platform
        .pixels
        .iter()
        .fold(0u32, |a, &p| a.wrapping_mul(31).wrapping_add(u32::from(p)));
    if before == 0 {
        panic!("empty framebuffer");
    }
    let idle = kernel.run_once(&mut platform).unwrap();
    if idle.rendered || idle.presented {
        panic!("idle");
    }
    platform.input = Some(Input::Next);
    let navigation = kernel.run_once(&mut platform).unwrap();
    if navigation.inputs != 1
        || !navigation.rendered
        || !navigation.presented
        || kernel.screen() != axia_ui::Screen::Engine
    {
        panic!("navigation");
    }
    let after = platform
        .pixels
        .iter()
        .fold(0u32, |a, &p| a.wrapping_mul(31).wrapping_add(u32::from(p)));
    if before == after {
        panic!("framebuffer unchanged");
    }
    for row in 0..HEIGHT - 1 {
        if platform.pixels[row * STRIDE + ROW_BYTES..(row + 1) * STRIDE]
            .iter()
            .any(|&byte| byte != 0)
        {
            panic!("framebuffer padding");
        }
    }
    let sp: usize;
    // SAFETY: reading SP and the linker-defined bounds has no side effects.
    unsafe {
        asm!("mov {}, sp", out(reg) sp, options(nomem, nostack, preserves_flags));
    }
    let low = core::ptr::addr_of!(__stack_bottom) as usize;
    let high = core::ptr::addr_of!(__stack_top) as usize;
    if sp < low || sp > high {
        panic!("stack pointer");
    }
    #[cfg(feature = "smoke")]
    {
        use axia_render::pitched::{copy_rgb565, Layout};
        let source = Layout {
            width: 3,
            height: 2,
            origin: 0,
            x_stride: 2,
            y_stride: STRIDE as i32,
        };
        let target = Layout {
            width: 3,
            height: 2,
            origin: 16,
            x_stride: -8,
            y_stride: 2,
        };
        let mut rotated = [0xa5; 24];
        copy_rgb565(
            platform.pixels,
            source,
            &mut rotated,
            target,
            Rect::new(0, 0, 3, 2),
        )
        .expect("pitched copy");
        for y in 0..2usize {
            for x in 0..3usize {
                let source_offset = y * STRIDE + x * 2;
                let target_offset = 16 - x * 8 + y * 2;
                if rotated[target_offset..target_offset + 2]
                    != platform.pixels[source_offset..source_offset + 2]
                {
                    panic!("pitched copy pixels");
                }
            }
        }
        if rotated[4..8] != [0xa5; 4]
            || rotated[12..16] != [0xa5; 4]
            || rotated[20..24] != [0xa5; 4]
        {
            panic!("pitched copy padding");
        }
        write0(b"AXIA: pitched framebuffer copy OK\n\0");
        let mut trip = axia_telemetry::trip::Trip::new(60_000);
        trip.observe(0, axia_telemetry::Reading::valid(60)).unwrap();
        trip.observe(60_000, axia_telemetry::Reading::valid(0))
            .unwrap();
        if trip.snapshot().distance_mm != 1_000_000
            || trip.metrics().average_tenths != axia_telemetry::Reading::valid(600)
        {
            panic!("trip integration");
        }
        write0(b"AXIA: trip integration OK\n\0");
        // SAFETY: this test painted the dedicated stack before Rust and left
        // IRQ/FIQ masked for the whole single-core execution.
        unsafe { stack_probe::report(low, high, b"AXIA: ARMv7-A observed stack: \0") };
    }
    write0(b"AXIA: ARMv7-A boot OK; BSS OK; render OK; navigation OK\n\0");
    #[cfg(feature = "smoke")]
    exit(true);
    #[cfg(not(feature = "smoke"))]
    loop {
        // SAFETY: WFI has no memory operands. This isolated QEMU image has no
        // configured interrupts and therefore intentionally remains asleep.
        unsafe {
            asm!("wfi", options(nomem, nostack));
        }
    }
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    write0(b"AXIA: ARMv7-A boot FAILED\n\0");
    #[cfg(feature = "smoke")]
    exit(false);
    #[cfg(not(feature = "smoke"))]
    loop {
        core::hint::spin_loop();
    }
}
