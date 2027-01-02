#![no_std]
#![no_main]

// This executable is exclusively for QEMU's mps2-an385 Cortex-M3 board.
#[cfg(not(all(target_arch = "arm", target_os = "none")))]
compile_error!("axia-qemu-mps2 requires --target thumbv7m-none-eabi");

#[cfg(feature = "nmea-serial-smoke")]
use axia_hal::LossAwareQueue;
#[cfg(feature = "smoke")]
use axia_hal::Queue;
use axia_hal::{Input, Platform};
use axia_kernel::Kernel;
use axia_render::{Framebuffer, PixelFormat, Rect};
use axia_telemetry::Sample;
#[cfg(feature = "smoke")]
use core::{
    cell::RefCell,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
};
use core::{convert::Infallible, panic::PanicInfo};
use cortex_m_rt::entry;
#[cfg(feature = "smoke")]
use cortex_m_rt::exception;
use cortex_m_semihosting::hprintln;

const WIDTH: usize = 480;
const HEIGHT: usize = 272;

// The reset hook is assembly because cortex-m-rt calls it before Rust memory
// initialization. It paints only unused stack RAM in this QEMU smoke image.
#[cfg(feature = "smoke")]
core::arch::global_asm!(
    ".syntax unified",
    ".thumb",
    ".global __pre_init",
    ".type __pre_init,%function",
    ".thumb_func",
    "__pre_init:",
    "mrs r3, PRIMASK",
    "cpsid i",
    "ldr r1, =_stack_start",
    "ldr r2, =65536",
    "subs r1, r1, r2",
    "ldr r12, =_stack_end",
    "cmp r1, r12",
    "blo 3f",
    "mov r0, sp",
    "cmp r0, r1",
    "blo 3f",
    "ldr r12, =_stack_start",
    "cmp r0, r12",
    "bhi 3f",
    "ldr r2, =0xa5a5a5a5",
    "1:",
    "cmp r1, r0",
    "bhs 2f",
    "str r2, [r1], #4",
    "b 1b",
    "2:",
    "msr PRIMASK, r3",
    "bx lr",
    "3:",
    "bkpt #0",
    "b 3b",
    ".size __pre_init, .-__pre_init",
);

#[cfg(feature = "smoke")]
#[inline(never)]
fn exercise_stack_watermark() -> usize {
    let mut probe = core::mem::MaybeUninit::<[u32; 1024]>::uninit();
    let first = probe.as_mut_ptr().cast::<u32>();
    // SAFETY: both addresses lie inside this aligned stack allocation. The
    // volatile writes leave known non-paint words after this function returns.
    unsafe {
        core::ptr::write_volatile(first, 0x3c3c_3c3c);
        core::ptr::write_volatile(first.add(1023), 0x5a5a_5a5a);
        assert_eq!(core::ptr::read_volatile(first), 0x3c3c_3c3c);
        assert_eq!(core::ptr::read_volatile(first.add(1023)), 0x5a5a_5a5a);
    }
    first as usize
}

#[cfg(feature = "smoke")]
fn report_stack_usage(probe_address: usize) {
    unsafe extern "C" {
        static _stack_start: u8;
        static _stack_end: u8;
    }
    let top = core::ptr::addr_of!(_stack_start) as usize;
    let bottom = top.checked_sub(65_536).expect("stack region");
    let stack_end = core::ptr::addr_of!(_stack_end) as usize;
    assert!(bottom >= stack_end && bottom.is_multiple_of(4) && top.is_multiple_of(8));
    let (sp, first) = cortex_m::interrupt::free(|_| {
        let sp: usize;
        let first: usize;
        // SAFETY: __pre_init paints this QEMU-only RAM region. The scan is
        // bounded below the sampled SP and runs without calls or stack writes;
        // maskable interrupts stay disabled for the scan.
        unsafe {
            core::arch::asm!(
                "mov {sp}, sp",
                "mov {first}, {bottom}",
                "cmp {sp}, {bottom}",
                "blo 3f",
                "cmp {sp}, {top}",
                "bhi 3f",
                "bic {end}, {sp}, #3",
                "2:",
                "cmp {first}, {end}",
                "bhs 3f",
                "ldr {word}, [{first}]",
                "cmp {word}, {paint}",
                "bne 3f",
                "adds {first}, #4",
                "b 2b",
                "3:",
                sp = out(reg) sp,
                first = out(reg) first,
                end = out(reg) _,
                word = out(reg) _,
                bottom = in(reg) bottom,
                top = in(reg) top,
                paint = in(reg) 0xa5a5_a5a5u32,
                options(nostack),
            );
        }
        (sp, first)
    });
    assert!(bottom <= sp && sp <= top && first > bottom);
    let used = top - first.min(sp);
    assert!(used > 0 && used < 65_536);
    // The previous function wrote a known location on its stack and returned.
    // A watermark above it would miss a write that definitely occurred.
    assert!(bottom < probe_address && probe_address < top && first <= probe_address);
    hprintln!("AXIA: Cortex-M3 stack watermark verified");
    hprintln!("AXIA: Cortex-M3 observed stack: {} bytes", used);
}

// QEMU-only synthetic input queue; IRQ and main both use a Cortex-M critical section.
#[cfg(feature = "smoke")]
static TEST_INPUTS: cortex_m::interrupt::Mutex<RefCell<Queue<Input, 8>>> =
    cortex_m::interrupt::Mutex::new(RefCell::new(Queue::new()));
#[cfg(feature = "smoke")]
static TEST_INPUT_OVERFLOW: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "smoke")]
static TEST_TIMER_MODE: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "smoke")]
static TEST_TIMER_FIRED: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "smoke")]
static TEST_CLOCK_MODE: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "smoke")]
static TEST_CLOCK_TICKS: AtomicU32 = AtomicU32::new(0);
#[cfg(feature = "nmea-serial-smoke")]
static NMEA_BYTES: cortex_m::interrupt::Mutex<RefCell<LossAwareQueue<(u8, u32), 128>>> =
    cortex_m::interrupt::Mutex::new(RefCell::new(LossAwareQueue::new()));
