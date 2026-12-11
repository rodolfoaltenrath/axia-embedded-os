#![no_std]
#![no_main]

#[cfg(not(axia_qemu_armv6))]
compile_error!("axia-qemu-raspi-display requires --target armv6-none-eabi");

use axia_hal::{Input, Platform, WaitPlatform};
use axia_kernel::{timers::Timers, Kernel};
use axia_render::{Framebuffer, PixelFormat, Rect};
use axia_telemetry::{
    aggregate::{Clock, Timed, Update},
    sources::{SourceTimeouts, Sources},
    trip::Trip,
    Quality, Reading, Sample, Status, Telemetry,
};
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
// PL011 addresses are specific to QEMU's raspi0 model.
const UART_DATA: usize = 0x2020_1000;
const UART_FLAGS: usize = 0x2020_1018;
const UART_LINE: usize = 0x2020_102c;
const UART_CONTROL: usize = 0x2020_1030;
const UART_INTERRUPT_MASK: usize = 0x2020_1038;
const IRQ_ENABLE_1: usize = 0x2000_b210;
const IRQ_ENABLE_2: usize = 0x2000_b214;
const IRQ_DISABLE_1: usize = 0x2000_b21c;
const TIMER_STATUS: usize = 0x2000_3000;
const TIMER_LOW: usize = 0x2000_3004;
const TIMER_HIGH: usize = 0x2000_3008;
const TIMER_COMPARE_1: usize = 0x2000_3010;
const TIMER_IRQ: u32 = 1 << 1;
#[cfg(feature = "qemu-display-probe")]
const IRQ_PENDING_1: usize = 0x2000_b204;
#[cfg(feature = "qemu-display-probe")]
const IRQ_PENDING_2: usize = 0x2000_b208;
const UART_RX_EMPTY: u32 = 1 << 4;
const UART_RX_ERROR: u32 = 0x0f00;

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

// A coherent 64-bit reading avoids ambiguity when the low word wraps. This is
// the QEMU raspi0 virtual clock, not a hardware HAL.
struct QemuClock {
    origin: u64,
    last: u64,
    failed: bool,
}
impl QemuClock {
    fn read_counter() -> Option<u64> {
        for _ in 0..4 {
            // SAFETY: registers belong to QEMU's emulated system timer.
            let (high, low, high_again) = unsafe {
                (
                    core::ptr::read_volatile(TIMER_HIGH as *const u32),
                    core::ptr::read_volatile(TIMER_LOW as *const u32),
                    core::ptr::read_volatile(TIMER_HIGH as *const u32),
                )
            };
            if high == high_again {
                return Some((u64::from(high) << 32) | u64::from(low));
            }
        }
        None
    }
    fn new() -> Option<Self> {
        let origin = Self::read_counter()?;
        Some(Self {
            origin,
            last: origin,
            failed: false,
        })
    }
    fn sample(&mut self) -> Option<(u64, u64)> {
        if self.failed {
            return None;
        }
        let Some(raw) = Self::read_counter() else {
            self.failed = true;
            return None;
        };
        if raw < self.last {
            self.failed = true;
            return None;
        }
        self.last = raw;
        Some((raw, (raw - self.origin) / 1_000))
    }
}

