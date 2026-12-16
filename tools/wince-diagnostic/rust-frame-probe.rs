#![no_std]

/// Draws four RGB565 bands in a 480x272 bottom-up frame owned by the caller.
///
/// # Safety
/// The pointer must be aligned and writable for `pixels` u16 values, without
/// concurrent access. The caller must verify the physical buffer bounds.
#[no_mangle]
pub unsafe extern "C" fn axia_frame_probe(frame: *mut u16, pixels: u32) -> u32 {
    if frame.is_null() || pixels < 480 * 272 {
        return 0;
    }
    let mut offset = 0usize;
    let mut y = 0;
    while y < 272 {
        let mut x = 0;
        while x < 480 {
            let color = if x < 120 {
                0xf800
            } else if x < 240 {
                0x07e0
            } else if x < 360 {
                0x001f
            } else {
                0xffff
            };
            core::ptr::write_volatile(frame.add(offset), color);
            offset += 1;
            x += 1;
        }
        y += 1;
    }
    0x4158_4652
}
