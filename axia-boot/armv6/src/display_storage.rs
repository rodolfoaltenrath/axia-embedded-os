//! QEMU-only checkpoint RPC on the emulated auxiliary UART.
//! The host must acknowledge sync only after synchronizing all preceding writes.
use axia_telemetry::trip::storage::{
    cooperative::{AsyncSlots, Request, Response},
    RECORD_SIZE,
};
use core::task::Poll;

const AUX_IO: usize = 0x2021_5040;
const AUX_LSR: usize = 0x2021_5054;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Timeout,
    Remote,
    InvalidData,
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
    fn is_synchronized(&self) -> bool {
        !self.desynchronized && self.transaction.is_none()
    }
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
