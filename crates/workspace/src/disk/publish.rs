//! Stage on the destination volume. A cooperating writer is kept out by the
//! lock. A sync client can ignore it and rename a new file over the name
//! after the last stat, so inspect the file actually displaced by the commit.

use super::{CheckedTarget, DiskVersion, FileStamp};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Debug)]
pub enum PublishError {
    Changed,
    Io(io::Error),
    /// A concurrent edit prevented a safe rollback. Keep every displaced
    /// version in this private directory and show the caller where to look.
    Retained(PathBuf),
}

impl From<io::Error> for PublishError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// A private sibling directory lets the editor create a file with its normal
/// name and extension while the public name still points at the last save.
pub struct StagedFile {
    dir: tempfile::TempDir,
    path: PathBuf,
}

impl StagedFile {
    pub fn new(parent: &Path, requested: &Path) -> io::Result<Self> {
        let name = requested
            .file_name()
            .ok_or_else(|| io::Error::other("missing file name"))?;
        let mut builder = tempfile::Builder::new();
        builder.prefix(".weave-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let dir = builder.tempdir_in(parent)?;
        let path = dir.path().join(name);
        Ok(Self { dir, path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Do not overwrite a file which appeared while the editor was encoding.
    pub fn create(self, target: &Path) -> io::Result<()> {
        tempfile::TempPath::try_from_path(self.path)?
            .persist_noclobber(target)
            .map_err(|e| e.error)
    }

    /// `written` describes the exact staged bytes, so a rollback never
    /// discards a concurrent in-place change to the new file.
    pub fn replace(self, target: CheckedTarget, written: &DiskVersion) -> Result<(), PublishError> {
        self.replace_using(target, written, exchange)
    }

    fn replace_using(
        mut self,
        checked: CheckedTarget,
        written: &DiskVersion,
        mut swap: impl FnMut(&Path, &Path, &Path) -> io::Result<()>,
    ) -> Result<(), PublishError> {
        let target = checked.version.path();
        let saved = FileStamp::read(&self.path)?;
        let displaced = if cfg!(windows) {
            // ReplaceFileW takes a distinct backup path. Use the opposite
            // extension convention so this cannot alias the staged file.
            self.dir.path().join(if self.path.extension().is_some() {
                "previous"
            } else {
                "previous.bak"
            })
        } else {
            self.path.clone()
        };
        // Windows can reject replacing a file held open by the caller.
        // Unix holds the writer lock through validation and rollback.
        if !checked.unchanged() {
            return Err(PublishError::Changed);
        }
        #[cfg(windows)]
        drop(checked._file);

        // After an exchange this is the *other writer's* file. Do not let
        // TempDir remove it if validation or rollback itself fails.
        self.dir.disable_cleanup(true);
        if let Err(e) = swap(target, &self.path, &displaced) {
            if cfg!(windows)
                && !matches!(displaced.symlink_metadata(), Err(ref error) if error.kind() == io::ErrorKind::NotFound)
            {
                return Err(PublishError::Retained(self.dir.keep()));
            }
            self.dir.disable_cleanup(false);
            if !unsupported(&e) {
                return Err(e.into());
            }
            // Network shares and older filesystems may lack an exchange
            // operation. Retain the lock and the ordinary final version check.
            if !checked.requested.canonicalize().is_ok_and(|p| p == target)
                || !FileStamp::read(target).is_ok_and(|s| s == checked.stamp)
            {
                return Err(PublishError::Changed);
            }
            fs::rename(&self.path, target)?;
            return Ok(());
        }
        if checked
            .stamp
            .matches_moved_file(&displaced, &checked.version)
        {
            self.dir.disable_cleanup(false);
            return Ok(());
        }
        // Another writer overtook us. Only roll back if we still own the
        // new version, and verify which file the rollback actually displaced.
        if saved.matches_moved_file(target, written)
            && swap(target, &displaced, &self.path).is_ok()
            && saved.matches_moved_file(&self.path, written)
        {
            self.dir.disable_cleanup(false);
            return Err(PublishError::Changed);
        }
        Err(PublishError::Retained(self.dir.keep()))
    }
}

impl FileStamp {
    fn matches_moved_file(&self, path: &Path, version: &DiskVersion) -> bool {
        let Ok(other) = Self::read(path) else {
            return false;
        };
        if self.size != other.size || self.modified != other.modified {
            return false;
        }
        // A rename changes Unix ctime. ReplaceFileW can transfer creation
        // attributes. The volume and file index survive the move.
        #[cfg(any(unix, windows))]
        if self.identity.0 != other.identity.0 || self.identity.1 != other.identity.1 {
            return false;
        }
        // A writer ignoring the lock can edit the same file and put back
        // its mtime. Verify the displaced bytes before releasing the backup.
        DiskVersion::read(path).is_ok_and(|actual| actual.digest == version.digest)
    }
}

#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
fn exchange(target: &Path, incoming: &Path, _: &Path) -> io::Result<()> {
    use rustix::fs::{renameat_with, RenameFlags, CWD};
    renameat_with(CWD, incoming, CWD, target, RenameFlags::EXCHANGE).map_err(Into::into)
}

#[cfg(windows)]
fn exchange(target: &Path, incoming: &Path, displaced: &Path) -> io::Result<()> {
    fn name(path: &Path) -> io::Result<&str> {
        path.to_str()
            .ok_or_else(|| io::Error::other("invalid Unicode file name"))
    }
    winsafe::ReplaceFile(
        name(target)?,
        name(incoming)?,
        Some(name(displaced)?),
        winsafe::co::REPLACEFILE::default(),
    )
    .map_err(|e| io::Error::from_raw_os_error(u32::from(e) as i32))
}

#[cfg(not(any(
    windows,
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple"
)))]
fn exchange(_: &Path, _: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

fn unsupported(e: &io::Error) -> bool {
    #[cfg(unix)]
    if matches!(e.raw_os_error(), Some(libc::ENOSYS | libc::EINVAL)) {
        return true;
    }
    e.kind() == io::ErrorKind::Unsupported
}

#[cfg(test)]
mod tests;
