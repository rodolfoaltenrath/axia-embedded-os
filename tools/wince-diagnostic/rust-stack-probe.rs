#![no_std]
use core::arch::asm;

/// Reports the stack pointer seen inside the function, without changing it.
#[no_mangle]
pub extern "C" fn axia_stack_pointer(_: u32) -> u32 {
    let value: u32;
    // SAFETY: reading SP has no side effects and is valid in ARM user or system mode.
    unsafe {
        asm!("mov {value}, sp", value = out(reg) value, options(nomem, nostack, preserves_flags))
    };
    value
}
