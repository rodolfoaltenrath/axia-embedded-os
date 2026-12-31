//! Connect bounded NMEA framing to conservative timestamped speed updates.
//!
//! The platform must timestamp byte receipt, establish measurement time
//! independently, report all detected loss and coordinate its clock epoch.
//! This type neither reads a UART nor detects unreported loss or stale fixes.
use super::{Receiver, ReceiverEvent, ReceiverFault};
use crate::{aggregate::Timed, Reading};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    ObservationUnavailable,
    ObservationWentBackwards,
    ReceiptUnavailable,
    ReceiptAfterObservation,
    Receiver(ReceiverFault),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Output {
    /// The original event remains available for diagnostics and policy.
    pub event: ReceiverEvent,
    /// `None` means unrelated sentence; it must not refresh speed.
    pub update: Option<Timed<Reading<u16>>>,
}

/// A single stream in one monotonic epoch. Every error latches until replaced;
/// callers must invalidate affected sources and coordinate other clock users.
pub struct SpeedStream {
    receiver: Receiver,
    last_observed: Option<u64>,
    fault: Option<Error>,
}
impl SpeedStream {
    pub fn new(frame_timeout_ms: u64) -> Option<Self> {
        Some(Self {
            receiver: Receiver::new(frame_timeout_ms)?,
            last_observed: None,
            fault: None,
        })
    }

    fn fail<T>(&mut self, error: Error) -> Result<T, Error> {
        self.fault = Some(error);
        Err(error)
    }
    fn observe(&mut self, now: Option<u64>) -> Result<u64, Error> {
        if let Some(error) = self.fault {
            return Err(error);
        }
        let Some(now) = now else {
            return self.fail(Error::ObservationUnavailable);
        };
        if self.last_observed.is_some_and(|last| now < last) {
            return self.fail(Error::ObservationWentBackwards);
        }
        self.last_observed = Some(now);
        Ok(now)
    }
    fn receiver_error<T>(&mut self, result: Result<T, ReceiverFault>) -> Result<T, Error> {
        match result {
            Ok(value) => Ok(value),
            Err(error) => self.fail(Error::Receiver(error)),
        }
    }
    fn output(event: ReceiverEvent, measured_at_ms: Option<u64>, now: u64) -> Output {
        Output {
            event,
            update: event.speed_update(measured_at_ms, now),
        }
    }

    /// The frame deadline is in the same epoch as receipt timestamps. A fault
    /// is not an empty schedule. The platform must arrange its own wakeups.
    pub fn next_deadline(&self) -> Result<Option<u64>, Error> {
        if let Some(error) = self.fault {
            return Err(error);
        }
        self.receiver.next_deadline().map_err(Error::Receiver)
    }

    /// Feed a byte with its original receipt time and current processing time.
    /// `measured_at_ms` is relevant when this byte completes a speed sentence;
    /// missing or inconsistent measurement time produces an unavailable update.
    /// Buffering does not change the receipt time. The platform must deliver
    /// bytes in order and discard old-epoch input when replacing this object.
    pub fn push(
        &mut self,
        byte: u8,
        received_at_ms: Option<u64>,
        observed_at_ms: Option<u64>,
        measured_at_ms: Option<u64>,
    ) -> Result<Option<Output>, Error> {
        let now = self.observe(observed_at_ms)?;
        let Some(received) = received_at_ms else {
            return self.fail(Error::ReceiptUnavailable);
        };
        if received > now {
            return self.fail(Error::ReceiptAfterObservation);
        }
        let result = self.receiver.push(byte, Some(received));
        let event = self.receiver_error(result)?;
        Ok(event.map(|event| Self::output(event, measured_at_ms, now)))
    }

    /// Advance a frame timeout only after all bytes received through `now`
    /// have been drained in order. Synchronize the empty-queue check against
    /// producers; a delayed byte must not be processed after this watermark.
    pub fn expire(&mut self, now: Option<u64>) -> Result<Option<Output>, Error> {
        let now = self.observe(now)?;
        let result = self.receiver.expire(Some(now));
        let event = self.receiver_error(result)?;
        Ok(event.map(|event| Self::output(event, None, now)))
    }

