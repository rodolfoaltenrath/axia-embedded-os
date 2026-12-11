#![no_std]
#![no_main]

#[cfg(not(axia_qemu_armv6))]
compile_error!("axia-qemu-raspi-irq requires --target armv6-none-eabi");

use axia_hal::{Input, Queue};
use core::{
    arch::{asm, global_asm},
    panic::PanicInfo,
};

// This vector table, stack and register map are for QEMU raspi0 only.
global_asm!(
    r#"
    .syntax unified
    .arm
    .section .text.boot, "ax"
    .global _start
_start:
    cpsid if
    cps #0x12
    ldr sp, =irq_stack_top
    cps #0x13
    ldr sp, =__stack_top
    ldr r0, =__bss_start
    ldr r1, =__bss_end
    mov r2, #0
1:  cmp r0, r1
    strlo r2, [r0], #4
    blo 1b
    ldr r0, =irq_vectors
    mrc p15, 0, r1, c1, c0, 0
    bic r1, r1, #0x2000
    mcr p15, 0, r1, c1, c0, 0
    mcr p15, 0, r0, c12, c0, 0
    mov r0, #0
    mcr p15, 0, r0, c7, c5, 4
    bl rust_main
2:  b 2b

    .section .text.irq_vectors, "ax"
    .balign 32
irq_vectors:
    b irq_unexpected
    b irq_unexpected
    b irq_unexpected
    b irq_unexpected
    b irq_unexpected
    b irq_unexpected
    b irq_entry
    b irq_unexpected
irq_unexpected:
    b irq_unexpected
irq_entry:
    stmdb sp!, {{r0-r3, r12, lr}}
    bl irq_dispatch
    ldmia sp!, {{r0-r3, r12, lr}}
    subs pc, lr, #4

    .global irq_register_probe
irq_register_probe:
    stmdb sp!, {{r4-r11, r12, lr}}
    mov r0, #1
    mov r1, #2
    mov r2, #3
    mov r3, #4
    mov r4, #5
    mov r5, #6
    mov r6, #7
    mov r7, #8
    mov r8, #9
    mov r9, #10
    mov r10, #11
    mov r11, #12
    mov r12, #13
    cpsie i
    nop
    nop
    nop
    nop
    cpsid i
    cmp r0, #1
    bne irq_register_failure
    cmp r1, #2
    bne irq_register_failure
    cmp r2, #3
    bne irq_register_failure
    cmp r3, #4
    bne irq_register_failure
    cmp r4, #5
    bne irq_register_failure
    cmp r5, #6
    bne irq_register_failure
    cmp r6, #7
    bne irq_register_failure
    cmp r7, #8
    bne irq_register_failure
    cmp r8, #9
    bne irq_register_failure
    cmp r9, #10
    bne irq_register_failure
    cmp r10, #11
    bne irq_register_failure
    cmp r11, #12
    bne irq_register_failure
    cmp r12, #13
    bne irq_register_failure
    mov r0, #0
    ldmia sp!, {{r4-r11, r12, pc}}
irq_register_failure:
    mov r0, #1
    ldmia sp!, {{r4-r11, r12, pc}}

    .section .bss.irq_stack, "aw", %nobits
    .balign 8
irq_stack:
    .space 4096
irq_stack_top:
"#
);

const TIMER_STATUS: usize = 0x2000_3000;
const TIMER_LOW: usize = 0x2000_3004;
const TIMER_COMPARE_1: usize = 0x2000_3010;
const IRQ_PENDING_1: usize = 0x2000_b204;
const IRQ_ENABLE_1: usize = 0x2000_b210;
const IRQ_DISABLE_1: usize = 0x2000_b21c;
const TIMER_IRQ: u32 = 1 << 1;

static mut EVENTS: Queue<Input, 4> = Queue::new();
static mut IRQ_COUNT: u32 = 0;
static mut OVERFLOW_COUNT: u32 = 0;
static mut UNEXPECTED_IRQ: u32 = 0;

extern "C" {
    fn irq_register_probe() -> u32;
}

fn write0(message: &'static [u8]) {
    // SAFETY: QEMU semihosting reads this static NUL-terminated message.
    unsafe {
        asm!("svc #0x123456", inout("r0") 4u32 => _, in("r1") message.as_ptr(), options(nostack));
    }
}
fn exit(success: bool) -> ! {
    let reason = if success { 0x20026u32 } else { 0x20023u32 };
    // SAFETY: SYS_EXIT is available only in this trusted QEMU test image.
    unsafe {
        asm!("svc #0x123456", inout("r0") 0x18u32 => _, in("r1") reason, options(nostack));
    }
    loop {
        core::hint::spin_loop();
    }
}

