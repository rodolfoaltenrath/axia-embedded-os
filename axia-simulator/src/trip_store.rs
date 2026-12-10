//! Opt-in desktop checkpoint backend. It is not a physical-device driver.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use axia_telemetry::trip::storage::{Slots, RECORD_SIZE};

pub struct FileSlots {
    directory: PathBuf,
    pending: Option<File>,
}

impl FileSlots {
    pub fn open(directory: &Path) -> io::Result<Self> {
        fs::create_dir_all(directory)?;
        Ok(Self {
            directory: directory.to_owned(),
            pending: None,
        })
    }

    fn path(&self, slot: usize) -> io::Result<PathBuf> {
        match slot {
            0 => Ok(self.directory.join("trip-0.axtr")),
            1 => Ok(self.directory.join("trip-1.axtr")),
            _ => Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid slot")),
        }
    }
}

impl Slots for FileSlots {
    type Error = io::Error;

    fn read(&mut self, slot: usize, data: &mut [u8; RECORD_SIZE]) -> io::Result<()> {
        let mut file = match File::open(self.path(slot)?) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                *data = [0xff; RECORD_SIZE];
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        // A present but truncated file is corrupt, not a new empty slot.
        let mut bytes = [0; RECORD_SIZE + 1];
        let mut count = 0;
        while count < bytes.len() {
            let n = file.read(&mut bytes[count..])?;
            if n == 0 {
                break;
            }
            count += n;
        }
        if count == RECORD_SIZE {
            data.copy_from_slice(&bytes[..RECORD_SIZE]);
        } else {
            *data = [0; RECORD_SIZE];
        }
        Ok(())
    }

    fn write(&mut self, slot: usize, data: &[u8; RECORD_SIZE]) -> io::Result<()> {
        self.pending = None;
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(self.path(slot)?)?;
        file.write_all(data)?;
        self.pending = Some(file);
        Ok(())
    }

    fn sync(&mut self) -> io::Result<()> {
        let file = self
            .pending
            .take()
            .ok_or_else(|| io::Error::other("no pending checkpoint"))?;
        file.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axia_telemetry::trip::{storage, ResumePolicy, Trip};
    use axia_telemetry::{Quality, Reading};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct TestDirectory(PathBuf);
    impl TestDirectory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "axia-trip-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TestDirectory {
        fn drop(&mut self) {
            for name in ["trip-0.axtr", "trip-1.axtr"] {
                let _ = fs::remove_file(self.0.join(name));
            }
            let _ = fs::remove_dir(&self.0);
        }
    }

    #[test]
    fn filesystem_checkpoints_survive_reopening_and_reset() {
        let directory = TestDirectory::new();
        let mut store = FileSlots::open(&directory.0).unwrap();
        assert!(storage::load(&mut store).unwrap().is_none());
        let mut trip = Trip::new(60_000);
        trip.observe(0, Reading::valid(60)).unwrap();
        trip.observe(60_000, Reading::valid(60)).unwrap();
        storage::save(&mut store, trip.snapshot()).unwrap();
        drop(store);
        let mut store = FileSlots::open(&directory.0).unwrap();
        let checkpoint = storage::load(&mut store).unwrap().unwrap();
        let mut trip = Trip::restore(checkpoint.state, 60_000, ResumePolicy::Unknown).unwrap();
        assert_eq!(trip.snapshot().distance_mm, 1_000_000);
        assert_eq!(trip.metrics().distance_tenths.quality, Quality::Stale);
        assert_eq!(trip.metrics().elapsed_seconds.quality, Quality::Stale);
        trip.reset();
        storage::save(&mut store, trip.snapshot()).unwrap();
        drop(store);
        let mut reopened = FileSlots::open(&directory.0).unwrap();
        assert_eq!(
            storage::load(&mut reopened).unwrap().unwrap().state,
            trip.snapshot()
        );
    }

    #[test]
    fn truncated_file_is_reported_and_not_treated_as_empty() {
        let directory = TestDirectory::new();
        fs::write(directory.0.join("trip-0.axtr"), []).unwrap();
        let mut store = FileSlots::open(&directory.0).unwrap();
        assert!(matches!(
            storage::load(&mut store),
            Err(storage::Error::Corrupt)
        ));
        assert!(matches!(
            storage::save(&mut store, Trip::new(1000).snapshot()),
            Err(storage::Error::Corrupt)
        ));
        assert_eq!(
            fs::metadata(directory.0.join("trip-0.axtr")).unwrap().len(),
            0
        );
    }
}
