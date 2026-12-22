#![no_std]
use axia_hal::{Input, Platform};
use axia_kernel::Kernel;
use axia_render::{Framebuffer, PixelFormat, Rect};
use axia_telemetry::Sample;
use core::{convert::Infallible, panic::PanicInfo, slice};
struct MemoryPlatform<'a> {
    pixels: &'a mut [u8],
}
impl Platform for MemoryPlatform<'_> {
    type PresentError = Infallible;
    fn poll_input(&mut self) -> Option<Input> {
        None
    }
    fn take_telemetry(&mut self) -> Option<Sample> {
        None
    }
    fn monotonic_ms(&mut self) -> Option<u64> {
        Some(0)
    }
    fn framebuffer(&mut self) -> Framebuffer<'_> {
        Framebuffer::new(self.pixels, 480, 272, 960, PixelFormat::Rgb565).unwrap()
    }
    fn present(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}
/// # Safety
/// The pointer must refer to `len` writable bytes, exclusively borrowed.
#[no_mangle]
pub unsafe extern "C" fn axia_kernel_probe(pixels: *mut u8, len: u32) -> u32 {
    if pixels.is_null() || len != 480 * 272 * 2 {
        return 0;
    }
    let mut platform = MemoryPlatform {
        pixels: slice::from_raw_parts_mut(pixels, len as usize),
    };
    let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
    let Ok(iteration) = kernel.run_once(&mut platform);
    if iteration.rendered && iteration.presented {
        0x4158_4b52
    } else {
        0
    }
}

/// QEMU test bridge; it does not establish execution permissions or cache state.
///
/// # Safety
/// The pointers must designate disjoint, valid regions of the given lengths;
/// destination must be writable and mapped at its current 32-bit address.
#[no_mangle]
pub unsafe extern "C" fn axia_qemu_load_image(
    packed: *const u8,
    packed_len: u32,
    destination: *mut u8,
    destination_len: u32,
) -> u32 {
    if packed.is_null() || destination.is_null() {
        return 0;
    }
    let packed = slice::from_raw_parts(packed, packed_len as usize);
    let buffer = slice::from_raw_parts_mut(destination, destination_len as usize);
    axia_image_loader::load(packed, buffer, destination as u32)
        .map(|image| image.entry)
        .unwrap_or(0)
}

/// Arguments for the QEMU-only non-returning transfer experiment.
#[cfg(target_arch = "arm")]
#[repr(C)]
pub struct QemuHandoff {
    pub pixels: *mut u8,
    pub reference: *const u8,
    pub stack_bottom: *const u32,
    pub stack_top: u32,
    pub expected_sctlr: u32,
    pub image_start: u32,
    pub image_end: u32,
    pub image_virtual: u32,
    pub image_physical: u32,
    pub image_size: u32,
    pub loader_start: u32,
    pub loader_size: u32,
    pub loader_stack_start: u32,
    pub loader_stack_size: u32,
    pub table_start: u32,
    pub table_size: u32,
    pub image_spans: *const axia_image_loader::handoff::PhysicalSpan,
    pub image_span_count: u32,
}