#[cfg(feature = "nmea-serial-smoke")]
static NMEA_IRQS: AtomicU32 = AtomicU32::new(0);
#[cfg(feature = "nmea-serial-smoke")]
static NMEA_FORCE_PENDING: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "nmea-serial-smoke")]
static NMEA_FORCED_WAKE: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "smoke")]
#[exception]
fn SysTick() {
    if TEST_CLOCK_MODE.load(Ordering::Acquire) {
        // A logical test counter only; missed interrupts can still coalesce.
        TEST_CLOCK_TICKS.fetch_add(1, Ordering::AcqRel);
    } else if TEST_TIMER_MODE.load(Ordering::Acquire) {
        TEST_TIMER_FIRED.store(true, Ordering::Release);
    } else {
        cortex_m::interrupt::free(|cs| {
            if TEST_INPUTS
                .borrow(cs)
                .borrow_mut()
                .push(Input::Next)
                .is_err()
            {
                TEST_INPUT_OVERFLOW.store(true, Ordering::Release);
            }
        });
    }
}

// The default vector table routes external IRQs here. Only IRQ0 (UART0 RX)
// accesses the queue; all other exceptions stop without touching shared data.
#[cfg(feature = "nmea-serial-smoke")]
#[exception]
unsafe fn DefaultHandler(irqn: i16) {
    if irqn != 0 {
        loop {
            cortex_m::asm::bkpt();
        }
    }
    const DATA: *const u32 = 0x4000_4000 as *const u32;
    const STATE: *mut u32 = 0x4000_4004 as *mut u32;
    const STATUS: *mut u32 = 0x4000_400c as *mut u32;
    // SAFETY: this handler is the exclusive reader of QEMU MPS2 UART0 RX.
    let state = unsafe { core::ptr::read_volatile(STATE) };
    // Clear the current IRQ before reading DATA: the read permits QEMU to
    // deliver another byte, whose newly asserted interrupt must be preserved.
    unsafe { core::ptr::write_volatile(STATUS, 2) };
    if state & 8 != 0 {
        cortex_m::interrupt::free(|cs| NMEA_BYTES.borrow(cs).borrow_mut().mark_lost());
        unsafe { core::ptr::write_volatile(STATE, 8) };
    }
    if state & 2 != 0 {
        let byte = unsafe { core::ptr::read_volatile(DATA) } as u8;
        let ticks = TEST_CLOCK_TICKS.load(Ordering::Acquire);
        cortex_m::interrupt::free(|cs| {
            let _ = NMEA_BYTES.borrow(cs).borrow_mut().push((byte, ticks));
        });
        NMEA_IRQS.fetch_add(1, Ordering::Relaxed);
    }
}

// Cortex-M3 WFI wakes on an interrupt pending while PRIMASK masks its handler.
// Keeping interrupts masked between the queue check and WFI closes the lost-wakeup
// window. This applies only to this test platform and its interrupt sources.
#[cfg(feature = "smoke")]
fn wait_for_test_input() -> bool {
    cortex_m::interrupt::free(|cs| {
        if !TEST_INPUTS.borrow(cs).borrow().is_empty() {
            false
        } else {
            cortex_m::asm::dsb();
            cortex_m::asm::wfi();
            true
        }
    })
}
// QEMU-only memory-backed test adapter; it has no display or input drivers.
struct MemoryPlatform<'a> {
    pixels: &'a mut [u8],
    sample: Option<Sample>,
    now_ms: Option<u64>,
    #[cfg(feature = "smoke")]
    test_clock: Option<axia_hal::clock::CounterClock>,
    #[cfg(feature = "smoke")]
    last_wait_deadline: Option<u64>,
    #[cfg(feature = "smoke")]
    wfi_count: u32,
}
impl Platform for MemoryPlatform<'_> {
    type PresentError = Infallible;
    fn poll_input(&mut self) -> Option<Input> {
        #[cfg(feature = "smoke")]
        {
            cortex_m::interrupt::free(|cs| TEST_INPUTS.borrow(cs).borrow_mut().pop())
        }
        #[cfg(not(feature = "smoke"))]
        {
            None
        }
    }
    fn take_telemetry(&mut self) -> Option<Sample> {
        self.sample.take()
    }
    fn monotonic_ms(&mut self) -> Option<u64> {
        #[cfg(feature = "smoke")]
        if TEST_CLOCK_MODE.load(Ordering::Acquire) {
            let ticks = TEST_CLOCK_TICKS.load(Ordering::Acquire);
            // The test uses an offset to continue the earlier logical epoch.
            return self
                .test_clock
                .as_mut()?
                .sample(ticks)
                .ok()?
                .checked_add(200);
        }
        self.now_ms
    }
    fn framebuffer(&mut self) -> Framebuffer<'_> {
        Framebuffer::new(
            self.pixels,
            WIDTH as u32,
            HEIGHT as u32,
            WIDTH * 2,
            PixelFormat::Rgb565,
        )
        .expect("valid framebuffer")
    }
    fn present(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}
