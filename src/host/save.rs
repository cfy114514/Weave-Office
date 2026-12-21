//! An ordinary save must never silently replace a newer disk copy. A conflict
//! belongs to one tab and one observed disk revision, including a missing file.
//! Confirmation is valid only while both are still the same.

use super::{Host, canonical_destination, extension, resolves_to};
use crate::{
    editor::{Editor, SaveWriter},
    language::tr,
};
use std::{
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, PoisonError},
};
use weave_workspace::{DiskVersion, PublishError, StagedFile, TabId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DiskChange {
    Modified(DiskVersion),
    Missing,
    Redirected,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SaveConflict {
    pub tab: TabId,
    pub path: PathBuf,
    pub change: DiskChange,
}

pub(crate) enum SaveOutcome {
    Saved,
    Conflict(SaveConflict),
}

fn changed() -> String {
    tr("磁盘上的文件已更改，请另存为副本。").into()
}

pub(super) fn file_error(path: &Path, error: std::io::Error) -> String {
    if DiskVersion::is_busy(&error) {
        tr("其他程序正在使用此文件，请稍后重试或另存为副本。").into()
    } else if DiskVersion::is_read_conflict(&error) {
        changed()
    } else {
        format!("{}: {error}", path.display())
    }
}

/// The picker or conflict dialog authorizes a specific version, never
/// whatever file happens to be there after the encoder has finished.
struct Target {
    requested: PathBuf,
    resolved: PathBuf,
    version: Option<DiskVersion>,
}

type Publication = Result<DiskVersion, DiskChange>;

fn current_version(path: &Path) -> Result<Option<DiskVersion>, String> {
    match DiskVersion::read(path) {
        Ok(version) => Ok(Some(version)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(file_error(path, e)),
    }
}

impl Target {
    /// Keep the engine's command lifecycle and file access policy. Returning
    /// an error through the writer prevents it acknowledging a failed save.
    fn writer(self, outcome: Arc<OnceLock<Publication>>) -> SaveWriter {
        Box::new(move |path, bytes| {
            if path != self.resolved {
                return Err(changed());
            }
            let result = self.publish(bytes)?;
            let saved = result.is_ok();
            outcome.set(result).map_err(|_| changed())?;
            if saved { Ok(()) } else { Err(changed()) }
        })
    }

    fn publish(&self, bytes: &[u8]) -> Result<Publication, String> {
        let path = &self.resolved;
        let error = |e| file_error(path, e);
        let parent = path.parent().ok_or("缺少文件名")?;
        if parent.canonicalize().map_err(error)? != parent {
            return Ok(Err(DiskChange::Redirected));
        }
        let staged = StagedFile::new(parent, path).map_err(error)?;
        let mut options = std::fs::File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut output = options.open(staged.path()).map_err(error)?;
        output.write_all(bytes).map_err(error)?;
        let committed = DiskVersion::from_bytes(path, bytes);
        output.sync_all().map_err(error)?;
        drop(output);

        // Check both the user-facing path and the resolved name. Do not
        // follow a link introduced during a save, even for identical bytes.
        if canonical_destination(&self.requested)? != *path || canonical_destination(path)? != *path
        {
            return Ok(Err(DiskChange::Redirected));
        }
        let checked = match DiskVersion::before_replace(&self.requested) {
            Ok(target) => Some(target),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(error(e)),
        };
        let current = checked.as_ref().map(|target| target.version());
        if current.is_some_and(|v| v.path() != path) {
            return Ok(Err(DiskChange::Redirected));
        }
        if current != self.version.as_ref() {
            return Ok(Err(current
                .cloned()
                .map_or(DiskChange::Missing, DiskChange::Modified)));
        }
        if let Some(checked) = checked {
            let meta = path.symlink_metadata().map_err(error)?;
            if !meta.is_file() || meta.permissions().readonly() {
                return Err(changed());
            }
            std::fs::set_permissions(staged.path(), meta.permissions()).map_err(error)?;
            staged
                .replace(checked, &committed)
                .map_err(|failure| match failure {
                    PublishError::Changed => changed(),
                    PublishError::Io(e) => error(e),
                    PublishError::Retained(folder) => format!(
                        "{} {}",
                        tr("保存时文件再次变化，请核对原路径及以下目录中的副本。"),
                        folder.display()
                    ),
                })?;
        } else if let Err(e) = staged.create(path) {
            if e.kind() == ErrorKind::AlreadyExists {
                let current = current_version(path)?;
                return Ok(Err(match current {
                    Some(v) if v.path() == path => DiskChange::Modified(v),
                    _ => DiskChange::Redirected,
                }));
            }
            return Err(error(e));
        }
        Ok(Ok(committed))
    }
}

impl Host {
    /// Callers without a confirmation UI get an error and keep their unsaved document.
    pub fn save_as(&mut self, id: TabId, path: &Path) -> Result<(), String> {
        match self.checked_save(id, path, None)? {
            SaveOutcome::Saved => Ok(()),
            SaveOutcome::Conflict(_) => Err(tr("磁盘上的文件已更改，请另存为副本。").into()),
        }
    }

    pub(crate) fn checked_save(
        &mut self,
        id: TabId,
        requested: &Path,
        approved: Option<&SaveConflict>,
    ) -> Result<SaveOutcome, String> {
        self.save_using(id, requested, approved, Editor::save_with)
    }

    fn save_using(
        &mut self,
        id: TabId,
        requested: &Path,
        approved: Option<&SaveConflict>,
        encode: impl FnOnce(&mut Editor, &Path, SaveWriter) -> Result<(), String>,
    ) -> Result<SaveOutcome, String> {
        self.settle_sheet_transfers()?;
        let registry = self.output_paths.clone();
        let mut protected = registry.write().unwrap_or_else(PoisonError::into_inner);
        let tab = self.workspace.tab(id).ok_or("标签不存在")?;
        if let Some(approved) = approved
            && (approved.tab != id
                || approved.path != requested
                || tab.path.as_deref() != Some(requested))
        {
            return Err(tr("磁盘上的文件已更改，请另存为副本。").into());
        }
        let kind = tab.kind;
        let destination = canonical_destination(requested)?;
        if !kind.can_save_to(requested) || !kind.can_save_to(&destination) {
            return Err(format!("请使用 .{} 格式保存", extension(kind)));
        }
        if self.workspace.tabs().iter().any(|t| {
            t.id != id
                && t.path
                    .as_deref()
                    .is_some_and(|open| resolves_to(open, &destination))
        }) {
            return Err("该文件已在其他标签中打开".into());
        }
        let document = self.documents.get_mut(&id).ok_or("标签不存在")?;
        let ordinary = tab.path.as_ref() == Some(&destination);
        let conflict = |change| SaveConflict {
            tab: id,
            path: tab.path.clone().unwrap_or_else(|| destination.clone()),
            change,
        };
        if !ordinary
            && tab
                .path
                .as_ref()
                .is_some_and(|open| open == requested || resolves_to(open, &destination))
        {
            return Ok(SaveOutcome::Conflict(conflict(DiskChange::Redirected)));
        }
        let version = current_version(&destination)?;
        if version.as_ref().is_some_and(|v| v.path() != destination) {
            return Err(changed());
        }
        if ordinary && (version.is_none() || version != document.disk) {
            let prompt = conflict(
                version
                    .clone()
                    .map_or(DiskChange::Missing, DiskChange::Modified),
            );
            if approved != Some(&prompt) {
                return Ok(SaveOutcome::Conflict(prompt));
            }
        }

        let target = Target {
            requested: requested.to_owned(),
            resolved: destination.clone(),
            version,
        };
        let publication = Arc::new(OnceLock::new());
        let result = encode(
            &mut document.editor,
            &destination,
            target.writer(publication.clone()),
        );
        if let Some(Err(change)) = publication.get() {
            // An overwrite prompt for the original path must never be used
            // to authorize a different Save As destination.
            return if ordinary {
                Ok(SaveOutcome::Conflict(conflict(change.clone())))
            } else {
                Err(changed())
            };
        }
        result?;
        let Some(Ok(committed)) = publication.get() else {
            return Err(tr("未能确认保存结果，请重试。").into());
        };
        if document.editor.dirty() {
            return Err("仍有未提交的修改，请检查编辑区后重试".into());
        }
        document.recovered = false;
        document.disk = Some(committed.clone());
        if let Some(old) = &tab.path {
            protected.remove(old);
        }
        protected.insert(destination.clone());
        self.workspace.set_path(id, destination);
        drop(protected);
        self.sync_dirty();
        Ok(SaveOutcome::Saved)
    }
}

#[cfg(test)]
mod tests;
