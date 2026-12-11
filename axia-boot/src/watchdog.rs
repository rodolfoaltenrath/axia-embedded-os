#![no_std]
#![no_main]

// Experimental QEMU mps2-an385 only; these registers are not for the GP-430.
#[cfg(not(all(target_arch = "arm", target_os = "none")))]
compile_error!("axia-qemu-mps2-watchdog requires --target thumbv7m-none-eabi");

use axia_kernel::watchdog::{Error, Fault, Supervisor};
use core::{
    panic::PanicInfo,
    sync::atomic::{AtomicU32, Ordering},
};
use cortex_m_rt::{entry, exception};
use cortex_m_semihosting::hprintln;

// The QEMU MPS2 sysclk and watchdog clock are both 25 MHz. The CMSDK
// watchdog first asserts NMI, then requests reset on a second expiration.
const BASE: usize = 0x4000_8000;
const LOAD: usize = BASE;
const CONTROL: usize = BASE + 0x008;
const INTCLR: usize = BASE + 0x00c;
const LOCK: usize = BASE + 0xc00;
const UNLOCK: u32 = 0x1acc_e551;
const HALF_SECOND_TICKS: u32 = 12_500_000;
const FEEDS_BEFORE_FAULT: u32 = 8;
static TICKS: AtomicU32 = AtomicU32::new(0);

#[exception]
fn SysTick() {
    TICKS.fetch_add(1, Ordering::Relaxed);
}

#[exception]
unsafe fn NonMaskableInt() {
    // Do not acknowledge the watchdog: a second expiration must reset.
}

fn start_watchdog() {
    // SAFETY: these registers belong to the QEMU MPS2 watchdog; this image
    // is the only owner and never runs on physical hardware.
    unsafe {
        core::ptr::write_volatile(LOCK as *mut u32, UNLOCK);
        core::ptr::write_volatile(LOAD as *mut u32, HALF_SECOND_TICKS);
        core::ptr::write_volatile(CONTROL as *mut u32, 3);
    }
}

fn feed_watchdog() {
    // SAFETY: access is exclusive to the main loop and to the QEMU device.
    unsafe { core::ptr::write_volatile(INTCLR as *mut u32, 1) }
}

#[entry]
fn main() -> ! {
    let mut core = cortex_m::Peripherals::take().unwrap();
    core.SYST
        .set_clock_source(cortex_m::peripheral::syst::SystClkSource::Core);
    core.SYST.set_reload(2_500_000 - 1);
    core.SYST.clear_current();
    core.SYST.enable_interrupt();
    core.SYST.enable_counter();
    let mut supervision = Supervisor::new(0, [400, 400]).unwrap();
    let mut last_tick = 0;
    let mut feeds = 0u32;
    let mut fault = false;
    hprintln!("AXIA: MPS2 watchdog boot");
    loop {
        let tick = TICKS.load(Ordering::Relaxed);
        if tick == last_tick {
            cortex_m::asm::wfi();
            continue;
        }
        last_tick = tick;
        let now = u64::from(tick) * 100;
        if fault {
            continue;
        }
        match supervision.report(0, Some(now)) {
            Ok(()) => {}
            Err(Error::Fault(Fault::Expired { participant: 1 })) if feeds >= FEEDS_BEFORE_FAULT => {
                fault = true;
                hprintln!("AXIA: MPS2 missing participant detected");
                continue;
            }
            _ => panic!("supervision fault"),
        }
        if tick & 1 == 0 && feeds < FEEDS_BEFORE_FAULT {
            supervision.report(1, Some(now)).unwrap();
        }
        if supervision.take_permit(Some(now)).unwrap() {
            if feeds == 0 {
                start_watchdog();
            } else {
                feed_watchdog();
            }
            feeds += 1;
            hprintln!("AXIA: MPS2 watchdog fed");
            if feeds == FEEDS_BEFORE_FAULT {
                #[cfg(feature = "watchdog-hang")]
                {
                    hprintln!("AXIA: MPS2 CPU stalled");
                    // NMI remains unmasked and returns without acknowledging
                    // the independent watchdog. No main-loop code progresses.
                    cortex_m::interrupt::disable();
                    loop {
                        cortex_m::asm::nop()
                    }
                }
                #[cfg(not(feature = "watchdog-hang"))]
                hprintln!("AXIA: MPS2 participant stopped");
            }
        }
    }
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    hprintln!("AXIA: MPS2 watchdog FAILED");
    loop {
        cortex_m::asm::wfi()
    }
}