struct DisplayPlatform<'a> {
    pixels: &'a mut [u8],
    video: usize,
    sample: Option<Sample>,
    clock: QemuClock,
    live: bool,
    paused: bool,
    reset_trip: bool,
    primary_speed: bool,
    backup_speed: bool,
    source_change: bool,
    control_pending: bool,
    #[cfg(feature = "qemu-display-probe")]
    force_pending: bool,
    #[cfg(feature = "qemu-display-probe")]
    force_timer_pending: bool,
}
impl Platform for DisplayPlatform<'_> {
    type PresentError = Infallible;
    fn poll_input(&mut self) -> Option<Input> {
        // Bound unknown or malformed input per poll. The kernel also bounds
        // the number of commands processed by each iteration.
        for _ in 0..16 {
            // SAFETY: only the QEMU raspi0 PL011 registers are accessed here.
            let flags = unsafe { core::ptr::read_volatile(UART_FLAGS as *const u32) };
            if flags & UART_RX_EMPTY != 0 {
                return None;
            }
            // SAFETY: the preceding flags read reports data in the RX FIFO.
            let data = unsafe { core::ptr::read_volatile(UART_DATA as *const u32) };
            if data & UART_RX_ERROR != 0 {
                continue;
            }
            match data as u8 {
                b'1' => return Some(Input::Home),
                b'2' => return Some(Input::Engine),
                b'3' => return Some(Input::Trip),
                b'[' => return Some(Input::Previous),
                b']' => return Some(Input::Next),
                b'n' | b'N' => return Some(Input::ToggleTheme),
                b's' | b'S' => {
                    self.paused = !self.paused;
                    self.control_pending = true;
                    if self.paused {
                        write0(b"AXIA: QEMU telemetry paused\n\0");
                    } else {
                        write0(b"AXIA: QEMU telemetry resumed\n\0");
                    }
                }
                b'r' | b'R' => {
                    self.reset_trip = true;
                    self.control_pending = true;
                }
                b'f' | b'F' => {
                    self.primary_speed = !self.primary_speed;
                    self.source_change = true;
                    self.control_pending = true;
                }
                b'b' | b'B' => {
                    self.backup_speed = !self.backup_speed;
                    self.source_change = true;
                    self.control_pending = true;
                }
                #[cfg(feature = "qemu-display-probe")]
                b't' => self.force_pending = true,
                #[cfg(feature = "qemu-display-probe")]
                b'u' => self.force_timer_pending = true,
                #[cfg(feature = "qemu-display-probe")]
                b'l' => {
                    self.live = true;
                    write0(b"AXIA: QEMU live telemetry enabled\n\0");
                }
                _ => {}
            }
        }
        None
    }
    fn take_telemetry(&mut self) -> Option<Sample> {
        self.sample.take()
    }
    fn monotonic_ms(&mut self) -> Option<u64> {
        self.clock.sample().map(|(_, ms)| ms)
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

impl WaitPlatform for DisplayPlatform<'_> {
    type WaitError = &'static str;
    fn wait_for_work(&mut self, deadline_ms: Option<u64>) -> Result<(), Self::WaitError> {
        // Control bytes are consumed during input polling but must be handled by
        // the outer loop, even when the sample timer is currently disarmed.
        if core::mem::take(&mut self.control_pending) {
            return Ok(());
        }
        // Clear the old level before arming a new compare, never afterwards.
        // SAFETY: these registers belong to QEMU's raspi0 model. Pending UART
        // and timer levels wake its WFI while exception delivery remains masked.
        unsafe {
            core::ptr::write_volatile(TIMER_STATUS as *mut u32, TIMER_IRQ);
            if let Some(deadline) = deadline_ms {
                let (now, now_ms) = self.clock.sample().ok_or("clock")?;
                if deadline <= now_ms {
                    return Ok(());
                }
                let horizon = now.checked_add(500_000).ok_or("clock overflow")?;
                let target = deadline
                    .checked_mul(1_000)
                    .and_then(|offset| self.clock.origin.checked_add(offset))
                    .map_or(horizon, |absolute| absolute.min(horizon));
                core::ptr::write_volatile(TIMER_COMPARE_1 as *mut u32, target as u32);
                core::ptr::write_volatile(IRQ_ENABLE_1 as *mut u32, TIMER_IRQ);
                // A late compare would otherwise wait for a 32-bit wrap.
                if self.clock.sample().ok_or("clock")?.0 >= target {
                    return Ok(());
                }
            } else {
                core::ptr::write_volatile(IRQ_DISABLE_1 as *mut u32, TIMER_IRQ);
            }
            if self.sample.is_none()
                && core::ptr::read_volatile(UART_FLAGS as *const u32) & UART_RX_EMPTY != 0
            {
                #[cfg(feature = "qemu-display-probe")]
                if core::mem::take(&mut self.force_timer_pending) {
                    let target = self.clock.sample().ok_or("clock")?.0 + 2_000;
                    core::ptr::write_volatile(TIMER_STATUS as *mut u32, TIMER_IRQ);
                    core::ptr::write_volatile(TIMER_COMPARE_1 as *mut u32, target as u32);
                    core::ptr::write_volatile(IRQ_ENABLE_1 as *mut u32, TIMER_IRQ);
                    let mut pending = false;
                    for _ in 0..2_000_000 {
                        if core::ptr::read_volatile(IRQ_PENDING_1 as *const u32) & TIMER_IRQ != 0 {
                            pending = true;
                            break;
                        }
                    }
                    if !pending {
                        panic!("forced pending timer interrupt");
                    }
                    write0(b"AXIA: QEMU pending timer IRQ before WFI\n\0");
                }
                #[cfg(feature = "qemu-display-probe")]
                if core::mem::take(&mut self.force_pending) {
                    // Inject a byte through QEMU's PL011 loopback after the final
                    // empty check and before WFI. The pending IRQ must wake WFI.
                    core::ptr::write_volatile(UART_CONTROL as *mut u32, 0x381);
                    core::ptr::write_volatile(UART_DATA as *mut u32, u32::from(b'2'));
                    core::ptr::write_volatile(UART_CONTROL as *mut u32, 0x301);
                    if core::ptr::read_volatile(UART_FLAGS as *const u32) & UART_RX_EMPTY != 0
                        || core::ptr::read_volatile(IRQ_PENDING_2 as *const u32) & (1 << (57 - 32))
                            == 0
                    {
                        panic!("forced pending UART interrupt");
                    }
                    write0(b"AXIA: QEMU pending UART IRQ before WFI\n\0");
                }
                asm!("wfi", options(nostack));
            }
        }
        Ok(())
    }
}

