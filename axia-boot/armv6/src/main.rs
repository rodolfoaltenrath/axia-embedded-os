#![no_std]
#![no_main]

#[cfg(not(axia_qemu_armv6))]
compile_error!("axia-qemu-armv6 requires --target armv6-none-eabi");

use axia_hal::{clock::CounterClock, Input, Platform, WaitPlatform};
use axia_kernel::Kernel;
use axia_render::{Framebuffer, PixelFormat, Rect};
use axia_telemetry::Sample;
use core::{
    arch::{asm, global_asm},
    convert::Infallible,
    panic::PanicInfo,
};

#[path = "../../stack_probe.rs"]
mod stack_probe;

// QEMU Raspberry Pi Zero RAM test, unrelated to the target device boot chain.
global_asm!(
    r#"
    .syntax unified
    .arm
    .section .text.boot, "ax"
    .global _start
    .type _start, %function
_start:
    cpsid if
    ldr r0, =__stack_bottom
    ldr r1, =__stack_top
    ldr r2, =0xa5a5a5a5
3:
    cmp r0, r1
    strlo r2, [r0], #4
    blo 3b
    ldr sp, =__stack_top
    ldr r0, =__bss_start
    ldr r1, =__bss_end
    ldr r3, =BSS_PROBE
    mov r2, #0xa5
    str r2, [r3]
    mov r2, #0
1:
    cmp r0, r1
    strlo r2, [r0], #4
    blo 1b
    bl rust_main
2:  b 2b
"#
);

const WIDTH: usize = 480;
const HEIGHT: usize = 272;
static mut PIXELS: [u8; WIDTH * HEIGHT * 2] = [0; WIDTH * HEIGHT * 2];
#[no_mangle]
static mut BSS_PROBE: u32 = 0;
extern "C" {
    static __stack_bottom: u8;
    static __stack_top: u8;
}

fn write0(message: &[u8]) {
    debug_assert_eq!(message.last(), Some(&0));
    // SAFETY: QEMU semihosting reads the NUL-terminated buffer synchronously.
    unsafe {
        asm!("svc #0x123456", inout("r0") 4u32 => _, in("r1") message.as_ptr(), options(nostack));
    }
}
fn exit(success: bool) -> ! {
    let reason = if success { 0x20026u32 } else { 0x20023u32 };
    // SAFETY: SYS_EXIT is provided by QEMU semihosting in this test only.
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
    telemetry: Option<Sample>,
    clock: Option<CounterClock>,
}
impl Platform for MemoryPlatform<'_> {
    type PresentError = Infallible;
    fn poll_input(&mut self) -> Option<Input> {
        self.input.take()
    }
    fn take_telemetry(&mut self) -> Option<Sample> {
        self.telemetry.take()
    }
    fn monotonic_ms(&mut self) -> Option<u64> {
        let clock = self.clock.as_mut()?;
        // SAFETY: this image only runs on QEMU raspi0, whose emulated system
        // timer exposes a 32-bit, read-only counter at this address.
        let raw = unsafe { core::ptr::read_volatile(0x2000_3004 as *const u32) };
        clock.sample(raw).ok()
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
        Ok(())
    }
}

// Synthetic presentation failures for this QEMU-only memory framebuffer.
struct FailingPresenter<'a, 'b> {
    inner: &'a mut MemoryPlatform<'b>,
    now: u64,
    failures: u8,
    attempts: u8,
    wait_deadline: Option<u64>,
}
impl WaitPlatform for FailingPresenter<'_, '_> {
    type WaitError = Infallible;
    fn wait_for_work(&mut self, deadline: Option<u64>) -> Result<(), Infallible> {
        // Synthetic wait: record the deadline and return immediately.
        self.wait_deadline = deadline;
        Ok(())
    }
}

// Synthetic clock whose second observation regresses inside one kernel cycle.
struct RegressingClock<P> {
    inner: P,
    reads: u8,
}
impl<P: Platform> Platform for RegressingClock<P> {
    type PresentError = P::PresentError;
    fn poll_input(&mut self) -> Option<Input> {
        self.inner.poll_input()
    }
    fn take_telemetry(&mut self) -> Option<Sample> {
        self.inner.take_telemetry()
    }
    fn monotonic_ms(&mut self) -> Option<u64> {
        self.reads += 1;
        Some(if self.reads == 1 { 100 } else { 99 })
    }
    fn framebuffer(&mut self) -> Framebuffer<'_> {
        self.inner.framebuffer()
    }
    fn present(&mut self) -> Result<(), Self::PresentError> {
        self.inner.present()
    }
    fn present_damage(&mut self, damage: Rect) -> Result<(), Self::PresentError> {
        self.inner.present_damage(damage)
    }
}
impl Platform for FailingPresenter<'_, '_> {
    type PresentError = ();
    fn poll_input(&mut self) -> Option<Input> {
        self.inner.poll_input()
    }
    fn take_telemetry(&mut self) -> Option<Sample> {
        self.inner.take_telemetry()
    }
    fn monotonic_ms(&mut self) -> Option<u64> {
        Some(self.now)
    }
    fn framebuffer(&mut self) -> Framebuffer<'_> {
        self.inner.framebuffer()
    }
    fn present(&mut self) -> Result<(), ()> {
        self.attempts += 1;
        if self.failures != 0 {
            self.failures -= 1;
            Err(())
        } else {
            Ok(())
        }
    }
}

