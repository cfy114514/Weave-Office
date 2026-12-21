//! A saved file's identity and content, shared by the desktop and command line.
//! Compare at open/save boundaries only. An editor or sync tool can replace a
//! file with bytes of the same length and even restore the old modification time.

mod publish;
pub use publish::{PublishError, StagedFile};

use sha2::{Digest, Sha256};
use std::{
    fs::{File, TryLockError},
    io::{self, Read},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskVersion {
    path: PathBuf,
    digest: [u8; 32],
}

/// Preserve the distinction between an inconsistent snapshot and a device
/// or permission error without making callers parse an OS error message.
#[derive(Debug)]
struct ChangedWhileReading;

impl std::fmt::Display for ChangedWhileReading {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("file changed while reading")
    }
}

impl std::error::Error for ChangedWhileReading {}

fn after_open<T>(result: io::Result<T>) -> io::Result<T> {
    result.map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => io::Error::other(ChangedWhileReading),
        _ => error,
    })
}

/// A cheap identity check for a regular file. For a pending recovery prompt
/// we must detect a substituted file without reading all the drafts up front.
/// Use DiskVersion when an exact content comparison is required.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileStamp {
    size: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    #[cfg(windows)]
    identity: (u64, u64, Option<u64>),
}

impl FileStamp {
    /// Reject symbolic links. Never keep one open handle per draft.
    pub fn read(path: &Path) -> io::Result<Self> {
        let meta = path.symlink_metadata()?;
        #[cfg(windows)]
        {
            if !meta.is_file() {
                return Err(io::Error::other("expected a regular file"));
            }
            Self::from_file(&File::open(path)?)
        }
        #[cfg(not(windows))]
        Self::capture(&meta)
    }

    fn from_file(file: &File) -> io::Result<Self> {
        Self::capture(
            &file.metadata()?,
            #[cfg(windows)]
            file,
        )
    }

    fn capture(meta: &std::fs::Metadata, #[cfg(windows)] file: &File) -> io::Result<Self> {
        if !meta.is_file() {
            return Err(io::Error::other("expected a regular file"));
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        #[cfg(windows)]
        let info = winapi_util::file::information(file)?;
        Ok(Self {
            size: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
            #[cfg(windows)]
            identity: (
                info.volume_serial_number(),
                info.file_index(),
                info.creation_time(),
            ),
        })
    }

    pub fn size(&self) -> u64 {
        self.size
    }
}

/// Hold the checked file open until publication. On filesystems supporting
/// locks, a second Weave writer cannot validate the same revision in parallel.
#[must_use = "keep the checked target alive until the staged file is published"]
#[derive(Debug)]
pub struct CheckedTarget {
    version: DiskVersion,
    stamp: FileStamp,
    requested: PathBuf,
    _file: File,
}

impl CheckedTarget {
    pub fn version(&self) -> &DiskVersion {
        &self.version
    }

    fn unchanged(&self) -> bool {
        self.requested
            .canonicalize()
            .is_ok_and(|path| path == self.version.path)
            && FileStamp::read(&self.version.path).is_ok_and(|stamp| stamp == self.stamp)
    }
}

impl DiskVersion {
    /// Windows can reject an open or the first read before we even reach
    /// try_lock. Keep access-denied and media failures distinct from locks.
    pub fn is_busy(error: &io::Error) -> bool {
        #[cfg(windows)]
        if let Some(code) = error.raw_os_error() {
            use winsafe::co::ERROR;
            if [ERROR::SHARING_VIOLATION, ERROR::LOCK_VIOLATION]
                .into_iter()
                .any(|busy| u32::from(busy) == code as u32)
            {
                return true;
            }
        }
        error.kind() == io::ErrorKind::WouldBlock
    }

    /// The file was opened, but the path or content changed during the read.
    pub fn is_read_conflict(error: &io::Error) -> bool {
        error
            .get_ref()
            .is_some_and(|cause| cause.is::<ChangedWhileReading>())
    }

    /// Follow existing links, but retain the resolved name as part of the
    /// comparison. Retargeting a link is significant even for identical bytes.
    pub fn read(path: &Path) -> io::Result<Self> {
        Ok(Self::inspect(path, false)?.version)
    }

    /// Recheck an existing file immediately before replacing it. Never wait
    /// for a busy writer on the UI thread or lock during document encoding.
    pub fn before_replace(path: &Path) -> io::Result<CheckedTarget> {
        Self::inspect(path, true)
    }

