#![no_std]
#![no_main]

// Experimental QEMU mps2-an385 only; these registers are not for the target device.
#[cfg(not(all(target_arch = "arm", target_os = "none")))]
compile_error!("axia-qemu-mps2-watchdog requires --target thumbv7m-none-eabi");

use axia_kernel::{
    boot_history::{BootMode, History},
    watchdog::{Error, Fault, Supervisor},
};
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

// This no-load area is retained across resets in the QEMU MPS2 model. The
// zeroed initial contents are a QEMU test assumption, not a hardware contract.
#[link_section = ".uninit.boot_history"]
static mut BOOT_HISTORY: [u32; 4] = [0; 4];

fn write_history(history: History) {
    let base = core::ptr::addr_of_mut!(BOOT_HISTORY).cast::<u32>();
    let encoded = history.encode().unwrap();
    for (index, bytes) in encoded.as_chunks::<4>().0.iter().enumerate() {
        let word = u32::from_le_bytes(*bytes);
        // SAFETY: this single-core test exclusively owns QEMU's retained RAM.
        unsafe { core::ptr::write_volatile(base.add(index), word) };
    }
    cortex_m::asm::dsb();
}

fn enter_startup() -> Result<(History, BootMode), ()> {
    let mut raw = [0u8; 16];
    let base = core::ptr::addr_of_mut!(BOOT_HISTORY).cast::<u32>();
    for (index, bytes) in raw.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        // SAFETY: QEMU's retained RAM is initialized, aligned, exclusively
        // owned by this single-core image, and is not cleared by startup.
        let word = unsafe { core::ptr::read_volatile(base.add(index)) };
        bytes.copy_from_slice(&word.to_le_bytes());
    }
    let previous = if raw == [0; 16] {
        None // QEMU initializes RAM to zero when this test process starts.
    } else {
        match History::decode(&raw) {
            Ok(history) => Some(history),
            Err(_) => {
                hprintln!("AXIA: MPS2 recovery invalid history");
                return Err(());
            }
        }
    };
    let Ok((history, mode)) = History::begin(previous, 2) else {
        hprintln!("AXIA: MPS2 recovery invalid history");
        return Err(());
    };
    write_history(history);
    Ok((history, mode))
}

// Recovery console is QEMU MPS2's UART0, polled only by this test image.
fn recovery_console(history: Option<History>) -> ! {
    const UART_DATA: usize = 0x4000_4000;
    const UART_STATE: usize = 0x4000_4004;
    const UART_CTRL: usize = 0x4000_4008;
    const UART_BAUD: usize = 0x4000_4010;
    // SAFETY: these MMIO registers belong exclusively to this QEMU image.
    unsafe {
        core::ptr::write_volatile(UART_BAUD as *mut u32, 217);
        core::ptr::write_volatile(UART_CTRL as *mut u32, 2);
    }
    hprintln!("AXIA: MPS2 recovery console ready");
    loop {
        // SAFETY: the recovery loop is the only UART owner; reading DATA
        // consumes a received byte only after RXFULL is observed.
        let received = unsafe {
            if core::ptr::read_volatile(UART_STATE as *const u32) & 2 != 0 {
                Some(core::ptr::read_volatile(UART_DATA as *const u32) as u8)
            } else {
                None
            }
        };
        if let Some(byte) = received {
            if byte == b'r' {
                if let Some(authorized) = history.and_then(|h| h.authorize_retry().ok()) {
                    write_history(authorized);
                    hprintln!("AXIA: MPS2 retry authorized");
                    cortex_m::peripheral::SCB::sys_reset();
                }
                hprintln!("AXIA: MPS2 retry unavailable");
            } else {
                hprintln!("AXIA: MPS2 recovery command ignored");
            }
        }
    }
}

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
    hprintln!("AXIA: MPS2 watchdog boot");
    let (history, mode) = match enter_startup() {
        Ok((history, BootMode::Recovery)) => {
            hprintln!("AXIA: MPS2 recovery mode");
            recovery_console(Some(history));
        }
        Ok((history, BootMode::Retry)) => {
            hprintln!("AXIA: MPS2 retry started");
            (history, BootMode::Retry)
        }
        Ok((history, BootMode::Normal)) => (history, BootMode::Normal),
        Err(()) => recovery_console(None),
    };
    let retry_succeeds = cfg!(feature = "watchdog-retry-success") && mode == BootMode::Retry;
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
        if tick & 1 == 0 && (feeds < FEEDS_BEFORE_FAULT || retry_succeeds) {
            supervision.report(1, Some(now)).unwrap();
        }
        if supervision.take_permit(Some(now)).unwrap() {
            if feeds == 0 {
                start_watchdog();
            } else {
                feed_watchdog();
            }
            feeds = feeds.saturating_add(1);
            hprintln!("AXIA: MPS2 watchdog fed");
            if feeds == FEEDS_BEFORE_FAULT {
                if retry_succeeds {
                    write_history(history.ready().expect("ready transition"));
                    hprintln!("AXIA: MPS2 retry ready confirmed");
                    continue;
                }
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