// Other simulated fields come from source 0; speed is published separately
// so trip integration consumes the actual selected source.
fn publish(sources: &mut Sources<2>, data: Telemetry, now: u64) {
    let at = |value| {
        Some(Timed {
            value,
            captured_at_ms: now,
        })
    };
    let result = sources
        .observe(
            0,
            Update {
                speed: None,
                rpm: at(data.rpm),
                engine_temp: Some(Timed {
                    value: data.engine_temp,
                    captured_at_ms: now,
                }),
                voltage_tenths: at(data.voltage_tenths),
                outside_temp: Some(Timed {
                    value: data.outside_temp,
                    captured_at_ms: now,
                }),
                distance_tenths: Some(Timed {
                    value: data.distance_tenths,
                    captured_at_ms: now,
                }),
                elapsed_seconds: Some(Timed {
                    value: data.elapsed_seconds,
                    captured_at_ms: now,
                }),
                average_tenths: at(data.average_tenths),
                clock: Some(Timed {
                    value: Clock {
                        day: data.day,
                        month: data.month,
                        year: data.year,
                        hour: data.hour,
                        minute: data.minute,
                        quality: data.clock_quality,
                    },
                    captured_at_ms: now,
                }),
                status: Some(Timed {
                    value: data.status,
                    captured_at_ms: now,
                }),
            },
            Some(now),
        )
        .expect("source");
    if result.accepted != 9 {
        panic!("source update");
    }
}

fn publish_speeds(sources: &mut Sources<2>, value: u16, now: u64, primary: bool, backup: bool) {
    for (source, enabled, speed) in [(0, primary, value), (1, backup, value + 3)] {
        let reading = if enabled {
            Reading::valid(speed)
        } else {
            Reading::unavailable(speed)
        };
        let result = sources
            .observe(
                source,
                Update {
                    speed: Some(Timed {
                        value: reading,
                        captured_at_ms: now,
                    }),
                    ..Update::default()
                },
                Some(now),
            )
            .expect("speed source");
        if result.accepted != 1 {
            panic!("speed update");
        }
    }
}