    fn inspect(requested: &Path, replacing: bool) -> io::Result<CheckedTarget> {
        let path = requested.canonicalize()?;
        if !path.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular file",
            ));
        }
        let mut options = File::options();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // A substitution after the metadata check must not make us
            // wait on a FIFO or follow a newly introduced symbolic link.
            options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
        }
        let file = options.open(&path)?;
        if replacing {
            match file.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => {
                    return Err(io::Error::new(io::ErrorKind::WouldBlock, "file is busy"));
                }
                // Some filesystems do not implement locks. Keep the same
                // identity, content, and path checks on those volumes.
                Err(TryLockError::Error(e)) if e.kind() == io::ErrorKind::Unsupported => {}
                Err(TryLockError::Error(e)) => return Err(e),
            }
        }
        Self::read_opened(requested, path, file)
    }

    fn read_opened(requested: &Path, path: PathBuf, mut file: File) -> io::Result<CheckedTarget> {
        let before = FileStamp::from_file(&file)?;
        let mut hasher = Sha256::new();
        let mut buf = [0_u8; 32768];
        let mut size = 0;
        loop {
            let n = match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            size += n as u64;
            if size > before.size {
                return Err(io::Error::other(ChangedWhileReading));
            }
            hasher.update(&buf[..n]);
        }
        // A sync client can replace the name with an equal-length file and
        // restore its mtime. Our checksum would describe the old open handle.
        if size != before.size
            || after_open(requested.canonicalize())? != path
            || after_open(FileStamp::read(&path))? != before
        {
            return Err(io::Error::other(ChangedWhileReading));
        }
        Ok(CheckedTarget {
            version: Self {
                path,
                digest: hasher.finalize().into(),
            },
            stamp: before,
            requested: requested.to_owned(),
            _file: file,
        })
    }

    /// Identity of the exact bytes published at an already resolved path.
    /// Reopening the path after a rename could bless a different writer's file.
    pub fn from_bytes(resolved_path: &Path, bytes: &[u8]) -> Self {
        Self {
            path: resolved_path.to_owned(),
            digest: Sha256::digest(bytes).into(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write};

    #[test]
    fn only_lock_errors_report_a_busy_file() {
        assert!(DiskVersion::is_busy(&io::ErrorKind::WouldBlock.into()));
        for kind in [io::ErrorKind::PermissionDenied, io::ErrorKind::NotFound] {
            assert!(!DiskVersion::is_busy(&kind.into()));
        }
        for code in [32, 33] {
            assert_eq!(
                DiskVersion::is_busy(&io::Error::from_raw_os_error(code)),
                cfg!(windows)
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_sharing_and_range_locks_are_busy_before_publication() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("占用.txt");
        fs::write(&path, b"old").unwrap();
        let expected = DiskVersion::read(&path).unwrap();
        for deny_sharing in [true, false] {
            let holder = if deny_sharing {
                File::options()
                    .read(true)
                    .share_mode(0)
                    .open(&path)
                    .unwrap()
            } else {
                let file = File::open(&path).unwrap();
                file.try_lock().unwrap();
                file
            };
            // A sharing denial blocks every reader. A byte-range lock on
            // Wine can allow reads, but must still prevent publication.
            match DiskVersion::read(&path) {
                Err(err) => assert!(DiskVersion::is_busy(&err), "{err:?}"),
                Ok(version) => {
                    assert!(!deny_sharing);
                    assert_eq!(version, expected);
                }
            }
            let err = DiskVersion::before_replace(&path).unwrap_err();
            assert!(DiskVersion::is_busy(&err), "{err:?}");
            drop(holder);
            assert_eq!(DiskVersion::read(&path).unwrap(), expected);
        }
    }

    #[test]
    fn same_size_and_time_substitution_after_open_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap().join("notes.txt");
        fs::write(&path, b"first").unwrap();
        let opened = File::open(&path).unwrap();
        let original_time = opened.metadata().unwrap().modified().unwrap();
        let mut other = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        other.write_all(b"other").unwrap();
        other.as_file().set_modified(original_time).unwrap();
        // The old handle remains readable even if its name has moved.
        fs::rename(&path, dir.path().join("archived.txt")).unwrap();
        drop(other.persist(&path).unwrap());
        assert_eq!(path.metadata().unwrap().modified().unwrap(), original_time);
        let error = DiskVersion::read_opened(&path, path.clone(), opened).unwrap_err();
        assert!(DiskVersion::is_read_conflict(&error));
        assert_eq!(fs::read(&path).unwrap(), b"other");
    }

    #[test]
    fn removal_after_open_is_a_conflict_but_an_initially_missing_file_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.txt");
        let missing = DiskVersion::read(&path).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
        assert!(!DiskVersion::is_read_conflict(&missing));
        fs::write(&path, "content").unwrap();
        let file = File::open(&path).unwrap();
        fs::rename(&path, dir.path().join("elsewhere.txt")).unwrap();
        let error = DiskVersion::read_opened(&path, path.clone(), file).unwrap_err();
        assert!(DiskVersion::is_read_conflict(&error));
        assert!(!DiskVersion::is_read_conflict(&io::Error::other(
            "file changed while reading"
        )));
    }

    #[test]
    fn a_second_publisher_does_not_get_the_same_file_until_the_check_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        fs::write(&file, b"old").unwrap();
        let first = DiskVersion::before_replace(&file).unwrap();
        assert_eq!(
            DiskVersion::before_replace(&file).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        let expected = first.version().clone();
        drop(first);
        assert_eq!(
            DiskVersion::before_replace(&file).unwrap().version(),
            &expected
        );
    }

    #[test]
    fn substitution_after_the_checksum_cancels_publication() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        fs::write(&path, b"first").unwrap();
        let original_time = path.metadata().unwrap().modified().unwrap();
        let checked = DiskVersion::before_replace(&path).unwrap();
        fs::rename(&path, dir.path().join("archived.txt")).unwrap();
        let mut other = File::create(&path).unwrap();
        other.write_all(b"other").unwrap();
        other.set_modified(original_time).unwrap();
        drop(other);
        assert_eq!(path.metadata().unwrap().modified().unwrap(), original_time);
        assert!(!checked.unchanged());
        assert_eq!(fs::read(&path).unwrap(), b"other");
    }

    #[cfg(unix)]
    #[test]
    fn redirecting_an_alias_after_the_checksum_cancels_publication() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let alias = dir.path().join("alias.txt");
        for name in ["first.txt", "second.txt"] {
            fs::write(dir.path().join(name), b"same").unwrap();
        }
        symlink("first.txt", &alias).unwrap();
        let checked = DiskVersion::before_replace(&alias).unwrap();
        fs::remove_file(&alias).unwrap();
        symlink("second.txt", &alias).unwrap();
        assert!(!checked.unchanged());
    }
}