// Called only by the assembly IRQ entry with IRQ delivery masked. Main
// accesses the queue and counters only with IRQ masked on the same CPU.
#[no_mangle]
extern "C" fn irq_dispatch() {
    // SAFETY: exclusive interrupt context and QEMU-only MMIO registers.
    unsafe {
        if core::ptr::read_volatile(IRQ_PENDING_1 as *const u32) & TIMER_IRQ == 0 {
            core::ptr::write_volatile(IRQ_DISABLE_1 as *mut u32, u32::MAX);
            core::ptr::write_volatile(core::ptr::addr_of_mut!(UNEXPECTED_IRQ), 1);
            return;
        }
        core::ptr::write_volatile(TIMER_STATUS as *mut u32, TIMER_IRQ);
        let count = core::ptr::read_volatile(core::ptr::addr_of!(IRQ_COUNT));
        core::ptr::write_volatile(core::ptr::addr_of_mut!(IRQ_COUNT), count.saturating_add(1));
        let queue = &mut *core::ptr::addr_of_mut!(EVENTS);
        let input = if count % 2 == 0 {
            Input::Next
        } else {
            Input::Previous
        };
        if queue.push(input).is_err() {
            let count = core::ptr::read_volatile(core::ptr::addr_of!(OVERFLOW_COUNT));
            core::ptr::write_volatile(
                core::ptr::addr_of_mut!(OVERFLOW_COUNT),
                count.saturating_add(1),
            );
        }
    }
}

fn fire_timer(expected: u32, force_pending: bool) {
    // SAFETY: called with IRQs masked in this single-core QEMU test. The
    // pending level wakes WFI while masked; unmasking then invokes the handler.
    unsafe {
        core::ptr::write_volatile(TIMER_STATUS as *mut u32, TIMER_IRQ);
        let start = core::ptr::read_volatile(TIMER_LOW as *const u32);
        core::ptr::write_volatile(TIMER_COMPARE_1 as *mut u32, start.wrapping_add(10_000));
        if force_pending {
            while core::ptr::read_volatile(IRQ_PENDING_1 as *const u32) & TIMER_IRQ == 0 {
                if core::ptr::read_volatile(TIMER_LOW as *const u32).wrapping_sub(start) > 1_000_000
                {
                    panic!("timer did not become pending");
                }
            }
        }
        asm!("wfi", options(nostack));
        if core::ptr::read_volatile(IRQ_PENDING_1 as *const u32) & TIMER_IRQ == 0 {
            panic!("unexpected wake");
        }
        asm!("cpsie i", options(nostack));
        while core::ptr::read_volatile(core::ptr::addr_of!(IRQ_COUNT)) < expected {
            if core::ptr::read_volatile(TIMER_LOW as *const u32).wrapping_sub(start) > 1_000_000 {
                panic!("IRQ handler did not run");
            }
        }
        asm!("cpsid i", options(nostack));
    }
}

#[no_mangle]
extern "C" fn rust_main() -> ! {
    // SAFETY: startup masks IRQ and FIQ before initializing shared state.
    unsafe {
        core::ptr::write_volatile(IRQ_ENABLE_1 as *mut u32, TIMER_IRQ);
    }
    for count in 1..=12 {
        fire_timer(count, count % 2 == 0);
        // SAFETY: IRQ remains masked; there is no concurrent queue access.
        let expected = if count % 2 == 1 {
            Input::Next
        } else {
            Input::Previous
        };
        if unsafe { (&mut *core::ptr::addr_of_mut!(EVENTS)).pop() } != Some(expected) {
            panic!("IRQ event");
        }
    }
    write0(b"AXIA: ARMv6 IRQ vectors, handler and wake OK\n\0");
    for count in 13..=18 {
        fire_timer(count, count % 2 == 0);
    }
    // SAFETY: IRQ is masked and the queue is owned by this core.
    unsafe {
        if core::ptr::read_volatile(core::ptr::addr_of!(OVERFLOW_COUNT)) != 2
            || core::ptr::read_volatile(core::ptr::addr_of!(UNEXPECTED_IRQ)) != 0
        {
            panic!("IRQ overflow");
        }
        let queue = &mut *core::ptr::addr_of_mut!(EVENTS);
        for expected in [Input::Next, Input::Previous, Input::Next, Input::Previous] {
            if queue.pop() != Some(expected) {
                panic!("IRQ FIFO");
            }
        }
        if queue.pop().is_some() {
            panic!("IRQ FIFO length");
        }
    }
    write0(b"AXIA: ARMv6 IRQ FIFO overflow OK\n\0");
    // Force an interrupt to be pending before the assembly probe enables it.
    // SAFETY: IRQ is masked, and the timer/controller belong to QEMU raspi0.
    unsafe {
        core::ptr::write_volatile(TIMER_STATUS as *mut u32, TIMER_IRQ);
        let start = core::ptr::read_volatile(TIMER_LOW as *const u32);
        core::ptr::write_volatile(TIMER_COMPARE_1 as *mut u32, start.wrapping_add(10_000));
        while core::ptr::read_volatile(IRQ_PENDING_1 as *const u32) & TIMER_IRQ == 0 {
            if core::ptr::read_volatile(TIMER_LOW as *const u32).wrapping_sub(start) > 1_000_000 {
                panic!("register probe timer");
            }
        }
        if irq_register_probe() != 0
            || core::ptr::read_volatile(core::ptr::addr_of!(IRQ_COUNT)) != 19
            || (&mut *core::ptr::addr_of_mut!(EVENTS)).pop() != Some(Input::Next)
        {
            panic!("IRQ register preservation");
        }
        core::ptr::write_volatile(IRQ_DISABLE_1 as *mut u32, TIMER_IRQ);
    }
    write0(b"AXIA: ARMv6 IRQ register preservation OK\n\0");
    exit(true)
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    write0(b"AXIA: ARMv6 IRQ FAILED\n\0");
    exit(false)
}
