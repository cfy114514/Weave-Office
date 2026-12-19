//! Give each engine a fresh path with the requested file name and extension.
//! Publish only a completed file. The private staging directory stays on the
//! destination filesystem and is cleaned up even on error or panic.

use std::fs::{File, Permissions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::engines::Doc;
use crate::error::CliError;
use serde_json::Value;

/// Resolve the destination once so publishing uses the exact path we checked.
pub(crate) struct Target<'a> {
    requested: &'a Path,
    overwrite: bool,
    path: PathBuf,
    permissions: Option<Permissions>,
}

fn exists(path: &Path) -> CliError {
    CliError::new("exists", format!("{} already exists", path.display()))
        .suggest("pass --force to replace it")
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

pub(crate) fn target(path: &Path, overwrite: bool) -> Result<Target<'_>, CliError> {
    match path.symlink_metadata() {
        Ok(_) if !overwrite => Err(exists(path)),
        Ok(_) => {
            // Follow existing links. A dangling link must not be replaced.
            let resolved = path
                .canonicalize()
                .map_err(|e| CliError::new("io", format!("{}: {e}", path.display())))?;
            let meta = resolved.metadata()?;
            if !meta.is_file() || meta.permissions().readonly() {
                return Err(CliError::new(
                    "io",
                    format!("{}: read-only or not a regular file", path.display()),
                ));
            }
            Ok(Target {
                requested: path,
                overwrite,
                path: resolved,
                permissions: Some(meta.permissions()),
            })
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if !parent(path).is_dir() {
                return Err(CliError::new(
                    "not_found",
                    format!(
                        "{}: folder {} does not exist",
                        path.display(),
                        parent(path).display()
                    ),
                ));
            }
            Ok(Target {
                requested: path,
                overwrite,
                path: parent(path).canonicalize()?.join(
                    path.file_name()
                        .ok_or_else(|| CliError::new("invalid_path", "missing file name"))?,
                ),
                permissions: None,
            })
        }
        Err(e) => Err(CliError::new("io", format!("{}: {e}", path.display()))),
    }
}

/// Export and --out promise a separate copy, even through a symlink.
pub(crate) fn check_copy<'a>(source: &Path, path: &'a Path) -> Result<Target<'a>, CliError> {
    let destination = target(path, true)?;
    if destination.permissions.is_some() && source.canonicalize()? == destination.path {
        return Err(
            CliError::new("invalid_path", "the output is the input file")
                .suggest("choose a different output path"),
        );
    }
    Ok(destination)
}

impl Target<'_> {
    fn publish<T>(self, write: impl FnOnce(&Path) -> Result<T, CliError>) -> Result<T, CliError> {
        let path = self.requested;
        let name = path
            .file_name()
            .ok_or_else(|| CliError::new("invalid_path", "missing file name"))?;
        let mut builder = tempfile::Builder::new();
        builder.prefix(".weave-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(Permissions::from_mode(0o700));
        }
        let directory = builder.tempdir_in(parent(&self.path))?;
        let staged = tempfile::TempPath::try_from_path(directory.path().join(name))?;
        let result = write(&staged).map_err(|mut error| {
            error.message = error
                .message
                .replace(staged.to_string_lossy().as_ref(), &path.to_string_lossy());
            error
        })?;
        // Some engines replace the file themselves. Open the actual result,
        // including valid empty text exports, only after the engine has finished.
        if !staged.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
            return Err(CliError::new(
                "io",
                format!("{}: the engine wrote nothing", path.display()),
            ));
        }
        let file = File::options().write(true).open(&staged)?;
        if let Some(permissions) = self.permissions {
            file.set_permissions(permissions)?;
        }
        file.sync_all()?;
        drop(file);
        let published = if self.overwrite {
            staged.persist(&self.path)
        } else {
            // A different process can create the destination after the initial check.
            staged.persist_noclobber(&self.path)
        };
        published.map_err(|e| {
            if !self.overwrite && e.error.kind() == ErrorKind::AlreadyExists {
                exists(path)
            } else {
                CliError::new("io", format!("{}: {}", path.display(), e.error))
            }
        })?;
        Ok(result)
    }

    pub(crate) fn save(self, doc: &mut Doc) -> Result<(), CliError> {
        self.publish(|staged| doc.write(staged))
    }

    pub(crate) fn export(self, doc: &mut Doc, page: Option<u64>) -> Result<Value, CliError> {
        let path = self.requested;
        self.publish(|staged| {
            let mut value = doc.write_export(staged, page)?;
            published_paths(
                &mut value,
                &staged.to_string_lossy(),
                &path.to_string_lossy(),
            );
            Ok(value)
        })
    }
}

/// Save a document atomically.
pub fn save_doc(doc: &mut Doc, path: &Path) -> Result<(), CliError> {
    target(path, true)?.save(doc)
}

/// Report the final path in the engine's JSON result, including nested data.
fn published_paths(value: &mut Value, staged: &str, path: &str) {
    match value {
        Value::String(s) if s == staged => *s = path.to_owned(),
        Value::Array(items) => items
            .iter_mut()
            .for_each(|v| published_paths(v, staged, path)),
        Value::Object(obj) => obj
            .values_mut()
            .for_each(|v| published_paths(v, staged, path)),
        _ => {}
    }
}

/// Atomically replace a file with bytes.
pub fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    target(path, true)?.publish(|staged| Ok(std::fs::write(staged, bytes)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_or_missing_engine_output_leaves_original_and_no_staging_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("output.docx");
        std::fs::write(&path, b"original").unwrap();
        let failed = target(&path, true).unwrap().publish(|staged| {
            assert_eq!(staged.file_name(), path.file_name());
            std::fs::write(staged, b"incomplete")?;
            Err::<(), _>(CliError::new("engine", "failed"))
        });
        assert_eq!(failed.unwrap_err().code, "engine");
        assert!(target(&path, true).unwrap().publish(|_| Ok(())).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    #[cfg(unix)]
    fn changing_a_link_after_validation_cannot_redirect_a_copy_to_the_source() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("original.txt");
        let copy = dir.path().join("copy.txt");
        let alias = dir.path().join("alias.txt");
        std::fs::write(&source, "original").unwrap();
        std::fs::write(&copy, "old").unwrap();
        symlink(&copy, &alias).unwrap();
        let target = check_copy(&source, &alias).unwrap();
        std::fs::remove_file(&alias).unwrap();
        symlink(&source, &alias).unwrap();
        target
            .publish(|staged| Ok(std::fs::write(staged, "new")?))
            .unwrap();
        assert_eq!(std::fs::read_to_string(copy).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(source).unwrap(), "original");
    }

    #[test]
    fn no_force_rechecks_at_publication_without_replacing_a_concurrent_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.txt");
        let error = target(&path, false)
            .unwrap()
            .publish(|staged| {
                std::fs::write(staged, b"draft")?;
                std::fs::write(&path, b"concurrent")?;
                Ok(())
            })
            .unwrap_err();
        assert_eq!(error.code, "exists");
        assert_eq!(std::fs::read(&path).unwrap(), b"concurrent");
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }
}
