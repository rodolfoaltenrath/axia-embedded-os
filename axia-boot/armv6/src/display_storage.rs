//! QEMU-only checkpoint RPC on the emulated auxiliary UART.
//! The host must acknowledge sync only after synchronizing all preceding writes.
use axia_telemetry::trip::storage::{Slots, RECORD_SIZE};

const AUX_IO: usize = 0x2021_5040;
const AUX_LSR: usize = 0x2021_5054;
const TIMER_LOW: usize = 0x2000_3004;
const TIMEOUT_US: u32 = 3_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Timeout,
    Remote,
    InvalidData,
}

pub struct HostSlots {
    desynchronized: bool,
}
impl HostSlots {
    pub const fn new() -> Self {
        Self {
            desynchronized: false,
        }
    }
    fn request<T>(&mut self, f: impl FnOnce(u32) -> Result<T, Error>) -> Result<T, Error> {
        if self.desynchronized {
            return Err(Error::InvalidData);
        }
        // SAFETY: QEMU raspi0's system timer is a 1 MHz free-running counter.
        let start = unsafe { core::ptr::read_volatile(TIMER_LOW as *const u32) };
        let result = f(start);
        if matches!(result, Err(Error::Timeout | Error::InvalidData)) {
            self.desynchronized = true;
        }
        result
    }
}
fn send(byte: u8, start: u32) -> Result<(), Error> {
    // SAFETY: QEMU raspi0 auxiliary UART and timer MMIO. This is not a real driver.
    unsafe {
        if core::ptr::read_volatile(TIMER_LOW as *const u32).wrapping_sub(start) > TIMEOUT_US {
            return Err(Error::Timeout);
        }
        while core::ptr::read_volatile(AUX_LSR as *const u32) & (1 << 5) == 0 {
            if core::ptr::read_volatile(TIMER_LOW as *const u32).wrapping_sub(start) > TIMEOUT_US {
                return Err(Error::Timeout);
            }
        }
        core::ptr::write_volatile(AUX_IO as *mut u32, u32::from(byte));
    }
    Ok(())
}
fn receive(start: u32) -> Result<u8, Error> {
    // SAFETY: QEMU raspi0 auxiliary UART and timer MMIO.
    unsafe {
        if core::ptr::read_volatile(TIMER_LOW as *const u32).wrapping_sub(start) > TIMEOUT_US {
            return Err(Error::Timeout);
        }
        while core::ptr::read_volatile(AUX_LSR as *const u32) & 1 == 0 {
            if core::ptr::read_volatile(TIMER_LOW as *const u32).wrapping_sub(start) > TIMEOUT_US {
                return Err(Error::Timeout);
            }
        }
        Ok(core::ptr::read_volatile(AUX_IO as *const u32) as u8)
    }
}
fn status(start: u32) -> Result<(), Error> {
    match receive(start)? {
        0 => Ok(()),
        1 => Err(Error::Remote),
        _ => Err(Error::InvalidData),
    }
}
impl Slots for HostSlots {
    type Error = Error;
    fn read(&mut self, slot: usize, data: &mut [u8; RECORD_SIZE]) -> Result<(), Error> {
        if slot > 1 {
            return Err(Error::InvalidData);
        }
        self.request(|start| {
            send(b'R', start)?;
            send(slot as u8, start)?;
            status(start)?;
            for byte in data {
                *byte = receive(start)?;
            }
            Ok(())
        })
    }
    fn write(&mut self, slot: usize, data: &[u8; RECORD_SIZE]) -> Result<(), Error> {
        if slot > 1 {
            return Err(Error::InvalidData);
        }
        self.request(|start| {
            send(b'W', start)?;
            send(slot as u8, start)?;
            for &byte in data {
                send(byte, start)?;
            }
            status(start)
        })
    }
    fn sync(&mut self) -> Result<(), Error> {
        self.request(|start| {
            send(b'S', start)?;
            status(start)
        })
    }
}