#[no_mangle]
extern "C" fn rust_main() -> ! {
    // SAFETY: startup cleared BSS and this single-core test enters once.
    if unsafe { core::ptr::read_volatile(core::ptr::addr_of!(BSS_PROBE)) } != 0 {
        panic!("BSS");
    }
    // SAFETY: no other reference to this framebuffer exists on this test CPU.
    let pixels = unsafe { &mut *core::ptr::addr_of_mut!(PIXELS) };
    let mut platform = MemoryPlatform {
        pixels,
        input: None,
        telemetry: None,
        clock: None,
    };
    let mut kernel = Kernel::new(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32));
    let first = kernel.run_once(&mut platform).unwrap();
    if !first.rendered || !first.presented {
        panic!("render");
    }
    let checksum = |pixels: &[u8]| {
        pixels
            .iter()
            .fold(0u32, |a, &p| a.wrapping_mul(31).wrapping_add(u32::from(p)))
    };
    let before = checksum(platform.pixels);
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
        || before == checksum(platform.pixels)
    {
        panic!("navigation");
    }
    let diagnostics = kernel.diagnostics();
    if diagnostics.iterations != 3
        || diagnostics.inputs != 1
        || diagnostics.renders != 2
        || diagnostics.presentations != 2
        || diagnostics.presentation_errors != 0
    {
        panic!("diagnostics");
    }
    let original = checksum(platform.pixels);
    platform.pixels.fill(0xa5);
    kernel.invalidate_framebuffer();
    let rebuilt = kernel.run_once(&mut platform).unwrap();
    if !rebuilt.rendered
        || !rebuilt.presented
        || kernel.screen() != axia_ui::Screen::Engine
        || checksum(platform.pixels) != original
    {
        panic!("framebuffer invalidation");
    }
    write0(b"AXIA: ARMv6 framebuffer invalidation OK\n\0");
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
    let first = axia_kernel::boot_history::History::begin(None, 1)
        .unwrap()
        .0;
    let recovery = axia_kernel::boot_history::History::begin(Some(first), 1)
        .unwrap()
        .0;
    let retry = recovery.authorize_retry().unwrap();
    let running = axia_kernel::boot_history::History::begin(Some(retry), u16::MAX)
        .unwrap()
        .0;
    let persisted = axia_kernel::boot_history::History::decode(&running.encode().unwrap()).unwrap();
    if axia_kernel::boot_history::History::begin(Some(persisted), u16::MAX)
        .unwrap()
        .1
        != axia_kernel::boot_history::BootMode::Recovery
    {
        panic!("retry recovery");
    }
    write0(b"AXIA: ARMv6 retry recovery latch OK\n\0");
    // V2 Starting, generation 7, two prior failures, with a valid CRC-32.
    let legacy = [65, 88, 66, 72, 2, 0, 2, 0, 7, 0, 0, 0, 220, 233, 81, 127];
    let previous = axia_kernel::boot_history::History::decode(&legacy).unwrap();
    let (migrated, mode) =
        axia_kernel::boot_history::History::begin(Some(previous), u16::MAX).unwrap();
    if mode != axia_kernel::boot_history::BootMode::Recovery || migrated.failed_starts != 3 {
        panic!("legacy retry migration");
    }
    write0(b"AXIA: ARMv6 legacy retry migration OK\n\0");
    let mut trip = axia_telemetry::trip::Trip::new(60_000);
    trip.observe(0, axia_telemetry::Reading::valid(60)).unwrap();
    trip.observe(60_000, axia_telemetry::Reading::valid(0))
        .unwrap();
    if trip.snapshot().distance_mm != 1_000_000
        || trip.metrics().average_tenths != axia_telemetry::Reading::valid(600)
    {
        panic!("trip");
    }
    trip.mark_clock_discontinuity();
    trip.observe(5, axia_telemetry::Reading::valid(36)).unwrap();
    if trip.snapshot().distance_mm != 1_000_000 || trip.snapshot().elapsed_ms != 60_000 {
        panic!("trip clock anchor");
    }
    trip.observe(60_005, axia_telemetry::Reading::valid(36))
        .unwrap();
    if trip.snapshot().distance_mm != 1_600_000
        || trip.snapshot().elapsed_ms != 120_000
        || trip.metrics().distance_tenths.quality != axia_telemetry::Quality::Stale
        || trip.metrics().elapsed_seconds.quality != axia_telemetry::Quality::Stale
    {
        panic!("trip clock discontinuity");
    }
    write0(b"AXIA: ARMv6 trip clock discontinuity OK\n\0");
    let mut regressed = axia_telemetry::trip::Trip::new(2_000);
    regressed
        .observe(1_000, axia_telemetry::Reading::valid(36))
        .unwrap();
    regressed
        .observe(2_000, axia_telemetry::Reading::valid(36))
        .unwrap();
    if regressed.observe(1_999, axia_telemetry::Reading::valid(36))
        != Err(axia_telemetry::trip::TripError::ClockWentBackwards)
        || regressed.observe(3_000, axia_telemetry::Reading::valid(36))
            != Err(axia_telemetry::trip::TripError::ClockWentBackwards)
        || regressed.metrics().elapsed_seconds.quality != axia_telemetry::Quality::Stale
    {
        panic!("trip clock regression");
    }
    regressed.mark_clock_discontinuity();
    regressed
        .observe(10, axia_telemetry::Reading::valid(36))
        .unwrap();
    if regressed.snapshot().elapsed_ms != 1_000 {
        panic!("trip clock recovery anchor");
    }
    write0(b"AXIA: ARMv6 trip clock regression latched OK\n\0");
    let mut large_trip = axia_telemetry::trip::Trip::new(u64::MAX);
    large_trip
        .observe(0, axia_telemetry::Reading::valid(3))
        .unwrap();
    large_trip
        .observe(u64::MAX, axia_telemetry::Reading::valid(3))
        .unwrap();
    let expected_mm = (u64::MAX / 18) * 15 + (u64::MAX % 18) * 15 / 18;
    if large_trip.snapshot().distance_mm != expected_mm
        || large_trip.snapshot().elapsed_ms != u64::MAX
    {
        panic!("trip large interval");
    }
    write0(b"AXIA: ARMv6 trip large interval OK\n\0");
    let mut clip_pixels = [0u8; 16 * 16 * 2];
    let mut clip_fb = Framebuffer::new(&mut clip_pixels, 16, 16, 32, PixelFormat::Rgb565).unwrap();
    let caller_clip = Rect::new(12, 12, 4, 4);
    clip_fb.set_clip(caller_clip);
    let mut dashboard = axia_ui::Dashboard::new(Rect::new(0, 0, 16, 16));
    dashboard.render(&mut clip_fb);
    dashboard.update(axia_telemetry::Telemetry {
        speed: axia_telemetry::Reading::valid(75),
        ..axia_telemetry::Telemetry::default()
    });
    dashboard.render(&mut clip_fb);
    if clip_fb.clip() != caller_clip {
        panic!("dashboard clip");
    }
    clip_fb.pixel(15, 15, axia_render::Color(255, 0, 0));
    if clip_pixels[510..512] != [0, 0xf8] {
        panic!("dashboard clip drawing");
    }
    write0(b"AXIA: ARMv6 dashboard clip preservation OK\n\0");
    let mut probe = [0u8; 4 * 4 * 2];
    let mut test_fb = Framebuffer::new(&mut probe, 4, 4, 8, PixelFormat::Rgb565).unwrap();
    test_fb.set_clip(Rect::new(1, 1, 2, 2));
    test_fb.line(
        i32::MIN,
        i32::MIN,
        i32::MAX,
        i32::MAX,
        axia_render::Color(255, 255, 255),
    );
    test_fb.circle(i32::MAX, 1, i32::MAX, axia_render::Color(255, 0, 0));
    if probe[10..12] != [0, 248] || probe[0..2] != [0, 0] {
        panic!("clipped primitives");
    }
    write0(b"AXIA: ARMv6 clipped primitives OK\n\0");
    let mut shape = [0u8; 4 * 4 * 2];
    {
        let mut fb = Framebuffer::new(&mut shape, 4, 4, 8, PixelFormat::Rgb565).unwrap();
        fb.fill_rounded(Rect::new(0, 0, 4, 4), 2, axia_render::Color(255, 255, 255));
        fb.stroke_rounded(Rect::new(0, 0, 4, 4), 2, 1, axia_render::Color(255, 0, 0));
        fb.blit_mask(0, 0, (1, 1), 1, &[255], axia_render::Color(0, 255, 0))
            .unwrap();
    }
    if shape[..2] != [0xe0, 0x07] || shape[2..4] != [0, 0xf8] || shape[10..12] != [0xff, 0xff] {
        panic!("rounded primitives or alpha mask");
    }
    write0(b"AXIA: ARMv6 rounded primitives and mask OK\n\0");
    let mut image_target = [0xaau8; 4];
    {
        let mut fb = Framebuffer::new(&mut image_target, 2, 1, 4, PixelFormat::Rgb565).unwrap();
        fb.blit_image(
            -1,
            0,
            (2, 1),
            8,
            PixelFormat::Xrgb8888,
            &[0, 0, 255, 123, 255, 0, 0, 42],
        )
        .unwrap();
    }
    if image_target != [0x1f, 0, 0xaa, 0xaa] {
        panic!("clipped image conversion");
    }
    write0(b"AXIA: ARMv6 clipped image conversion OK\n\0");
    let touch = axia_hal::touch::TouchMapper::new(
        axia_hal::touch::Axis {
            start: 4000,
            end: 0,
        },
        axia_hal::touch::Axis {
            start: 0,
            end: 2000,
        },
        Rect::new(0, 0, 480, 272),
        false,
    )
    .unwrap();
    if touch.map(2000, 1000) != Some((240, 136)) || touch.map(4001, 1000).is_some() {
        panic!("touch mapping");
    }
    write0(b"AXIA: ARMv6 touch mapping OK\n\0");
    let viewport = Rect::new(0, 0, 480, 272);
    let mut pointer = axia_ui::PointerGesture::default();
    let start = touch.map(1000, 1000);
    let end = touch.map(3000, 1000);
    pointer.sample(viewport, true, true, start);
    if pointer.sample(viewport, true, false, end).is_some() {
        panic!("startup touch gesture");
    }
    pointer.sample(viewport, true, true, start);
    pointer.sample(viewport, true, true, None);
    if pointer.sample(viewport, true, false, end).is_some() {
        panic!("interrupted touch gesture");
    }
    pointer.sample(viewport, true, true, start);
    if !matches!(
        pointer.sample(viewport, true, false, end),
        Some(axia_ui::Event::Next)
    ) {
        panic!("touch gesture");
    }
    write0(b"AXIA: ARMv6 pointer interruption and swipe OK\n\0");
    pointer.sample(viewport, true, true, start);
    pointer.sample(viewport, true, true, end);
    if !matches!(
        pointer.release_at_last_position(viewport),
        Some(axia_ui::Event::Next)
    ) {
        panic!("touch release without coordinates");
    }
    pointer.sample(viewport, true, true, start);
    pointer.sample(viewport, true, true, None);
    if pointer.release_at_last_position(viewport).is_some() {
        panic!("lost touch produced a swipe");
    }
    write0(b"AXIA: ARMv6 coordinate-free release OK\n\0");
    use axia_hal::touch::{AffineTouchMapper, CalibrationPoint};
    let affine = AffineTouchMapper::new(
        [
            CalibrationPoint {
                raw: (100, 200),
                pixel: (0, 0),
            },
            CalibrationPoint {
                raw: (1100, 300),
                pixel: (479, 0),
            },
            CalibrationPoint {
                raw: (200, 2200),
                pixel: (0, 271),
            },
        ],
        viewport,
    )
    .unwrap();
    if affine.map(1200, 2300) != Some((479, 271)) || affine.map(99, 200).is_some() {
        panic!("affine touch mapping");
    }
    let mut calibrated_pointer = axia_ui::PointerGesture::default();
    calibrated_pointer.sample(viewport, true, false, affine.map(900, 1275));
    calibrated_pointer.sample(viewport, true, true, affine.map(900, 1275));
    if !matches!(
        calibrated_pointer.sample(viewport, true, false, affine.map(400, 1225)),
        Some(axia_ui::Event::Next)
    ) {
        panic!("affine touch gesture");
    }
    write0(b"AXIA: ARMv6 affine touch and swipe OK\n\0");
    let check = [CalibrationPoint {
        raw: (650, 1250),
        pixel: (238, 135),
    }];
    if affine.verify(&check, 2).map(|result| result.max_axis_error) != Ok(2)
        || !matches!(
            affine.verify(&check, 1),
            Err(axia_hal::touch::CalibrationVerificationError::ExcessiveError { .. })
        )
    {
        panic!("affine touch verification");
    }
    write0(b"AXIA: ARMv6 affine touch verification OK\n\0");
    use axia_hal::button::{Debouncer, State as ButtonState};
    let mut button = Debouncer::new(5);
    if button.sample(Some(0), Some(false)) != Ok(ButtonState::Unknown)
        || button.next_deadline() != Ok(Some(5))
        || button.sample(Some(5), Some(false)) != Ok(ButtonState::Released)
        || button.sample(Some(6), Some(true)) != Ok(ButtonState::Released)
        || button.sample(Some(9), Some(false)) != Ok(ButtonState::Released)
        || button.sample(Some(10), Some(true)) != Ok(ButtonState::Released)
        || button.sample(Some(15), Some(true)) != Ok(ButtonState::Pressed)
        || button.sample(Some(16), None) != Ok(ButtonState::Unknown)
        || button.sample(Some(20), Some(true)) != Ok(ButtonState::Unknown)
    {
        panic!("button stabilization");
    }
    write0(b"AXIA: ARMv6 button stabilization OK\n\0");
    let limits = axia_telemetry::validation::Limits {
        speed: axia_telemetry::validation::Bounds::new(0, 200),
        ..Default::default()
    };
    let checked = limits.apply(axia_telemetry::aggregate::Update {
        speed: Some(axia_telemetry::aggregate::Timed {
            value: axia_telemetry::Reading::valid(500),
            captured_at_ms: 42,
        }),
        ..Default::default()
    });
    if !matches!(checked.speed, Some(item) if item.captured_at_ms == 42 && item.value.quality == axia_telemetry::Quality::Invalid)
    {
        panic!("configured range validation");
    }
    write0(b"AXIA: ARMv6 configurable range validation OK\n\0");
    let mut freshness = axia_telemetry::Freshness::new(1000);
    let clock = axia_telemetry::Telemetry {
        year: 2023,
        month: 2,
        day: 29,
        clock_quality: axia_telemetry::Quality::Valid,
        ..axia_telemetry::Telemetry::default()
    };
    freshness.observe(Sample::uniform(clock, Some(1)));
    if freshness.update(Some(1)).clock_quality != axia_telemetry::Quality::Invalid {
        panic!("invalid calendar");
    }
    write0(b"AXIA: ARMv6 invalid calendar rejected\n\0");
    let mut clocks =
        axia_telemetry::sources::Sources::new(axia_telemetry::sources::SourceTimeouts::uniform([
            100, 100,
        ]));
    let calendar = |day, year, captured_at_ms| axia_telemetry::aggregate::Update {
        clock: Some(axia_telemetry::aggregate::Timed {
            value: axia_telemetry::aggregate::Clock {
                day,
                month: 2,
                year,
                hour: 12,
                minute: 0,
                quality: axia_telemetry::Quality::Valid,
            },
            captured_at_ms,
        }),
        ..Default::default()
    };
    clocks.observe(0, calendar(28, 2025, 1), Some(1)).unwrap();
    if clocks.evaluate(Some(1)).sources.clock != Some(0) {
        panic!("primary calendar source");
    }
    clocks.observe(1, calendar(29, 2024, 2), Some(2)).unwrap();
    clocks.observe(0, calendar(29, 2025, 3), Some(3)).unwrap();
    let fallback = clocks.evaluate(Some(3));
    if fallback.sources.clock != Some(1)
        || fallback.sample.data.clock_quality != axia_telemetry::Quality::Valid
        || fallback.sample.captured_at_ms.clock != Some(2)
    {
        panic!("calendar source fallback");
    }
    clocks.observe(0, calendar(28, 2025, 4), Some(4)).unwrap();
    if clocks.evaluate(Some(4)).sources.clock != Some(0) {
        panic!("calendar source recovery");
    }
    write0(b"AXIA: ARMv6 calendar source fallback OK\n\0");
    let mut counter = axia_hal::clock::CounterClock::new(8, 1000, 100).unwrap();
    let captured = counter.sample(250).unwrap();
    let mut freshness = axia_telemetry::Freshness::new(8);
    freshness.observe(Sample::uniform(
        axia_telemetry::Telemetry {
            speed: axia_telemetry::Reading::valid(42),
            ..axia_telemetry::Telemetry::default()
        },
        Some(captured),
    ));
    if freshness.update(Some(captured)).speed.quality != axia_telemetry::Quality::Valid {
        panic!("counter initial sample");
    }
    let now = counter.sample(2).unwrap();
    if now != 8 || freshness.update(Some(now)).speed.quality != axia_telemetry::Quality::Stale {
        panic!("counter wrap or expiry");
    }
    if counter.sample(1) != Err(axia_hal::clock::ClockError::StepTooLarge) {
        panic!("counter backwards");
    }
    write0(b"AXIA: ARMv6 counter wrap and expiry OK\n\0");
    let mut observed_clock = CounterClock::new(8, 3_000, 100).unwrap();
    if observed_clock.max_sample_interval_ms() != 33 || observed_clock.sample(1) != Ok(0) {
        panic!("counter sampling bound");
    }
    observed_clock.mark_unavailable();
    if observed_clock.sample(2) != Err(axia_hal::clock::ClockError::Faulted) {
        panic!("external counter loss");
    }
    write0(b"AXIA: ARMv6 counter external loss OK\n\0");
    let mut last_epoch = axia_telemetry::Freshness::new(10);
    last_epoch.observe(Sample::uniform(
        axia_telemetry::Telemetry {
            speed: axia_telemetry::Reading::valid(42),
            ..Default::default()
        },
        Some(u64::MAX - 5),
    ));
    if last_epoch.update(Some(u64::MAX)).speed.quality != axia_telemetry::Quality::Valid
        || last_epoch.deadline_ms().is_some()
        || last_epoch.update(None).speed.quality != axia_telemetry::Quality::Stale
    {
        panic!("unrepresentable telemetry deadline");
    }
    write0(b"AXIA: ARMv6 telemetry deadline overflow OK\n\0");
    let mut nmea = axia_telemetry::nmea::Framer::new();
    let mut decoded = None;
    for &byte in b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n" {
        if let Some(result) = nmea.push(byte) {
            decoded = Some(result);
        }
    }
    let valid = decoded.expect("RMC frame").expect("RMC speed");
    if valid != axia_telemetry::Reading::valid(41) {
        panic!("RMC conversion");
    }
    let mut other = None;
    for &byte in b"$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n" {
        if let Some(result) = nmea.push_sentence(byte) {
            other = Some(result);
        }
    }
    if other != Some(Ok(axia_telemetry::nmea::Sentence::Other)) {
        panic!("mixed NMEA stream");
    }
    let invalid = axia_telemetry::nmea::rmc_speed(b"$GPRMC,123519,V,,,,,,,230394,,,N*51\r\n")
        .expect("RMC no fix");
    let mut gps =
        axia_telemetry::sources::Sources::new(axia_telemetry::sources::SourceTimeouts::uniform([
            2_000,
        ]));
    let mut gps_trip = axia_telemetry::trip::Trip::new(2_000);
    for (at, speed) in [(1_000, valid), (2_000, invalid)] {
        gps.observe(
            0,
            axia_telemetry::aggregate::Update {
                speed: Some(axia_telemetry::aggregate::Timed {
                    value: speed,
                    captured_at_ms: at,
                }),
                ..Default::default()
            },
            Some(at),
        )
        .unwrap();
        gps_trip
            .observe(at, gps.evaluate(Some(at)).sample.data.speed)
            .unwrap();
    }
    if gps_trip.snapshot().distance_mm != 0
        || gps_trip.metrics().distance_tenths.quality != axia_telemetry::Quality::Stale
    {
        panic!("RMC fix loss");
    }
    write0(b"AXIA: ARMv6 synthetic NMEA speed and fix loss OK\n\0");
    let mut sources = axia_telemetry::arbitrate::Selector::<u16, 2>::new([10, 100]);
    let reading = |value, captured_at_ms| axia_telemetry::aggregate::Timed {
        value: axia_telemetry::Reading::valid(value),
        captured_at_ms,
    };
    sources.observe(1, reading(30, 1), Some(1)).unwrap();
    sources.observe(0, reading(40, 2), Some(2)).unwrap();
    if !matches!(
        sources.select(Some(2)),
        Ok(axia_telemetry::arbitrate::Selection::Reading { source: 0, .. })
    ) || sources.select(Some(12)) != Ok(axia_telemetry::arbitrate::Selection::Unavailable)
    {
        panic!("source selection");
    }
    sources.observe(1, reading(31, 13), Some(13)).unwrap();
    if !matches!(
        sources.select(Some(13)),
        Ok(axia_telemetry::arbitrate::Selection::Reading { source: 1, .. })
    ) {
        panic!("source recovery");
    }
    write0(b"AXIA: ARMv6 source selection OK\n\0");
    if sources.observe(1, reading(99, 13), Some(13))
        != Err(axia_telemetry::arbitrate::Error::ConflictingCapture)
        || sources.select(Some(13)) != Ok(axia_telemetry::arbitrate::Selection::Unavailable)
    {
        panic!("conflicting source capture");
    }
    sources.observe(1, reading(32, 14), Some(14)).unwrap();
    if !matches!(
        sources.select(Some(14)),
        Ok(axia_telemetry::arbitrate::Selection::Reading { source: 1, .. })
    ) {
        panic!("conflicting source recovery");
    }
    write0(b"AXIA: ARMv6 conflicting capture invalidation OK\n\0");
    sources.begin_clock_epoch();
    if sources.select(Some(0)) != Ok(axia_telemetry::arbitrate::Selection::Unavailable) {
        panic!("old epoch source retained");
    }
    sources.observe(0, reading(45, 1), Some(1)).unwrap();
    if !matches!(
        sources.select(Some(1)),
        Ok(axia_telemetry::arbitrate::Selection::Reading {
            source: 0,
            deadline_ms: Some(11),
            ..
        })
    ) {
        panic!("new epoch source");
    }
    write0(b"AXIA: ARMv6 source epoch recovery OK\n\0");
    // QEMU's virtual timer advances even with the startup's IRQ/FIQ mask.
    // The external smoke test timeout bounds this experiment; this polling
    // loop is not a general solution for missed counter wraps or CPU sleep.
    platform.clock = Some(CounterClock::new(32, 1_000_000, 10_000_000).unwrap());
    let captured = platform.monotonic_ms().unwrap();
    platform.telemetry = Some(Sample::uniform(
        axia_telemetry::Telemetry {
            speed: axia_telemetry::Reading::valid(42),
            ..axia_telemetry::Telemetry::default()
        },
        Some(captured),
    ));
    let mut timed_kernel =
        Kernel::with_telemetry_timeout(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32), 250);
    let fresh = timed_kernel.run_once(&mut platform).unwrap();
    if !fresh.received_telemetry || !fresh.rendered || !fresh.presented {
        panic!("timer initial render");
    }
    let deadline = fresh.next_telemetry_deadline_ms.unwrap();
    if deadline != captured + 250 {
        panic!("timer deadline");
    }
    let fresh_pixels = checksum(platform.pixels);
    let mut timers = axia_kernel::timers::Timers::<2>::new();
    timers.arm(0, deadline, Some(25)).unwrap();
    timers.arm(1, deadline, None).unwrap();
    let mut reached = false;
    for _ in 0..10_000_000 {
        let now = platform.monotonic_ms().unwrap();
        if let Some(expired) = timers.poll(now).unwrap() {
            if expired.slot != 0
                || !expired.rescheduled
                || timers.next_deadline() != Ok(Some(deadline))
            {
                panic!("periodic timer");
            }
            if timers.poll(now).unwrap().map(|timer| timer.slot) != Some(1)
                || timers.next_deadline().unwrap().unwrap() <= now
            {
                panic!("one-shot timer");
            }
            reached = true;
            break;
        }
    }
    if !reached {
        panic!("timer did not advance");
    }
    let mut broken = axia_kernel::timers::Timers::<1>::new();
    broken.arm(0, 100, None).unwrap();
    broken.poll(10).unwrap();
    if broken.poll(9) != Err(axia_kernel::timers::TimerError::ClockWentBackwards)
        || broken.poll(100) != Err(axia_kernel::timers::TimerError::ClockWentBackwards)
        || broken.next_deadline() != Err(axia_kernel::timers::TimerError::ClockWentBackwards)
    {
        panic!("timer clock fault");
    }
    write0(b"AXIA: ARMv6 timer clock fault latched OK\n\0");
    let expired = timed_kernel.run_once(&mut platform).unwrap();
    if !expired.rendered
        || !expired.presented
        || expired.next_telemetry_deadline_ms.is_some()
        || checksum(platform.pixels) == fresh_pixels
    {
        panic!("timer expiry");
    }
    write0(b"AXIA: ARMv6 bounded timers OK\n\0");
    write0(b"AXIA: ARMv6 QEMU timer expiry OK\n\0");

    // Exercise the policy against QEMU's monotonic clock; no hardware
    // watchdog is configured or fed by this benchmark.
    use axia_kernel::watchdog::{Fault, Status, Supervisor};
    let start = platform.monotonic_ms().unwrap();
    let mut supervisor = Supervisor::new(start, [500, 5000]).unwrap();
    supervisor.report(0, platform.monotonic_ms()).unwrap();
    if supervisor.take_permit(platform.monotonic_ms()) != Ok(false) {
        panic!("watchdog partial progress");
    }
    supervisor.report(1, platform.monotonic_ms()).unwrap();
    if supervisor.take_permit(platform.monotonic_ms()) != Ok(true)
        || supervisor.status(platform.monotonic_ms()) != Ok(Status::Waiting)
    {
        panic!("watchdog permit");
    }
    supervisor.report(1, platform.monotonic_ms()).unwrap();
    let mut fault_seen = false;
    for _ in 0..10_000_000 {
        match supervisor.take_permit(platform.monotonic_ms()) {
            Ok(false) => {}
            Err(Fault::Expired { participant: 0 }) => {
                fault_seen = true;
                break;
            }
            _ => panic!("watchdog supervision"),
        }
    }
    if !fault_seen
        || supervisor.report(0, platform.monotonic_ms()).is_ok()
        || supervisor.next_deadline() != Err(Fault::Expired { participant: 0 })
    {
        panic!("watchdog did not latch");
    }
    let mut delayed = Supervisor::new(0, [20, 5]).unwrap();
    if delayed.take_permit(Some(25)) != Err(Fault::Expired { participant: 1 })
        || delayed.next_deadline() != Err(Fault::Expired { participant: 1 })
    {
        panic!("watchdog earliest missed deadline");
    }
    write0(b"AXIA: ARMv6 watchdog policy OK\n\0");
    let mut retry = axia_kernel::presentation::RetryDelay::new(100).unwrap();
    let mut retry_kernel = Kernel::new(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32));
    let mut failing = FailingPresenter {
        inner: &mut platform,
        now: 0,
        failures: 2,
        attempts: 0,
        wait_deadline: None,
    };
    if !matches!(
        retry_kernel.drive_once_with_retry_until(&mut failing, &mut retry, Some(75)),
        Err(axia_kernel::RetryDriveError::Iteration(
            axia_kernel::RetryIterationError::Present {
                error: (),
                retry_fault: None
            }
        ))
    ) || !retry_kernel.presentation_pending()
    {
        panic!("initial presentation failure");
    }
    failing.inner.input = Some(Input::Next);
    failing.now = 50;
    let deferred = retry_kernel
        .drive_once_with_retry_until(&mut failing, &mut retry, Some(75))
        .unwrap();
    if deferred.iteration.inputs != 1
        || deferred.iteration.presented
        || !deferred.waited
        || failing.wait_deadline != Some(75)
        || failing.attempts != 1
        || retry_kernel.screen() != axia_ui::Screen::Engine
        || !retry_kernel.presentation_pending()
    {
        panic!("deferred presentation work");
    }
    failing.now = 100;
    if !matches!(
        retry_kernel.drive_once_with_retry_until(&mut failing, &mut retry, Some(250)),
        Err(axia_kernel::RetryDriveError::Iteration(
            axia_kernel::RetryIterationError::Present {
                error: (),
                retry_fault: None
            }
        ))
    ) {
        panic!("presentation retry failure");
    }
    failing.now = 150;
    let deferred = retry_kernel
        .drive_once_with_retry_until(&mut failing, &mut retry, Some(250))
        .unwrap();
    if !deferred.waited || failing.wait_deadline != Some(200) || failing.attempts != 2 {
        panic!("retry deadline not selected");
    }
    failing.now = 200;
    if !retry_kernel
        .drive_once_with_retry_until(&mut failing, &mut retry, Some(250))
        .unwrap()
        .iteration
        .presented
    {
        panic!("presentation recovery");
    }
    if retry_kernel.presentation_pending()
        || retry.deadline() != Ok(None)
        || failing.attempts != 3
        || failing.wait_deadline != Some(250)
    {
        panic!("presentation recovery state");
    }
    write0(b"AXIA: ARMv6 deferred presentation retry OK\n\0");
    failing.inner.input = Some(Input::Next);
    let mut unstable = RegressingClock {
        inner: failing,
        reads: 0,
    };
    let mut kernel = Kernel::new(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32));
    let mut retry = axia_kernel::presentation::RetryDelay::new(100).unwrap();
    if !matches!(
        kernel.run_once_with_retry(&mut unstable, &mut retry),
        Err(axia_kernel::RetryIterationError::Clock(
            axia_kernel::presentation::RetryFault::ClockWentBackwards
        ))
    ) || retry.deadline() != Err(axia_kernel::presentation::RetryFault::ClockWentBackwards)
        || kernel.screen() != axia_ui::Screen::Engine
    {
        panic!("retry clock regression within iteration");
    }
    write0(b"AXIA: ARMv6 retry clock regression observed OK\n\0");
    // A replacement policy or direct iteration must not forget the valid
    // precheck at 100 after the following synthetic read regressed to 99.
    unstable.inner.now = 99;
    if kernel.run_once(&mut unstable.inner).unwrap().clock_status
        != axia_kernel::ClockStatus::WentBackwards
    {
        panic!("retry precheck high water lost");
    }
    unstable.inner.now = 100;
    if kernel.run_once(&mut unstable.inner).unwrap().clock_status
        != axia_kernel::ClockStatus::Available
    {
        panic!("retry precheck clock recovery");
    }
    write0(b"AXIA: ARMv6 retry precheck high water OK\n\0");
    // A separate producer may detect clock loss before the kernel's next read.
    // Recovery of the synthetic clock must not conceal that report.
    let mut external_kernel = Kernel::new(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32));
    external_kernel.report_clock_fault(axia_kernel::ClockFault::WentBackwards);
    unstable.inner.now = 201;
    unstable.inner.inner.input = Some(Input::Next);
    let reported = external_kernel.run_once(&mut unstable.inner).unwrap();
    if reported.clock_status != axia_kernel::ClockStatus::WentBackwards
        || reported.inputs != 1
        || !reported.presented
        || external_kernel.pending_clock_fault().is_some()
    {
        panic!("external clock fault report");
    }
    write0(b"AXIA: ARMv6 external clock fault report OK\n\0");
    let appearance = axia_ui::Appearance {
        theme: axia_ui::Theme::Night,
        high_contrast: true,
    };
    external_kernel.set_appearance(appearance);
    if external_kernel.appearance() != appearance
        || !external_kernel
            .run_once(&mut unstable.inner)
            .unwrap()
            .presented
        || external_kernel.screen() != axia_ui::Screen::Engine
    {
        panic!("appearance configuration");
    }
    write0(b"AXIA: ARMv6 appearance configuration OK\n\0");
    struct AppearanceSlots([[u8; axia_ui::appearance_store::RECORD_SIZE]; 2]);
    impl axia_ui::appearance_store::Slots for AppearanceSlots {
        type Error = ();
        fn read(
            &mut self,
            slot: usize,
            bytes: &mut [u8; axia_ui::appearance_store::RECORD_SIZE],
        ) -> Result<(), ()> {
            *bytes = self.0[slot];
            Ok(())
        }
        fn write(
            &mut self,
            slot: usize,
            bytes: &[u8; axia_ui::appearance_store::RECORD_SIZE],
        ) -> Result<(), ()> {
            self.0[slot] = *bytes;
            Ok(())
        }
        fn sync(&mut self) -> Result<(), ()> {
            Ok(())
        }
    }
    let mut appearance_slots = AppearanceSlots([[0xff; axia_ui::appearance_store::RECORD_SIZE]; 2]);
    axia_ui::appearance_store::save(&mut appearance_slots, appearance).unwrap();
    axia_ui::appearance_store::save(&mut appearance_slots, appearance).unwrap();
    appearance_slots.0[1][8] ^= 1;
    let restored = axia_ui::appearance_store::load(&mut appearance_slots)
        .unwrap()
        .unwrap();
    if !restored.recovered || restored.appearance != appearance {
        panic!("appearance checkpoint recovery");
    }
    let mut writer = axia_ui::appearance_store::CheckpointWriter::new(Some(restored));
    if !writer.is_uncertain()
        || writer
            .commit(&mut appearance_slots, appearance)
            .unwrap()
            .is_none()
        || writer.is_uncertain()
        || writer
            .commit(&mut appearance_slots, appearance)
            .unwrap()
            .is_some()
    {
        panic!("appearance checkpoint repair");
    }
    write0(b"AXIA: ARMv6 appearance checkpoint recovery OK\n\0");
    struct AsyncAppearance {
        slots: AppearanceSlots,
        request: Option<axia_ui::appearance_store::cooperative::Request>,
    }
    impl axia_ui::appearance_store::cooperative::AsyncSlots for AsyncAppearance {
        type Error = ();
        fn is_synchronized(&self) -> bool {
            self.request.is_none()
        }
        fn begin(
            &mut self,
            request: axia_ui::appearance_store::cooperative::Request,
        ) -> Result<(), ()> {
            if self.request.is_some() {
                return Err(());
            }
            self.request = Some(request);
            Ok(())
        }
        fn poll(
            &mut self,
        ) -> core::task::Poll<Result<axia_ui::appearance_store::cooperative::Response, ()>>
        {
            use axia_ui::appearance_store::cooperative::{Request, Response};
            let response = match self.request.take().ok_or(())? {
                Request::Read(slot) => Response::Read(self.slots.0[slot]),
                Request::Write(slot, bytes) => {
                    self.slots.0[slot] = bytes;
                    Response::Done
                }
                Request::Sync => Response::Done,
            };
            core::task::Poll::Ready(Ok(response))
        }
    }
    let mut async_slots = AsyncAppearance {
        slots: appearance_slots,
        request: None,
    };
    let mut operation = axia_ui::appearance_store::cooperative::Operation::save(appearance);
    let mut completed = false;
    for _ in 0..16 {
        if let core::task::Poll::Ready(result) = operation.poll(&mut async_slots) {
            if result.unwrap().unwrap().appearance != appearance {
                panic!("cooperative appearance result");
            }
            completed = true;
            break;
        }
    }
    if !completed {
        panic!("cooperative appearance stalled");
    }
    write0(b"AXIA: ARMv6 cooperative appearance checkpoint OK\n\0");
    use axia_ui::appearance_store::cooperative::{
        AsyncSlots as _, Operation, TimedDeadline, TimedFailure, TimedOperation,
    };
    let mut timed = TimedOperation::new(Operation::load(), 10).unwrap();
    if timed.poll(&mut async_slots, Some(100)) != core::task::Poll::Pending
        || timed.deadline() != TimedDeadline::Waiting(110)
        || timed.poll(&mut async_slots, Some(110))
            != core::task::Poll::Ready(Err(TimedFailure::Timeout))
        || !matches!(async_slots.poll(), core::task::Poll::Ready(Ok(_)))
        || timed.poll(&mut async_slots, Some(111))
            != core::task::Poll::Ready(Err(TimedFailure::Finished))
    {
        panic!("timed appearance late response");
    }
    // The test has observed the late response; rebuild the synthetic backend
    // before re-reading, as a real platform must reset its own transport.
    let mut reinitialized_slots = AsyncAppearance {
        slots: async_slots.slots,
        request: None,
    };
    let mut timed_load = TimedOperation::new(Operation::load(), 10).unwrap();
    let mut recovered = false;
    for now in 120..136 {
        if let core::task::Poll::Ready(result) =
            timed_load.poll(&mut reinitialized_slots, Some(now))
        {
            if result.unwrap().unwrap().appearance != appearance {
                panic!("timed appearance reload");
            }
            recovered = true;
            break;
        }
    }
    if !recovered {
        panic!("timed appearance reload stalled");
    }
    write0(b"AXIA: ARMv6 timed appearance recovery OK\n\0");
    use axia_ui::appearance_store::cooperative::{
        Coordinator, CoordinatorDeadline, CoordinatorEvent,
    };
    let requested = axia_ui::Appearance::default();
    let mut coordinator = Coordinator::new(requested, 100).unwrap();
    if coordinator.poll(&mut reinitialized_slots, Some(200)) != core::task::Poll::Pending {
        panic!("appearance coordinator initial read");
    }
    coordinator.request(requested);
    let mut saw_load = false;
    let mut saw_save = false;
    for now in 201..250 {
        match coordinator.poll(&mut reinitialized_slots, Some(now)) {
            core::task::Poll::Ready(Ok(CoordinatorEvent::Loaded(value))) => {
                if value != requested {
                    panic!("appearance request lost during load");
                }
                saw_load = true;
            }
            core::task::Poll::Ready(Ok(CoordinatorEvent::Saved(checkpoint))) => {
                if checkpoint.appearance != requested {
                    panic!("appearance request lost during save");
                }
                saw_save = true;
            }
            core::task::Poll::Ready(Ok(CoordinatorEvent::Idle)) | core::task::Poll::Pending => {}
            _ => panic!("appearance coordinator failure"),
        }
        if saw_load && saw_save && coordinator.deadline() == CoordinatorDeadline::Idle {
            break;
        }
    }
    if !saw_load || !saw_save || coordinator.deadline() != CoordinatorDeadline::Idle {
        panic!("appearance coordinator incomplete");
    }
    write0(b"AXIA: ARMv6 appearance request coordination OK\n\0");
    // SAFETY: startup painted the dedicated stack, and IRQ/FIQ remain masked.
    unsafe { stack_probe::report(low, high, b"AXIA: ARMv6 observed stack: \0") };
    write0(b"AXIA: ARMv6 boot OK; BSS OK; render OK; navigation OK; trip OK\n\0");
    exit(true)
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    write0(b"AXIA: ARMv6 boot FAILED\n\0");
    exit(false)
}
