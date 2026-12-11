//! Desktop policy for retrying failed trip checkpoints without losing resets.
use axia_telemetry::trip::{
    storage::{Checkpoint, CheckpointWriter, Error, Slots},
    TripState,
};

pub struct Persistence<S> {
    slots: S,
    writer: CheckpointWriter,
    reset_pending: bool,
}

impl<S: Slots> Persistence<S> {
    pub fn new(slots: S, checkpoint: Option<Checkpoint>) -> Self {
        Self {
            slots,
            writer: CheckpointWriter::new(checkpoint),
            reset_pending: false,
        }
    }

    /// An unconfirmed reset must be replicated before any later snapshot.
    pub fn request_reset(&mut self) {
        self.reset_pending = true;
    }

    pub fn needs_attention(&self) -> bool {
        self.reset_pending || self.writer.is_uncertain()
    }

    pub fn checkpoint(&mut self, state: TripState) -> Result<(), Error<S::Error>> {
        if self.reset_pending {
            self.writer.commit_reset(&mut self.slots)?;
            self.reset_pending = false;
        }
        self.writer.commit(&mut self.slots, state)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axia_telemetry::trip::{storage, Trip};
    use axia_telemetry::Reading;

    struct Memory {
        records: [[u8; storage::RECORD_SIZE]; 2],
        writes: usize,
        fail_write: Option<usize>,
    }
    impl Memory {
        fn new() -> Self {
            Self {
                records: [[0xff; storage::RECORD_SIZE]; 2],
                writes: 0,
                fail_write: None,
            }
        }
    }
    impl Slots for Memory {
        type Error = ();
        fn read(&mut self, slot: usize, data: &mut [u8; storage::RECORD_SIZE]) -> Result<(), ()> {
            *data = self.records[slot];
            Ok(())
        }
        fn write(&mut self, slot: usize, data: &[u8; storage::RECORD_SIZE]) -> Result<(), ()> {
            self.writes += 1;
            if self.fail_write == Some(self.writes) {
                self.records[slot][..12].copy_from_slice(&data[..12]);
                return Err(());
            }
            self.records[slot] = *data;
            Ok(())
        }
        fn sync(&mut self) -> Result<(), ()> {
            Ok(())
        }
    }

    #[test]
    fn interrupted_reset_is_replicated_before_a_newer_trip() {
        let mut slots = Memory::new();
        let mut trip = Trip::new(60_000);
        trip.observe(0, Reading::valid(60)).unwrap();
        trip.observe(60_000, Reading::valid(60)).unwrap();
        storage::save(&mut slots, trip.snapshot()).unwrap();
        storage::save(&mut slots, trip.snapshot()).unwrap();
        let checkpoint = storage::load(&mut slots).unwrap();
        let mut persistence = Persistence::new(slots, checkpoint);
        persistence.request_reset();
        persistence.slots.fail_write = Some(4); // second reset write
        trip.reset();
        assert_eq!(persistence.checkpoint(trip.snapshot()), Err(Error::Io(())));
        assert!(persistence.reset_pending);

        trip.observe(100_000, Reading::valid(60)).unwrap();
        trip.observe(160_000, Reading::valid(60)).unwrap();
        let newer = trip.snapshot();
        persistence.slots.fail_write = None;
        persistence.checkpoint(newer).unwrap();
        assert!(!persistence.reset_pending);
        assert_eq!(
            storage::load(&mut persistence.slots)
                .unwrap()
                .unwrap()
                .state,
            newer
        );
        // Whichever slot is damaged, no pre-reset trip may be restored.
        for broken in 0..2 {
            let mut copy = Memory::new();
            copy.records = persistence.slots.records;
            copy.records[broken][0] ^= 1;
            let recovered = storage::load(&mut copy).unwrap().unwrap().state;
            assert!(recovered == TripState::default() || recovered == newer);
        }
    }

    #[test]
    fn failed_snapshot_after_confirmed_reset_does_not_repeat_reset() {
        let mut slots = Memory::new();
        let mut trip = Trip::new(60_000);
        trip.observe(0, Reading::valid(60)).unwrap();
        trip.observe(60_000, Reading::valid(60)).unwrap();
        storage::save(&mut slots, trip.snapshot()).unwrap();
        storage::save(&mut slots, trip.snapshot()).unwrap();
        let checkpoint = storage::load(&mut slots).unwrap();
        let mut persistence = Persistence::new(slots, checkpoint);
        persistence.request_reset();
        trip.reset();
        trip.observe(100_000, Reading::valid(60)).unwrap();
        trip.observe(160_000, Reading::valid(60)).unwrap();
        persistence.slots.fail_write = Some(5); // both reset writes succeeded
        assert_eq!(persistence.checkpoint(trip.snapshot()), Err(Error::Io(())));
        assert!(!persistence.reset_pending);
        persistence.slots.fail_write = None;
        persistence.checkpoint(trip.snapshot()).unwrap();
        assert_eq!(persistence.slots.writes, 6);
        assert_eq!(
            storage::load(&mut persistence.slots)
                .unwrap()
                .unwrap()
                .state,
            trip.snapshot()
        );
    }

    #[test]
    fn storage_failure_and_recovery_change_display_without_a_new_sample() {
        use axia_hal::{Input, Platform};
        use axia_kernel::Kernel;
        use axia_render::{Framebuffer, PixelFormat, Rect};
        use axia_telemetry::{Sample, Status, Telemetry};

        struct Display {
            pixels: [u8; 480 * 190 * 2],
            sample: Option<Sample>,
        }
        impl Platform for Display {
            type PresentError = ();
            fn poll_input(&mut self) -> Option<Input> {
                None
            }
            fn take_telemetry(&mut self) -> Option<Sample> {
                self.sample.take()
            }
            fn monotonic_ms(&mut self) -> Option<u64> {
                Some(0)
            }
            fn framebuffer(&mut self) -> Framebuffer<'_> {
                Framebuffer::new(&mut self.pixels, 480, 190, 960, PixelFormat::Rgb565).unwrap()
            }
            fn present(&mut self) -> Result<(), ()> {
                Ok(())
            }
        }
        let mut slots = Memory::new();
        let state = Trip::new(60_000).snapshot();
        storage::save(&mut slots, state).unwrap();
        storage::save(&mut slots, state).unwrap();
        let checkpoint = storage::load(&mut slots).unwrap();
        let mut persistence = Persistence::new(slots, checkpoint);
        let mut display = Display {
            pixels: [0; 480 * 190 * 2],
            sample: Some(Sample::uniform(
                Telemetry {
                    status: Status::Normal,
                    ..Telemetry::default()
                },
                Some(0),
            )),
        };
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 190));
        kernel.run_once(&mut display).unwrap();
        let normal = display.pixels;
        persistence.request_reset();
        persistence.slots.fail_write = Some(3);
        assert!(persistence.checkpoint(state).is_err());
        kernel.set_local_warning(persistence.needs_attention());
        assert!(kernel.run_once(&mut display).unwrap().rendered);
        assert_ne!(display.pixels, normal);
        persistence.slots.fail_write = None;
        persistence.checkpoint(state).unwrap();
        kernel.set_local_warning(persistence.needs_attention());
        assert!(kernel.run_once(&mut display).unwrap().rendered);
        assert_eq!(display.pixels, normal);
    }
}
