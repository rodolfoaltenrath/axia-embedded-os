#![no_std]
use core::arch::asm;

/// Read CPU state from an already privileged ARMv7-A context. Does not change
/// the control registers, mappings, interrupt state or processor mode.
///
/// # Safety
/// Must run in privileged A32 mode on a compatible ARMv7-A processor.
#[no_mangle]
pub unsafe extern "C" fn axia_privileged_state(which: u32) -> u32 {
    let value: u32;
    match which {
        0 => {
            asm!("mrs {value}, cpsr", value = out(reg) value, options(nomem, nostack, preserves_flags))
        }
        1 => {
            asm!("mrc p15, 0, {value}, c1, c0, 0", value = out(reg) value, options(nomem, nostack, preserves_flags))
        }
        2 => {
            asm!("mrc p15, 0, {value}, c2, c0, 2", value = out(reg) value, options(nomem, nostack, preserves_flags))
        }
        3 => {
            asm!("mrc p15, 0, {value}, c2, c0, 0", value = out(reg) value, options(nomem, nostack, preserves_flags))
        }
        4 => {
            asm!("mrc p15, 0, {value}, c12, c0, 0", value = out(reg) value, options(nomem, nostack, preserves_flags))
        }
        _ => return u32::MAX,
    }
    value
}