#[cfg(feature = "smoke")]
impl axia_hal::WaitPlatform for MemoryPlatform<'_> {
    type WaitError = &'static str;
    fn wait_for_work(&mut self, deadline_ms: Option<u64>) -> Result<(), Self::WaitError> {
        self.last_wait_deadline = deadline_ms;
        if self.sample.is_some() {
            return Ok(());
        }
        if TEST_CLOCK_MODE.load(Ordering::Acquire) {
            return cortex_m::interrupt::free(|cs| {
                let now = self.monotonic_ms().ok_or("test clock unavailable")?;
                #[cfg(feature = "nmea-serial-smoke")]
                let nmea_pending = NMEA_BYTES.borrow(cs).borrow().has_pending();
                #[cfg(not(feature = "nmea-serial-smoke"))]
                let nmea_pending = false;
                if !TEST_INPUTS.borrow(cs).borrow().is_empty()
                    || nmea_pending
                    || deadline_ms.is_some_and(|deadline| now >= deadline)
                {
                    return Ok(());
                }
                #[cfg(feature = "nmea-serial-smoke")]
                if NMEA_FORCE_PENDING.swap(false, Ordering::AcqRel) {
                    const NVIC_PENDING: *mut u32 = 0xe000_e200 as *mut u32;
                    // SAFETY: the QEMU-only test owns IRQ0; interrupts are
                    // masked across the pending check and WFI.
                    unsafe { core::ptr::write_volatile(NVIC_PENDING, 1) };
                    cortex_m::asm::dsb();
                    self.wfi_count = self.wfi_count.saturating_add(1);
                    cortex_m::asm::wfi();
                    if unsafe { core::ptr::read_volatile(NVIC_PENDING) } & 1 == 0 {
                        panic!("NMEA IRQ did not remain pending across WFI");
                    }
                    NMEA_FORCED_WAKE.store(true, Ordering::Release);
                    return Ok(());
                }
                // A pending SysTick wakes WFI even while its handler is masked;
                // the handler runs after this critical section exits.
                cortex_m::asm::dsb();
                self.wfi_count = self.wfi_count.saturating_add(1);
                cortex_m::asm::wfi();
                Ok(())
            });
        }
        // The input-only probe cannot promise a deadline.
        if deadline_ms.is_some() {
            return Err("deadline clock unavailable");
        }
        wait_for_test_input();
        Ok(())
    }
}
#[entry]
fn main() -> ! {
    // cortex-m-rt gives this entry function exclusive access to the static buffer.
    static mut PIXELS: [u8; WIDTH * HEIGHT * 2] = [0; WIDTH * HEIGHT * 2];
    let mut platform = MemoryPlatform {
        pixels: &mut *PIXELS,
        sample: None,
        now_ms: None,
        #[cfg(feature = "smoke")]
        test_clock: None,
        #[cfg(feature = "smoke")]
        last_wait_deadline: None,
        #[cfg(feature = "smoke")]
        wfi_count: 0,
    };
    let mut kernel = Kernel::with_telemetry_timeout(
        Rect::new(0, 0, WIDTH as u32, HEIGHT as u32),
        if cfg!(feature = "smoke") { 100 } else { 5_000 },
    );
    let first = kernel.run_once(&mut platform).unwrap();
    let idle = kernel.run_once(&mut platform).unwrap();
    if !first.rendered || !first.presented || idle.rendered || idle.presented {
        panic!("kernel initial render or idle failed");
    }
    let background = [platform.pixels[0], platform.pixels[1]];
    if background == [0, 0]
        || !platform
            .pixels
            .as_chunks::<2>()
            .0
            .iter()
            .any(|pixel| *pixel != background)
    {
        panic!("framebuffer has no visible content");
    }
    hprintln!("AXIA: QEMU ARM boot OK; initial render OK; idle OK");
    #[cfg(feature = "smoke")]
    {
        let no_clock = kernel
            .drive_once(&mut platform)
            .expect("missing clock probe");
        if no_clock.waited
            || no_clock.iteration.clock_status != axia_kernel::ClockStatus::Unavailable
        {
            panic!("kernel waited without a clock");
        }
        // Separate synthetic epoch-recovery probe; no producer or other clock
        // consumer is active in this scenario.
        let mut epoch_kernel =
            Kernel::with_telemetry_timeout(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32), 50);
        platform.now_ms = Some(100);
        platform.sample = Some(Sample::uniform(
            axia_telemetry::Telemetry {
                rpm: axia_telemetry::Reading::valid(2400),
                ..axia_telemetry::Telemetry::default()
            },
            Some(100),
        ));
        if epoch_kernel
            .run_once(&mut platform)
            .unwrap()
            .next_telemetry_deadline_ms
            != Some(150)
        {
            panic!("epoch initial deadline");
        }
        platform.now_ms = Some(5);
        if epoch_kernel.run_once(&mut platform).unwrap().clock_status
            != axia_kernel::ClockStatus::WentBackwards
        {
            panic!("epoch regression not detected");
        }
        epoch_kernel.begin_clock_epoch();
        let recovered = epoch_kernel.run_once(&mut platform).unwrap();
        if recovered.clock_status != axia_kernel::ClockStatus::Available
            || recovered.next_telemetry_deadline_ms.is_some()
        {
            panic!("epoch recovery retained old telemetry");
        }
        // Both kernels used the same RAM framebuffer in this probe.
        kernel.invalidate_framebuffer();
        hprintln!("AXIA: explicit clock epoch recovery OK");
        // A fixed logical time suffices for the input-only WFI test below;
        // it does not measure elapsed time or support a timed wait.
        platform.now_ms = Some(0);
        // A pre-existing event must prevent sleep; do not navigate on this probe.
        cortex_m::interrupt::free(|cs| {
            if TEST_INPUTS
                .borrow(cs)
                .borrow_mut()
                .push(Input::Next)
                .is_err()
            {
                TEST_INPUT_OVERFLOW.store(true, Ordering::Release);
            }
        });
        if wait_for_test_input() || platform.poll_input() != Some(Input::Next) {
            panic!("pending event was not observed before sleep");
        }

        // Force the critical race: the interrupt becomes pending after the
        // queue check but before WFI, while its handler is masked by PRIMASK.
        cortex_m::interrupt::free(|cs| {
            assert!(TEST_INPUTS.borrow(cs).borrow().is_empty());
            cortex_m::peripheral::SCB::set_pendst();
            cortex_m::asm::dsb();
            cortex_m::asm::wfi();
            assert!(TEST_INPUTS.borrow(cs).borrow().is_empty());
        });
        if platform.poll_input() != Some(Input::Next) {
            panic!("interrupt pending before WFI was lost");
        }
        // QEMU mps2-an385 has a 25 MHz system clock; 0.25 s fits SysTick's 24 bits.
        let mut peripherals = cortex_m::Peripherals::take().expect("Cortex-M peripherals");
        peripherals
            .SYST
            .set_clock_source(cortex_m::peripheral::syst::SystClkSource::Core);
        peripherals.SYST.set_reload(6_250_000 - 1);
        peripherals.SYST.clear_current();
        peripherals.SYST.enable_interrupt();
        peripherals.SYST.enable_counter();
        let wait = kernel.drive_once(&mut platform).expect("test wait");
        if !wait.waited || wait.iteration.inputs != 0 {
            panic!("kernel did not wait for SysTick");
        }
        peripherals.SYST.disable_counter();
        peripherals.SYST.disable_interrupt();
        cortex_m::interrupt::free(|cs| {
            let mut queue = TEST_INPUTS.borrow(cs).borrow_mut();
            queue.push(Input::Trip).unwrap();
            queue.push(Input::Home).unwrap();
            queue.push(Input::Next).unwrap();
        });
        let input = kernel.run_once(&mut platform).unwrap();
        if input.inputs != 4
            || !input.rendered
            || !input.presented
            || kernel.screen() != axia_ui::Screen::Engine
        {
            panic!("wakeup input was not processed");
        }
        let idle = kernel.run_once(&mut platform).unwrap();
        if idle.inputs != 0 || idle.rendered || idle.presented {
            panic!("kernel did not return to idle");
        }
        hprintln!("AXIA: pending input OK; WFI race OK; SysTick wakeup OK; navigation OK");
        // Exercise expiry without new input using one SysTick interval. The
        // logical test clock advances to the programmed deadline on wakeup;
        // it is not a general-purpose monotonic timer for a real platform.
        let sample = axia_telemetry::Telemetry {
            rpm: axia_telemetry::Reading::valid(2450),
            status: axia_telemetry::Status::Normal,
            ..axia_telemetry::Telemetry::default()
        };
        platform.now_ms = Some(0);
        platform.sample = Some(Sample::uniform(sample, Some(0)));
        let fresh = kernel.run_once(&mut platform).unwrap();
        if !fresh.rendered || !fresh.presented || fresh.next_telemetry_deadline_ms != Some(100) {
            panic!("fresh telemetry or deadline failed");
        }
        let fresh_checksum = platform.pixels.iter().fold(0u32, |acc, &p| {
            acc.wrapping_mul(31).wrapping_add(u32::from(p))
        });
        TEST_TIMER_FIRED.store(false, Ordering::Release);
        TEST_TIMER_MODE.store(true, Ordering::Release);
        let deadline_ms = fresh.next_telemetry_deadline_ms.expect("deadline");
        let delay_ms = deadline_ms
            .checked_sub(platform.now_ms.expect("test clock"))
            .expect("future deadline");
        // The one-shot 24-bit SysTick can cover at most 671 ms at 25 MHz.
        assert!((1..=671).contains(&delay_ms));
        peripherals.SYST.clear_current();
        peripherals.SYST.set_reload((delay_ms as u32) * 25_000 - 1);
        cortex_m::interrupt::free(|cs| {
            peripherals.SYST.enable_interrupt();
            peripherals.SYST.enable_counter();
            if !TEST_TIMER_FIRED.load(Ordering::Acquire)
                && TEST_INPUTS.borrow(cs).borrow().is_empty()
            {
                cortex_m::asm::dsb();
                cortex_m::asm::wfi();
            }
        });
        peripherals.SYST.disable_counter();
        peripherals.SYST.disable_interrupt();
        if !TEST_TIMER_FIRED.swap(false, Ordering::AcqRel) {
            panic!("deadline timer did not fire");
        }
        platform.now_ms = Some(deadline_ms);
        let expired = kernel.run_once(&mut platform).unwrap();
        if expired.inputs != 0
            || expired.received_telemetry
            || !expired.rendered
            || !expired.presented
            || expired.next_telemetry_deadline_ms.is_some()
        {
            panic!("deadline wake did not expire telemetry");
        }
        let expired_checksum = platform.pixels.iter().fold(0u32, |acc, &p| {
            acc.wrapping_mul(31).wrapping_add(u32::from(p))
        });
        if fresh_checksum == expired_checksum {
            panic!("expired telemetry did not change the framebuffer");
        }
        let idle = kernel.run_once(&mut platform).unwrap();
        if idle.rendered || idle.presented {
            panic!("kernel did not return to idle after expiry");
        }
        if TEST_INPUT_OVERFLOW.load(Ordering::Acquire) {
            panic!("test input queue overflow");
        }
        // Exercise the actual drive/wait/deadline path with a periodic
        // interrupt-count clock. It is a QEMU test clock, not a production
        // elapsed-time source: masked interrupts can coalesce.
        let start_ticks = u32::MAX - 50;
        TEST_CLOCK_TICKS.store(start_ticks, Ordering::Release);
        let mut test_clock = axia_hal::clock::CounterClock::new(32, 1000, 5000).unwrap();
        test_clock.sample(start_ticks).unwrap();
        platform.test_clock = Some(test_clock);
        TEST_CLOCK_MODE.store(true, Ordering::Release);
        peripherals.SYST.set_reload(25_000 - 1);
        peripherals.SYST.clear_current();
        peripherals.SYST.enable_interrupt();
        peripherals.SYST.enable_counter();
        let captured = platform.monotonic_ms().expect("periodic clock");
        platform.sample = Some(Sample::uniform(sample, Some(captured)));
        let first = kernel
            .drive_once(&mut platform)
            .expect("periodic first wait");
        if first.iteration.next_telemetry_deadline_ms != Some(captured + 100) || !first.waited {
            panic!("periodic deadline not armed");
        }
        let mut expired = false;
        for _ in 0..1000 {
            let result = kernel.drive_once(&mut platform).expect("periodic wait");
            if result.iteration.next_telemetry_deadline_ms.is_none() {
                if !result.iteration.rendered || !result.iteration.presented {
                    panic!("periodic deadline did not redraw");
                }
                expired = true;
                break;
            }
        }
        if !expired {
            panic!("periodic deadline never expired");
        }

        // The test clock is offset by 200 ms in this platform. Give the
        // kernel a shorter sampling deadline even when telemetry is expired.
        let refresh_deadline = platform
            .test_clock
            .as_ref()
            .unwrap()
            .next_sample_deadline_ms(5)
            .unwrap()
            .checked_add(200)
            .unwrap();
        let refresh_wait = kernel
            .drive_once_until(&mut platform, Some(refresh_deadline))
            .expect("counter refresh wait");
        if !refresh_wait.waited
            || refresh_wait.iteration.next_telemetry_deadline_ms.is_some()
            || platform.last_wait_deadline != Some(refresh_deadline)
        {
            panic!("counter sampling deadline");
        }
        hprintln!("AXIA: Cortex-M3 counter refresh deadline OK");

        // Exercise the same WFI path with both kernel freshness and external
        // task deadlines. SysTick is still only a logical, interrupt-counted
        // clock; this verifies coordination, not real-time accuracy.
        let start = platform.monotonic_ms().expect("task clock");
        let mut tasks = axia_kernel::timers::Timers::<2>::new();
        tasks.arm(0, start + 20, Some(20)).unwrap();
        tasks.arm(1, start + 60, None).unwrap();
        platform.sample = Some(Sample::uniform(sample, Some(start)));
        let mut task_kernel =
            Kernel::with_telemetry_timeout(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32), 200);
        let previous_wfi = platform.wfi_count;
        let mut periodic_fired = false;
        let mut one_shot_fired = false;
        let mut telemetry_expired = false;
        let mut task_input_delivered = false;
        for _ in 0..2000 {
            let external = tasks.next_deadline().expect("task timer clock");
            let step = task_kernel
                .drive_once_until(&mut platform, external)
                .expect("task wait");
            let expected = match (step.iteration.next_telemetry_deadline_ms, external) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            if !step.waited || platform.last_wait_deadline != expected {
                panic!("task deadline was not passed to wait");
            }
            if step.iteration.inputs != 0 {
                if step.iteration.inputs != 1 || task_kernel.screen() != axia_ui::Screen::Engine {
                    panic!("task input was not delivered");
                }
                task_input_delivered = true;
            }
            let now = platform.monotonic_ms().expect("task clock after wake");
            while let Some(task) = tasks.poll(now).expect("task timers") {
                match task.slot {
                    0 => {
                        if !task.rescheduled {
                            panic!("periodic task unexpectedly stopped");
                        }
                        if !periodic_fired {
                            cortex_m::interrupt::free(|cs| {
                                TEST_INPUTS
                                    .borrow(cs)
                                    .borrow_mut()
                                    .push(Input::Next)
                                    .unwrap();
                            });
                        }
                        periodic_fired = true;
                    }
                    1 => {
                        if task.rescheduled || one_shot_fired {
                            panic!("one-shot task fired more than once");
                        }
                        one_shot_fired = true;
                    }
                    _ => panic!("unknown task"),
                }
            }
            if !telemetry_expired && step.iteration.next_telemetry_deadline_ms.is_none() {
                if !step.iteration.rendered || !step.iteration.presented {
                    panic!("task wait did not expire telemetry");
                }
                telemetry_expired = true;
            }
            if periodic_fired && one_shot_fired && telemetry_expired && task_input_delivered {
                break;
            }
        }
        if !periodic_fired
            || !one_shot_fired
            || !telemetry_expired
            || !task_input_delivered
            || platform.wfi_count <= previous_wfi
        {
            panic!("task deadlines did not complete across WFI");
        }
        hprintln!("AXIA: task and telemetry deadlines across WFI OK");

        // QEMU-only digital input experiment. The signal is synthetic; the
        // platform must still arrange real interrupt/polling coverage and
        // reread the input when the debounce deadline is reached.
        use axia_hal::button::{Change as ButtonChange, Debouncer, State as ButtonState};
        let mut button = Debouncer::new(5);
        let mut button_kernel = Kernel::new(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32));
        let before_wfi = platform.wfi_count;
        let now = platform.monotonic_ms().expect("button clock");
        if button.sample(Some(now), Some(false)) != Ok(ButtonState::Unknown) {
            panic!("button initial state");
        }
        let mut released = false;
        for _ in 0..1000 {
            let deadline = button.next_deadline().expect("button deadline");
            let step = button_kernel
                .drive_once_until(&mut platform, deadline)
                .expect("button wait");
            if deadline.is_none() || !step.waited || platform.last_wait_deadline != deadline {
                panic!("button deadline was not passed to wait");
            }
            let now = platform.monotonic_ms().expect("button clock");
            if button.sample(Some(now), Some(false)) == Ok(ButtonState::Released) {
                released = true;
                break;
            }
        }
        if !released || button.next_deadline() != Ok(None) {
            panic!("button release did not stabilize");
        }
        let now = platform.monotonic_ms().expect("button clock");
        if button.sample(Some(now), Some(true)) != Ok(ButtonState::Released) {
            panic!("button press was accepted early");
        }
        let mut pressed = false;
        for _ in 0..1000 {
            let deadline = button.next_deadline().expect("button deadline");
            let step = button_kernel
                .drive_once_until(&mut platform, deadline)
                .expect("button wait");
            if deadline.is_none() || !step.waited || platform.last_wait_deadline != deadline {
                panic!("button deadline was not passed to wait");
            }
            let now = platform.monotonic_ms().expect("button clock");
            if button.sample_change(Some(now), Some(true))
                == Ok((ButtonState::Pressed, Some(ButtonChange::Pressed)))
            {
                pressed = true;
                break;
            }
        }
        if !pressed || platform.wfi_count <= before_wfi {
            panic!("button press did not stabilize across WFI");
        }
        let now = platform.monotonic_ms().expect("button clock");
        if button.sample_change(Some(now), Some(true)) != Ok((ButtonState::Pressed, None)) {
            panic!("held button repeated its press");
        }
        cortex_m::interrupt::free(|cs| {
            TEST_INPUTS
                .borrow(cs)
                .borrow_mut()
                .push(Input::Next)
                .unwrap()
        });
        let delivered = button_kernel.run_once(&mut platform).expect("button input");
        if delivered.inputs != 1 || button_kernel.screen() != axia_ui::Screen::Engine {
            panic!("button input was not delivered");
        }
        hprintln!("AXIA: debounced input deadline across WFI OK");

        // Synthetic incomplete NMEA input: the receiver's deadline must wake
        // the loop even if no more bytes arrive. No real UART is used here.
        let mut receiver = axia_telemetry::nmea::Receiver::new(20).unwrap();
        let mut receiver_kernel = Kernel::new(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32));
        // Exclude first-frame rendering from the short timeout experiment.
        receiver_kernel.run_once(&mut platform).unwrap();
        let before_wfi = platform.wfi_count;
        let now = platform.monotonic_ms().expect("NMEA clock");
        if receiver.push(b'$', Some(now)) != Ok(None) {
            panic!("NMEA frame start");
        }
        let mut timed_out = false;
        for _ in 0..1000 {
            let deadline = receiver.next_deadline().expect("NMEA deadline");
            let step = receiver_kernel
                .drive_once_until(&mut platform, deadline)
                .expect("NMEA wait");
            if deadline.is_none() || !step.waited || platform.last_wait_deadline != deadline {
                panic!("NMEA deadline was not passed to wait");
            }
            if receiver.expire(platform.monotonic_ms())
                == Ok(Some(axia_telemetry::nmea::ReceiverEvent::FrameTimeout))
            {
                timed_out = true;
                break;
            }
        }
        if !timed_out || platform.wfi_count <= before_wfi || receiver.next_deadline() != Ok(None) {
            panic!("NMEA frame timeout did not complete across WFI");
        }
        hprintln!("AXIA: NMEA frame deadline across WFI OK");
        #[cfg(feature = "nmea-serial-smoke")]
        nmea_serial_probe(&mut platform);
        peripherals.SYST.disable_counter();
        peripherals.SYST.disable_interrupt();
        TEST_CLOCK_MODE.store(false, Ordering::Release);
        let tick_limit = if cfg!(feature = "nmea-serial-smoke") {
            30_000
        } else {
            1000
        };
        if TEST_CLOCK_TICKS.load(Ordering::Acquire) > tick_limit {
            panic!("periodic counter did not wrap");
        }
        TEST_CLOCK_MODE.store(true, Ordering::Release);
        let now = platform.monotonic_ms().expect("periodic clock");
        if axia_hal::WaitPlatform::wait_for_work(&mut platform, Some(now)).is_err() {
            panic!("elapsed deadline should not wait");
        }
        let ticks = TEST_CLOCK_TICKS.load(Ordering::Acquire);
        TEST_CLOCK_TICKS.store(ticks.wrapping_add(5001), Ordering::Release);
        if platform.monotonic_ms().is_some()
            || axia_hal::WaitPlatform::wait_for_work(&mut platform, None).is_ok()
        {
            panic!("invalid clock step must fail closed");
        }
        TEST_CLOCK_MODE.store(false, Ordering::Release);
        hprintln!("AXIA: periodic clock and kernel deadline wake OK");
        decreasing_counter_smoke(&mut peripherals.SYST);
        let mut trip = axia_telemetry::trip::Trip::new(60_000);
        trip.observe(0, axia_telemetry::Reading::valid(60)).unwrap();
        trip.observe(60_000, axia_telemetry::Reading::valid(0))
            .unwrap();
        if trip.snapshot().distance_mm != 1_000_000
            || trip.metrics().average_tenths != axia_telemetry::Reading::valid(600)
        {
            panic!("trip integration");
        }
        hprintln!("AXIA: trip integration OK");
        speed_rate_smoke(&mut platform);
        let probe_address = exercise_stack_watermark();
        report_stack_usage(probe_address);
        hprintln!("AXIA: timer deadline OK; telemetry expired OK; idle OK");
        cortex_m_semihosting::debug::exit(cortex_m_semihosting::debug::EXIT_SUCCESS);
    }
    loop {
        // No interrupts are configured yet. A future platform must supply a wakeup source.
        cortex_m::asm::wfi();
    }
}

