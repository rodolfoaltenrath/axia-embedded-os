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
#[cfg(feature = "functional-smoke")]
const TARGET_PITCH: usize = HEIGHT * 2 + 8;
#[cfg(feature = "functional-smoke")]
static mut TARGET_PIXELS: [u8; WIDTH * TARGET_PITCH] = [0; WIDTH * TARGET_PITCH];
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

#[cfg(feature = "smoke")]
fn rgba_image_smoke() {
    use axia_render::Color;
    let source = [255, 0, 0, 128, 3, 5, 7, 255];
    let mut pixels = [0u8; 8];
    let mut fb = Framebuffer::new(&mut pixels, 2, 1, 8, PixelFormat::Xrgb8888).unwrap();
    fb.fill(Rect::new(0, 0, 2, 1), Color(0, 0, 255));
    fb.blit_rgba(0, 0, (2, 1), 8, &source).unwrap();
    assert_eq!(pixels, [127, 0, 128, 0, 7, 5, 3, 0]);
    write0(b"AXIA: RGBA image composition OK\n\0");
}

#[cfg(feature = "smoke")]
fn nmea_speed_smoke() {
    use axia_telemetry::{
        aggregate::Update,
        nmea::speed_stream::SpeedStream,
        sources::{SourceTimeouts, Sources},
        trip::Trip,
        Quality, Reading,
    };

    let mut stream = SpeedStream::new(100).unwrap();
    let mut sources = Sources::new(SourceTimeouts::uniform([1_000]));
    let mut trip = Trip::new(1_000);
    let mut output = None;
    for &byte in b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n" {
        if let Some(event) = stream.push(byte, Some(100), Some(110), Some(90)).unwrap() {
            output = Some(event);
        }
    }
    sources
        .observe(
            0,
            Update {
                speed: output.unwrap().update,
                ..Update::default()
            },
            Some(110),
        )
        .unwrap();
    let snapshot = sources.evaluate(Some(110));
    assert_eq!(snapshot.sample.data.speed, Reading::valid(41));
    assert_eq!(snapshot.sample.captured_at_ms.speed, Some(90));
    trip.observe_until(110, snapshot.sample.data.speed, snapshot.speed_deadline_ms)
        .unwrap();
    stream.push(b'$', Some(120), Some(120), None).unwrap();
    let timeout = stream.expire(Some(220)).unwrap().unwrap();
    sources
        .observe(
            0,
            Update {
                speed: timeout.update,
                ..Update::default()
            },
            Some(220),
        )
        .unwrap();
    let snapshot = sources.evaluate(Some(220));
    trip.observe_until(220, snapshot.sample.data.speed, snapshot.speed_deadline_ms)
        .unwrap();
    assert_eq!(snapshot.sample.data.speed.quality, Quality::Unavailable);
    assert_eq!(trip.metrics().distance_tenths.quality, Quality::Stale);
    write0(b"AXIA: NMEA speed stream OK\n\0");
}

