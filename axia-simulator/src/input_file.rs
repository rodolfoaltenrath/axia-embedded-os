//! Bounded simulator inputs must refer to regular files, not live streams.
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;

fn require_regular(metadata: &fs::Metadata) -> io::Result<()> {
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "entrada exige um arquivo regular",
        ));
    }
    Ok(())
}

pub(crate) fn open(path: &Path) -> io::Result<File> {
    // Reject known special files before opening them, then validate the
    // opened object as the pathname can change between these two steps.
    require_regular(&fs::metadata(path)?)?;
    open_verified(path)
}

fn open_verified(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // If a FIFO replaces a checked file, opening it must not wait for a
        // writer. Regular files ignore this flag on supported Unix systems.
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    require_regular(&file.metadata()?)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct TestDirectory(std::path::PathBuf);
    impl TestDirectory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "axia-input-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_file(self.0.join("input"));
            let _ = fs::remove_file(self.0.join("link"));
            let _ = fs::remove_dir(&self.0);
        }
    }

    #[test]
    fn validates_regular_opened_file_and_rejects_directory() {
        let directory = TestDirectory::new();
        let path = directory.0.join("input");
        fs::write(&path, b"data").unwrap();
        assert!(open(&path).is_ok());
        assert_eq!(
            open(&directory.0).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        // Windows refuses to open a directory as a file, before its type can
        // be inspected; elsewhere the opened object is what gets rejected.
        let refused = if cfg!(windows) {
            io::ErrorKind::PermissionDenied
        } else {
            io::ErrorKind::InvalidInput
        };
        assert_eq!(open_verified(&directory.0).unwrap_err().kind(), refused);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_fifo_substituted_after_check_without_waiting_for_writer() {
        use std::ffi::CString;
        use std::os::unix::{ffi::OsStrExt, fs::symlink};
        use std::sync::mpsc;
        use std::time::Duration;

        let directory = TestDirectory::new();
        let path = directory.0.join("input");
        fs::write(&path, b"data").unwrap();
        symlink("input", directory.0.join("link")).unwrap();
        assert!(open(&directory.0.join("link")).is_ok());
        require_regular(&fs::metadata(&path).unwrap()).unwrap();
        fs::remove_file(&path).unwrap();
        let fifo = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: the path is NUL-terminated and belongs to this test.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        assert_eq!(open(&path).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(open_verified(&path).map(|_| ()));
        });
        assert_eq!(
            receiver
                .recv_timeout(Duration::from_secs(3))
                .expect("abertura bloqueou")
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
