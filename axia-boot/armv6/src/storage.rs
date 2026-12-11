#![no_std]
#![no_main]

#[cfg(not(axia_qemu_armv6))]
compile_error!("axia-qemu-raspi-storage requires --target armv6-none-eabi");

use axia_telemetry::{
    trip::{
        storage::{self, Slots, RECORD_SIZE},
        ResumePolicy, Trip,
    },
    Quality, Reading,
};
use core::{
    arch::{asm, global_asm},
    panic::PanicInfo,
};

// Isolated QEMU raspi0 test; UART protocol and host files are not device drivers.
global_asm!(
    r#"
    .syntax unified
    .arm
    .section .text.boot, "ax"
    .global _start
_start:
    cpsid if
    ldr sp, =__stack_top
    ldr r0, =__bss_start
    ldr r1, =__bss_end
    mov r2, #0
1:  cmp r0, r1
    strlo r2, [r0], #4
    blo 1b
    bl rust_main
2:  b 2b
"#
);

const UART_DATA: usize = 0x2020_1000;
const UART_FLAGS: usize = 0x2020_1018;
const UART_LINE: usize = 0x2020_102c;
const UART_CONTROL: usize = 0x2020_1030;
const TIMER_LOW: usize = 0x2000_3004;
const RX_EMPTY: u32 = 1 << 4;
const TX_FULL: u32 = 1 << 5;
const RX_ERROR: u32 = 0x0f00;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransportError {
    Timeout,
    Remote,
    InvalidData,
}

fn elapsed(start: u32) -> u32 {
    // SAFETY: this register is the QEMU raspi0 1 MHz virtual counter.
    unsafe { core::ptr::read_volatile(TIMER_LOW as *const u32).wrapping_sub(start) }
}
fn clock() -> u32 {
    // SAFETY: this register is the QEMU raspi0 1 MHz virtual counter.
    unsafe { core::ptr::read_volatile(TIMER_LOW as *const u32) }
}
fn send(byte: u8) -> Result<(), TransportError> {
    let start = clock();
    // SAFETY: these are the QEMU raspi0 PL011 registers.
    unsafe {
        while core::ptr::read_volatile(UART_FLAGS as *const u32) & TX_FULL != 0 {
            if elapsed(start) > 5_000_000 {
                return Err(TransportError::Timeout);
            }
        }
        core::ptr::write_volatile(UART_DATA as *mut u32, u32::from(byte));
    }
    Ok(())
}
fn receive() -> Result<u8, TransportError> {
    let start = clock();
    // SAFETY: these are the QEMU raspi0 PL011 registers.
    unsafe {
        while core::ptr::read_volatile(UART_FLAGS as *const u32) & RX_EMPTY != 0 {
            if elapsed(start) > 5_000_000 {
                return Err(TransportError::Timeout);
            }
        }
        let data = core::ptr::read_volatile(UART_DATA as *const u32);
        if data & RX_ERROR != 0 {
            return Err(TransportError::InvalidData);
        }
        Ok(data as u8)
    }
}
fn status() -> Result<(), TransportError> {
    match receive()? {
        0 => Ok(()),
        1 => Err(TransportError::Remote),
        _ => Err(TransportError::InvalidData),
    }
}

/// Test-only synchronous RPC. The supervisor owns separate slot files and only
/// acknowledges sync after fsync of the file and its containing directory.
struct HostSlots {
    desynchronized: bool,
}
impl HostSlots {
    fn request<T>(
        &mut self,
        f: impl FnOnce() -> Result<T, TransportError>,
    ) -> Result<T, TransportError> {
        if self.desynchronized {
            return Err(TransportError::InvalidData);
        }
        let result = f();
        if matches!(
            result,
            Err(TransportError::Timeout | TransportError::InvalidData)
        ) {
            // A partial or malformed frame cannot be safely retried on this stream.
            self.desynchronized = true;
        }
        result
    }
}
impl Slots for HostSlots {
    type Error = TransportError;
    fn read(&mut self, slot: usize, data: &mut [u8; RECORD_SIZE]) -> Result<(), Self::Error> {
        if slot > 1 {
            return Err(TransportError::InvalidData);
        }
        self.request(|| {
            send(b'R')?;
            send(slot as u8)?;
            status()?;
            for byte in data {
                *byte = receive()?;
            }
            Ok(())
        })
    }
    fn write(&mut self, slot: usize, data: &[u8; RECORD_SIZE]) -> Result<(), Self::Error> {
        if slot > 1 {
            return Err(TransportError::InvalidData);
        }
        self.request(|| {
            send(b'W')?;
            send(slot as u8)?;
            for &byte in data {
                send(byte)?;
            }
            status()
        })
    }
    fn sync(&mut self) -> Result<(), Self::Error> {
        self.request(|| {
            send(b'S')?;
            status()
        })
    }
}
fn write0(message: &'static [u8]) {
    // SAFETY: QEMU semihosting reads the static NUL-terminated string.
    unsafe {
        asm!("svc #0x123456", inout("r0") 4u32 => _, in("r1") message.as_ptr(), options(nostack));
    }
}
fn exit(success: bool) -> ! {
    let reason = if success { 0x20026u32 } else { 0x20023u32 };
    // SAFETY: SYS_EXIT is used only in this trusted QEMU test image.
    unsafe {
        asm!("svc #0x123456", inout("r0") 0x18u32 => _, in("r1") reason, options(nostack));
    }
    loop {
        core::hint::spin_loop();
    }
}

