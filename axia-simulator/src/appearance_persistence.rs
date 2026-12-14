//! Desktop scheduling for the hardware-independent appearance journal.
use axia_ui::{
    appearance_store::{self, Checkpoint, CheckpointWriter, Slots},
    Appearance,
};

pub struct AppearancePersistence<S> {
    slots: S,
    writer: CheckpointWriter,
}
impl<S: Slots> AppearancePersistence<S> {
    pub fn new(slots: S, checkpoint: Option<Checkpoint>) -> Self {
        Self {
            slots,
            writer: CheckpointWriter::new(checkpoint),
        }
    }
    pub fn checkpoint(
        &mut self,
        appearance: Appearance,
    ) -> Result<(), appearance_store::Error<S::Error>> {
        self.writer.commit(&mut self.slots, appearance).map(|_| ())
    }
    pub fn needs_attention(&self) -> bool {
        self.writer.is_uncertain()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axia_kernel::{timers::Timers, Kernel};
    use axia_render::Rect;
    use axia_ui::Theme;

    struct Memory([[u8; appearance_store::RECORD_SIZE]; 2]);
    impl Slots for Memory {
        type Error = ();
        fn read(
            &mut self,
            slot: usize,
            bytes: &mut [u8; appearance_store::RECORD_SIZE],
        ) -> Result<(), ()> {
            *bytes = self.0[slot];
            Ok(())
        }
        fn write(
            &mut self,
            slot: usize,
            bytes: &[u8; appearance_store::RECORD_SIZE],
        ) -> Result<(), ()> {
            self.0[slot] = *bytes;
            Ok(())
        }
        fn sync(&mut self) -> Result<(), ()> {
            Ok(())
        }
    }
    #[test]
    fn periodic_checkpoints_restore_user_choices_and_skip_unchanged_state() {
        let mut slots = Memory([[0xff; appearance_store::RECORD_SIZE]; 2]);
        let checkpoint = appearance_store::load(&mut slots).unwrap();
        let mut store = AppearancePersistence::new(slots, checkpoint);
        let mut timers = Timers::<1>::new();
        timers.arm(0, 10_000, Some(10_000)).unwrap();
        let mut kernel = Kernel::new(Rect::new(0, 0, 80, 50));
        kernel.set_appearance(Appearance {
            theme: Theme::Night,
            high_contrast: true,
        });
        assert!(timers.poll(9_999).unwrap().is_none());
        for now in [10_000, 20_000, 30_000] {
            assert!(timers.poll(now).unwrap().is_some());
            store.checkpoint(kernel.appearance()).unwrap();
        }
        assert!(!store.needs_attention());
        let loaded = appearance_store::load(&mut store.slots).unwrap().unwrap();
        assert_eq!(loaded.generation, 2);
        assert_eq!(
            loaded.appearance,
            Appearance {
                theme: Theme::Night,
                high_contrast: true
            }
        );
        let mut restarted = Kernel::new(Rect::new(0, 0, 80, 50));
        restarted.set_appearance(loaded.appearance);
        assert_eq!(restarted.appearance(), kernel.appearance());
    }
}