/// The host answers as soon as it reads a marker, possibly within the logical
/// millisecond of the preceding invalidation. A recovery capture carrying that
/// instant is a conflicting duplicate, so let the test clock move past it before
/// releasing the host. SysTick wakes each wait.
#[cfg(feature = "nmea-serial-smoke")]
fn wait_past(platform: &mut MemoryPlatform<'_>, instant_ms: u64) {
    while platform.monotonic_ms().expect("serial probe clock") <= instant_ms {
        cortex_m::asm::wfi();
    }
}

// QEMU MPS2 only: exercise down counters, not the GPS timer.
#[cfg(feature = "smoke")]
fn decreasing_counter_smoke(syst: &mut cortex_m::peripheral::SYST) {
    use axia_hal::clock::{CounterClock, CounterDirection};
    use cortex_m::peripheral::syst::SystClkSource;
    // Interrupts are disabled, and the previous test has stopped SysTick.
    syst.set_clock_source(SystClkSource::Core);
    let reload = 0x00ff_ff00u32;
    syst.set_reload(reload);
    syst.clear_current();
    syst.enable_counter();
    let first = cortex_m::peripheral::SYST::get_current();
    // The 1000 Hz conversion here makes one emulated tick equal one logical
    // millisecond. It is not a measurement of QEMU's real SysTick frequency.
    let mut clock =
        CounterClock::with_reload(reload, 1000, reload / 2, CounterDirection::Decreasing).unwrap();
    assert_eq!(clock.sample(first), Ok(0));
    let mut progressed = false;
    for _ in 0..100_000 {
        let current = cortex_m::peripheral::SYST::get_current();
        let ticks = if first >= current {
            first - current
        } else {
            first + (reload - current) + 1
        };
        if ticks != 0 {
            assert!(ticks <= reload / 2);
            assert_eq!(clock.sample(current), Ok(u64::from(ticks)));
            progressed = true;
            break;
        }
    }
    syst.disable_counter();
    assert!(progressed);
    // Force a wrap independently of host timing.
    let mut wrapped =
        CounterClock::with_direction(8, 3_000, 100, CounterDirection::Decreasing).unwrap();
    assert_eq!(wrapped.sample(2), Ok(0));
    assert_eq!(wrapped.sample(253), Ok(1));
    assert_eq!(wrapped.sample(250), Ok(2));
    let mut short =
        CounterClock::with_reload(24_999, 1_000, 12_000, CounterDirection::Decreasing).unwrap();
    assert_eq!(short.sample(2), Ok(0));
    assert_eq!(short.sample(24_998), Ok(4));
    assert_eq!(short.sample(24_000), Ok(1_002));
    hprintln!("AXIA: decreasing counter and wrap OK");
}

