#![no_std]
#![no_main]

#[cfg(not(axia_qemu_armv6))]
compile_error!("axia-qemu-raspi-display requires --target armv6-none-eabi");

use axia_hal::{Input, Platform};
use axia_kernel::Kernel;
use axia_render::{Framebuffer, PixelFormat, Rect};
use axia_telemetry::{Quality, Reading, Sample, Status, Telemetry};
use core::{
    arch::{asm, global_asm},
    convert::Infallible,
    panic::PanicInfo,
};

// QEMU raspi0 only. This is not a GP-430 boot sequence or hardware driver.
global_asm!(
    r#"
    .syntax unified
    .arm
    .section .text.boot, "ax"
    .global _start
_start:
    cpsid if
    ldr sp, =__stack_top
    ldr r0, =__bss_start
    ldr r1, =__bss_end
    mov r2, #0
1:  cmp r0, r1
    strlo r2, [r0], #4
    blo 1b
    bl rust_main
2:  wfi
    b 2b
"#
);

const WIDTH: usize = 480;
const HEIGHT: usize = 272;
const BYTES: usize = WIDTH * HEIGHT * 2;
const MAIL_READ: usize = 0x2000_b880;
const MAIL_STATUS: usize = 0x2000_b898;
const MAIL_WRITE_STATUS: usize = 0x2000_b8b8;
const MAIL_WRITE: usize = 0x2000_b8a0;
const EMPTY: u32 = 0x4000_0000;
const FULL: u32 = 0x8000_0000;

// QEMU's legacy framebuffer mailbox consumes this 16-byte-aligned buffer.
#[repr(C, align(16))]
struct Request([u32; 10]);
static mut REQUEST: Request = Request([480, 272, 480, 272, 0, 16, 0, 0, 0, 0]);
static mut PIXELS: [u8; BYTES] = [0; BYTES];

fn write0(message: &'static [u8]) {
    // SAFETY: QEMU's semihosting SYS_WRITE0 reads this static NUL-terminated string.
    unsafe {
        asm!("svc #0x123456", inout("r0") 4u32 => _, in("r1") message.as_ptr(), options(nostack))
    };
}

fn framebuffer_address() -> Option<usize> {
    let request = core::ptr::addr_of_mut!(REQUEST).cast::<u32>();
    let address = request as usize;
    if address & 15 != 0 || address > u32::MAX as usize {
        return None;
    }
    // SAFETY: these registers and the DMA-visible request are specific to the
    // QEMU raspi0 model. Caches and interrupts remain disabled in this image.
    unsafe {
        let mut ready = false;
        for _ in 0..1_000_000 {
            if core::ptr::read_volatile(MAIL_WRITE_STATUS as *const u32) & FULL == 0 {
                ready = true;
                break;
            }
        }
        if !ready {
            return None;
        }
        core::ptr::write_volatile(MAIL_WRITE as *mut u32, address as u32 | 1);
        let mut completed = false;
        for _ in 0..1_000_000 {
            if core::ptr::read_volatile(MAIL_STATUS as *const u32) & EMPTY == 0
                && core::ptr::read_volatile(MAIL_READ as *const u32) == 1
            {
                completed = true;
                break;
            }
        }
        if !completed {
            return None;
        }
        if core::ptr::read_volatile(request) != WIDTH as u32
            || core::ptr::read_volatile(request.add(1)) != HEIGHT as u32
            || core::ptr::read_volatile(request.add(2)) != WIDTH as u32
            || core::ptr::read_volatile(request.add(3)) != HEIGHT as u32
            || core::ptr::read_volatile(request.add(5)) != 16
            || core::ptr::read_volatile(request.add(6)) != 0
            || core::ptr::read_volatile(request.add(7)) != 0
        {
            return None;
        }
        let pitch = core::ptr::read_volatile(request.add(4)) as usize;
        let bus_address = core::ptr::read_volatile(request.add(8));
        let size = core::ptr::read_volatile(request.add(9)) as usize;
        let base = (bus_address & 0x3fff_ffff) as usize;
        // The display RAM is separate from the 32 MiB test-image region in
        // raspi.ld. Validate the entire writable range before using it.
        if pitch != WIDTH * 2
            || size < BYTES
            || base < 0x0200_0000
            || base & 3 != 0
            || base.checked_add(BYTES).is_none_or(|end| end > 0x2000_0000)
        {
            return None;
        }
        Some(base)
    }
}

struct DisplayPlatform<'a> {
    pixels: &'a mut [u8],
    video: usize,
    sample: Option<Sample>,
}
impl Platform for DisplayPlatform<'_> {
    type PresentError = Infallible;
    fn poll_input(&mut self) -> Option<Input> {
        None
    }
    fn take_telemetry(&mut self) -> Option<Sample> {
        self.sample.take()
    }
    fn monotonic_ms(&mut self) -> Option<u64> {
        Some(0)
    }
    fn framebuffer(&mut self) -> Framebuffer<'_> {
        Framebuffer::new(
            self.pixels,
            WIDTH as u32,
            HEIGHT as u32,
            WIDTH * 2,
            PixelFormat::Rgb565,
        )
        .unwrap()
    }
    fn present(&mut self) -> Result<(), Infallible> {
        for (offset, bytes) in self.pixels.as_chunks::<4>().0.iter().enumerate() {
            let value = u32::from_le_bytes(*bytes);
            // SAFETY: the validated QEMU framebuffer is aligned, in video RAM,
            // large enough, and does not overlap the retained source buffer.
            unsafe { core::ptr::write_volatile((self.video as *mut u32).add(offset), value) };
        }
        Ok(())
    }
}

#[no_mangle]
extern "C" fn rust_main() -> ! {
    let Some(video) = framebuffer_address() else {
        panic!("QEMU framebuffer")
    };
    // SAFETY: this single-core image enters once, and owns the staging buffer.
    let pixels = unsafe { &mut *core::ptr::addr_of_mut!(PIXELS) };
    let sample = Telemetry {
        speed: Reading::valid(65),
        rpm: Reading::valid(2_380),
        engine_temp: Reading::valid(90),
        voltage_tenths: Reading::valid(139),
        outside_temp: Reading::valid(24),
        distance_tenths: Reading::valid(428),
        elapsed_seconds: Reading::valid(2_280),
        average_tenths: Reading::valid(676),
        day: 10,
        month: 12,
        year: 2026,
        hour: 15,
        minute: 12,
        clock_quality: Quality::Valid,
        status: Status::Normal,
    };
    let mut platform = DisplayPlatform {
        pixels,
        video,
        sample: Some(Sample::uniform(sample, Some(0))),
    };
    let mut kernel =
        Kernel::with_telemetry_timeout(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32), u64::MAX);
    let result = kernel.run_once(&mut platform).unwrap();
    if !result.rendered || !result.presented {
        panic!("render");
    }
    write0(b"AXIA: QEMU raspi0 display ready\n\0");
    loop {
        // This static demonstration has no configured input or wakeup source.
        unsafe {
            asm!("wfi", options(nomem, nostack));
        }
    }
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    write0(b"AXIA: QEMU raspi0 display FAILED\n\0");
    loop {
        core::hint::spin_loop();
    }
}
