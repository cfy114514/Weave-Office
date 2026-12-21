//! A saved file's identity and content, shared by the desktop and command line.
//! Compare at open/save boundaries only. An editor or sync tool can replace a
//! file with bytes of the same length and even restore the old modification time.

use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskVersion {
    path: PathBuf,
    digest: [u8; 32],
}

impl DiskVersion {
    /// Follow existing links, but retain the resolved name as part of the
    /// comparison. Retargeting a link is significant even for identical bytes.
    pub fn read(path: &Path) -> io::Result<Self> {
        let path = path.canonicalize()?;
        let before = path.metadata()?;
        if !before.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular file",
            ));
        }
        let mut file = File::open(&path)?;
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
        let after = path.metadata()?;
        if size != before.len()
            || size != after.len()
            || before.modified().ok() != after.modified().ok()
        {
            return Err(io::Error::other("file changed while reading"));
        }
        Ok(Self {
            path,
            digest: hasher.finalize().into(),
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
