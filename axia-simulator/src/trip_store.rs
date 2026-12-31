//! Opt-in desktop checkpoint backend. It is not a physical-device driver.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use axia_telemetry::trip::storage::{Slots, RECORD_SIZE};

pub struct FileSlots {
    directory: PathBuf,
    kind: StoreKind,
    // Keep the OS lock alive until the backend is dropped. The lock file is
    // deliberately retained on disk so it cannot be replaced between users.
    lock: File,
    pending: Option<File>,
    // Failed writes/syncs may have modified either slot. A later successful
    // sync must cover every write since the last confirmed sync.
    dirty: [bool; 2],
    // Retain the actual dirty objects so a replaced path cannot be mistaken
    // for the file whose writes need synchronizing (or reuse its inode).
    dirty_files: [Option<File>; 2],
}

#[derive(Clone, Copy)]
enum StoreKind {
    Trip,
    Appearance,
    Fault,
}

impl FileSlots {
    pub fn open(directory: &Path) -> io::Result<Self> {
        Self::open_kind(directory, StoreKind::Trip)
    }

    pub fn open_appearance(directory: &Path) -> io::Result<Self> {
        Self::open_kind(directory, StoreKind::Appearance)
    }

    /// Flush existing files before the journal is read. A previous process may
    /// have failed after writing but before confirming its sync; reopening and
    /// merely reading page cache would not establish a durable view.
    pub fn open_fault(directory: &Path) -> io::Result<Self> {
        let slots = Self::open_kind(directory, StoreKind::Fault)?;
        for slot in 0..2 {
            let path = slots.path(slot)?;
            Self::validate_slot(&path)?;
            match Self::open_checked(&path, true, false) {
                Ok(file) => file.sync_all()?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        #[cfg(unix)]
        File::open(directory)?.sync_all()?;
        Ok(slots)
    }

    fn open_kind(directory: &Path, kind: StoreKind) -> io::Result<Self> {
        fs::create_dir_all(directory)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join(match kind {
                StoreKind::Trip => "trip.lock",
                StoreKind::Appearance => "appearance.lock",
                StoreKind::Fault => "fault.lock",
            }))?;
        lock.try_lock().map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => io::Error::new(
                io::ErrorKind::WouldBlock,
                "armazenamento já está em uso por outra instância",
            ),
            std::fs::TryLockError::Error(error) => error,
        })?;
        Ok(Self {
            directory: directory.to_owned(),
            kind,
            lock,
            pending: None,
            dirty: [false; 2],
            dirty_files: [None, None],
        })
    }

    fn path(&self, slot: usize) -> io::Result<PathBuf> {
        match (self.kind, slot) {
            (StoreKind::Trip, 0) => Ok(self.directory.join("trip-0.axtr")),
            (StoreKind::Trip, 1) => Ok(self.directory.join("trip-1.axtr")),
            (StoreKind::Appearance, 0) => Ok(self.directory.join("appearance-0.axap")),
            (StoreKind::Appearance, 1) => Ok(self.directory.join("appearance-1.axap")),
            (StoreKind::Fault, 0) => Ok(self.directory.join("fault-0.axfj")),
            (StoreKind::Fault, 1) => Ok(self.directory.join("fault-1.axfj")),
            _ => Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid slot")),
        }
    }

    /// Reject links and non-regular files before reading or truncating a slot.
    /// The store directory is still required to be exclusively controlled by
    /// cooperating processes; metadata checks are not atomic against an
    /// external process changing paths concurrently.
    fn validate_slot(path: &Path) -> io::Result<()> {
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        if !metadata.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "checkpoint slot is not a regular file",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if metadata.nlink() != 1 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "checkpoint slot has multiple hard links",
                ));
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{
                GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
            };
            let file = File::open(path)?;
            let mut information = BY_HANDLE_FILE_INFORMATION::default();
            // SAFETY: `file` owns a live Windows handle, and `information`
            // points to writable storage for the complete output structure.
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if information.nNumberOfLinks != 1 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "checkpoint slot has multiple hard links or an unknown link count",
                ));
            }
        }
        Ok(())
    }

    /// Check the opened object before reading, truncating or syncing it. On
    /// Unix NOFOLLOW protects the last path component and NONBLOCK prevents a
    /// FIFO substituted during opening from blocking the caller. On Windows a
    /// reparse point in the last component is opened itself and then rejected.
    fn open_checked(path: &Path, write: bool, create: bool) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.read(!write).write(write).create(create);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = options.open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "checkpoint slot is not a regular file",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if metadata.nlink() != 1 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "checkpoint slot has multiple hard links",
                ));
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{
                GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
                FILE_ATTRIBUTE_REPARSE_POINT,
            };
            if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "checkpoint slot is a reparse point",
                ));
            }
            let mut information = BY_HANDLE_FILE_INFORMATION::default();
            // SAFETY: the owned file handle and output buffer remain valid.
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if information.nNumberOfLinks != 1 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "checkpoint slot has multiple hard links or an unknown link count",
                ));
            }
        }
        Ok(file)
    }

    fn same_file(left: &File, right: &File) -> io::Result<bool> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let left = left.metadata()?;
            let right = right.metadata()?;
            Ok(left.dev() == right.dev() && left.ino() == right.ino())
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{
                GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
            };
            let identity = |file: &File| -> io::Result<(u32, u32, u32)> {
                let mut information = BY_HANDLE_FILE_INFORMATION::default();
                // SAFETY: the owned file handle and output buffer remain valid.
                if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) }
                    == 0
                {
                    return Err(io::Error::last_os_error());
                }
                if information.nFileIndexHigh == 0 && information.nFileIndexLow == 0 {
                    return Err(io::Error::other("checkpoint file identity unavailable"));
                }
                Ok((
                    information.dwVolumeSerialNumber,
                    information.nFileIndexHigh,
                    information.nFileIndexLow,
                ))
            };
            Ok(identity(left)? == identity(right)?)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (left, right);
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "checkpoint file identity unavailable",
            ))
        }
    }

    fn ensure_same_file(expected: &File, actual: &File) -> io::Result<()> {
        if !Self::same_file(expected, actual)? {
            return Err(io::Error::other(
                "checkpoint slot replaced before synchronization",
            ));
        }
        Ok(())
    }
}