#[no_mangle]
extern "C" fn rust_main() -> ! {
    // SAFETY: QEMU raspi0 emulated PL011; interrupts remain disabled.
    unsafe {
        core::ptr::write_volatile(UART_LINE as *mut u32, 0x70);
        core::ptr::write_volatile(UART_CONTROL as *mut u32, 0x301);
    }
    let mut slots = HostSlots {
        desynchronized: false,
    };
    send(b'M').expect("mode request");
    let mode = receive().expect("mode response");
    match mode {
        0 => {
            let loaded = storage::load(&mut slots).unwrap();
            assert!(loaded.is_none());
            let mut writer = storage::CheckpointWriter::new(loaded);
            let mut trip = Trip::new(60_000);
            trip.observe(0, Reading::valid(60)).unwrap();
            trip.observe(60_000, Reading::valid(60)).unwrap();
            assert_eq!(
                writer
                    .force_commit(&mut slots, trip.snapshot())
                    .unwrap()
                    .generation,
                1
            );
            assert!(writer.is_uncertain());
            trip.observe(120_000, Reading::valid(30)).unwrap();
            assert_eq!(
                writer
                    .force_commit(&mut slots, trip.snapshot())
                    .unwrap()
                    .generation,
                2
            );
            assert!(!writer.is_uncertain());
            assert_eq!(
                writer.commit(&mut slots, trip.snapshot()),
                Ok(storage::Commit::Unchanged)
            );
            write0(b"AXIA: QEMU storage checkpoints saved\n\0");
        }
        1 => {
            let checkpoint = storage::load(&mut slots).unwrap().unwrap();
            assert_eq!(
                (checkpoint.generation, checkpoint.state.distance_mm),
                (2, 2_000_000)
            );
            let trip = Trip::restore(checkpoint.state, 60_000, ResumePolicy::Unknown).unwrap();
            assert_eq!(trip.metrics().distance_tenths.quality, Quality::Stale);
            assert_eq!(trip.metrics().elapsed_seconds.quality, Quality::Stale);
            write0(b"AXIA: QEMU storage restart restored conservatively\n\0");
        }
        2 => {
            let checkpoint = storage::load(&mut slots).unwrap().unwrap();
            assert_eq!(
                (checkpoint.generation, checkpoint.state.distance_mm),
                (1, 1_000_000)
            );
            assert!(checkpoint.recovered);
            assert!(storage::CheckpointWriter::new(Some(checkpoint)).is_uncertain());
            write0(b"AXIA: QEMU storage corrupt slot recovered\n\0");
        }
        3 => {
            let checkpoint = storage::load(&mut slots).unwrap().unwrap();
            assert_eq!(checkpoint.generation, 1);
            let mut writer = storage::CheckpointWriter::new(Some(checkpoint));
            assert_eq!(
                writer.force_commit(&mut slots, checkpoint.state),
                Err(storage::Error::Io(TransportError::Remote))
            );
            assert!(writer.is_uncertain());
            let recovered = storage::load(&mut slots).unwrap().unwrap();
            assert_eq!(recovered.generation, 1);
            assert!(recovered.recovered);
            write0(b"AXIA: QEMU storage interrupted write recovered\n\0");
        }
        4 => {
            let checkpoint = storage::load(&mut slots).unwrap().unwrap();
            let mut writer = storage::CheckpointWriter::new(Some(checkpoint));
            assert_eq!(
                writer.force_commit(&mut slots, checkpoint.state),
                Err(storage::Error::Io(TransportError::Remote))
            );
            assert!(writer.is_uncertain());
            // A failed sync is uncertain. Reload instead of assuming rollback.
            let reloaded = storage::load(&mut slots).unwrap().unwrap();
            assert!((1..=2).contains(&reloaded.generation));
            write0(b"AXIA: QEMU storage sync failure reloaded\n\0");
        }
        5 => {
            assert_eq!(
                storage::load(&mut slots),
                Err(storage::Error::Io(TransportError::Remote))
            );
            write0(b"AXIA: QEMU storage read failure propagated\n\0");
        }
        6 => {
            assert_eq!(
                storage::load(&mut slots),
                Err(storage::Error::Io(TransportError::InvalidData))
            );
            assert_eq!(
                storage::load(&mut slots),
                Err(storage::Error::Io(TransportError::InvalidData))
            );
            write0(b"AXIA: QEMU storage malformed stream rejected\n\0");
        }
        7 => {
            let checkpoint = storage::load(&mut slots).unwrap().unwrap();
            let mut writer = storage::CheckpointWriter::new(Some(checkpoint));
            assert_eq!(
                writer.force_commit(&mut slots, checkpoint.state),
                Err(storage::Error::Io(TransportError::Remote))
            );
            assert!(writer.is_uncertain());
            assert!(matches!(
                writer.commit(&mut slots, checkpoint.state),
                Ok(storage::Commit::Saved(_))
            ));
            assert!(!writer.is_uncertain());
            assert_eq!(
                writer.commit(&mut slots, checkpoint.state),
                Ok(storage::Commit::Unchanged)
            );
            write0(b"AXIA: QEMU storage retry and no-op policy OK\n\0");
        }
        _ => panic!("unknown test mode"),
    }
    exit(true)
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    write0(b"AXIA: QEMU storage FAILED\n\0");
    exit(false)
}
