#![no_std]
#![no_main]

#[cfg(not(axia_qemu_armv6))]
compile_error!("axia-qemu-raspi-display requires --target armv6-none-eabi");

use axia_hal::{video::Rgb565Rows, Input, Platform, Queue, WaitPlatform};
use axia_kernel::{
    boot_history::{BootMode, History},
    timers::Timers,
    watchdog::Supervisor,
    Kernel,
};
use axia_render::{Framebuffer, PixelFormat, Rect};
use axia_telemetry::{
    aggregate::{Clock, Timed, Update},
    sources::{RequiredFields, SourceTimeouts, Sources},
    trip::Trip,
    Quality, Reading, Sample, Status, Telemetry,
};
use core::{
    arch::{asm, global_asm},
    convert::Infallible,
    panic::PanicInfo,
};

#[cfg(feature = "qemu-display-storage")]
mod display_storage;
#[cfg(feature = "qemu-display-storage")]
use axia_telemetry::trip::{storage, ResumePolicy};
#[cfg(feature = "qemu-display-storage")]
use core::task::Poll;

// QEMU raspi0 only. This is not a target device boot sequence or hardware driver.
global_asm!(
    r#"
    .syntax unified
    .arm
    .section .text.boot, "ax"
    .global _start
_start:
    cpsid if
    cps #0x12
    ldr sp, =display_irq_stack_top
    cps #0x13
    ldr sp, =__stack_top
    ldr r0, =__bss_start
    ldr r1, =__bss_end
    mov r2, #0
1:  cmp r0, r1
    strlo r2, [r0], #4
    blo 1b
    .if {paint_stacks}
    @ This is still before the first call: the system stack has no live frames.
    ldr r2, =0xa5a5a5a5
    ldr r0, =__stack_bottom
    ldr r1, =__stack_top
3:  cmp r0, r1
    strlo r2, [r0], #4
    blo 3b
    ldr r0, =display_irq_stack
    ldr r1, =display_irq_stack_top
4:  cmp r0, r1
    strlo r2, [r0], #4
    blo 4b
    ldr r0, =display_fault_stack
    ldr r1, =display_fault_stack_top
5:  cmp r0, r1
    strlo r2, [r0], #4
    blo 5b
    .endif
    ldr r0, =display_irq_vectors
    mrc p15, 0, r1, c1, c0, 0
    bic r1, r1, #0x2000
    mcr p15, 0, r1, c1, c0, 0
    mcr p15, 0, r0, c12, c0, 0
    mov r0, #0
    mcr p15, 0, r0, c7, c5, 4
    bl rust_main
2:  wfi
    b 2b

    .section .text.display_irq_vectors, "ax"
    .balign 32
display_irq_vectors:
    b display_reset_fault
    b display_undefined_fault
    b display_svc_fault
    b display_prefetch_fault
    b display_data_fault
    b display_reserved_fault
    b display_irq_entry
    b display_fiq_fault
display_reset_fault:
    mov r0, #0
    mov r1, #0
    mov r2, #0
    b display_fault_entry
display_undefined_fault:
    mov r0, #1
    b display_fault_with_context
display_svc_fault:
    mov r0, #2
    b display_fault_with_context
display_prefetch_fault:
    mov r0, #3
    b display_fault_with_context
display_data_fault:
    mov r0, #4
    b display_fault_with_context
display_reserved_fault:
    mov r0, #5
    mov r1, #0
    mov r2, #0
    b display_fault_entry
display_fiq_fault:
    mov r0, #6
display_fault_with_context:
    mov r1, lr
    mrs r2, spsr
display_fault_entry:
    cpsid if
    ldr sp, =display_fault_stack_top
    bl display_fatal
3:  wfi
    b 3b
display_irq_entry:
    stmdb sp!, {{r0-r3, r12, lr}}
    bl irq_dispatch
    ldmia sp!, {{r0-r3, r12, lr}}
    subs pc, lr, #4

    .section .bss.display_irq_stack, "aw", %nobits
    .balign 8
display_irq_stack:
    .space 4096
display_irq_stack_top:

    .section .bss.display_fault_stack, "aw", %nobits
    .balign 8
display_fault_stack:
    .space 4096
display_fault_stack_top:
"#,
    paint_stacks = const cfg!(feature = "qemu-display-probe") as usize,
);

#[cfg(feature = "qemu-display-probe")]
global_asm!(
    r#"
    .syntax unified
    .arm
    .section .text.display_probes, "ax"
    .global display_probe_undefined
display_probe_undefined:
    .global display_probe_undefined_instruction
display_probe_undefined_instruction:
    .word 0xe7f000f0
    bx lr
    .global display_probe_data
display_probe_data:
    mrc p15, 0, r1, c1, c0, 0
    orr r1, r1, #2
    mcr p15, 0, r1, c1, c0, 0
    mov r1, #0
    mcr p15, 0, r1, c7, c5, 4
    .global display_probe_data_instruction
display_probe_data_instruction:
    ldr r2, [r0]
    bx lr
"#
);

#[cfg(feature = "qemu-display-probe")]
extern "C" {
    fn display_probe_undefined();
    fn display_probe_data(address: *const u8);
    static display_probe_undefined_instruction: u8;
    static display_probe_data_instruction: u8;
}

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
const IRQ_PENDING_1: usize = 0x2000_b204;
const IRQ_PENDING_2: usize = 0x2000_b208;
const UART_RX_EMPTY: u32 = 1 << 4;
const UART_RX_ERROR: u32 = 0x0f00;
// QEMU-only RAM reservation, outside the linked ELF and stack. QEMU preserves
// it over system reset; initial zeroes are an emulator-specific assumption.
const RETAINED_HISTORY: usize = 0x01ff_f000;
// Separate from the boot history in the same QEMU-only reserved page.
const RETAINED_FATAL: usize = RETAINED_HISTORY + 32;

// QEMU's legacy framebuffer mailbox consumes this 16-byte-aligned buffer.
#[repr(C, align(16))]
struct Request([u32; 10]);
static mut REQUEST: Request = Request([480, 272, 480, 272, 0, 16, 0, 0, 0, 0]);
static mut PIXELS: [u8; BYTES] = [0; BYTES];
static mut UART_EVENTS: Queue<u8, 64> = Queue::new();
static mut UART_DROPPED: u32 = 0;
static mut UART_IRQS: u32 = 0;
static mut TIMER_IRQS: u32 = 0;
static mut TIMER_FIRED: bool = false;

fn write_boot_history(history: History) {
    let bytes = history.encode().expect("boot history encoding");
    for (index, word) in bytes.as_chunks::<4>().0.iter().enumerate() {
        // SAFETY: the linker reserves this aligned QEMU RAM from all images;
        // this single CPU exclusively owns the record.
        unsafe {
            core::ptr::write_volatile(
                (RETAINED_HISTORY as *mut u32).add(index),
                u32::from_le_bytes(*word),
            )
        };
    }
    // SAFETY: ARM1176 drains the write buffer before a possible reset.
    unsafe { asm!("mcr p15, 0, {zero}, c7, c10, 4", zero = in(reg) 0u32, options(nostack)) };
}

fn begin_boot() -> Result<(History, BootMode), ()> {
    let mut bytes = [0u8; 16];
    for (index, target) in bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        // SAFETY: reserved QEMU RAM is aligned and exclusively owned here.
        let word = unsafe { core::ptr::read_volatile((RETAINED_HISTORY as *const u32).add(index)) };
        *target = word.to_le_bytes();
    }
    let previous = if bytes == [0; 16] {
        None
    } else {
        Some(History::decode(&bytes).map_err(|_| ())?)
    };
    let (history, mode) = History::begin(previous, 2).map_err(|_| ())?;
    write_boot_history(history);
    write0(b"AXIA: QEMU startup recorded\n\0");
    Ok((history, mode))
}