impl axia_ui::appearance_store::Slots for FileSlots {
    type Error = io::Error;
    fn read(
        &mut self,
        slot: usize,
        data: &mut [u8; axia_ui::appearance_store::RECORD_SIZE],
    ) -> io::Result<()> {
        <Self as Slots>::read(self, slot, data)
    }
    fn write(
        &mut self,
        slot: usize,
        data: &[u8; axia_ui::appearance_store::RECORD_SIZE],
    ) -> io::Result<()> {
        <Self as Slots>::write(self, slot, data)
    }
    fn sync(&mut self) -> io::Result<()> {
        <Self as Slots>::sync(self)
    }
}

impl Drop for FileSlots {
    fn drop(&mut self) {
        // A child created concurrently on Unix can briefly inherit the open
        // file description before exec closes it. Explicitly unlock so that
        // such an inherited descriptor does not prolong this backend's lock.
        // Closing the file still provides the fallback if unlocking fails.
        let _ = self.lock.unlock();
    }
}

impl FileSlots {
    fn read_slot(&mut self, slot: usize, data: &mut [u8]) -> io::Result<()> {
        let path = self.path(slot)?;
        Self::validate_slot(&path)?;
        let mut file = match Self::open_checked(&path, false, false) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                data.fill(0xff);
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        // A present but truncated file is corrupt, not a new empty slot.
        let mut bytes = vec![0; data.len() + 1];
        let mut count = 0;
        while count < bytes.len() {
            let n = file.read(&mut bytes[count..])?;
            if n == 0 {
                break;
            }
            count += n;
        }
        if count == data.len() && !bytes[..data.len()].iter().all(|&byte| byte == 0xff) {
            data.copy_from_slice(&bytes[..data.len()]);
        } else {
            // Only a missing file represents an empty slot on this backend.
            // A present erased-looking file is damaged evidence, not absence.
            data.fill(0);
        }
        Ok(())
    }

