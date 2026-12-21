//! Give each engine a fresh path with the requested file name and extension.
//! Publish only a completed file. The private staging directory stays on the
//! destination filesystem. A conflict during rollback keeps any displaced
//! versions and reports their location to the caller.

mod plain;

use std::fs::{File, Permissions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::engines::Doc;
use crate::error::CliError;
use serde_json::{Value, json};
use weave_workspace::{DiskVersion, PublishError, StagedFile};

/// Resolve the destination once so publishing uses the exact path we checked.
pub(crate) struct Target<'a> {
    requested: &'a Path,
    copy_of: Option<&'a Path>,
    path: PathBuf,
    permissions: Option<Permissions>,
    /// None means this path did not exist. Never grant permission to overwrite
    /// a file that appears while the engine is preparing the output.
    original: Option<DiskVersion>,
}

fn exists(path: &Path) -> CliError {
    CliError::new("exists", format!("{} already exists", path.display()))
        .suggest("pass --force to replace it")
}

fn busy(path: &Path) -> CliError {
    CliError::new(
        "file_busy",
        format!("{} is locked by another program", path.display()),
    )
    .suggest("wait for the file to be released, then check the latest version before retrying")
}

fn file_error(path: &Path, error: std::io::Error) -> CliError {
    if DiskVersion::is_busy(&error) {
        busy(path)
    } else if DiskVersion::is_read_conflict(&error) {
        changed(path)
    } else {
        CliError::new("io", format!("{}: {error}", path.display()))
    }
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

pub(crate) fn target(path: &Path, overwrite: bool) -> Result<Target<'_>, CliError> {
    checked_target(path, overwrite, None)
}

fn checked_target(
    path: &Path,
    overwrite: bool,
    input: Option<DiskVersion>,
) -> Result<Target<'_>, CliError> {
    match path.symlink_metadata() {
        Ok(_) if !overwrite => Err(exists(path)),
        Ok(_) => {
            // Follow existing links. A dangling link must not be replaced.
            let resolved = path.canonicalize().map_err(|e| file_error(path, e))?;
            // Encoding follows the output name. A link named "copy.xlsx"
            // must never replace (for example) an unrelated "notes.txt".
            if !path
                .extension()
                .unwrap_or_default()
                .eq_ignore_ascii_case(resolved.extension().unwrap_or_default())
            {
                return Err(CliError::new(
                    "invalid_path",
                    format!(
                        "{} and its target {} have different file extensions",
                        path.display(),
                        resolved.display(),
                    ),
                )
                .suggest("choose an output name matching its target format"));
            }
            let meta = resolved.metadata().map_err(|e| file_error(path, e))?;
            if !meta.is_file() || meta.permissions().readonly() {
                return Err(CliError::new(
                    "io",
                    format!("{}: read-only or not a regular file", path.display()),
                ));
            }
            let original = match input {
                Some(version) => version,
                None => snapshot(&resolved)?,
            };
            if original.path() != resolved {
                return Err(changed(path));
            }
            Ok(Target {
                requested: path,
                copy_of: None,
                path: resolved,
                permissions: Some(meta.permissions()),
                original: Some(original),
            })
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if input.is_some() {
                return Err(changed(path));
            }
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
                copy_of: None,
                path: parent(path).canonicalize()?.join(
                    path.file_name()
                        .ok_or_else(|| CliError::new("invalid_path", "missing file name"))?,
                ),
                permissions: None,
                original: None,
            })
        }
        Err(e) => Err(file_error(path, e)),
    }
}

/// Export and --out promise a separate copy, even through a symlink.
pub(crate) fn check_copy<'a>(source: &'a Path, path: &'a Path) -> Result<Target<'a>, CliError> {
    let mut destination = target(path, true)?;
    if destination.permissions.is_some() && source.canonicalize()? == destination.path {
        return Err(
            CliError::new("invalid_path", "the output is the input file")
                .suggest("choose a different output path"),
        );
    }
    destination.copy_of = Some(source);
    Ok(destination)
}