fn recovery_console(video: usize, history: Option<History>) -> History {
    // SAFETY: the only framebuffer owner in this single-core recovery path.
    let pixels = unsafe { &mut *core::ptr::addr_of_mut!(PIXELS) };
    let mut frame = Framebuffer::new(
        pixels,
        WIDTH as u32,
        HEIGHT as u32,
        WIDTH * 2,
        PixelFormat::Rgb565,
    )
    .unwrap();
    axia_ui::render_recovery(
        &mut frame,
        Rect::new(0, 0, WIDTH as u32, HEIGHT as u32),
        history.is_some(),
    );
    for (index, bytes) in pixels.as_chunks::<2>().0.iter().enumerate() {
        // SAFETY: framebuffer address and bounds were validated by the mailbox.
        unsafe {
            core::ptr::write_volatile((video as *mut u16).add(index), u16::from_le_bytes(*bytes))
        };
    }
    // SAFETY: this is QEMU PL011 in polling mode; IRQ remains masked.
    unsafe {
        core::ptr::write_volatile(UART_INTERRUPT_MASK as *mut u32, 0);
        core::ptr::write_volatile(UART_LINE as *mut u32, 0x70);
        core::ptr::write_volatile(UART_CONTROL as *mut u32, 0x301);
    }
    write0(b"AXIA: QEMU recovery ready\n\0");
    loop {
        // SAFETY: the recovery loop exclusively owns the emulated UART.
        let data = unsafe {
            if core::ptr::read_volatile(UART_FLAGS as *const u32) & UART_RX_EMPTY != 0 {
                None
            } else {
                Some(core::ptr::read_volatile(UART_DATA as *const u32))
            }
        };
        if let Some(data) = data {
            if data & UART_RX_ERROR == 0 && data as u8 == b'r' {
                if let Some(authorized) = history.and_then(|value| value.authorize_retry().ok()) {
                    // Record authorization and its consumption separately so
                    // a reset at either boundary never invents readiness.
                    write_boot_history(authorized);
                    let (next, mode) = History::begin(Some(authorized), 2).expect("retry history");
                    if mode != BootMode::Retry {
                        panic!("retry mode");
                    }
                    write_boot_history(next);
                    write0(b"AXIA: QEMU recovery retry started\n\0");
                    return next;
                }
                write0(b"AXIA: QEMU recovery retry unavailable\n\0");
            } else {
                write0(b"AXIA: QEMU recovery command ignored\n\0");
            }
        }
    }
}

/// Single-core critical section. Preserve the caller's IRQ mask.
fn with_irq_masked<T>(f: impl FnOnce() -> T) -> T {
    let cpsr: u32;
    // SAFETY: this QEMU-only image runs in privileged ARM mode.
    unsafe {
        asm!("mrs {state}, cpsr", "cpsid i", state = out(reg) cpsr, options(nostack));
    }
    let result = f();
    if cpsr & 0x80 == 0 {
        // SAFETY: restore the previous IRQ mask after the protected access.
        unsafe {
            asm!("cpsie i", options(nostack));
        }
    }
    result
}

// IRQ entry already masks IRQ. Main accesses shared state only inside the
// single-core critical section. No allocation or semihosting occurs here.
#[no_mangle]
extern "C" fn irq_dispatch() {
    // SAFETY: QEMU raspi0 MMIO and statics are owned by this CPU/IRQ pair.
    unsafe {
        if core::ptr::read_volatile(IRQ_PENDING_1 as *const u32) & TIMER_IRQ != 0 {
            core::ptr::write_volatile(TIMER_STATUS as *mut u32, TIMER_IRQ);
            core::ptr::write_volatile(core::ptr::addr_of_mut!(TIMER_FIRED), true);
            let n = core::ptr::read_volatile(core::ptr::addr_of!(TIMER_IRQS));
            core::ptr::write_volatile(core::ptr::addr_of_mut!(TIMER_IRQS), n.saturating_add(1));
        }
        if core::ptr::read_volatile(IRQ_PENDING_2 as *const u32) & (1 << (57 - 32)) != 0 {
            let n = core::ptr::read_volatile(core::ptr::addr_of!(UART_IRQS));
            core::ptr::write_volatile(core::ptr::addr_of_mut!(UART_IRQS), n.saturating_add(1));
            let queue = &mut *core::ptr::addr_of_mut!(UART_EVENTS);
            for _ in 0..16 {
                if core::ptr::read_volatile(UART_FLAGS as *const u32) & UART_RX_EMPTY != 0 {
                    break;
                }
                let data = core::ptr::read_volatile(UART_DATA as *const u32);
                if data & UART_RX_ERROR != 0 || queue.push(data as u8).is_err() {
                    let n = core::ptr::read_volatile(core::ptr::addr_of!(UART_DROPPED));
                    core::ptr::write_volatile(
                        core::ptr::addr_of_mut!(UART_DROPPED),
                        n.saturating_add(1),
                    );
                }
            }
        }
    }
}

fn write0(message: &'static [u8]) {
    // SAFETY: QEMU's semihosting SYS_WRITE0 reads this static NUL-terminated string.
    unsafe {
        asm!("svc #0x123456", inout("r0") 4u32 => _, in("r1") message.as_ptr(), options(nostack))
    };
}

fn write_hex(value: u32) {
    let mut digits = [0u8; 9];
    for (index, digit) in digits[..8].iter_mut().enumerate() {
        let nibble = ((value >> ((7 - index) * 4)) & 15) as u8;
        *digit = if nibble < 10 {
            b'0' + nibble
        } else {
            b'a' + nibble - 10
        };
    }
    // SAFETY: the local NUL-terminated buffer lives for the semihosting call.
    unsafe {
        asm!("svc #0x123456", inout("r0") 4u32 => _, in("r1") digits.as_ptr(), options(nostack))
    };
}

/// Publish the latest fatal diagnostic in retained QEMU RAM. Invalidate the
/// magic first, write the remaining words, then publish the magic last.
fn retain_fatal(record: axia_kernel::fault_record::FaultRecord) {
    let bytes = record.encode();
    let words = bytes.as_chunks::<4>().0;
    // SAFETY: this image reserves the aligned QEMU RAM page exclusively;
    // exception entry masks IRQ/FIQ and no other writer can run concurrently.
    unsafe {
        core::ptr::write_volatile(RETAINED_FATAL as *mut u32, 0);
        asm!("mcr p15, 0, {zero}, c7, c10, 4", zero = in(reg) 0u32, options(nostack));
        for (index, word) in words.iter().enumerate().skip(1) {
            core::ptr::write_volatile(
                (RETAINED_FATAL as *mut u32).add(index),
                u32::from_le_bytes(*word),
            );
        }
        asm!("mcr p15, 0, {zero}, c7, c10, 4", zero = in(reg) 0u32, options(nostack));
        core::ptr::write_volatile(RETAINED_FATAL as *mut u32, u32::from_le_bytes(words[0]));
        asm!("mcr p15, 0, {zero}, c7, c10, 4", zero = in(reg) 0u32, options(nostack));
    }
}

fn report_retained_fatal() {
    let mut bytes = [0u8; axia_kernel::fault_record::RECORD_SIZE];
    for (index, word) in bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        // SAFETY: this image owns the aligned retained QEMU RAM page.
        *word = unsafe { core::ptr::read_volatile((RETAINED_FATAL as *const u32).add(index)) }
            .to_le_bytes();
    }
    if bytes == [0; axia_kernel::fault_record::RECORD_SIZE] {
        return;
    }
    let Ok(record) = axia_kernel::fault_record::FaultRecord::decode(&bytes) else {
        write0(b"AXIA: QEMU retained fatal record invalid\n\0");
        return;
    };
    write0(b"AXIA: QEMU retained fatal record\nAXIA: retained kind=0x\0");
    write_hex(record.code);
    for (label, value) in [
        (&b"\nAXIA: retained LR=0x\0"[..], record.context[0]),
        (&b"\nAXIA: retained CPSR=0x\0"[..], record.context[1]),
        (&b"\nAXIA: retained status=0x\0"[..], record.context[2]),
        (&b"\nAXIA: retained address=0x\0"[..], record.context[3]),
    ] {
        write0(label);
        write_hex(value);
    }
    write0(b"\n\0");
}

