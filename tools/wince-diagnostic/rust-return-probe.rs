#![no_std]

// A leaf routine without globals or external calls. The host copies its code
// into a private executable allocation and calls it using the ARM C ABI.
// This runs under Windows CE and does not initialize or replace an OS.
#[no_mangle]
pub extern "C" fn axia_return_probe(value: u32) -> u32 {
    value.rotate_left(5) ^ 0xa51a_37c9
}
