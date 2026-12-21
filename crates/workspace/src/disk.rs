//! A saved file's identity and content, shared by the desktop and command line.
//! Compare at open/save boundaries only. An editor or sync tool can replace a
//! file with bytes of the same length and even restore the old modification time.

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

/// Hold the checked file open until publication. On filesystems supporting
/// locks, a second Weave writer cannot validate the same revision in parallel.
#[must_use = "keep the checked target alive until the staged file is published"]
#[derive(Debug)]
pub struct CheckedTarget {
    version: DiskVersion,
    _file: File,
}

impl CheckedTarget {
    pub fn version(&self) -> &DiskVersion {
        &self.version
    }

    /// Run just the final rename here. MoveFileEx can reject an existing
    /// destination with an open handle, so release it at the last possible
    /// point on Windows. Unix keeps the lock through the rename.
    pub fn publish<T>(self, rename: impl FnOnce() -> T) -> T {
        #[cfg(windows)]
        drop(self);
        rename()
    }
}

impl DiskVersion {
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
        let before = file.metadata()?;
        if !before.is_file() {
            return Err(io::Error::other("expected a regular file"));
        }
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
            if size > before.len() {
                return Err(io::Error::other("file grew while reading"));
            }
            hasher.update(&buf[..n]);
        }
        let after = path.symlink_metadata()?;
        if !after.is_file()
            || size != before.len()
            || size != after.len()
            || before.modified().ok() != after.modified().ok()
            || requested.canonicalize()? != path
        {
            return Err(io::Error::other("file changed while reading"));
        }
        // A sync client can swap in an equal-length file with the same
        // modified time. The checksum then describes the old, open handle.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if before.dev() != after.dev()
                || before.ino() != after.ino()
                || before.ctime() != after.ctime()
                || before.ctime_nsec() != after.ctime_nsec()
            {
                return Err(io::Error::other("file changed while reading"));
            }
        }
        #[cfg(windows)]
        if same_file::Handle::from_file(file.try_clone()?)? != same_file::Handle::from_path(&path)?
        {
            return Err(io::Error::other("file changed while reading"));
        }
        Ok(CheckedTarget {
            version: Self {
                path,
                digest: hasher.finalize().into(),
            },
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
        assert!(DiskVersion::read_opened(&path, path.clone(), opened).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"other");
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
}