impl<'a> Target<'a> {
    pub(crate) fn requested(&self) -> &'a Path {
        self.requested
    }

    fn publish<T>(self, write: impl FnOnce(&Path) -> Result<T, CliError>) -> Result<T, CliError> {
        let path = self.requested;
        let name = path
            .file_name()
            .ok_or_else(|| CliError::new("invalid_path", "missing file name"))?;
        let output = StagedFile::new(parent(&self.path), path)?;
        let staged = output.path();
        let result = write(staged).map_err(|mut error| {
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
        let file = File::options().write(true).open(staged)?;
        if let Some(permissions) = &self.permissions {
            file.set_permissions(permissions.clone())?;
        }
        file.sync_all()?;
        drop(file);
        // Encoding and syncing may take a while. Recheck as late as possible.
        if let Some(expected) = &self.original {
            let written = DiskVersion::read(staged)?;
            let checked = DiskVersion::before_replace(path).map_err(|error| {
                if DiskVersion::is_busy(&error) {
                    busy(path)
                } else {
                    changed(path)
                }
            })?;
            if expected.path() != self.path
                || checked.version() != expected
                || self.copy_of.is_some_and(|input| {
                    input
                        .canonicalize()
                        .is_ok_and(|current| current == self.path)
                })
                || !self.path.symlink_metadata().is_ok_and(|m| {
                    m.is_file() && self.permissions.as_ref() == Some(&m.permissions())
                })
            {
                return Err(changed(path));
            }
            output
                .replace(checked, &written)
                .map_err(|error| match error {
                    PublishError::Changed => changed(path),
                    PublishError::Io(e) => file_error(path, e),
                    PublishError::Retained(folder) => CliError::new(
                        "file_changed",
                        format!("{} changed again while saving", path.display()),
                    )
                    .suggest(format!(
                        "check the original path and the copies kept in {}",
                        folder.display()
                    )),
                })?;
        } else {
            if parent(path).canonicalize()?.join(name) != self.path {
                return Err(changed(path));
            }
            output.create(&self.path).map_err(|e| {
                if e.kind() == ErrorKind::AlreadyExists {
                    exists(path)
                } else {
                    CliError::new("io", format!("{}: {e}", path.display()))
                }
            })?;
        }
        Ok(result)
    }

    pub(crate) fn save(self, doc: &mut Doc) -> Result<(), CliError> {
        if let Doc::Sheet(session) = doc
            && self.is_workbook()
        {
            return self.publish_workbook(session).map(drop);
        }
        self.publish(|staged| doc.write(staged))
    }

    pub(crate) fn export(self, doc: &mut Doc, page: Option<u64>) -> Result<Value, CliError> {
        if let Doc::Sheet(session) = doc
            && self.is_workbook()
        {
            return self.publish_workbook(session);
        }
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

    fn is_workbook(&self) -> bool {
        use gridcraft_engine::io::FileKind;
        matches!(
            FileKind::from_path(&self.requested.to_string_lossy()),
            Some(FileKind::Xlsx | FileKind::Json)
        )
    }

    // GridCraft rebases external links to the folder passed to its encoder. Give it
    // the actual destination and stage only the bytes, keeping the original name
    // for embedded workbook references and the Excel package type.
    fn publish_workbook(self, session: &mut gridcraft_engine::Session) -> Result<Value, CliError> {
        use gridcraft_engine::io;
        let path = self.requested.to_string_lossy().into_owned();
        let doc = session
            .doc_mut()
            .map_err(|e| CliError::new("engine", e.to_string()))?;
        let bytes = io::save_file_bytes(&doc.wb, &path)
            .map_err(|e| CliError::new("engine", e.to_string()))?;
        self.publish(|staged| Ok(std::fs::write(staged, &bytes)?))?;

        // Match file.save's clean snapshot and CELL("filename") only after publication.
        let file = io::source_path(&path);
        if doc.wb.source_path != file {
            std::sync::Arc::make_mut(&mut doc.wb).source_path = file;
        }
        doc.saved = doc.wb.clone();
        doc.path = Some(path.clone());
        Ok(json!({"path": path, "bytes": bytes.len()}))
    }
}

/// A race while opening the input or an existing output is the same
/// conflict to a script as a race during the final replacement.
pub(crate) fn snapshot(path: &Path) -> Result<DiskVersion, CliError> {
    DiskVersion::read(path).map_err(|e| file_error(path, e))
}

fn changed(path: &Path) -> CliError {
    CliError::new(
        "file_changed",
        format!("{} changed on disk during editing", path.display()),
    )
    .suggest("open the latest version and retry, or write a separate copy with --out")
}

pub(crate) fn replace(
    doc: &mut Doc,
    path: &Path,
    original: Option<DiskVersion>,
) -> Result<(), CliError> {
    let Some(version) = original else {
        return Err(changed(path));
    };
    let target = checked_target(path, true, Some(version))?;
    if let Doc::Word(session) = doc
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("txt") || ext.eq_ignore_ascii_case("text"))
    {
        let text = crate::engines::word_text(session)?;
        let bytes = plain::restore(
            &std::fs::read(&target.path).map_err(|e| file_error(path, e))?,
            text,
        )?;
        return target.publish(|staged| Ok(std::fs::write(staged, bytes)?));
    }
    target.save(doc)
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
    fn a_second_publisher_distinguishes_contention_from_permission_failures() {
        let path = Path::new("占用.txt");
        let error = file_error(path, ErrorKind::WouldBlock.into());
        assert_eq!(error.code, "file_busy");
        assert!(error.message.contains("占用.txt"));
        assert_eq!(
            file_error(path, ErrorKind::PermissionDenied.into()).code,
            "io"
        );
    }

    #[test]
    fn a_second_publisher_returns_busy_and_discards_its_staging_directory() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("busy.txt");
        std::fs::write(&file, b"old").unwrap();
        let destination = target(&file, true).unwrap();
        let other = DiskVersion::before_replace(&file).unwrap();
        let error = destination
            .publish(|staged| Ok(std::fs::write(staged, b"new")?))
            .unwrap_err();
        assert_eq!(error.code, "file_busy");
        drop(other);
        assert_eq!(std::fs::read(&file).unwrap(), b"old");
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
        write_bytes_atomic(&file, b"new").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
    }

    #[test]
    fn staging_does_not_overwrite_an_external_edit_even_with_matching_length_and_time() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("budget.txt");
        let mut initial = vec![b'a'; 100_000];
        std::fs::write(&file, &initial).unwrap();
        let time = file.metadata().unwrap().modified().unwrap();
        let destination = target(&file, true).unwrap();
        initial[52_000] = b'b';
        let e = destination
            .publish(|staged| {
                std::fs::write(staged, b"our version")?;
                std::fs::write(&file, &initial)?;
                File::options()
                    .write(true)
                    .open(&file)?
                    .set_modified(time)?;
                Ok(())
            })
            .unwrap_err();
        assert_eq!(e.code, "file_changed");
        assert_eq!(std::fs::read(&file).unwrap(), initial);
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn in_place_edit_never_recreates_a_deleted_source() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("input.txt");
        std::fs::write(&file, "old content").unwrap();
        let original = DiskVersion::read(&file).unwrap();
        let mut doc = Doc::open(&file, None).unwrap();
        std::fs::remove_file(&file).unwrap();
        let e = replace(&mut doc, &file, Some(original)).unwrap_err();
        assert_eq!(e.code, "file_changed");
        assert!(!file.exists());
    }

    #[test]
    #[cfg(unix)]
    fn in_place_edit_does_not_follow_a_retargeted_link_even_if_content_matches() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("input.txt");
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        for path in [&a, &b] {
            std::fs::write(path, "original").unwrap();
        }
        symlink(&a, &file).unwrap();
        let destination = target(&file, true).unwrap();
        let e = destination
            .publish(|staged| {
                std::fs::write(staged, "ours")?;
                std::fs::remove_file(&file)?;
                symlink(&b, &file)?;
                Ok(())
            })
            .unwrap_err();
        assert_eq!(e.code, "file_changed");
        for path in [a, b] {
            assert_eq!(std::fs::read_to_string(path).unwrap(), "original");
        }
    }

    #[test]
    fn workbook_snapshot_moves_only_after_publication() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("budget.xlsx");
        let mut book = Doc::blank(crate::engines::Kind::Sheet, None).unwrap();
        book.execute("cell.set", json!({"cell":"A1", "input":"42"}))
            .unwrap();
        assert!(book.dirty());

        let pending = target(&file, false).unwrap();
        std::fs::write(&file, b"concurrent file").unwrap();
        assert_eq!(pending.save(&mut book).unwrap_err().code, "exists");
        assert_eq!(std::fs::read(&file).unwrap(), b"concurrent file");
        assert!(book.dirty());

        save_doc(&mut book, &file).unwrap();
        assert!(!book.dirty());
        let Doc::Sheet(session) = book else {
            unreachable!()
        };
        let doc = session.active().unwrap();
        assert_eq!(doc.path.as_deref(), file.to_str());
        assert_eq!(doc.wb.source_path.as_deref(), Some(file.as_path()));
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }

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
        let error = target
            .publish(|staged| Ok(std::fs::write(staged, "new")?))
            .unwrap_err();
        assert_eq!(error.code, "file_changed");
        assert_eq!(std::fs::read_to_string(copy).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(source).unwrap(), "original");
    }

    #[test]
    fn the_encoder_cannot_override_a_new_read_only_setting() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.txt");
        std::fs::write(&file, "protected").unwrap();
        let before = file.metadata().unwrap().permissions();
        let mut locked = before.clone();
        locked.set_readonly(true);
        let pending = target(&file, true).unwrap();
        let result = pending.publish(|staged| {
            std::fs::write(staged, "our version")?;
            std::fs::set_permissions(&file, locked)?;
            Ok(())
        });
        let readonly = file.metadata().unwrap().permissions().readonly();
        std::fs::set_permissions(&file, before).unwrap();
        assert_eq!(result.unwrap_err().code, "file_changed");
        assert!(readonly);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "protected");
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    #[cfg(unix)]
    fn a_copy_cannot_replace_the_new_target_of_the_input_link() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original.txt");
        let source = dir.path().join("source.txt");
        let copy = dir.path().join("output.txt");
        std::fs::write(&original, "original").unwrap();
        std::fs::write(&copy, "old").unwrap();
        symlink(&original, &source).unwrap();
        let pending = check_copy(&source, &copy).unwrap();
        let error = pending
            .publish(|staged| {
                std::fs::write(staged, "our version")?;
                std::fs::remove_file(&source)?;
                symlink(&copy, &source)?;
                Ok(())
            })
            .unwrap_err();
        assert_eq!(error.code, "file_changed");
        assert_eq!(std::fs::read_to_string(original).unwrap(), "original");
        assert_eq!(std::fs::read_to_string(source).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(copy).unwrap(), "old");
    }

    #[test]
    fn force_or_export_cannot_overwrite_a_concurrent_creation_or_update() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.txt");
        for expected in ["exists", "file_changed"] {
            let pending = target(&path, true).unwrap();
            let error = pending
                .publish(|staged| {
                    std::fs::write(staged, b"draft")?;
                    std::fs::write(&path, expected)?;
                    Ok(())
                })
                .unwrap_err();
            assert_eq!(error.code, expected);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
            assert_eq!(dir.path().read_dir().unwrap().count(), 1);
        }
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
