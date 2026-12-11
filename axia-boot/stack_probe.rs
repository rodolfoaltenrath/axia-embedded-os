//! Stack watermark for the QEMU A-profile test images only.
use core::arch::asm;

const PAINT: u32 = 0xa5a5_a5a5;

/// The caller guarantees a painted, word-aligned stack region, exclusive CPU
/// access, interrupts masked, and a downward-growing stack. The scan reads
/// only memory below the current SP, not active Rust stack objects.
pub unsafe fn report(bottom: usize, top: usize, label: &'static [u8]) {
    let sp: usize;
    let first: usize;
    // SAFETY: startup painted this word-aligned RAM; IRQ/FIQ remain masked.
    // The bounds checks precede every load, and the entire scan executes in
    // one assembly block without calls or stack changes, below the sampled SP.
    unsafe {
        asm!(
            "mov {sp}, sp",
            "mov {first}, {bottom}",
            "cmp {sp}, {bottom}",
            "blo 4f",
            "cmp {sp}, {top}",
            "bhi 4f",
            "bic {end}, {sp}, #3",
            "2:",
            "cmp {first}, {end}",
            "bhs 4f",
            "ldr {word}, [{first}]",
            "cmp {word}, {paint}",
            "bne 4f",
            "add {first}, {first}, #4",
            "b 2b",
            "4:",
            sp = out(reg) sp,
            first = out(reg) first,
            end = out(reg) _,
            word = out(reg) _,
            bottom = in(reg) bottom,
            top = in(reg) top,
            paint = in(reg) PAINT,
            options(nostack),
        );
    }
    assert!(bottom.is_multiple_of(4) && top.is_multiple_of(4) && bottom <= sp && sp <= top);
    // The current SP also counts as occupied, even when the reserved frame
    // has not written over every painted word.
    let used = top - first.min(sp);
    assert!(first > bottom && used > 0 && used <= top - bottom);
    super::write0(label);
    let mut digits = [0u8; 21];
    let mut cursor = digits.len() - 1; // trailing NUL
    let mut n = used;
    loop {
        cursor -= 1;
        digits[cursor] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    super::write0(&digits[cursor..]);
    super::write0(b" bytes\n\0");
}
