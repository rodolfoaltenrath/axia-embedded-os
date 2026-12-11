//! QEMU-only checkpoint RPC on the emulated auxiliary UART.
//! The host must acknowledge sync only after synchronizing all preceding writes.
use axia_telemetry::trip::storage::{
    cooperative::{AsyncSlots, Request, Response},
    Slots, RECORD_SIZE,
};
use core::task::Poll;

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

struct Transaction {
    tx: [u8; RECORD_SIZE + 2],
    tx_len: usize,
    tx_pos: usize,
    rx: [u8; RECORD_SIZE + 1],
    rx_len: usize,
    expected: usize,
    deadline_ms: u64,
}

/// The guest never waits for a response in this backend. QEMU's auxiliary UART
/// implementation may still block inside an individual host-side TX write.
pub struct AsyncHostSlots {
    transaction: Option<Transaction>,
    desynchronized: bool,
}
impl AsyncHostSlots {
    pub const fn new() -> Self {
        Self {
            transaction: None,
            desynchronized: false,
        }
    }
    fn fail(&mut self, error: Error) -> Poll<Result<Response, Error>> {
        self.transaction = None;
        if matches!(error, Error::Timeout | Error::InvalidData) {
            self.desynchronized = true;
        }
        Poll::Ready(Err(error))
    }
}
impl AsyncSlots for AsyncHostSlots {
    type Error = Error;
    fn begin(&mut self, request: Request, now_ms: u64) -> Result<(), Error> {
        if self.desynchronized || self.transaction.is_some() {
            return Err(Error::InvalidData);
        }
        let mut tx = [0; RECORD_SIZE + 2];
        let (tx_len, expected) = match request {
            Request::Read(slot) if slot < 2 => {
                tx[0] = b'R';
                tx[1] = slot as u8;
                (2, RECORD_SIZE + 1)
            }
            Request::Write(slot, data) if slot < 2 => {
                tx[0] = b'W';
                tx[1] = slot as u8;
                tx[2..].copy_from_slice(&data);
                (RECORD_SIZE + 2, 1)
            }
            Request::Sync => {
                tx[0] = b'S';
                (1, 1)
            }
            _ => return Err(Error::InvalidData),
        };
        let deadline_ms = now_ms.checked_add(3_000).ok_or(Error::InvalidData)?;
        self.transaction = Some(Transaction {
            tx,
            tx_len,
            tx_pos: 0,
            rx: [0; RECORD_SIZE + 1],
            rx_len: 0,
            expected,
            deadline_ms,
        });
        Ok(())
    }
    fn poll(&mut self, now_ms: u64) -> Poll<Result<Response, Error>> {
        let Some(txn) = self.transaction.as_mut() else {
            return Poll::Ready(Err(Error::InvalidData));
        };
        if now_ms >= txn.deadline_ms {
            return self.fail(Error::Timeout);
        }
        // SAFETY: only the main loop accesses the emulated auxiliary UART.
        unsafe {
            for _ in 0..8 {
                if txn.tx_pos == txn.tx_len
                    || core::ptr::read_volatile(AUX_LSR as *const u32) & (1 << 5) == 0
                {
                    break;
                }
                core::ptr::write_volatile(AUX_IO as *mut u32, u32::from(txn.tx[txn.tx_pos]));
                txn.tx_pos += 1;
            }
            if txn.tx_pos == txn.tx_len {
                for _ in 0..8 {
                    if txn.rx_len == txn.expected
                        || core::ptr::read_volatile(AUX_LSR as *const u32) & 1 == 0
                    {
                        break;
                    }
                    let byte = core::ptr::read_volatile(AUX_IO as *const u32) as u8;
                    if txn.rx_len == 0 && byte != 0 {
                        return self.fail(if byte == 1 {
                            Error::Remote
                        } else {
                            Error::InvalidData
                        });
                    }
                    txn.rx[txn.rx_len] = byte;
                    txn.rx_len += 1;
                }
            }
        }
        if txn.rx_len != txn.expected {
            return Poll::Pending;
        }
        let response = if txn.expected == 1 {
            Response::Done
        } else {
            let mut data = [0; RECORD_SIZE];
            data.copy_from_slice(&txn.rx[1..]);
            Response::Read(data)
        };
        self.transaction = None;
        Poll::Ready(Ok(response))
    }
}