// Fatal paths are specific to QEMU semihosting; no recovery is attempted.
#[no_mangle]
extern "C" fn display_fatal(kind: u32, lr: u32, saved_cpsr: u32) -> ! {
    let mut status = 0;
    let mut address = 0;
    if kind == 4 {
        // SAFETY: ARM1176 fault registers are readable in this privileged QEMU image.
        unsafe {
            asm!("mrc p15, 0, {status}, c5, c0, 0", "mrc p15, 0, {address}, c6, c0, 0", status = out(reg) status, address = out(reg) address, options(nostack))
        };
    }
    retain_fatal(axia_kernel::fault_record::FaultRecord {
        code: kind,
        context: [lr, saved_cpsr, status, address],
    });
    write0(match kind {
        0 => b"AXIA: QEMU fatal reset\n\0",
        1 => b"AXIA: QEMU fatal undefined instruction\n\0",
        2 => b"AXIA: QEMU fatal supervisor call\n\0",
        3 => b"AXIA: QEMU fatal prefetch abort\n\0",
        4 => b"AXIA: QEMU fatal data abort\n\0",
        5 => b"AXIA: QEMU fatal reserved vector\n\0",
        _ => b"AXIA: QEMU fatal FIQ\n\0",
    });
    if kind != 0 && kind != 5 {
        write0(b"AXIA: exception LR=0x\0");
        write_hex(lr);
        write0(b"\nAXIA: saved CPSR=0x\0");
        write_hex(saved_cpsr);
        write0(b"\n\0");
    }
    if kind == 4 {
        write0(b"AXIA: data fault status=0x\0");
        write_hex(status);
        write0(b"\nAXIA: data fault address=0x\0");
        write_hex(address);
        write0(b"\n\0");
    }
    write0(b"AXIA: QEMU halted\n\0");
    loop {
        unsafe { asm!("wfi", options(nostack)) }
    }
}