/// Read the QEMU bench's tables and validate its layout before switching stacks.
///
/// # Safety
/// The context must be readable and its mapping declarations must describe
/// the actual owned QEMU memory regions. Table RAM must be identity mapped;
/// any span list must remain readable and unchanged throughout this call.
#[cfg(target_arch = "arm")]
#[no_mangle]
pub unsafe extern "C" fn axia_qemu_validate_handoff(
    context: *const QemuHandoff,
    entry: u32,
) -> u32 {
    use axia_image_loader::armv7::{Access, AccessCheck, AccessContext, Registers, WalkError};
    use axia_image_loader::handoff::{HandoffLayout, PhysicalSpan, Region, Rgb565Surface};
    use axia_image_loader::LoadedImage;
    use core::arch::asm;

    if context.is_null() {
        return 0;
    }
    let c = &*context;
    let make = |start: u32, size: u32| Region::new(start, start, size).ok();
    let mut sctlr: u32;
    let mut ttbcr: u32;
    let mut ttbr0: u32;
    let mut ttbr1: u32;
    let mut dacr: u32;
    asm!(
        "mrc p15, 0, {sctlr}, c1, c0, 0",
        "mrc p15, 0, {ttbcr}, c2, c0, 2",
        "mrc p15, 0, {ttbr0}, c2, c0, 0",
        "mrc p15, 0, {ttbr1}, c2, c0, 1",
        "mrc p15, 0, {dacr}, c3, c0, 0",
        sctlr = out(reg) sctlr, ttbcr = out(reg) ttbcr,
        ttbr0 = out(reg) ttbr0, ttbr1 = out(reg) ttbr1,
        dacr = out(reg) dacr,
        options(nomem, nostack, preserves_flags),
    );
    let mut resolved = [PhysicalSpan::new(0, 1).unwrap(); 256];
    const BAD_MAPPING: u32 = 2;
    const BAD_LAYOUT: u32 = 0;
    const BAD_PERMISSIONS: u32 = 3;
    let error_code = |error| match error {
        WalkError::PermissionDenied | WalkError::UnsupportedAccessState => BAD_PERMISSIONS,
        _ => BAD_MAPPING,
    };
    let result = (|| -> Result<(), u32> {
        let image = if sctlr & 1 == 0 {
            if c.image_span_count != 0 || c.image_virtual != c.image_physical {
                return Err(BAD_MAPPING);
            }
            Region::new(c.image_virtual, c.image_physical, 1048576).map_err(|_| BAD_MAPPING)?
        } else {
            let table_end = c.table_start.checked_add(c.table_size).ok_or(BAD_MAPPING)?;
            let mut read = |physical: u32| {
                if physical & 3 != 0
                    || physical < c.table_start
                    || physical.checked_add(4).is_none_or(|end| end > table_end)
                {
                    return None;
                }
                // QEMU bench only: the table RAM is identity mapped and owned.
                Some((physical as *const u32).read_volatile())
            };
            let regs = Registers {
                sctlr,
                ttbcr,
                ttbr0,
                ttbr1: Some(ttbr1),
                fcseidr: None,
            };
            // The QEMU machine is explicitly non-secure with virtualization off.
            let access_context = AccessContext { dacr };
            let check = |access| AccessCheck {
                context: access_context,
                access,
            };
            let count = regs
                .collect_checked(
                    c.image_virtual,
                    1048576,
                    &mut resolved,
                    &mut read,
                    check(Access::Execute),
                )
                .map_err(error_code)?;
            let stack_start = c.stack_bottom as u32;
            let stack_size = c.stack_top.checked_sub(stack_start).ok_or(BAD_LAYOUT)?;
            for (start, length, access) in [
                (stack_start, stack_size, Access::ReadWrite),
                (c.pixels as u32, 480 * 272 * 2, Access::ReadWrite),
                (
                    context as u32,
                    core::mem::size_of::<QemuHandoff>() as u32,
                    Access::Read,
                ),
                (c.reference as u32, 480 * 272 * 2, Access::Read),
                (c.loader_start, c.loader_size, Access::Execute),
                (c.loader_stack_start, c.loader_stack_size, Access::ReadWrite),
                (c.table_start, c.table_size, Access::Read),
            ] {
                regs.verify_linear_checked(start, start, length, &mut read, check(access))
                    .map_err(error_code)?;
            }
            if c.image_span_count == 0 {
                if count != 1
                    || resolved[0]
                        != PhysicalSpan::new(c.image_physical, 1048576).map_err(|_| BAD_MAPPING)?
                {
                    return Err(BAD_MAPPING);
                }
            } else {
                if c.image_spans.is_null() || c.image_span_count > 256 {
                    return Err(BAD_MAPPING);
                }
                let span_bytes = c.image_span_count * core::mem::size_of::<PhysicalSpan>() as u32;
                regs.verify_linear_checked(
                    c.image_spans as u32,
                    c.image_spans as u32,
                    span_bytes,
                    &mut read,
                    check(Access::Read),
                )
                .map_err(error_code)?;
                let declared = slice::from_raw_parts(c.image_spans, c.image_span_count as usize);
                if &resolved[..count] != declared {
                    return Err(BAD_MAPPING);
                }
            }
            Region::fragmented(c.image_virtual, 1048576, &resolved[..count])
                .map_err(|_| BAD_MAPPING)?
        };
        let stack_start = c.stack_bottom as u32;
        let stack = make(
            stack_start,
            c.stack_top.checked_sub(stack_start).ok_or(BAD_LAYOUT)?,
        )
        .ok_or(BAD_LAYOUT)?;
        let framebuffer = make(c.pixels as u32, 480 * 272 * 2).ok_or(BAD_LAYOUT)?;
        let info =
            make(context as u32, core::mem::size_of::<QemuHandoff>() as u32).ok_or(BAD_LAYOUT)?;
        let loader = make(c.loader_start, c.loader_size).ok_or(BAD_LAYOUT)?;
        let loader_stack = make(c.loader_stack_start, c.loader_stack_size).ok_or(BAD_LAYOUT)?;
        let table = if c.table_size == 0 {
            loader // Protected ranges are allowed to overlap one another.
        } else {
            make(c.table_start, c.table_size).ok_or(BAD_LAYOUT)?
        };
        let protected = [loader, loader_stack, table];
        let plan = HandoffLayout {
            image,
            loaded: LoadedImage {
                entry,
                size: c.image_size as usize,
            },
            stack,
            minimum_stack: 65536,
            framebuffer,
            surface: Rgb565Surface {
                width: 480,
                height: 272,
                stride: 960,
            },
            context: info,
            minimum_context: core::mem::size_of::<QemuHandoff>() as u32,
            protected: &protected,
        };
        plan.validate().map(|_| ()).map_err(|_| BAD_LAYOUT)
    })();
    match result {
        Ok(()) => 1,
        Err(code) => code,
    }
}