#[no_mangle]
extern "C" fn rust_main() -> ! {
    let Some(video) = framebuffer_address() else {
        panic!("QEMU framebuffer")
    };
    // SAFETY: QEMU raspi0's emulated PL011 is configured with FIFO and RX/TX;
    // the serial transport is synthetic and is not a GP-430 UART driver.
    unsafe {
        core::ptr::write_volatile(UART_LINE as *mut u32, 0x70);
        core::ptr::write_volatile(UART_CONTROL as *mut u32, 0x301);
        core::ptr::write_volatile(UART_INTERRUPT_MASK as *mut u32, 1 << 4);
        core::ptr::write_volatile(IRQ_ENABLE_2 as *mut u32, 1 << (57 - 32));
    }
    // SAFETY: this single-core image enters once, and owns the staging buffer.
    let pixels = unsafe { &mut *core::ptr::addr_of_mut!(PIXELS) };
    let mut sample = Telemetry {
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
    let mut clock = QemuClock::new().expect("QEMU clock");
    let now = clock.sample().expect("QEMU clock").1;
    let mut trip = Trip::new(3_000);
    trip.observe(now, sample.speed)
        .expect("initial trip sample");
    if !cfg!(feature = "qemu-display-probe") {
        let metrics = trip.metrics();
        sample.distance_tenths = metrics.distance_tenths;
        sample.elapsed_seconds = metrics.elapsed_seconds;
        sample.average_tenths = metrics.average_tenths;
    }
    let mut sources = Sources::new(SourceTimeouts::uniform([5_000, 5_000]));
    publish_speeds(&mut sources, sample.speed.value, now, true, true);
    publish(&mut sources, sample, now);
    let initial = sources.evaluate(Some(now));
    if initial.clock_error {
        panic!("source clock");
    }
    let mut timers = Timers::<1>::new();
    timers
        .arm(0, now.checked_add(1_000).expect("deadline"), Some(1_000))
        .unwrap();
    let mut platform = DisplayPlatform {
        pixels,
        video,
        sample: Some(initial.sample),
        clock,
        live: !cfg!(feature = "qemu-display-probe"),
        paused: false,
        reset_trip: false,
        primary_speed: true,
        backup_speed: true,
        source_change: false,
        control_pending: false,
        #[cfg(feature = "qemu-display-probe")]
        force_pending: false,
        #[cfg(feature = "qemu-display-probe")]
        force_timer_pending: false,
    };
    let mut kernel =
        Kernel::with_telemetry_timeout(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32), 5_000);
    let result = kernel.run_once(&mut platform).unwrap();
    if !result.rendered || !result.presented {
        panic!("render");
    }
    write0(b"AXIA: QEMU raspi0 display ready\n\0");
    let mut sampling = true;
    #[cfg(feature = "qemu-display-probe")]
    let mut previous_speed_source = Some(0);
    loop {
        let now = platform.clock.sample().expect("QEMU clock").1;
        if sampling == platform.paused {
            sampling = !platform.paused;
            if sampling {
                timers
                    .arm(0, now.checked_add(1).expect("deadline"), Some(1_000))
                    .unwrap();
            } else {
                timers.cancel(0).unwrap();
            }
        }
        if core::mem::take(&mut platform.reset_trip) {
            trip.reset();
            if sampling {
                timers
                    .arm(0, now.checked_add(1).expect("deadline"), Some(1_000))
                    .unwrap();
            }
            write0(b"AXIA: QEMU trip reset\n\0");
        }
        if core::mem::take(&mut platform.source_change) && sampling {
            timers
                .arm(0, now.checked_add(1).expect("deadline"), Some(1_000))
                .unwrap();
        }
        if let Some(expiration) = timers.poll(now).expect("timer clock") {
            if !expiration.rescheduled {
                panic!("timer overflow");
            }
            let mut next = sample;
            if platform.live {
                next.speed = Reading::valid(65 + ((now / 1_000) % 20) as u16);
                next.rpm = Reading::valid(2_380 + ((now / 1_000) % 20) as u16 * 20);
            }
            publish_speeds(
                &mut sources,
                next.speed.value,
                now,
                platform.primary_speed,
                platform.backup_speed,
            );
            let speed = sources.evaluate(Some(now));
            if speed.clock_error {
                panic!("source clock");
            }
            trip.observe(now, speed.sample.data.speed)
                .expect("trip sample");
            if !platform.primary_speed || !platform.backup_speed {
                next.status = Status::Warning;
            }
            if platform.live {
                let metrics = trip.metrics();
                next.distance_tenths = metrics.distance_tenths;
                next.elapsed_seconds = metrics.elapsed_seconds;
                next.average_tenths = metrics.average_tenths;
                #[cfg(feature = "qemu-display-probe")]
                if metrics.distance_tenths.quality == Quality::Stale {
                    write0(b"AXIA: QEMU trip distance incomplete\n\0");
                }
                #[cfg(feature = "qemu-display-probe")]
                if trip.snapshot().complete && trip.snapshot().distance_mm > 0 {
                    write0(b"AXIA: QEMU trip accumulated\n\0");
                }
            }
            publish(&mut sources, next, now);
            #[cfg(feature = "qemu-display-probe")]
            write0(b"AXIA: QEMU timer tick\n\0");
            #[cfg(feature = "qemu-display-probe")]
            if platform.live {
                write0(b"AXIA: QEMU telemetry update\n\0");
            }
        }
        let selected = sources.evaluate(Some(now));
        if selected.clock_error {
            panic!("source clock");
        }
        #[cfg(feature = "qemu-display-probe")]
        if selected.sources.speed != previous_speed_source {
            previous_speed_source = selected.sources.speed;
            match previous_speed_source {
                Some(0) => write0(b"AXIA: QEMU speed source primary\n\0"),
                Some(1) => write0(b"AXIA: QEMU speed source backup\n\0"),
                _ => write0(b"AXIA: QEMU speed source unavailable\n\0"),
            }
        }
        platform.sample = Some(selected.sample);
        let deadline = match (timers.next_deadline(), selected.next_deadline_ms) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let result = kernel.drive_once_until(&mut platform, deadline).unwrap();
        if result.iteration.presented && result.iteration.inputs > 0 {
            match kernel.screen() {
                axia_ui::Screen::Home => write0(b"AXIA: QEMU screen home\n\0"),
                axia_ui::Screen::Engine => write0(b"AXIA: QEMU screen engine\n\0"),
                axia_ui::Screen::Trip => write0(b"AXIA: QEMU screen trip\n\0"),
            }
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