fn framebuffer_address() -> Option<usize> {
    let request = core::ptr::addr_of_mut!(REQUEST).cast::<u32>();
    let address = request as usize;
    if address & 15 != 0 || address > u32::MAX as usize {
        return None;
    }
    // SAFETY: these registers and the DMA-visible request are specific to the
    // QEMU raspi0 model. Caches and IRQ are disabled during initialization.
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
    invalid_primary_speed: bool,
    source_change: bool,
    viewport_toggle: bool,
    control_pending: bool,
    #[cfg(feature = "qemu-display-appearance")]
    appearance_changed: bool,
    #[cfg(all(feature = "qemu-display-probe", not(feature = "qemu-display-storage")))]
    clock_retry: bool,
    #[cfg(feature = "qemu-display-probe")]
    partial_reported: bool,
    #[cfg(feature = "qemu-display-probe")]
    force_pending: bool,
    #[cfg(feature = "qemu-display-probe")]
    force_timer_pending: bool,
    #[cfg(feature = "qemu-display-probe")]
    suppress_supervision_timer: bool,
    #[cfg(feature = "qemu-display-probe")]
    suppress_speed_updates: bool,
    #[cfg(feature = "qemu-display-probe")]
    presentation_toggle: bool,
    #[cfg(feature = "qemu-display-probe")]
    presentation_interrupted: bool,
}
impl Platform for DisplayPlatform<'_> {
    type PresentError = Infallible;
    fn poll_input(&mut self) -> Option<Input> {
        // Bound unknown or malformed input per poll. The kernel also bounds
        // the number of commands processed by each iteration.
        for _ in 0..16 {
            // SAFETY: IRQ is masked for the entire queue operation.
            let data =
                with_irq_masked(|| unsafe { (&mut *core::ptr::addr_of_mut!(UART_EVENTS)).pop() })?;
            // With no trustworthy clock, retain only presentation controls.
            // Commands that affect trip, sources, storage or test hardware
            // must not pretend to complete in this degraded mode.
            #[cfg(all(feature = "qemu-display-probe", not(feature = "qemu-display-storage")))]
            if self.clock.failed && data == b'y' {
                // Inject an old command to verify that the boundary discards it.
                let queued = with_irq_masked(|| unsafe {
                    (&mut *core::ptr::addr_of_mut!(UART_EVENTS))
                        .push(b'3')
                        .is_ok()
                });
                if queued {
                    self.clock_retry = true;
                    write0(b"AXIA: QEMU old input queued for clock retry\n\0");
                    return None;
                }
                write0(b"AXIA: QEMU clock retry input busy\n\0");
                continue;
            }
            if self.clock.failed
                && !matches!(
                    data,
                    b'1' | b'2' | b'3' | b'[' | b']' | b'n' | b'N' | b'k' | b'K' | b'v' | b'V'
                )
            {
                #[cfg(feature = "qemu-display-probe")]
                if data == b't' {
                    self.force_pending = true;
                }
                continue;
            }
            match data {
                b'1' => return Some(Input::Home),
                b'2' => return Some(Input::Engine),
                b'3' => return Some(Input::Trip),
                b'[' => return Some(Input::Previous),
                b']' => return Some(Input::Next),
                b'n' | b'N' => {
                    #[cfg(feature = "qemu-display-appearance")]
                    {
                        self.appearance_changed = true;
                    }
                    return Some(Input::ToggleTheme);
                }
                b'k' | b'K' => {
                    #[cfg(feature = "qemu-display-appearance")]
                    {
                        self.appearance_changed = true;
                    }
                    return Some(Input::ToggleContrast);
                }
                b'v' | b'V' => {
                    // Preserve toggle parity if several bytes are drained in
                    // one kernel iteration before the outer loop handles them.
                    self.viewport_toggle = !self.viewport_toggle;
                    self.control_pending = true;
                }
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
                b'i' | b'I' => {
                    self.invalid_primary_speed = !self.invalid_primary_speed;
                    self.source_change = true;
                    self.control_pending = true;
                }
                #[cfg(feature = "qemu-display-probe")]
                b'p' => {
                    self.presentation_toggle = !self.presentation_toggle;
                    self.control_pending = true;
                }
                #[cfg(feature = "qemu-display-probe")]
                b'c' => {
                    // Deliberately damage the retained record to verify that
                    // recovery preserves evidence and refuses a retry.
                    unsafe {
                        core::ptr::write_volatile(RETAINED_HISTORY as *mut u32, 0x0102_0304);
                        asm!("mcr p15, 0, {zero}, c7, c10, 4", zero = in(reg) 0u32, options(nostack));
                    }
                    write0(b"AXIA: QEMU boot history corrupted by probe\n\0");
                }
                #[cfg(feature = "qemu-display-probe")]
                b'h' => {
                    self.suppress_supervision_timer = true;
                    write0(b"AXIA: QEMU supervision timer reports suppressed\n\0");
                }
                #[cfg(feature = "qemu-display-probe")]
                b'g' => {
                    self.suppress_speed_updates = !self.suppress_speed_updates;
                    self.source_change = true;
                    self.control_pending = true;
                    write0(if self.suppress_speed_updates {
                        b"AXIA: QEMU speed updates suppressed\n\0"
                    } else {
                        b"AXIA: QEMU speed updates resumed\n\0"
                    });
                }
                #[cfg(feature = "qemu-display-probe")]
                b'e' => {
                    write0(b"AXIA: expected LR=0x\0");
                    write_hex(core::ptr::addr_of!(display_probe_undefined_instruction) as u32 + 4);
                    write0(b"\n\0");
                    unsafe { display_probe_undefined() };
                    panic!("undefined instruction did not fault");
                }
                #[cfg(feature = "qemu-display-probe")]
                b'a' => {
                    // Pick an unaligned address even if the byte array itself is unaligned.
                    let base = core::ptr::addr_of!(PIXELS).cast::<u8>();
                    let offset = (4 - (base as usize & 3)) % 4 + 1;
                    let address = base.wrapping_add(offset);
                    write0(b"AXIA: expected LR=0x\0");
                    write_hex(core::ptr::addr_of!(display_probe_data_instruction) as u32 + 8);
                    write0(b"\nAXIA: expected fault address=0x\0");
                    write_hex(address as u32);
                    write0(b"\n\0");
                    unsafe { display_probe_data(address) };
                    panic!("unaligned access did not fault");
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
                #[cfg(feature = "qemu-display-probe")]
                b'z' => {
                    // Deliberate test-only loss; real failures latch in sample().
                    self.clock.failed = true;
                    self.control_pending = true;
                }
                #[cfg(feature = "qemu-display-probe")]
                b'd' => {
                    let (uart, timer, dropped) = with_irq_masked(|| unsafe {
                        (
                            core::ptr::read_volatile(core::ptr::addr_of!(UART_IRQS)),
                            core::ptr::read_volatile(core::ptr::addr_of!(TIMER_IRQS)),
                            core::ptr::read_volatile(core::ptr::addr_of!(UART_DROPPED)),
                        )
                    });
                    if uart == 0 || timer == 0 || dropped != 0 {
                        panic!("IRQ diagnostics");
                    }
                    write0(b"AXIA: QEMU UART and timer handlers OK\n\0");
                }
                #[cfg(feature = "qemu-display-probe")]
                b'q' => {
                    // Test only: create more queued commands than one kernel
                    // iteration can drain, with IRQ masked as for a producer.
                    with_irq_masked(|| unsafe {
                        let queue = &mut *core::ptr::addr_of_mut!(UART_EVENTS);
                        for _ in 0..33 {
                            if queue.push(b']').is_err() {
                                panic!("probe queue capacity");
                            }
                        }
                    });
                    write0(b"AXIA: QEMU queued input probe\n\0");
                }
                #[cfg(feature = "qemu-display-probe")]
                b'o' => {
                    // Fill the software FIFO, then make an RX interrupt pending
                    // before restoring IRQ delivery. Its byte must be reported lost.
                    with_irq_masked(|| unsafe {
                        let queue = &mut *core::ptr::addr_of_mut!(UART_EVENTS);
                        for _ in 0..64 {
                            if queue.push(b'x').is_err() {
                                panic!("overflow probe capacity");
                            }
                        }
                        core::ptr::write_volatile(UART_CONTROL as *mut u32, 0x381);
                        core::ptr::write_volatile(UART_DATA as *mut u32, u32::from(b'2'));
                        core::ptr::write_volatile(UART_CONTROL as *mut u32, 0x301);
                        if core::ptr::read_volatile(IRQ_PENDING_2 as *const u32) & (1 << (57 - 32))
                            == 0
                        {
                            panic!("overflow probe IRQ");
                        }
                    });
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
        self.present_damage(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32))
    }
    fn present_damage(&mut self, damage: Rect) -> Result<(), Infallible> {
        let area = Rect::new(0, 0, WIDTH as u32, HEIGHT as u32).intersect(damage);
        if area.w == 0 || area.h == 0 {
            return Ok(());
        }
        let rows = Rgb565Rows::new(
            (WIDTH as u32, HEIGHT as u32),
            (WIDTH * 2, WIDTH * 2),
            (self.pixels.len(), BYTES),
            area,
        )
        .expect("validated framebuffer layout");
        for row in rows {
            let mut source = row.source.start;
            let mut destination = row.destination.start;
            if destination % 4 != 0 {
                let value = u16::from_le_bytes([self.pixels[source], self.pixels[source + 1]]);
                // SAFETY: clipped pixel lies within aligned, validated video RAM.
                unsafe { core::ptr::write_volatile((self.video + destination) as *mut u16, value) };
                source += 2;
                destination += 2;
            }
            while destination + 4 <= row.destination.end {
                let value = u32::from_le_bytes(self.pixels[source..source + 4].try_into().unwrap());
                // SAFETY: each pair starts on an even pixel and stays in the clipped row.
                unsafe { core::ptr::write_volatile((self.video + destination) as *mut u32, value) };
                source += 4;
                destination += 4;
            }
            if destination < row.destination.end {
                let value = u16::from_le_bytes([self.pixels[source], self.pixels[source + 1]]);
                // SAFETY: the final clipped pixel lies in validated video RAM.
                unsafe { core::ptr::write_volatile((self.video + destination) as *mut u16, value) };
            }
        }
        #[cfg(feature = "qemu-display-probe")]
        if !self.partial_reported && (area.w < WIDTH as u32 || area.h < HEIGHT as u32) {
            self.partial_reported = true;
            write0(b"AXIA: QEMU partial presentation\n\0");
        }
        Ok(())
    }
}

/// Probe-only adapter. Real framebuffer and interrupt-driven wait remain in
/// DisplayPlatform; the adapter injects failures before copying video memory.
#[cfg(feature = "qemu-display-probe")]
struct RetryDisplay<'a, 'b>(&'a mut DisplayPlatform<'b>);
#[cfg(feature = "qemu-display-probe")]
impl Platform for RetryDisplay<'_, '_> {
    type PresentError = ();
    fn poll_input(&mut self) -> Option<Input> {
        self.0.poll_input()
    }
    fn take_telemetry(&mut self) -> Option<Sample> {
        self.0.take_telemetry()
    }
    fn monotonic_ms(&mut self) -> Option<u64> {
        self.0.monotonic_ms()
    }
    fn framebuffer(&mut self) -> Framebuffer<'_> {
        self.0.framebuffer()
    }
    fn present(&mut self) -> Result<(), ()> {
        self.present_damage(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32))
    }
    fn present_damage(&mut self, damage: Rect) -> Result<(), ()> {
        if self.0.presentation_interrupted {
            return Err(());
        }
        self.0
            .present_damage(damage)
            .map_err(|never| match never {})
    }
}
#[cfg(feature = "qemu-display-probe")]
impl WaitPlatform for RetryDisplay<'_, '_> {
    type WaitError = &'static str;
    fn wait_for_work(&mut self, deadline: Option<u64>) -> Result<(), Self::WaitError> {
        self.0.wait_for_work(deadline)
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
        // Mask IRQ from the final queue/timer check through WFI. A pending IRQ
        // wakes QEMU even while masked and is dispatched when the mask is restored.
        with_irq_masked(|| {
            // SAFETY: IRQ is masked and these are QEMU raspi0 registers/statics.
            unsafe {
                if core::ptr::read_volatile(core::ptr::addr_of!(TIMER_FIRED)) {
                    core::ptr::write_volatile(core::ptr::addr_of_mut!(TIMER_FIRED), false);
                    return Ok(());
                }
                if !(&*core::ptr::addr_of!(UART_EVENTS)).is_empty() {
                    return Ok(());
                }
                // Clear the old level before arming a new compare, never afterwards.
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
                            if core::ptr::read_volatile(IRQ_PENDING_1 as *const u32) & TIMER_IRQ
                                != 0
                            {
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
                            || core::ptr::read_volatile(IRQ_PENDING_2 as *const u32)
                                & (1 << (57 - 32))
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
        })
    }
}

#[cfg(feature = "qemu-display-probe")]
fn verify_partial_copy(platform: &mut DisplayPlatform<'_>) {
    // Exercise odd/even starts and ends and clipping against both corners.
    // The first real render immediately replaces these temporary pixels.
    platform.partial_reported = true;
    for (damage, left, top, width, height) in [
        (Rect::new(3, 2, 5, 3), 0usize, 0usize, 10usize, 7usize),
        (Rect::new(2, 2, 5, 3), 0, 0, 10, 7),
        (Rect::new(-2, -1, 5, 4), 0, 0, 10, 7),
        (Rect::new(478, 270, 10, 10), 475, 267, 5, 5),
    ] {
        let area = Rect::new(0, 0, WIDTH as u32, HEIGHT as u32).intersect(damage);
        for y in top..top + height {
            for x in left..left + width {
                let index = y * WIDTH + x;
                let value = ((index as u16).wrapping_mul(17)) ^ 0xa55a;
                platform.pixels[index * 2..index * 2 + 2].copy_from_slice(&value.to_le_bytes());
                // SAFETY: the tested rectangle lies inside validated video RAM.
                unsafe {
                    core::ptr::write_volatile((platform.video as *mut u16).add(index), 0x1234)
                };
            }
        }
        platform.present_damage(damage).unwrap();
        for y in top..top + height {
            for x in left..left + width {
                let index = y * WIDTH + x;
                let inside = x >= area.x as usize
                    && x < area.x as usize + area.w as usize
                    && y >= area.y as usize
                    && y < area.y as usize + area.h as usize;
                let expected = if inside {
                    ((index as u16).wrapping_mul(17)) ^ 0xa55a
                } else {
                    0x1234
                };
                // SAFETY: coordinates remain within validated video RAM.
                if unsafe { core::ptr::read_volatile((platform.video as *const u16).add(index)) }
                    != expected
                {
                    panic!("partial presentation boundaries");
                }
            }
        }
    }
    platform.partial_reported = false;
    write0(b"AXIA: QEMU partial copy boundaries OK\n\0");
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

fn publish_speeds(
    sources: &mut Sources<2>,
    value: u16,
    now: u64,
    primary: bool,
    backup: bool,
    invalid_primary: bool,
) {
    // This range is solely for the synthetic QEMU sources.
    let limits = axia_telemetry::validation::Limits {
        speed: axia_telemetry::validation::Bounds::new(0, 200),
        ..Default::default()
    };
    let primary_value = if invalid_primary { 500 } else { value };
    for (source, enabled, speed) in [(0, primary, primary_value), (1, backup, value + 3)] {
        let reading = if enabled {
            Reading::valid(speed)
        } else {
            Reading::unavailable(speed)
        };
        let result = sources
            .observe(
                source,
                limits.apply(Update {
                    speed: Some(Timed {
                        value: reading,
                        captured_at_ms: now,
                    }),
                    ..Update::default()
                }),
                Some(now),
            )
            .expect("speed source");
        if result.accepted != 1 {
            panic!("speed update");
        }
    }
}

/// QEMU-only fallback after a runtime clock failure. No timer or storage I/O
/// is attempted; navigation remains available through the UART interrupt.
fn clock_fault_mode(
    platform: &mut DisplayPlatform<'_>,
    kernel: &mut Kernel,
    inset: &mut bool,
) -> QemuClock {
    platform.clock.failed = true;
    platform.sample = None;
    kernel.set_local_warning(true);
    with_irq_masked(|| unsafe {
        // SAFETY: this single-core QEMU image owns the emulated timer IRQ.
        core::ptr::write_volatile(IRQ_DISABLE_1 as *mut u32, TIMER_IRQ);
        core::ptr::write_volatile(TIMER_STATUS as *mut u32, TIMER_IRQ);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(TIMER_FIRED), false);
    });
    write0(b"AXIA: QEMU clock fault mode\n\0");
    let mut announced = false;
    let mut viewport_report = None;
    loop {
        if core::mem::take(&mut platform.viewport_toggle) {
            *inset = !*inset;
            kernel.set_viewport(if *inset {
                Rect::new(48, 27, 384, 218)
            } else {
                Rect::new(0, 0, WIDTH as u32, HEIGHT as u32)
            });
            viewport_report = Some(*inset);
        }
        platform.control_pending = false;
        let iteration = kernel.run_once(platform).unwrap();
        if !announced {
            announced = true;
            write0(b"AXIA: QEMU clock fault interface ready\n\0");
        }
        if iteration.presented {
            match viewport_report.take() {
                Some(true) => write0(b"AXIA: QEMU viewport inset\n\0"),
                Some(false) => write0(b"AXIA: QEMU viewport full\n\0"),
                None => {}
            }
        }
        if iteration.presented && iteration.inputs > 0 {
            match kernel.screen() {
                axia_ui::Screen::Home => write0(b"AXIA: QEMU screen home\n\0"),
                axia_ui::Screen::Engine => write0(b"AXIA: QEMU screen engine\n\0"),
                axia_ui::Screen::Trip => write0(b"AXIA: QEMU screen trip\n\0"),
            }
        }
        #[cfg(all(feature = "qemu-display-probe", not(feature = "qemu-display-storage")))]
        if core::mem::take(&mut platform.clock_retry) {
            // The test sender waits for the acknowledgment before sending more.
            // Discard queued input and drain the emulated FIFO at the boundary.
            let quiet = with_irq_masked(|| unsafe {
                let queue = &mut *core::ptr::addr_of_mut!(UART_EVENTS);
                while queue.pop().is_some() {}
                for _ in 0..64 {
                    if core::ptr::read_volatile(UART_FLAGS as *const u32) & UART_RX_EMPTY != 0 {
                        break;
                    }
                    let _ = core::ptr::read_volatile(UART_DATA as *const u32);
                }
                core::ptr::read_volatile(UART_FLAGS as *const u32) & UART_RX_EMPTY != 0
            });
            if quiet {
                if let Some(clock) = QemuClock::new() {
                    return clock;
                }
            }
            write0(b"AXIA: QEMU clock retry unavailable\n\0");
        }
        if iteration.more_input_possible || platform.control_pending {
            continue;
        }
        with_irq_masked(|| unsafe {
            // SAFETY: the queue and UART status are checked with IRQ masked;
            // a pending UART interrupt wakes WFI before IRQ is restored.
            if (&*core::ptr::addr_of!(UART_EVENTS)).is_empty()
                && core::ptr::read_volatile(UART_FLAGS as *const u32) & UART_RX_EMPTY != 0
            {
                #[cfg(feature = "qemu-display-probe")]
                {
                    if core::mem::take(&mut platform.force_pending) {
                        // Test the masked empty-check/WFI window using QEMU's
                        // PL011 loopback to make a receive interrupt pending.
                        core::ptr::write_volatile(UART_CONTROL as *mut u32, 0x381);
                        core::ptr::write_volatile(UART_DATA as *mut u32, u32::from(b'2'));
                        core::ptr::write_volatile(UART_CONTROL as *mut u32, 0x301);
                        if core::ptr::read_volatile(UART_FLAGS as *const u32) & UART_RX_EMPTY != 0
                            || core::ptr::read_volatile(IRQ_PENDING_2 as *const u32)
                                & (1 << (57 - 32))
                                == 0
                        {
                            panic!("forced clock-fault UART interrupt");
                        }
                        write0(b"AXIA: QEMU clock fault pending UART IRQ\n\0");
                    }
                    write0(b"AXIA: QEMU clock fault idle\n\0");
                }
                asm!("wfi", options(nostack));
            }
        });
    }
}

fn test_sample() -> Telemetry {
    Telemetry {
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
    }
}

#[no_mangle]
extern "C" fn rust_main() -> ! {
    report_retained_fatal();
    let boot = begin_boot();
    let Some(video) = framebuffer_address() else {
        panic!("QEMU framebuffer")
    };
    let startup_history = match boot {
        Ok((history, BootMode::Normal | BootMode::Retry)) => history,
        Ok((history, BootMode::Recovery)) => recovery_console(video, Some(history)),
        Err(()) => recovery_console(video, None),
    };
    // SAFETY: QEMU raspi0's emulated PL011 is configured with FIFO and RX/TX;
    // the serial transport is synthetic and is not a target device UART driver.
    unsafe {
        core::ptr::write_volatile(UART_LINE as *mut u32, 0x70);
        core::ptr::write_volatile(UART_CONTROL as *mut u32, 0x301);
        core::ptr::write_volatile(UART_INTERRUPT_MASK as *mut u32, 1 << 4);
        core::ptr::write_volatile(IRQ_ENABLE_2 as *mut u32, 1 << (57 - 32));
        asm!("cpsie i", options(nostack));
    }
    // SAFETY: this single-core image enters once, and owns the staging buffer.
    let pixels = unsafe { &mut *core::ptr::addr_of_mut!(PIXELS) };
    let mut sample = test_sample();
    let mut clock = QemuClock::new().expect("QEMU clock");
    let mut trip = Trip::new(3_000);
    #[cfg(feature = "qemu-display-storage")]
    let mut loader = Some(storage::cooperative::Loader::new());
    #[cfg(feature = "qemu-display-storage")]
    let mut checkpoint_writer: Option<storage::cooperative::Writer> = None;
    #[cfg(feature = "qemu-display-storage")]
    let mut persistence_enabled = true;
    #[cfg(feature = "qemu-display-storage")]
    let mut storage_fault = true;
    let now = clock.sample().expect("QEMU clock").1;
    let mut sources = Sources::new(SourceTimeouts::uniform([5_000, 5_000]));
    publish_speeds(&mut sources, sample.speed.value, now, true, true, false);
    #[cfg(not(feature = "qemu-display-storage"))]
    {
        let speed = sources.evaluate(Some(now));
        trip.observe_until(now, speed.sample.data.speed, speed.speed_deadline_ms)
            .expect("initial trip sample");
    }
    if !cfg!(feature = "qemu-display-probe") || cfg!(feature = "qemu-display-storage") {
        let metrics = trip.metrics();
        sample.distance_tenths = metrics.distance_tenths;
        sample.elapsed_seconds = metrics.elapsed_seconds;
        sample.average_tenths = metrics.average_tenths;
    }
    publish(&mut sources, sample, now);
    let initial = sources.evaluate(Some(now));
    if initial.clock_error {
        panic!("source clock");
    }
    let mut timers = Timers::<3>::new();
    timers
        .arm(0, now.checked_add(1_000).expect("deadline"), Some(1_000))
        .unwrap();
    let mut platform = DisplayPlatform {
        pixels,
        video,
        sample: Some(initial.sample),
        clock,
        live: !cfg!(feature = "qemu-display-probe") || cfg!(feature = "qemu-display-storage"),
        paused: false,
        reset_trip: false,
        primary_speed: true,
        backup_speed: true,
        invalid_primary_speed: false,
        source_change: false,
        viewport_toggle: false,
        control_pending: false,
        #[cfg(feature = "qemu-display-appearance")]
        appearance_changed: false,
        #[cfg(all(feature = "qemu-display-probe", not(feature = "qemu-display-storage")))]
        clock_retry: false,
        #[cfg(feature = "qemu-display-probe")]
        partial_reported: false,
        #[cfg(feature = "qemu-display-probe")]
        force_pending: false,
        #[cfg(feature = "qemu-display-probe")]
        force_timer_pending: false,
        #[cfg(feature = "qemu-display-probe")]
        suppress_supervision_timer: false,
        #[cfg(feature = "qemu-display-probe")]
        suppress_speed_updates: false,
        #[cfg(feature = "qemu-display-probe")]
        presentation_toggle: false,
        #[cfg(feature = "qemu-display-probe")]
        presentation_interrupted: false,
    };
    let mut kernel =
        Kernel::with_telemetry_timeout(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32), 5_000);
    #[cfg(feature = "qemu-display-appearance")]
    let mut appearance =
        axia_ui::appearance_store::cooperative::Coordinator::new(kernel.appearance(), 3_000)
            .expect("appearance timeout");
    #[cfg(feature = "qemu-display-appearance")]
    let mut appearance_fault = false;
    #[cfg(feature = "qemu-display-probe")]
    verify_partial_copy(&mut platform);
    let result = kernel.run_once(&mut platform).unwrap();
    if !result.rendered || !result.presented {
        panic!("render");
    }
    // QEMU-only liveness experiment: successful kernel iterations and
    // dispatches of a separate periodic timer are the two participants.
    // This does not configure or emulate an independent hardware watchdog.
    let supervision_start = platform.clock.sample().expect("QEMU clock").1;
    let mut supervision = Some(Supervisor::new(supervision_start, [8_000, 4_500]).unwrap());
    timers
        .arm(
            2,
            supervision_start.checked_add(1_000).expect("deadline"),
            Some(1_000),
        )
        .unwrap();
    write0(b"AXIA: QEMU raspi0 display ready\n\0");
    let mut sampling = true;
    let mut inset_viewport = false;
    let mut viewport_report = None;
    let mut reported_drops = 0;
    #[cfg(feature = "qemu-display-probe")]
    let mut presentation_retry = axia_kernel::presentation::RetryDelay::new(500).unwrap();
    #[cfg(feature = "qemu-display-probe")]
    let mut presentation_failed = false;
    let mut startup_history = Some(startup_history);
    let mut startup_permits = 0u8;
    #[cfg(feature = "qemu-display-storage")]
    let mut async_slots =
        storage::cooperative::TimedSlots::new(display_storage::AsyncHostSlots::new(), 3_000)
            .expect("storage timeout");
    #[cfg(feature = "qemu-display-storage")]
    let mut save_queue = storage::cooperative::SaveQueue::new();
    #[cfg(feature = "qemu-display-storage")]
    let mut retry_at: Option<u64> = None;
    #[cfg(feature = "qemu-display-probe")]
    let mut previous_speed_source = Some(0);
    #[cfg(feature = "qemu-display-probe")]
    let mut previously_hidden_speed_fault = false;
    macro_rules! enter_clock_fault {
        ($target:lifetime) => {{
            #[cfg(feature = "qemu-display-probe")]
            {
                platform.presentation_interrupted = false;
                platform.presentation_toggle = false;
                presentation_failed = false;
                presentation_retry = axia_kernel::presentation::RetryDelay::new(500).unwrap();
            }
            #[cfg(feature = "qemu-display-storage")]
            async_slots.clock_unavailable();
            trip.mark_clock_discontinuity();
            let replacement = clock_fault_mode(&mut platform, &mut kernel, &mut inset_viewport);
            #[cfg(all(feature = "qemu-display-probe", not(feature = "qemu-display-storage")))]
            {
                sources.begin_clock_epoch();
                kernel.begin_clock_epoch();
                timers = Timers::new();
                sampling = !platform.paused;
                if sampling {
                    timers.arm(0, 1, Some(1_000)).unwrap();
                }
                timers.arm(2, 1_000, Some(1_000)).unwrap();
                supervision = supervision.and_then(|old| {
                    if old.fault().is_none() {
                        Some(Supervisor::new(0, [8_000, 4_500]).unwrap())
                    } else {
                        None
                    }
                });
                if let Some(supervisor) = supervision.as_mut() {
                    assert_eq!(supervisor.take_permit(Some(0)), Ok(false));
                }
                startup_permits = 0;
                sample = test_sample();
                let metrics = trip.metrics();
                sample.distance_tenths = metrics.distance_tenths;
                sample.elapsed_seconds = metrics.elapsed_seconds;
                sample.average_tenths = metrics.average_tenths;
                platform.sample = None;
                platform.reset_trip = false;
                platform.source_change = false;
                platform.control_pending = false;
                platform.force_pending = false;
                platform.force_timer_pending = false;
                previous_speed_source = None;
                previously_hidden_speed_fault = false;
                platform.clock = replacement;
                write0(b"AXIA: QEMU new clock epoch started\n\0");
            }
            #[cfg(not(all(feature = "qemu-display-probe", not(feature = "qemu-display-storage"))))]
            let _ = replacement;
            continue $target;
        }};
    }
    'main_loop: loop {
        // The IRQ handler never logs; report new loss in the main loop.
        let dropped = with_irq_masked(|| unsafe {
            core::ptr::read_volatile(core::ptr::addr_of!(UART_DROPPED))
        });
        if dropped != reported_drops {
            reported_drops = dropped;
            write0(b"AXIA: QEMU UART input lost\n\0");
        }
        let Some((_, now)) = platform.clock.sample() else {
            enter_clock_fault!('main_loop);
        };
        #[cfg(feature = "qemu-display-appearance")]
        if core::mem::take(&mut platform.appearance_changed) {
            appearance.request(kernel.appearance());
        }
        #[cfg(feature = "qemu-display-probe")]
        if core::mem::take(&mut platform.presentation_toggle) {
            platform.presentation_interrupted = !platform.presentation_interrupted;
            if platform.presentation_interrupted {
                kernel.invalidate_framebuffer();
                write0(b"AXIA: QEMU presentation interrupted\n\0");
            } else {
                write0(b"AXIA: QEMU presentation resumed\n\0");
            }
        }
        if core::mem::take(&mut platform.viewport_toggle) {
            inset_viewport = !inset_viewport;
            kernel.set_viewport(if inset_viewport {
                Rect::new(48, 27, 384, 218)
            } else {
                Rect::new(0, 0, WIDTH as u32, HEIGHT as u32)
            });
            viewport_report = Some(inset_viewport);
        }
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
            #[cfg(feature = "qemu-display-storage")]
            if persistence_enabled {
                save_queue.request_reset();
                retry_at = None;
                storage_fault = true;
                write0(b"AXIA: QEMU dashboard reset pending\n\0");
            }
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
            if expiration.slot == 2 {
                #[cfg(feature = "qemu-display-probe")]
                let report = !platform.suppress_supervision_timer;
                #[cfg(not(feature = "qemu-display-probe"))]
                let report = true;
                if report {
                    let now = platform.clock.sample().map(|(_, ms)| ms);
                    report_supervision(&mut supervision, 1, now);
                }
            }
            #[cfg(feature = "qemu-display-storage")]
            if expiration.slot == 1 {
                save_queue.request_checkpoint();
            }
            if expiration.slot == 0 {
                let mut next = sample;
                if platform.live {
                    next.speed = Reading::valid(65 + ((now / 1_000) % 20) as u16);
                    next.rpm = Reading::valid(2_380 + ((now / 1_000) % 20) as u16 * 20);
                }
                #[cfg(feature = "qemu-display-probe")]
                let publish_speed = !platform.suppress_speed_updates;
                #[cfg(not(feature = "qemu-display-probe"))]
                let publish_speed = true;
                if publish_speed {
                    publish_speeds(
                        &mut sources,
                        next.speed.value,
                        now,
                        platform.primary_speed,
                        platform.backup_speed,
                        platform.invalid_primary_speed,
                    );
                }
                let speed = sources.evaluate(Some(now));
                if speed.clock_error {
                    panic!("source clock");
                }
                #[cfg(feature = "qemu-display-storage")]
                if loader.is_none() {
                    trip.observe_until(now, speed.sample.data.speed, speed.speed_deadline_ms)
                        .expect("trip sample");
                }
                #[cfg(not(feature = "qemu-display-storage"))]
                trip.observe_until(now, speed.sample.data.speed, speed.speed_deadline_ms)
                    .expect("trip sample");
                next.status = if platform.primary_speed
                    && platform.backup_speed
                    && !platform.invalid_primary_speed
                {
                    Status::Normal
                } else {
                    Status::Warning
                };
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
        }
        #[cfg(feature = "qemu-display-storage")]
        if persistence_enabled && loader.is_some() {
            let result = loader.as_mut().unwrap().poll(&mut async_slots, now);
            if let Poll::Ready(result) = result {
                loader = None;
                match result {
                    Ok(checkpoint) => {
                        if let Some(checkpoint) = checkpoint {
                            write0(b"AXIA: QEMU dashboard checkpoint restored\n\0");
                            if save_queue.has_reset() {
                                trip.reset();
                                write0(b"AXIA: QEMU dashboard restore superseded by reset\n\0");
                            } else {
                                trip =
                                    Trip::restore(checkpoint.state, 3_000, ResumePolicy::Unknown)
                                        .expect("checkpoint state");
                                if checkpoint.state.started {
                                    if trip.metrics().distance_tenths.quality != Quality::Stale
                                        || trip.metrics().elapsed_seconds.quality != Quality::Stale
                                    {
                                        panic!("restored continuity");
                                    }
                                    write0(b"AXIA: QEMU dashboard continuity unknown\n\0");
                                } else {
                                    write0(b"AXIA: QEMU dashboard restored reset\n\0");
                                }
                            }
                        } else {
                            write0(b"AXIA: QEMU dashboard checkpoint empty\n\0");
                        }
                        let writer = storage::cooperative::Writer::new(checkpoint);
                        storage_fault = writer.is_uncertain() || save_queue.has_reset();
                        if writer.is_uncertain() {
                            write0(b"AXIA: QEMU dashboard checkpoint degraded\n\0");
                        }
                        checkpoint_writer = Some(writer);
                        timers
                            .arm(1, now.checked_add(5_000).expect("deadline"), Some(5_000))
                            .unwrap();
                    }
                    Err(_) => {
                        persistence_enabled = false;
                        storage_fault = true;
                        write0(b"AXIA: QEMU dashboard checkpoint unavailable\n\0");
                    }
                }
                // The first post-load observation anchors the trip in this
                // epoch; time spent waiting for storage is never invented.
                if sampling {
                    timers
                        .arm(0, now.checked_add(1).expect("deadline"), Some(1_000))
                        .unwrap();
                }
            }
        }
        #[cfg(feature = "qemu-display-storage")]
        if persistence_enabled && loader.is_none() {
            let checkpoint_writer = checkpoint_writer
                .as_mut()
                .expect("loaded checkpoint policy");
            #[cfg(feature = "qemu-display-appearance")]
            let appearance_owns_transport = appearance.holds_transport();
            #[cfg(not(feature = "qemu-display-appearance"))]
            let appearance_owns_transport = false;
            if !appearance_owns_transport
                && !checkpoint_writer.is_busy()
                && retry_at.is_none_or(|deadline| now >= deadline)
            {
                if let Some((state, force)) = save_queue.next(trip.snapshot()) {
                    retry_at = None;
                    if !checkpoint_writer
                        .begin(state, force)
                        .expect("checkpoint state")
                    {
                        let _ = save_queue.finish(true);
                        storage_fault = false;
                    }
                }
            }
            if checkpoint_writer.is_busy() {
                match checkpoint_writer.poll(&mut async_slots, now) {
                    Poll::Pending => {}
                    Poll::Ready(Ok(_)) => {
                        let was_fault = storage_fault;
                        match save_queue.finish(true).expect("checkpoint kind") {
                            storage::cooperative::SaveOutcome::ResetCommitted => {
                                write0(b"AXIA: QEMU dashboard reset saved\n\0")
                            }
                            storage::cooperative::SaveOutcome::Periodic => {
                                write0(b"AXIA: QEMU dashboard checkpoint saved\n\0")
                            }
                            storage::cooperative::SaveOutcome::ResetPending => {}
                        }
                        storage_fault = checkpoint_writer.is_uncertain() || save_queue.has_reset();
                        if was_fault && !storage_fault {
                            write0(b"AXIA: QEMU dashboard storage recovered\n\0");
                        }
                    }
                    Poll::Ready(Err(error)) => {
                        storage_fault = true;
                        let _ = save_queue.finish(false);
                        if matches!(
                            error,
                            storage::cooperative::Failure::Storage(storage::Error::Io(
                                storage::cooperative::TimedError::Backend(
                                    display_storage::Error::Remote
                                )
                            ))
                        ) {
                            retry_at = now.checked_add(5_000);
                        } else {
                            // Timeout, malformed responses or invalid on-disk
                            // state require a new connection and reload.
                            persistence_enabled = false;
                            retry_at = None;
                            timers.cancel(1).unwrap();
                            write0(b"AXIA: QEMU dashboard checkpoint unavailable\n\0");
                        }
                        write0(b"AXIA: QEMU dashboard checkpoint failed\n\0");
                    }
                }
            }
        }
        #[cfg(feature = "qemu-display-appearance")]
        if persistence_enabled && loader.is_none() {
            use axia_ui::appearance_store::cooperative::{CoordinatorDeadline, CoordinatorEvent};
            let trip_busy = checkpoint_writer
                .as_ref()
                .is_some_and(|writer| writer.is_busy());
            let may_start = !trip_busy && !save_queue.has_pending();
            if appearance.holds_transport()
                || (may_start && appearance.deadline() != CoordinatorDeadline::Idle)
            {
                let mut slots = display_storage::AppearanceSlots {
                    shared: &mut async_slots,
                    now,
                };
                match appearance.poll(&mut slots, Some(now)) {
                    Poll::Pending => {}
                    Poll::Ready(Ok(CoordinatorEvent::Loaded(value))) => {
                        kernel.set_appearance(value);
                        write0(b"AXIA: QEMU appearance loaded\n\0");
                        if value.theme == axia_ui::Theme::Night {
                            write0(b"AXIA: QEMU appearance night\n\0");
                        }
                        if value.high_contrast {
                            write0(b"AXIA: QEMU appearance high contrast\n\0");
                        }
                    }
                    Poll::Ready(Ok(CoordinatorEvent::Saved(_))) => {
                        write0(b"AXIA: QEMU appearance saved\n\0");
                    }
                    Poll::Ready(Ok(CoordinatorEvent::Idle)) => {}
                    Poll::Ready(Err(_)) => {
                        appearance_fault = true;
                        storage_fault = true;
                        persistence_enabled = false;
                        timers.cancel(1).unwrap();
                        write0(b"AXIA: QEMU appearance storage unavailable\n\0");
                    }
                }
            }
        }
        let selected = sources.evaluate(Some(now));
        if selected.clock_error {
            panic!("source clock");
        }
        // Demonstration policy only: a selected speed is required even if the
        // independently published status still says normal.
        let missing_speed = !selected.missing_required(RequiredFields::SPEED).is_empty();
        #[cfg(feature = "qemu-display-storage")]
        let local_warning = supervision.is_none()
            || storage_fault
            || missing_speed
            || reported_drops != 0
            || cfg!(feature = "qemu-display-appearance") && {
                #[cfg(feature = "qemu-display-appearance")]
                {
                    appearance_fault || appearance.needs_attention()
                }
                #[cfg(not(feature = "qemu-display-appearance"))]
                {
                    false
                }
            };
        #[cfg(not(feature = "qemu-display-storage"))]
        let local_warning = supervision.is_none() || missing_speed || reported_drops != 0;
        kernel.set_local_warning(local_warning);
        #[cfg(feature = "qemu-display-probe")]
        {
            let hidden_fault = missing_speed && selected.sample.data.status == Status::Normal;
            if hidden_fault != previously_hidden_speed_fault {
                previously_hidden_speed_fault = hidden_fault;
                write0(if hidden_fault {
                    b"AXIA: QEMU required speed missing while source status normal\n\0"
                } else {
                    b"AXIA: QEMU required speed restored or source status changed\n\0"
                });
            }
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
        let deadline = match (
            timers.next_deadline().expect("timer clock"),
            selected.next_deadline_ms,
        ) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let deadline = match supervision.as_ref() {
            Some(supervisor) => {
                let next = supervisor.next_deadline().expect("supervision clock");
                Some(deadline.map_or(next, |old| old.min(next)))
            }
            None => deadline,
        };
        #[cfg(feature = "qemu-display-storage")]
        let deadline = if persistence_enabled {
            let storage_deadline = if loader.is_some()
                || checkpoint_writer
                    .as_ref()
                    .is_some_and(|writer| writer.is_busy())
            {
                let next_poll = now.checked_add(20).unwrap_or(now);
                Some(match async_slots.deadline() {
                    storage::cooperative::TimedDeadline::Active(deadline) => {
                        next_poll.min(deadline)
                    }
                    storage::cooperative::TimedDeadline::Faulted => now,
                    storage::cooperative::TimedDeadline::Idle => next_poll,
                })
            } else if save_queue.has_pending() {
                retry_at.or_else(|| now.checked_add(1))
            } else {
                None
            };
            match storage_deadline {
                Some(next) => Some(deadline.map_or(next, |old| old.min(next))),
                None => deadline,
            }
        } else {
            deadline
        };
        #[cfg(feature = "qemu-display-appearance")]
        let deadline = if persistence_enabled
            && loader.is_none()
            && appearance.deadline()
                != axia_ui::appearance_store::cooperative::CoordinatorDeadline::Idle
        {
            let poll_at = now.checked_add(20).unwrap_or(now);
            let next = match appearance.deadline() {
                axia_ui::appearance_store::cooperative::CoordinatorDeadline::Waiting(at) => {
                    poll_at.min(at)
                }
                _ => poll_at,
            };
            Some(deadline.map_or(next, |old| old.min(next)))
        } else {
            deadline
        };
        #[cfg(not(feature = "qemu-display-probe"))]
        let result = match kernel.drive_once_until(&mut platform, deadline) {
            Ok(result) if result.iteration.clock_status == axia_kernel::ClockStatus::Available => {
                result
            }
            Ok(_) | Err(axia_kernel::DriveError::Wait(_)) => enter_clock_fault!('main_loop),
            Err(axia_kernel::DriveError::Present(never)) => match never {},
        };
        #[cfg(feature = "qemu-display-probe")]
        let result = match kernel.drive_once_with_retry_until(
            &mut RetryDisplay(&mut platform),
            &mut presentation_retry,
            deadline,
        ) {
            Ok(result) if result.iteration.clock_status == axia_kernel::ClockStatus::Available => {
                result
            }
            Err(axia_kernel::RetryDriveError::Iteration(
                axia_kernel::RetryIterationError::Present {
                    error: (),
                    retry_fault: None,
                },
            )) => {
                presentation_failed = true;
                write0(b"AXIA: QEMU presentation failed\n\0");
                // A failed presentation still completed the bounded kernel cycle.
                let observed = platform.clock.sample().map(|(_, ms)| ms);
                report_supervision(&mut supervision, 0, observed);
                continue 'main_loop;
            }
            Ok(_) | Err(_) => enter_clock_fault!('main_loop),
        };
        #[cfg(feature = "qemu-display-probe")]
        if result.iteration.presented && presentation_failed {
            presentation_failed = false;
            write0(b"AXIA: QEMU presentation recovered\n\0");
        }
        #[cfg(feature = "qemu-display-probe")]
        if result.iteration.inputs > 0
            && !result.iteration.presented
            && kernel.presentation_pending()
        {
            match kernel.screen() {
                axia_ui::Screen::Home => write0(b"AXIA: QEMU deferred screen home\n\0"),
                axia_ui::Screen::Engine => write0(b"AXIA: QEMU deferred screen engine\n\0"),
                axia_ui::Screen::Trip => write0(b"AXIA: QEMU deferred screen trip\n\0"),
            }
        }
        if result.iteration.presented {
            match viewport_report.take() {
                Some(true) => write0(b"AXIA: QEMU viewport inset\n\0"),
                Some(false) => write0(b"AXIA: QEMU viewport full\n\0"),
                None => {}
            }
        }
        let now = platform.clock.sample().map(|(_, ms)| ms);
        report_supervision(&mut supervision, 0, now);
        if let Some(supervisor) = supervision.as_mut() {
            match supervisor.take_permit(now) {
                Ok(true) => {
                    // Simulated permission only. There is no hardware feed.
                    #[cfg(feature = "qemu-display-probe")]
                    write0(b"AXIA: QEMU supervision permit\n\0");
                    if let Some(history) = startup_history {
                        startup_permits += 1;
                        if startup_permits == 3 {
                            write_boot_history(history.ready().expect("startup readiness"));
                            startup_history = None;
                            write0(b"AXIA: QEMU startup confirmed\n\0");
                        }
                    }
                }
                Ok(false) => {}
                Err(_) => {
                    write0(b"AXIA: QEMU supervision fault\n\0");
                    supervision = None;
                }
            }
        }
        if result.iteration.presented && result.iteration.inputs > 0 {
            match kernel.screen() {
                axia_ui::Screen::Home => write0(b"AXIA: QEMU screen home\n\0"),
                axia_ui::Screen::Engine => write0(b"AXIA: QEMU screen engine\n\0"),
                axia_ui::Screen::Trip => write0(b"AXIA: QEMU screen trip\n\0"),
            }
        }
    }
}

fn report_supervision(
    supervision: &mut Option<Supervisor<2>>,
    participant: usize,
    now: Option<u64>,
) {
    if supervision
        .as_mut()
        .is_some_and(|s| s.report(participant, now).is_err())
    {
        write0(b"AXIA: QEMU supervision fault\n\0");
        *supervision = None;
    }
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    write0(b"AXIA: QEMU raspi0 display FAILED\n\0");
    loop {
        core::hint::spin_loop();
    }
}