/// QEMU-only entry point; semihosting reports success without returning.
///
/// # Safety
/// The caller must supply valid, disjoint framebuffer and reference regions,
/// a readable stack sentinel, and an exclusive, correctly mapped stack.
#[cfg(target_arch = "arm")]
#[no_mangle]
pub unsafe extern "C" fn axia_qemu_handoff_entry(context: *const QemuHandoff) -> ! {
    let context = &*context;
    if let Err(message) = qemu_handoff_state(context) {
        qemu_exit(false, message);
    }
    const FRAME_BYTES: usize = 480 * 272 * 2;
    let rendered = axia_kernel_probe(context.pixels, FRAME_BYTES as u32) == 0x4158_4b52;
    let pixels = slice::from_raw_parts(context.pixels, FRAME_BYTES);
    let reference = slice::from_raw_parts(context.reference, FRAME_BYTES);
    let valid =
        rendered && pixels == reference && context.stack_bottom.read_volatile() == 0x19a2_5c67;
    qemu_exit(
        valid,
        if valid {
            b"AXIA: handoff frame and state OK\n\0"
        } else {
            b"AXIA: handoff validation failed\n\0"
        },
    )
}

#[cfg(target_arch = "arm")]
unsafe fn qemu_handoff_state(context: &QemuHandoff) -> Result<(), &'static [u8]> {
    use core::arch::asm;

    let cpsr: u32;
    let sctlr: u32;
    let sp: u32;
    let pc: u32;
    asm!(
        "mrs {cpsr}, cpsr",
        "mrc p15, 0, {sctlr}, c1, c0, 0",
        "mov {sp}, sp",
        "adr {pc}, .",
        cpsr = out(reg) cpsr,
        sctlr = out(reg) sctlr,
        sp = out(reg) sp,
        pc = out(reg) pc,
        options(nomem, nostack, preserves_flags),
    );
    let bottom = context.stack_bottom as u32;
    let observed_sctlr = sctlr & ((1 << 12) | (1 << 2) | 1);
    let state_matches = observed_sctlr == context.expected_sctlr;
    let address_matches = (context.image_start..context.image_end).contains(&pc);
    let valid = cpsr & 0xc0 == 0xc0 // IRQ and FIQ masked
        && cpsr & 0x1f != 0x10 // privileged mode
        && state_matches
        && address_matches
        && sp > bottom + 4
        && sp <= context.stack_top
        && context.stack_bottom.read_volatile() == 0x19a2_5c67;
    if valid {
        Ok(())
    } else if cpsr & 0x80 == 0 {
        Err(b"AXIA: handoff rejected unmasked IRQ\n\0")
    } else if !state_matches {
        Err(b"AXIA: handoff rejected MMU/cache state\n\0")
    } else if !address_matches {
        Err(b"AXIA: handoff rejected execution address\n\0")
    } else {
        Err(b"AXIA: handoff validation failed\n\0")
    }
}

