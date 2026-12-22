#![no_std]
use core::arch::asm;

/// Reads one ARMv7-A register; no table or physical memory is accessed.
///
/// # Safety
/// The caller must execute in privileged A32 mode on a compatible processor.
/// Access may trap under a hypervisor or an incompatible security policy.
#[no_mangle]
pub unsafe extern "C" fn axia_mmu_state(which: u32) -> u32 {
    let value: u32;
    match which {
        0 => asm!("mrs {v}, cpsr", v = out(reg) value, options(nomem, nostack, preserves_flags)),
        1 => {
            asm!("mrc p15, 0, {v}, c1, c0, 0", v = out(reg) value, options(nomem, nostack, preserves_flags))
        }
        2 => {
            asm!("mrc p15, 0, {v}, c2, c0, 2", v = out(reg) value, options(nomem, nostack, preserves_flags))
        }
        3 => {
            asm!("mrc p15, 0, {v}, c2, c0, 0", v = out(reg) value, options(nomem, nostack, preserves_flags))
        }
        4 => {
            asm!("mrc p15, 0, {v}, c2, c0, 1", v = out(reg) value, options(nomem, nostack, preserves_flags))
        }
        5 => {
            asm!("mrc p15, 0, {v}, c3, c0, 0", v = out(reg) value, options(nomem, nostack, preserves_flags))
        }
        6 => {
            asm!("mrc p15, 0, {v}, c13, c0, 0", v = out(reg) value, options(nomem, nostack, preserves_flags))
        }
        7 => {
            asm!("mrc p15, 0, {v}, c13, c0, 1", v = out(reg) value, options(nomem, nostack, preserves_flags))
        }
        _ => return u32::MAX,
    }
    value
}