    fn write_slot(&mut self, slot: usize, data: &[u8]) -> io::Result<()> {
        self.pending = None;
        let path = self.path(slot)?;
        // Check both slots before truncation: aliases break the isolation
        // required by the checkpoint protocol even when targeting the other.
        Self::validate_slot(&self.path(1 - slot)?)?;
        Self::validate_slot(&path)?;
        // Never recreate an unsynchronized slot: its original object must
        // still occupy the path before any further write can be accepted.
        let mut file = Self::open_checked(&path, true, self.dirty_files[slot].is_none())?;
        if let Some(original) = &self.dirty_files[slot] {
            Self::ensure_same_file(original, &file)?;
        } else {
            self.dirty_files[slot] = Some(file.try_clone()?);
        }
        // Truncation or writing can modify the slot even when an error occurs.
        self.dirty[slot] = true;
        file.set_len(0)?;
        file.write_all(data)?;
        self.pending = Some(file);
        Ok(())
    }

    fn sync_slots(&mut self) -> io::Result<()> {
        let file = self
            .pending
            .take()
            .ok_or_else(|| io::Error::other("no pending checkpoint"))?;
        file.sync_all()?;
        for slot in 0..2 {
            if self.dirty[slot] {
                Self::validate_slot(&self.path(slot)?)?;
                let file = Self::open_checked(&self.path(slot)?, true, false)?;
                let original = self.dirty_files[slot]
                    .as_ref()
                    .ok_or_else(|| io::Error::other("missing dirty checkpoint handle"))?;
                Self::ensure_same_file(original, &file)?;
                file.sync_all()?;
            }
        }
        #[cfg(unix)]
        File::open(&self.directory)?.sync_all()?;
        self.dirty = [false; 2];
        self.dirty_files = [None, None];
        Ok(())
    }
}

impl Slots for FileSlots {
    type Error = io::Error;
    fn read(&mut self, slot: usize, data: &mut [u8; RECORD_SIZE]) -> io::Result<()> {
        self.read_slot(slot, data)
    }
    fn write(&mut self, slot: usize, data: &[u8; RECORD_SIZE]) -> io::Result<()> {
        self.write_slot(slot, data)
    }
    fn sync(&mut self) -> io::Result<()> {
        self.sync_slots()
    }
}