    /// Report detected stream loss after discarding queued bytes. The loss
    /// invalidates speed even when no frame is in progress. Advancing the
    /// receipt watermark prevents later processing of earlier queued bytes;
    /// timestamps equal at millisecond resolution remain indistinguishable.
    pub fn input_lost(&mut self, now: Option<u64>) -> Result<Output, Error> {
        let event = self.receiver.input_lost();
        let now = self.observe(now)?;
        let result = self.receiver.expire(Some(now));
        self.receiver_error(result)?;
        Ok(Self::output(event, None, now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        aggregate::{Timed, Update},
        sources::{SourceTimeouts, Sources},
        trip::Trip,
        Quality,
    };

    const VALID: &[u8] =
        b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
    const OTHER: &[u8] = b"$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n";
    fn send(
        stream: &mut SpeedStream,
        bytes: &[u8],
        received: u64,
        observed: u64,
        measured: Option<u64>,
    ) -> Output {
        let mut event = None;
        for &byte in bytes {
            if let Some(output) = stream
                .push(byte, Some(received), Some(observed), measured)
                .unwrap()
            {
                assert!(event.replace(output).is_none());
            }
        }
        event.unwrap()
    }
    #[test]
    fn buffered_receipt_and_independent_measurement_reach_source_without_refresh() {
        let mut stream = SpeedStream::new(500).unwrap();
        let first = send(&mut stream, VALID, 100, 300, Some(90));
        assert_eq!(
            first.update,
            Some(Timed {
                value: Reading::valid(41),
                captured_at_ms: 90
            })
        );
        assert!(matches!(
            first.event,
            ReceiverEvent::Speed {
                first_byte_ms: 100,
                last_byte_ms: 100,
                ..
            }
        ));
        let mut sources = Sources::new(SourceTimeouts::uniform([1_000]));
        sources
            .observe(
                0,
                Update {
                    speed: first.update,
                    ..Update::default()
                },
                Some(300),
            )
            .unwrap();
        let other = send(&mut stream, OTHER, 200, 400, None);
        assert_eq!(other.event, ReceiverEvent::Other);
        assert_eq!(other.update, None);
        sources
            .observe(
                0,
                Update {
                    speed: other.update,
                    ..Update::default()
                },
                Some(400),
            )
            .unwrap();
        let snapshot = sources.evaluate(Some(400));
        assert_eq!(snapshot.sample.data.speed, Reading::valid(41));
        assert_eq!(snapshot.sample.captured_at_ms.speed, Some(90));
        assert_eq!(snapshot.speed_deadline_ms, Some(1_090));
    }
    #[test]
    fn timeout_loss_and_bad_measurement_invalidate_and_keep_trip_gap() {
        let mut stream = SpeedStream::new(100).unwrap();
        let mut sources = Sources::new(SourceTimeouts::uniform([1_000]));
        let mut trip = Trip::new(1_000);
        let good = send(&mut stream, VALID, 100, 110, Some(90));
        sources
            .observe(
                0,
                Update {
                    speed: good.update,
                    ..Update::default()
                },
                Some(110),
            )
            .unwrap();
        let snapshot = sources.evaluate(Some(110));
        trip.observe_until(110, snapshot.sample.data.speed, snapshot.speed_deadline_ms)
            .unwrap();
        assert_eq!(stream.push(b'$', Some(120), Some(120), None), Ok(None));
        assert_eq!(stream.next_deadline(), Ok(Some(220)));
        let expired = stream.expire(Some(220)).unwrap().unwrap();
        assert_eq!(expired.event, ReceiverEvent::FrameTimeout);
        assert_eq!(
            expired.update,
            Some(Timed {
                value: Reading::unavailable(0),
                captured_at_ms: 220
            })
        );
        sources
            .observe(
                0,
                Update {
                    speed: expired.update,
                    ..Update::default()
                },
                Some(220),
            )
            .unwrap();
        let snapshot = sources.evaluate(Some(220));
        trip.observe_until(220, snapshot.sample.data.speed, snapshot.speed_deadline_ms)
            .unwrap();
        assert_eq!(snapshot.sample.data.speed.quality, Quality::Unavailable);
        assert_eq!(trip.metrics().distance_tenths.quality, Quality::Stale);
        let bad_time = send(&mut stream, VALID, 230, 240, Some(231));
        assert_eq!(bad_time.update.unwrap().value.quality, Quality::Unavailable);
        sources
            .observe(
                0,
                Update {
                    speed: bad_time.update,
                    ..Update::default()
                },
                Some(240),
            )
            .unwrap();
        let snapshot = sources.evaluate(Some(240));
        trip.observe_until(240, snapshot.sample.data.speed, snapshot.speed_deadline_ms)
            .unwrap();
        assert_eq!(snapshot.sample.data.speed.quality, Quality::Unavailable);
        let recovered = send(&mut stream, VALID, 250, 260, Some(245));
        sources
            .observe(
                0,
                Update {
                    speed: recovered.update,
                    ..Update::default()
                },
                Some(260),
            )
            .unwrap();
        let snapshot = sources.evaluate(Some(260));
        trip.observe_until(260, snapshot.sample.data.speed, snapshot.speed_deadline_ms)
            .unwrap();
        assert_eq!(snapshot.sample.data.speed, Reading::valid(41));
        assert_eq!(trip.snapshot().distance_mm, 0);
        let lost = stream.input_lost(Some(270)).unwrap();
        assert_eq!(lost.event, ReceiverEvent::InputLost);
        assert_eq!(lost.update.unwrap().captured_at_ms, 270);
        assert_eq!(lost.update.unwrap().value.quality, Quality::Unavailable);
    }
    #[test]
    fn clock_faults_are_retained_and_watermarks_refuse_older_bytes() {
        assert!(SpeedStream::new(0).is_none());
        let mut no_clock = SpeedStream::new(10).unwrap();
        assert_eq!(
            no_clock.push(b'$', Some(0), None, None),
            Err(Error::ObservationUnavailable)
        );
        assert_eq!(no_clock.next_deadline(), Err(Error::ObservationUnavailable));
        assert_eq!(no_clock.expire(Some(1)), Err(Error::ObservationUnavailable));
        let mut future = SpeedStream::new(10).unwrap();
        assert_eq!(
            future.push(b'$', Some(2), Some(1), None),
            Err(Error::ReceiptAfterObservation)
        );
        assert_eq!(
            future.input_lost(Some(3)),
            Err(Error::ReceiptAfterObservation)
        );
        let mut missing = SpeedStream::new(10).unwrap();
        assert_eq!(
            missing.push(b'$', None, Some(1), None),
            Err(Error::ReceiptUnavailable)
        );
        assert_eq!(missing.next_deadline(), Err(Error::ReceiptUnavailable));
        let mut backward = SpeedStream::new(10).unwrap();
        assert_eq!(backward.push(b'$', Some(1), Some(5), None), Ok(None));
        assert_eq!(
            backward.expire(Some(4)),
            Err(Error::ObservationWentBackwards)
        );
        let mut lost = SpeedStream::new(10).unwrap();
        lost.push(b'$', Some(10), Some(10), None).unwrap();
        lost.input_lost(Some(20)).unwrap();
        assert_eq!(
            lost.push(b'$', Some(19), Some(21), None),
            Err(Error::Receiver(ReceiverFault::ClockWentBackwards))
        );
        assert_eq!(
            lost.next_deadline(),
            Err(Error::Receiver(ReceiverFault::ClockWentBackwards))
        );
        let mut overflow = SpeedStream::new(10).unwrap();
        assert_eq!(
            overflow.push(b'$', Some(u64::MAX), Some(u64::MAX), None),
            Err(Error::Receiver(ReceiverFault::DeadlineOverflow))
        );
    }
    #[test]
    fn byte_at_timeout_can_start_a_new_sentence_without_losing_the_timeout() {
        let mut stream = SpeedStream::new(10).unwrap();
        stream.push(b'$', Some(1), Some(1), None).unwrap();
        let result = stream
            .push(b'$', Some(11), Some(11), None)
            .unwrap()
            .unwrap();
        assert_eq!(result.event, ReceiverEvent::FrameTimeout);
        assert_eq!(result.update.unwrap().value.quality, Quality::Unavailable);
        assert_eq!(stream.next_deadline(), Ok(Some(21)));
        let mut output = None;
        for &byte in &VALID[1..] {
            if let Some(event) = stream.push(byte, Some(12), Some(12), Some(11)).unwrap() {
                output = Some(event);
            }
        }
        assert_eq!(output.unwrap().update.unwrap().value, Reading::valid(41));
    }
}