// QEMU-only scenario: values and thresholds are synthetic, not GPS limits.
#[cfg(feature = "smoke")]
fn speed_rate_smoke(platform: &mut MemoryPlatform<'_>) {
    use axia_telemetry::{
        aggregate::{Timed, Update},
        arbitrate::SourceState,
        sources::{SourceTimeouts, Sources},
        trip::Trip,
        validation::SpeedRateLimit,
        Quality, Reading,
    };

    let mut limit = SpeedRateLimit::new(10);
    let mut sources = Sources::new(SourceTimeouts::uniform([5_000, 5_000]));
    let mut trip = Trip::new(5_000);
    let mut kernel = Kernel::new(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32));
    let scenarios = [
        (100, 40, Reading::valid(45), Some(0), Reading::valid(40)),
        (1_100, 90, Reading::valid(46), Some(1), Reading::valid(46)),
        (2_100, 41, Reading::valid(47), Some(0), Reading::valid(41)),
        (
            3_000,
            100,
            Reading::unavailable(0),
            None,
            Reading::unavailable(0),
        ),
    ];
    for (now, primary, backup, selected, expected) in scenarios {
        let primary = limit
            .apply(
                Timed {
                    value: Reading::valid(primary),
                    captured_at_ms: now,
                },
                now,
            )
            .unwrap();
        sources
            .observe(
                0,
                Update {
                    speed: Some(primary),
                    ..Update::default()
                },
                Some(now),
            )
            .unwrap();
        sources
            .observe(
                1,
                Update {
                    speed: Some(Timed {
                        value: backup,
                        captured_at_ms: now,
                    }),
                    ..Update::default()
                },
                Some(now),
            )
            .unwrap();
        let snapshot = sources.evaluate(Some(now));
        assert_eq!(snapshot.sources.speed, selected);
        assert_eq!(snapshot.sample.data.speed, expected);
        if now == 1_100 || now == 3_000 {
            assert_eq!(
                sources.source_states(0).unwrap().speed,
                SourceState::NonValid(Quality::Invalid)
            );
        }
        trip.observe_until(now, snapshot.sample.data.speed, snapshot.speed_deadline_ms)
            .unwrap();
        platform.now_ms = Some(now);
        platform.sample = Some(snapshot.sample);
        kernel.run_once(platform).unwrap();
        assert_eq!(kernel.telemetry().speed, expected);
    }
    assert!(!trip.snapshot().complete);
    assert_eq!(trip.metrics().distance_tenths.quality, Quality::Stale);
    hprintln!("AXIA: speed rate validation and fallback OK");
}