#[cfg(target_arch = "arm")]
unsafe fn qemu_exit(valid: bool, message: &[u8]) -> ! {
    use core::arch::asm;
    asm!("svc #0x123456", in("r0") 4u32, in("r1") message.as_ptr(), options(nostack));
    let reason = if valid { 0x20026u32 } else { 0x20023u32 };
    asm!("svc #0x123456", in("r0") 0x18u32, in("r1") reason, options(nostack));
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(target_arch = "arm")]
struct InteractivePlatform<'a> {
    pixels: &'a mut [u8],
    input: Option<Input>,
    sample: Option<Sample>,
    now_ms: u64,
}

#[cfg(target_arch = "arm")]
impl Platform for InteractivePlatform<'_> {
    type PresentError = Infallible;
    fn poll_input(&mut self) -> Option<Input> {
        self.input.take()
    }
    fn take_telemetry(&mut self) -> Option<Sample> {
        self.sample.take()
    }
    fn monotonic_ms(&mut self) -> Option<u64> {
        Some(self.now_ms)
    }
    fn framebuffer(&mut self) -> Framebuffer<'_> {
        Framebuffer::new(self.pixels, 480, 272, 960, PixelFormat::Rgb565).unwrap()
    }
    fn present(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

/// QEMU virt PL011 and synthetic telemetry; not a GPS driver or vehicle input.
///
/// # Safety
/// The handoff context must satisfy `axia_qemu_handoff_entry`'s contract, and
/// the QEMU-only PL011 MMIO range must be mapped as device memory.
#[cfg(target_arch = "arm")]
#[no_mangle]
pub unsafe extern "C" fn axia_qemu_interactive_entry(context: *const QemuHandoff) -> ! {
    use axia_telemetry::{Reading, Telemetry};

    const UART: usize = 0x0900_0000;
    const FRAME_BYTES: usize = 480 * 272 * 2;
    let context = &*context;
    if let Err(message) = qemu_handoff_state(context) {
        qemu_exit(false, message);
    }
    let registers = UART as *mut u32;
    registers.add(0x30 / 4).write_volatile(0x301); // UART, TX and RX enabled.
    let mut platform = InteractivePlatform {
        pixels: slice::from_raw_parts_mut(context.pixels, FRAME_BYTES),
        input: None,
        sample: None,
        now_ms: 0,
    };
    let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
    let Ok(initial) = kernel.run_once(&mut platform);
    if !initial.rendered
        || !initial.presented
        || platform.pixels != slice::from_raw_parts(context.reference, FRAME_BYTES)
    {
        qemu_exit(false, b"AXIA: interactive initial frame failed\n\0");
    }
    qemu_uart_write(registers, b'R');
    loop {
        while registers.add(0x18 / 4).read_volatile() & (1 << 4) != 0 {
            core::hint::spin_loop();
        }
        let word = registers.read_volatile();
        if word & 0xf00 != 0 {
            qemu_exit(false, b"AXIA: interactive UART receive error\n\0");
        }
        match word as u8 {
            b'e' => platform.input = Some(Input::Engine),
            b't' => platform.input = Some(Input::Trip),
            b'h' => platform.input = Some(Input::Home),
            b's' => {
                let data = Telemetry {
                    speed: Reading::valid(65),
                    engine_temp: Reading::valid(90),
                    voltage_tenths: Reading::valid(139),
                    ..Telemetry::default()
                };
                platform.sample = Some(Sample::uniform(data, Some(platform.now_ms)));
            }
            b'x' => platform.now_ms = platform.now_ms.saturating_add(6001),
            b'i' => {}
            b'q' => qemu_exit(true, b"AXIA: interactive handoff completed\n\0"),
            _ => {
                qemu_uart_write(registers, b'!');
                continue;
            }
        }
        let Ok(iteration) = kernel.run_once(&mut platform);
        if context.stack_bottom.read_volatile() != 0x19a2_5c67 {
            qemu_exit(false, b"AXIA: interactive stack guard failed\n\0");
        }
        match (iteration.rendered, iteration.presented) {
            (true, true) => qemu_uart_write(registers, b'D'),
            (false, false) => qemu_uart_write(registers, b'I'),
            _ => qemu_exit(false, b"AXIA: interactive presentation failed\n\0"),
        }
    }
}

#[cfg(target_arch = "arm")]
unsafe fn qemu_uart_write(registers: *mut u32, value: u8) {
    while registers.add(0x18 / 4).read_volatile() & (1 << 5) != 0 {
        core::hint::spin_loop();
    }
    registers.write_volatile(value as u32);
}
#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