#[cfg(feature = "smoke")]
fn fault_journal_smoke() {
    use axia_kernel::fault_record::{journal, FaultRecord};
    struct Memory([[u8; journal::RECORD_SIZE]; 2]);
    impl journal::Slots for Memory {
        type Error = Infallible;
        fn read(
            &mut self,
            slot: usize,
            out: &mut [u8; journal::RECORD_SIZE],
        ) -> Result<(), Infallible> {
            *out = self.0[slot];
            Ok(())
        }
        fn write(
            &mut self,
            slot: usize,
            data: &[u8; journal::RECORD_SIZE],
        ) -> Result<(), Infallible> {
            self.0[slot] = *data;
            Ok(())
        }
        fn sync(&mut self) -> Result<(), Infallible> {
            Ok(())
        }
    }
    let mut storage = Memory([[0xff; journal::RECORD_SIZE]; 2]);
    let fault = FaultRecord {
        code: 7,
        context: [1, 2, 3, 4],
    };
    let retained = fault.encode();
    let imported = journal::import_retained(&mut storage, &retained).unwrap();
    if journal::import_retained(&mut storage, &retained) != Ok(imported) {
        panic!("fault journal duplicate import");
    }
    if journal::load(&mut storage).unwrap().unwrap().record != Some(fault) {
        panic!("fault journal load");
    }
    let cleared = journal::clear(&mut storage).unwrap();
    if journal::clear(&mut storage) != Ok(cleared) {
        panic!("fault journal duplicate clear");
    }
    for slot in 0..2 {
        let mut corrupt = Memory(storage.0);
        corrupt.0[slot][20] ^= 1;
        let checkpoint = journal::load(&mut corrupt).unwrap().unwrap();
        if checkpoint.record.is_some() || !checkpoint.recovered {
            panic!("fault journal clear");
        }
    }
    write0(b"AXIA: fault journal OK\n\0");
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
        fault_journal_smoke();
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
        #[cfg(feature = "functional-smoke")]
        functional_smoke(&mut kernel, &mut platform);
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
        nmea_speed_smoke();
        rgba_image_smoke();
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

#[cfg(feature = "functional-smoke")]
fn functional_smoke(kernel: &mut Kernel, platform: &mut MemoryPlatform<'_>) {
    use axia_hal::touch::{Axis, TouchMapper};
    use axia_render::pitched::{copy_rgb565, Layout};
    use axia_ui::{Event, PointerGesture, Screen};

    let viewport = Rect::new(0, 0, WIDTH as u32, HEIGHT as u32);
    let mapper = TouchMapper::new(
        Axis {
            start: 0,
            end: 4095,
        },
        Axis {
            start: 0,
            end: 4095,
        },
        viewport,
        false,
    )
    .expect("synthetic touch calibration");
    let source = Layout {
        width: WIDTH as u32,
        height: HEIGHT as u32,
        origin: 0,
        x_stride: 2,
        y_stride: STRIDE as i32,
    };
    let target = Layout {
        width: WIDTH as u32,
        height: HEIGHT as u32,
        origin: (WIDTH - 1) * TARGET_PITCH,
        x_stride: -(TARGET_PITCH as i32),
        y_stride: 2,
    };
    // SAFETY: one CPU, interrupts masked, and this function is called once.
    let displayed = unsafe { &mut *core::ptr::addr_of_mut!(TARGET_PIXELS) };
    displayed.fill(0xa5);
    let mut pointer = PointerGesture::default();
    assert!(pointer.sample(viewport, true, false, None).is_none());
    let mut hashes = [0u32; 3];
    for (index, screen) in [Screen::Engine, Screen::Trip, Screen::Home]
        .into_iter()
        .enumerate()
    {
        assert_eq!(kernel.screen(), screen);
        copy_rgb565(platform.pixels, source, displayed, target, viewport)
            .expect("full framebuffer copy");
        let mut hash = 0u32;
        for x in 0..WIDTH {
            let column = (WIDTH - 1 - x) * TARGET_PITCH;
            for y in 0..HEIGHT {
                let src = y * STRIDE + x * 2;
                let dst = column + y * 2;
                assert_eq!(&displayed[dst..dst + 2], &platform.pixels[src..src + 2]);
                hash = hash
                    .wrapping_mul(31)
                    .wrapping_add(u32::from(displayed[dst]));
                hash = hash
                    .wrapping_mul(31)
                    .wrapping_add(u32::from(displayed[dst + 1]));
            }
            assert!(displayed[column + HEIGHT * 2..column + TARGET_PITCH]
                .iter()
                .all(|&b| b == 0xa5));
        }
        hashes[index] = hash;
        if index == 2 {
            break;
        }
        let start = mapper.map(3500, 2000);
        let end = mapper.map(500, 2000);
        assert!(pointer.sample(viewport, true, true, start).is_none());
        assert!(pointer.sample(viewport, true, true, end).is_none());
        assert!(matches!(
            pointer.sample(viewport, true, false, end),
            Some(Event::Next)
        ));
        platform.input = Some(Input::Next);
        let report = kernel.run_once(platform).unwrap();
        assert!(report.rendered && report.presented && report.inputs == 1);
    }
    assert!(hashes[0] != hashes[1] && hashes[1] != hashes[2] && hashes[0] != hashes[2]);
    write0(b"AXIA: full frames and touch navigation OK\n\0");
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