/// Synthetic interrupt-driven NMEA input over the emulated MPS2 UART0.
/// This is a QEMU test, not a target device implementation.
#[cfg(feature = "nmea-serial-smoke")]
fn nmea_serial_probe(platform: &mut MemoryPlatform<'_>) {
    use axia_telemetry::{
        aggregate::Update,
        nmea::{speed_stream::SpeedStream, ReceiverEvent},
        sources::{SourceTimeouts, Sources},
        trip::Trip,
        Quality, Reading,
    };
    const CTRL: *mut u32 = 0x4000_4008 as *mut u32;
    const BAUD: *mut u32 = 0x4000_4010 as *mut u32;
    const NVIC_ENABLE: *mut u32 = 0xe000_e100 as *mut u32;
    const NVIC_DISABLE: *mut u32 = 0xe000_e180 as *mut u32;
    const NVIC_CLEAR: *mut u32 = 0xe000_e280 as *mut u32;
    let mut receiver = SpeedStream::new(3_000).unwrap();
    let mut sources = Sources::new(SourceTimeouts::uniform([5_000]));
    let mut trip = Trip::new(5_000);
    let mut loop_kernel = Kernel::new(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32));
    let (start, start_ticks) = cortex_m::interrupt::free(|_| {
        let start = platform.monotonic_ms().expect("serial probe clock");
        let ticks = TEST_CLOCK_TICKS.load(Ordering::Acquire);
        // SAFETY: this test exclusively owns UART0 and NVIC IRQ0 in QEMU.
        unsafe {
            core::ptr::write_volatile(NVIC_CLEAR, 1);
            core::ptr::write_volatile(BAUD, 217);
            core::ptr::write_volatile(CTRL, 2 | 8);
            core::ptr::write_volatile(NVIC_ENABLE, 1);
        }
        (start, ticks)
    });
    let end = start.checked_add(20_000).expect("serial probe deadline");
    let mut stage = 0;
    let mut speed_captured = None;
    let mut synthetic_measurement = None;
    NMEA_FORCE_PENDING.store(true, Ordering::Release);
    loop_kernel.drive_once_until(platform, None).unwrap();
    if !NMEA_FORCED_WAKE.load(Ordering::Acquire) {
        panic!("pending IRQ did not wake WFI");
    }
    hprintln!("AXIA: NMEA serial ready");
    loop {
        // Sample the clock and queue under the same interrupt mask. In
        // particular, an empty queue establishes a receipt watermark without
        // racing an earlier byte still waiting in the interrupt handler.
        let (now, queued) = cortex_m::interrupt::free(|cs| {
            let now = platform.monotonic_ms().expect("serial probe clock");
            let queued = NMEA_BYTES.borrow(cs).borrow_mut().pop();
            (now, queued)
        });
        if now >= end {
            panic!("NMEA serial probe timed out");
        }
        if let Err(loss_report) = queued {
            if loss_report.discarded != 128 {
                panic!("unexpected NMEA loss report");
            }
            let loss = receiver.input_lost(Some(now)).expect("NMEA loss clock");
            synthetic_measurement = None;
            if stage != 1 {
                panic!("unexpected NMEA serial overrun");
            }
            sources
                .observe(
                    0,
                    Update {
                        speed: loss.update,
                        ..Update::default()
                    },
                    Some(now),
                )
                .unwrap();
            let sample = sources.evaluate(Some(now)).sample;
            trip.observe(now, sample.data.speed).unwrap();
            platform.sample = Some(sample);
            if sample.data.speed.quality != Quality::Unavailable
                || !loop_kernel.run_once(platform).unwrap().rendered
                || trip.metrics().distance_tenths.quality != Quality::Stale
            {
                panic!("NMEA loss did not invalidate speed and trip");
            }
            stage = 2;
            wait_past(platform, now);
            hprintln!("AXIA: NMEA queue loss OK");
            continue;
        }
        let byte = queued.expect("loss handled");
        let event = if let Some((byte, ticks)) = byte {
            let offset = ticks.wrapping_sub(start_ticks);
            if offset > 30_000 {
                panic!("NMEA receipt tick outside test epoch");
            }
            let received = start
                .checked_add(u64::from(offset))
                .expect("NMEA receipt time");
            if byte == b'$' {
                // This test defines a synthetic fix time at the first byte;
                // a real platform must establish the measurement separately.
                synthetic_measurement = Some(received);
            }
            receiver
                .push(byte, Some(received), Some(now), synthetic_measurement)
                .expect("NMEA receipt clock")
        } else {
            receiver.expire(Some(now)).expect("NMEA receipt clock")
        };
        if let Some(output) = event {
            match (stage, output.event) {
                (0, ReceiverEvent::Speed { reading, .. }) if reading == Reading::valid(41) => {
                    sources
                        .observe(
                            0,
                            Update {
                                speed: output.update,
                                ..Update::default()
                            },
                            Some(now),
                        )
                        .unwrap();
                    let sample = sources.evaluate(Some(now)).sample;
                    speed_captured = sample.captured_at_ms.speed;
                    trip.observe(now, sample.data.speed).unwrap();
                    platform.sample = Some(sample);
                    if !loop_kernel.run_once(platform).unwrap().rendered {
                        panic!("NMEA speed did not update display");
                    }
                    stage = 1;
                    hprintln!("AXIA: NMEA serial speed OK");
                    cortex_m::interrupt::free(|cs| {
                        let mut queue = NMEA_BYTES.borrow(cs).borrow_mut();
                        if queue.has_pending() {
                            panic!("NMEA queue not empty before saturation");
                        }
                        for _ in 0..128 {
                            queue.push((b'X', start_ticks)).unwrap();
                        }
                    });
                    hprintln!("AXIA: NMEA queue overflow armed");
                    let overflow_deadline = now + 5_000;
                    loop {
                        let lost = cortex_m::interrupt::free(|cs| {
                            if !NMEA_BYTES.borrow(cs).borrow().has_loss() {
                                cortex_m::asm::dsb();
                                cortex_m::asm::wfi();
                            }
                            NMEA_BYTES.borrow(cs).borrow().has_loss()
                        });
                        if lost {
                            break;
                        }
                        if platform.monotonic_ms().unwrap() >= overflow_deadline {
                            panic!("NMEA queue saturation did not signal loss");
                        }
                    }
                    continue;
                }
                (2 | 5 | 7, ReceiverEvent::Speed { reading, .. })
                    if reading == Reading::valid(41) =>
                {
                    sources
                        .observe(
                            0,
                            Update {
                                speed: output.update,
                                ..Update::default()
                            },
                            Some(now),
                        )
                        .unwrap();
                    let sample = sources.evaluate(Some(now)).sample;
                    speed_captured = sample.captured_at_ms.speed;
                    trip.observe(now, sample.data.speed).unwrap();
                    platform.sample = Some(sample);
                    if sample.data.speed != Reading::valid(41)
                        || !loop_kernel.run_once(platform).unwrap().rendered
                        || trip.metrics().distance_tenths.quality != Quality::Stale
                    {
                        panic!("NMEA recovery did not preserve trip gap");
                    }
                    match stage {
                        2 => {
                            stage = 3;
                            hprintln!("AXIA: NMEA serial recovery OK");
                        }
                        5 => {
                            stage = 6;
                            hprintln!("AXIA: NMEA timeout recovery OK");
                        }
                        7 => {
                            stage = 8;
                            hprintln!("AXIA: NMEA checksum recovery OK");
                        }
                        _ => unreachable!(),
                    }
                }
                (3, ReceiverEvent::Other) => {
                    let sample = sources.evaluate(Some(now)).sample;
                    if sample.data.speed != Reading::valid(41)
                        || sample.captured_at_ms.speed != speed_captured
                    {
                        panic!("other NMEA sentence changed speed");
                    }
                    stage = 4;
                    hprintln!("AXIA: NMEA serial other OK");
                }
                (4, ReceiverEvent::FrameTimeout) => {
                    if NMEA_IRQS.load(Ordering::Acquire) == 0 {
                        panic!("NMEA RX interrupt was not handled");
                    }
                    if sources.evaluate(Some(now)).sample.data.speed != Reading::valid(41) {
                        panic!("speed was not valid before NMEA timeout");
                    }
                    sources
                        .observe(
                            0,
                            Update {
                                speed: output.update,
                                ..Update::default()
                            },
                            Some(now),
                        )
                        .unwrap();
                    let sample = sources.evaluate(Some(now)).sample;
                    trip.observe(now, sample.data.speed).unwrap();
                    platform.sample = Some(sample);
                    if sample.data.speed.quality != Quality::Unavailable
                        || !loop_kernel.run_once(platform).unwrap().rendered
                        || trip.metrics().distance_tenths.quality != Quality::Stale
                    {
                        panic!("NMEA timeout did not invalidate speed and trip");
                    }
                    stage = 5;
                    wait_past(platform, now);
                    hprintln!("AXIA: NMEA serial RX IRQ OK");
                    hprintln!("AXIA: NMEA pending IRQ WFI OK");
                    hprintln!("AXIA: NMEA serial partial timeout OK");
                }
                (6, ReceiverEvent::Rejected(axia_telemetry::nmea::Error::Checksum)) => {
                    sources
                        .observe(
                            0,
                            Update {
                                speed: output.update,
                                ..Update::default()
                            },
                            Some(now),
                        )
                        .unwrap();
                    let sample = sources.evaluate(Some(now)).sample;
                    trip.observe(now, sample.data.speed).unwrap();
                    platform.sample = Some(sample);
                    if !loop_kernel.run_once(platform).unwrap().rendered
                        || sample.data.speed.quality != Quality::Unavailable
                    {
                        panic!("bad NMEA did not invalidate speed");
                    }
                    stage = 7;
                    wait_past(platform, now);
                    hprintln!("AXIA: NMEA serial checksum loss OK");
                }
                (8, ReceiverEvent::Speed { reading, .. })
                    if reading.quality == Quality::Unavailable =>
                {
                    sources
                        .observe(
                            0,
                            Update {
                                speed: output.update,
                                ..Update::default()
                            },
                            Some(now),
                        )
                        .unwrap();
                    let sample = sources.evaluate(Some(now)).sample;
                    trip.observe(now, sample.data.speed).unwrap();
                    platform.sample = Some(sample);
                    if sample.data.speed.quality != Quality::Unavailable
                        || !loop_kernel.run_once(platform).unwrap().rendered
                        || trip.metrics().distance_tenths.quality != Quality::Stale
                    {
                        panic!("trip did not record gap");
                    }
                    hprintln!("AXIA: NMEA serial no-fix OK");
                    cortex_m::interrupt::free(|_| unsafe {
                        core::ptr::write_volatile(CTRL, 0);
                        core::ptr::write_volatile(NVIC_DISABLE, 1);
                        core::ptr::write_volatile(NVIC_CLEAR, 1);
                    });
                    return;
                }
                _ => panic!("unexpected NMEA serial event"),
            }
        }
        loop_kernel
            .drive_once_until(platform, receiver.next_deadline().expect("NMEA deadline"))
            .unwrap();
    }
}

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    hprintln!("AXIA: panic: {}", info);
    #[cfg(feature = "smoke")]
    cortex_m_semihosting::debug::exit(cortex_m_semihosting::debug::EXIT_FAILURE);
    loop {
        cortex_m::asm::bkpt();
    }
}
