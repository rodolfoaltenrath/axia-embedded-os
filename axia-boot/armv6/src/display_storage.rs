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
}

/// The guest never waits for a response in this backend. QEMU's auxiliary UART
/// implementation may still block inside an individual host-side TX write.
/// `TimedSlots` owns the operation deadline and must wrap this transport.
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
        if matches!(error, Error::InvalidData) {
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
    fn begin(&mut self, request: Request, _now_ms: u64) -> Result<(), Error> {
        if self.desynchronized || self.transaction.is_some() {
            return Err(Error::InvalidData);
        }
        let mut tx = [0; RECORD_SIZE + 2];
        let (tx_len, expected) = match request {
            Request::Read(slot)
                if slot
                    < if cfg!(feature = "qemu-display-appearance") {
                        4
                    } else {
                        2
                    } =>
            {
                tx[0] = b'R';
                tx[1] = slot as u8;
                (2, RECORD_SIZE + 1)
            }
            Request::Write(slot, data)
                if slot
                    < if cfg!(feature = "qemu-display-appearance") {
                        4
                    } else {
                        2
                    } =>
            {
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
        self.transaction = Some(Transaction {
            tx,
            tx_len,
            tx_pos: 0,
            rx: [0; RECORD_SIZE + 1],
            rx_len: 0,
            expected,
        });
        Ok(())
    }
    fn poll(&mut self, _now_ms: u64) -> Poll<Result<Response, Error>> {
        let Some(txn) = self.transaction.as_mut() else {
            return Poll::Ready(Err(Error::InvalidData));
        };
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

/// Appearance uses distinct slots on the same single-request QEMU transport.
/// The caller must hold exclusive ownership throughout an entire journal
/// operation, including the gaps between individual backend requests.
#[cfg(feature = "qemu-display-appearance")]
pub struct AppearanceSlots<'a> {
    pub shared: &'a mut axia_telemetry::trip::storage::cooperative::TimedSlots<AsyncHostSlots>,
    pub now: u64,
}

#[cfg(feature = "qemu-display-appearance")]
impl axia_ui::appearance_store::cooperative::AsyncSlots for AppearanceSlots<'_> {
    type Error = axia_telemetry::trip::storage::cooperative::TimedError<Error>;
    fn is_synchronized(&self) -> bool {
        self.shared.is_synchronized()
    }
    fn begin(
        &mut self,
        request: axia_ui::appearance_store::cooperative::Request,
    ) -> Result<(), Self::Error> {
        use axia_ui::appearance_store::cooperative::Request as AppearanceRequest;
        let request = match request {
            AppearanceRequest::Read(slot) if slot < 2 => Request::Read(slot + 2),
            AppearanceRequest::Write(slot, bytes) if slot < 2 => Request::Write(slot + 2, bytes),
            AppearanceRequest::Sync => Request::Sync,
            _ => return Err(axia_telemetry::trip::storage::cooperative::TimedError::Protocol),
        };
        self.shared.begin(request, self.now)
    }
    fn poll(
        &mut self,
    ) -> Poll<Result<axia_ui::appearance_store::cooperative::Response, Self::Error>> {
        use axia_ui::appearance_store::cooperative::Response as AppearanceResponse;
        self.shared.poll(self.now).map(|result| {
            result.map(|response| match response {
                Response::Read(bytes) => AppearanceResponse::Read(bytes),
                Response::Done => AppearanceResponse::Done,
            })
        })
    }
}
