//! An ordinary save must never silently replace a newer disk copy. A conflict
//! belongs to one tab and one observed disk revision, including a missing file.
//! Confirmation is valid only while both are still the same.

use super::{Host, canonical_destination, extension, resolves_to};
use crate::language::tr;
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::PoisonError,
};
use weave_workspace::{DiskVersion, TabId};

#[derive(Debug, PartialEq, Eq)]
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
        if let Some(open) = &tab.path {
            // The open path was canonical. A new link at that name, or a
            // swapped parent directory, must never transfer overwrite consent.
            let change = if open == &destination {
                match DiskVersion::read(&destination) {
                    Ok(current) if current.path() != destination => Some(DiskChange::Redirected),
                    Ok(current) if document.disk.as_ref() == Some(&current) => None,
                    Ok(current) => Some(DiskChange::Modified(current)),
                    Err(e) if e.kind() == ErrorKind::NotFound => Some(DiskChange::Missing),
                    Err(e) => return Err(format!("{}: {e}", destination.display())),
                }
            } else if open == requested || resolves_to(open, &destination) {
                Some(DiskChange::Redirected)
            } else {
                None // Save As to another file, confirmed by the system file picker.
            };
            if let Some(change) = change {
                let conflict = SaveConflict {
                    tab: id,
                    path: open.clone(),
                    change,
                };
                if conflict.change == DiskChange::Redirected || Some(&conflict) != approved {
                    return Ok(SaveOutcome::Conflict(conflict));
                }
            }
        }

        document.editor.save(&destination)?;
        document.recovered = false;
        if document.dirty() {
            return Err("仍有未提交的修改，请检查编辑区后重试".into());
        }
        // A save can be followed by a permissions change or deletion. Keep
        // the completed save, but require confirmation on the next attempt
        // if we couldn't establish a new baseline.
        document.disk = DiskVersion::read(&destination).ok();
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