impl axia_kernel::fault_record::journal::Slots for FileSlots {
    type Error = io::Error;
    fn read(
        &mut self,
        slot: usize,
        data: &mut [u8; axia_kernel::fault_record::journal::RECORD_SIZE],
    ) -> io::Result<()> {
        self.read_slot(slot, data)
    }
    fn write(
        &mut self,
        slot: usize,
        data: &[u8; axia_kernel::fault_record::journal::RECORD_SIZE],
    ) -> io::Result<()> {
        self.write_slot(slot, data)
    }
    fn sync(&mut self) -> io::Result<()> {
        self.sync_slots()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axia_telemetry::trip::{storage, ResumePolicy, Trip};
    use axia_telemetry::{Quality, Reading};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn appearance_store_round_trips_and_is_independent_from_trip_slots() {
        use axia_ui::{appearance_store, Appearance, Theme};
        let directory = TestDirectory::new();
        let preference = Appearance {
            theme: Theme::Night,
            high_contrast: true,
        };
        {
            let mut trip = FileSlots::open(&directory.0).unwrap();
            let mut appearance = FileSlots::open_appearance(&directory.0).unwrap();
            assert!(storage::load(&mut trip).unwrap().is_none());
            assert!(appearance_store::load(&mut appearance).unwrap().is_none());
            appearance_store::save(&mut appearance, preference).unwrap();
            appearance_store::save(&mut appearance, preference).unwrap();
            assert!(storage::load(&mut trip).unwrap().is_none());
            assert!(FileSlots::open_appearance(&directory.0).is_err());
        }
        let mut appearance = FileSlots::open_appearance(&directory.0).unwrap();
        let loaded = appearance_store::load(&mut appearance).unwrap().unwrap();
        assert_eq!(loaded.appearance, preference);
        assert!(loaded.redundant);
        fs::write(directory.0.join("appearance-1.axap"), b"truncated").unwrap();
        let recovered = appearance_store::load(&mut appearance).unwrap().unwrap();
        assert!(recovered.recovered);
        assert_eq!(recovered.appearance, preference);
    }

    #[test]
    fn fault_store_is_locked_and_independent_from_other_stores() {
        use axia_kernel::fault_record::{journal, FaultRecord};
        let directory = TestDirectory::new();
        {
            let mut trip = FileSlots::open(&directory.0).unwrap();
            let mut appearance = FileSlots::open_appearance(&directory.0).unwrap();
            let mut fault = FileSlots::open_fault(&directory.0).unwrap();
            assert!(FileSlots::open_fault(&directory.0).is_err());
            let record = FaultRecord {
                code: 7,
                context: [1, 2, 3, 4],
            };
            journal::save(&mut fault, Some(record)).unwrap();
            journal::save(&mut fault, Some(record)).unwrap();
            assert!(storage::load(&mut trip).unwrap().is_none());
            assert!(axia_ui::appearance_store::load(&mut appearance)
                .unwrap()
                .is_none());
        }
        {
            let mut fault = FileSlots::open_fault(&directory.0).unwrap();
            assert_eq!(
                journal::load(&mut fault)
                    .unwrap()
                    .unwrap()
                    .record
                    .unwrap()
                    .code,
                7
            );
        }
    }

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
            for name in [
                "trip-0.axtr",
                "trip-1.axtr",
                "trip.lock",
                "appearance-0.axap",
                "appearance-1.axap",
                "appearance.lock",
                "fault-0.axfj",
                "fault-1.axfj",
                "fault.lock",
            ] {
                let _ = fs::remove_file(self.0.join(name));
            }
            let _ = fs::remove_dir(&self.0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn opened_slot_rejects_substituted_links_and_fifo_before_truncation() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::symlink;

        let directory = TestDirectory::new();
        let slot = directory.0.join("trip-0.axtr");
        let other = directory.0.join("trip-1.axtr");
        fs::write(&slot, b"original").unwrap();
        fs::write(&other, b"preserve").unwrap();

        // Simulate replacement after the path check but before opening.
        FileSlots::validate_slot(&slot).unwrap();
        fs::remove_file(&slot).unwrap();
        symlink(&other, &slot).unwrap();
        assert!(FileSlots::open_checked(&slot, true, true).is_err());
        assert!(FileSlots::open_checked(&slot, false, false).is_err());
        assert_eq!(fs::read(&other).unwrap(), b"preserve");

        fs::remove_file(&slot).unwrap();
        fs::hard_link(&other, &slot).unwrap();
        assert!(FileSlots::open_checked(&slot, true, true).is_err());
        assert_eq!(fs::read(&other).unwrap(), b"preserve");

        fs::remove_file(&slot).unwrap();
        let fifo = CString::new(slot.as_os_str().as_bytes()).unwrap();
        // SAFETY: fifo is a valid, NUL-terminated path in our test directory.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        assert!(FileSlots::open_checked(&slot, false, false).is_err());
        assert!(FileSlots::open_checked(&slot, true, true).is_err());
        assert_eq!(fs::read(&other).unwrap(), b"preserve");
    }

    #[cfg(windows)]
    #[test]
    fn opened_slot_rejects_substituted_symbolic_link_before_truncation() {
        use std::os::windows::fs::symlink_file;

        let directory = TestDirectory::new();
        let slot = directory.0.join("trip-0.axtr");
        let other = directory.0.join("trip-1.axtr");
        fs::write(&slot, b"original").unwrap();
        fs::write(&other, b"preserve").unwrap();

        // Simulate replacement after the path check but before opening.
        FileSlots::validate_slot(&slot).unwrap();
        fs::remove_file(&slot).unwrap();
        if let Err(error) = symlink_file(&other, &slot) {
            // Creating links needs Developer Mode or elevation. CI runners are
            // elevated, so the check is never skipped there.
            assert!(
                error.raw_os_error() == Some(1314) && std::env::var_os("CI").is_none(),
                "{error}"
            );
            eprintln!("sem privilégio para criar link simbólico; teste não executado");
            return;
        }
        for (write, create) in [(true, true), (true, false), (false, false)] {
            assert_eq!(
                FileSlots::open_checked(&slot, write, create)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
        }
        assert_eq!(fs::read(&other).unwrap(), b"preserve");

        // Opening a dangling link for writing must not create its target.
        fs::remove_file(&other).unwrap();
        assert!(FileSlots::open_checked(&slot, true, true).is_err());
        assert!(!other.exists());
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
    fn checkpoint_policy_tracks_restart_uncertainty_and_explicit_reset() {
        use axia_telemetry::trip::storage::{CheckpointWriter, Commit};
        let directory = TestDirectory::new();
        let mut store = FileSlots::open(&directory.0).unwrap();
        let mut writer = CheckpointWriter::new(storage::load(&mut store).unwrap());
        let mut trip = Trip::new(60_000);
        trip.observe(0, Reading::valid(60)).unwrap();
        trip.observe(60_000, Reading::valid(60)).unwrap();
        assert!(matches!(
            writer.commit(&mut store, trip.snapshot()),
            Ok(Commit::Saved(_))
        ));
        assert!(matches!(
            writer.commit(&mut store, trip.snapshot()),
            Ok(Commit::Saved(_))
        ));
        assert!(matches!(
            writer.commit(&mut store, trip.snapshot()),
            Ok(Commit::Unchanged)
        ));
        assert_eq!(storage::load(&mut store).unwrap().unwrap().generation, 2);
        drop(store);

        let mut store = FileSlots::open(&directory.0).unwrap();
        let checkpoint = storage::load(&mut store).unwrap().unwrap();
        let mut writer = CheckpointWriter::new(Some(checkpoint));
        trip = Trip::restore(checkpoint.state, 60_000, ResumePolicy::Unknown).unwrap();
        assert_eq!(trip.metrics().distance_tenths.quality, Quality::Stale);
        assert!(matches!(
            writer.commit(&mut store, trip.snapshot()),
            Ok(Commit::Saved(_))
        ));
        assert!(matches!(
            writer.commit(&mut store, trip.snapshot()),
            Ok(Commit::Unchanged)
        ));
        trip.reset();
        assert_eq!(
            writer
                .force_commit(&mut store, trip.snapshot())
                .unwrap()
                .generation,
            4
        );
        assert_eq!(
            writer
                .force_commit(&mut store, trip.snapshot())
                .unwrap()
                .generation,
            5
        );
        drop(store);
        let mut store = FileSlots::open(&directory.0).unwrap();
        assert_eq!(
            storage::load(&mut store).unwrap().unwrap().state,
            trip.snapshot()
        );
    }

    #[test]
    fn later_sync_covers_slots_left_dirty_by_an_earlier_failure() {
        let directory = TestDirectory::new();
        let mut store = FileSlots::open(&directory.0).unwrap();
        let bytes = [0x42; RECORD_SIZE];
        store.write(0, &bytes).unwrap();
        // Model a prior operation ending without a successful sync.
        drop(store.pending.take());
        let first = directory.0.join("trip-0.axtr");
        let backup = directory.0.join("original.axtr");
        store.write(1, &bytes).unwrap();
        fs::rename(&first, &backup).unwrap();
        fs::create_dir(&first).unwrap();
        // Syncing only the new slot would incorrectly succeed here.
        assert!(store.sync().is_err());
        assert_eq!(store.dirty, [true, true]);
        fs::remove_dir(&first).unwrap();
        fs::rename(&backup, &first).unwrap();
        store.write(1, &bytes).unwrap();
        store.sync().unwrap();
        assert_eq!(store.dirty, [false, false]);
    }

    #[test]
    fn replacement_of_dirty_regular_slot_cannot_be_confirmed_or_truncated() {
        let directory = TestDirectory::new();
        let mut store = FileSlots::open(&directory.0).unwrap();
        let first = directory.0.join("trip-0.axtr");
        let backup = directory.0.join("original.axtr");
        let bytes = [0x42; RECORD_SIZE];
        let replacement = [0x77; RECORD_SIZE];
        store.write(0, &bytes).unwrap();
        fs::rename(&first, &backup).unwrap();
        fs::write(&first, replacement).unwrap();
        assert!(store.sync().is_err());
        assert_eq!(store.dirty, [true, false]);
        assert!(store.write(0, &[0x99; RECORD_SIZE]).is_err());
        assert_eq!(fs::read(&first).unwrap(), replacement);
        store.write(1, &bytes).unwrap();
        assert!(store.sync().is_err());
        fs::remove_file(&first).unwrap();
        fs::rename(&backup, &first).unwrap();
        store.write(1, &bytes).unwrap();
        store.sync().unwrap();
        assert_eq!(store.dirty, [false, false]);
        assert_eq!(fs::read(&first).unwrap(), bytes);
    }

    #[cfg(unix)]
    #[test]
    fn linked_slots_are_rejected_before_any_checkpoint_is_truncated() {
        use std::os::unix::fs::symlink;
        for symbolic in [false, true] {
            let directory = TestDirectory::new();
            let first = directory.0.join("trip-0.axtr");
            let second = directory.0.join("trip-1.axtr");
            let original = [0x42; RECORD_SIZE];
            fs::write(&first, original).unwrap();
            if symbolic {
                symlink("trip-0.axtr", &second).unwrap();
            } else {
                fs::hard_link(&first, &second).unwrap();
            }
            let mut store = FileSlots::open(&directory.0).unwrap();
            let mut read = [0; RECORD_SIZE];
            assert_eq!(
                store.read(1, &mut read).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            assert_eq!(
                store.write(0, &[0x99; RECORD_SIZE]).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            assert_eq!(fs::read(&first).unwrap(), original);
            fs::remove_file(&second).unwrap();
            store.write(0, &[0x99; RECORD_SIZE]).unwrap();
            store.sync().unwrap();
            assert_eq!(fs::read(&first).unwrap(), [0x99; RECORD_SIZE]);
        }
    }

    #[cfg(windows)]
    #[test]
    fn hard_linked_slots_are_rejected_without_changing_the_file() {
        let directory = TestDirectory::new();
        let first = directory.0.join("trip-0.axtr");
        let second = directory.0.join("trip-1.axtr");
        let original = [0x42; RECORD_SIZE];
        fs::write(&first, original).unwrap();
        fs::hard_link(&first, &second).unwrap();
        let mut store = FileSlots::open(&directory.0).unwrap();
        assert_eq!(
            store.read(1, &mut [0; RECORD_SIZE]).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            store.write(0, &[0x99; RECORD_SIZE]).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read(&first).unwrap(), original);
        fs::remove_file(&second).unwrap();
        store.write(0, &[0x99; RECORD_SIZE]).unwrap();
        store.sync().unwrap();
        assert_eq!(fs::read(&first).unwrap(), [0x99; RECORD_SIZE]);
    }

    #[test]
    fn non_regular_slot_is_not_overwritten_or_treated_as_empty() {
        let directory = TestDirectory::new();
        let slot = directory.0.join("trip-1.axtr");
        fs::create_dir(&slot).unwrap();
        let mut store = FileSlots::open(&directory.0).unwrap();
        assert_eq!(
            store.read(1, &mut [0; RECORD_SIZE]).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            store.write(0, &[1; RECORD_SIZE]).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(!directory.0.join("trip-0.axtr").exists());
        fs::remove_dir(slot).unwrap();
    }

    #[test]
    fn sync_fails_when_an_unsynchronized_slot_disappears() {
        let directory = TestDirectory::new();
        let mut store = FileSlots::open(&directory.0).unwrap();
        let bytes = [0x42; RECORD_SIZE];
        store.write(0, &bytes).unwrap();
        drop(store.pending.take());
        fs::remove_file(directory.0.join("trip-0.axtr")).unwrap();
        store.write(1, &bytes).unwrap();
        assert_eq!(store.sync().unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(store.dirty, [true, true]);
        assert!(store.write(0, &bytes).is_err());
        assert!(!directory.0.join("trip-0.axtr").exists());
        drop(store);
        let mut reopened = FileSlots::open(&directory.0).unwrap();
        reopened.write(0, &bytes).unwrap();
        reopened.sync().unwrap();
    }

    #[test]
    fn replicated_reset_survives_either_corrupt_checkpoint_file() {
        use axia_telemetry::trip::storage::CheckpointWriter;
        for broken in 0..2 {
            let directory = TestDirectory::new();
            let mut store = FileSlots::open(&directory.0).unwrap();
            let mut trip = Trip::new(60_000);
            trip.observe(0, Reading::valid(60)).unwrap();
            trip.observe(60_000, Reading::valid(60)).unwrap();
            storage::save(&mut store, trip.snapshot()).unwrap();
            trip.observe(120_000, Reading::valid(60)).unwrap();
            storage::save(&mut store, trip.snapshot()).unwrap();
            let mut writer = CheckpointWriter::new(storage::load(&mut store).unwrap());
            writer.commit_reset(&mut store).unwrap();
            drop(store);
            fs::write(
                directory.0.join(format!("trip-{broken}.axtr")),
                [0; RECORD_SIZE],
            )
            .unwrap();
            let mut store = FileSlots::open(&directory.0).unwrap();
            let recovered = storage::load(&mut store).unwrap().unwrap();
            assert!(recovered.recovered);
            assert_eq!(recovered.state, Trip::new(60_000).snapshot());
        }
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

    #[test]
    fn erased_looking_file_is_corrupt_and_never_overwritten_as_empty() {
        let directory = TestDirectory::new();
        let path = directory.0.join("trip-0.axtr");
        let original = [0xff; RECORD_SIZE];
        fs::write(&path, original).unwrap();
        let mut store = FileSlots::open(&directory.0).unwrap();
        assert!(matches!(
            storage::load(&mut store),
            Err(storage::Error::Corrupt)
        ));
        assert!(matches!(
            storage::save(&mut store, Trip::new(1_000).snapshot()),
            Err(storage::Error::Corrupt)
        ));
        assert_eq!(fs::read(path).unwrap(), original);
    }

    #[test]
    fn erased_looking_slot_reports_recovery_when_other_record_is_valid() {
        let directory = TestDirectory::new();
        let mut store = FileSlots::open(&directory.0).unwrap();
        let state = Trip::new(1_000).snapshot();
        storage::save(&mut store, state).unwrap();
        fs::write(directory.0.join("trip-1.axtr"), [0xff; RECORD_SIZE]).unwrap();
        let checkpoint = storage::load(&mut store).unwrap().unwrap();
        assert_eq!(checkpoint.state, state);
        assert!(checkpoint.recovered);
    }

    #[test]
    fn lock_probe_child() {
        let Some(path) = std::env::var_os("AXIA_TRIP_LOCK_PROBE_DIR") else {
            return;
        };
        let result = FileSlots::open(Path::new(&path));
        if std::env::var_os("AXIA_TRIP_LOCK_EXPECT_BLOCKED").is_some() {
            assert!(matches!(result, Err(ref error) if error.kind() == io::ErrorKind::WouldBlock));
        } else if std::env::var_os("AXIA_TRIP_LOCK_EXIT_WITHOUT_DROP").is_some() {
            assert!(result.is_ok());
            // Termination bypasses Rust destructors; the OS must release the lock.
            std::process::exit(0);
        } else {
            assert!(result.is_ok());
        }
    }

    #[cfg(unix)]
    #[test]
    fn dropping_store_releases_lock_even_if_descriptor_is_duplicated() {
        let directory = TestDirectory::new();
        let store = FileSlots::open(&directory.0).unwrap();
        let inherited = store.lock.try_clone().unwrap();
        assert!(matches!(
            FileSlots::open(&directory.0),
            Err(ref error) if error.kind() == io::ErrorKind::WouldBlock
        ));
        drop(store);
        let reopened = FileSlots::open(&directory.0).unwrap();
        drop(inherited);
        assert!(matches!(
            FileSlots::open(&directory.0),
            Err(ref error) if error.kind() == io::ErrorKind::WouldBlock
        ));
        drop(reopened);
        assert!(FileSlots::open(&directory.0).is_ok());
    }

    #[test]
    fn lock_prevents_concurrent_processes_and_releases_on_drop() {
        use std::process::Command;
        let directory = TestDirectory::new();
        let store = FileSlots::open(&directory.0).unwrap();
        let probe = |blocked: bool| {
            let mut child = Command::new(std::env::current_exe().unwrap());
            child
                .arg("--exact")
                .arg("trip_store::tests::lock_probe_child")
                .env("AXIA_TRIP_LOCK_PROBE_DIR", &directory.0);
            if blocked {
                child.env("AXIA_TRIP_LOCK_EXPECT_BLOCKED", "1");
            } else {
                child.env_remove("AXIA_TRIP_LOCK_EXPECT_BLOCKED");
            }
            assert!(child.status().unwrap().success());
        };
        probe(true);
        drop(store);
        probe(false);
        let status = Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("trip_store::tests::lock_probe_child")
            .env("AXIA_TRIP_LOCK_PROBE_DIR", &directory.0)
            .env_remove("AXIA_TRIP_LOCK_EXPECT_BLOCKED")
            .env("AXIA_TRIP_LOCK_EXIT_WITHOUT_DROP", "1")
            .status()
            .unwrap();
        assert!(status.success());
        assert!(FileSlots::open(&directory.0).is_ok());
    }
}
