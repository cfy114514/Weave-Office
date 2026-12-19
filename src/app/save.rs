//! Save, Save As and close all share one conflict and completion path.

use super::*;
use crate::host::{DiskChange, SaveConflict, SaveOutcome};

enum Decision {
    Cancel,
    Copy,
    Replace,
}

impl WeaveApp {
    pub(super) fn save(&mut self, id: TabId, save_as: bool) -> Result<bool, String> {
        if !self.receive_sheet_transfers() {
            return Err(self.error.clone().unwrap_or_default());
        }
        let tab = self.host.workspace.tab(id).ok_or("标签不存在")?;
        if !save_as && let Some(path) = tab.path.clone().filter(|p| tab.kind.can_save_to(p)) {
            return self.save_to(id, &path, None);
        }
        self.pick_save_path(id, false)?;
        Ok(false)
    }

    fn pick_save_path(&mut self, id: TabId, copy: bool) -> Result<(), String> {
        let tab = self.host.workspace.tab(id).ok_or("标签不存在")?;
        let name = Path::new(&tab.title);
        let ext = name
            .extension()
            .and_then(|e| e.to_str())
            .filter(|_| tab.kind == DocumentKind::PlainText || tab.kind.can_save_to(name))
            .unwrap_or(extension(tab.kind));
        let stem = name
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&tab.title);
        let file_name = if copy {
            format!("{}.{ext}", tr("{stem} - 副本").replace("{stem}", stem))
        } else {
            format!("{stem}.{ext}")
        };
        let options = FileDialogOptions {
            title: tr(if copy { "另存副本" } else { "保存文件" }).into(),
            file_name,
            directory: tab
                .path
                .as_deref()
                .or(self.host.origin(id))
                .and_then(|path| path.parent().map(Path::to_path_buf)),
            filters: if tab.kind == DocumentKind::PlainText {
                Vec::new()
            } else {
                vec![(ext.to_uppercase(), vec![ext.into()])]
            },
        };
        self.choose_file(FileDialogMode::Save, options, FilePurpose::Save(id));
        Ok(())
    }

    /// Only a completed save advances a pending close. In particular, opening a
    /// picker or noticing a second external edit leaves this tab in the queue.
    pub(super) fn save_to(
        &mut self,
        id: TabId,
        path: &Path,
        approved: Option<&SaveConflict>,
    ) -> Result<bool, String> {
        match self.host.checked_save(id, path, approved)? {
            SaveOutcome::Conflict(conflict) => {
                self.save_conflict = Some(conflict);
                Ok(false)
            }
            SaveOutcome::Saved => {
                self.reveal_tab = Some(id);
                if let Some(path) = self.host.path(id).map(Path::to_path_buf) {
                    self.remember(path);
                }
                if self.close_prompt == Some(id) {
                    self.close_prompt = None;
                    if let Some(plan) = &mut self.close_plan {
                        plan.index += 1;
                    }
                }
                Ok(true)
            }
        }
    }

    fn resolve_conflict(&mut self, decision: Decision) -> Result<(), String> {
        let Some(conflict) = self.save_conflict.take() else {
            return Ok(());
        };
        match decision {
            Decision::Cancel => {
                self.close_prompt = None;
                self.close_plan = None;
                self.close_focus = None;
                Ok(())
            }
            Decision::Copy => self.pick_save_path(conflict.tab, true),
            Decision::Replace => self
                .save_to(conflict.tab, &conflict.path, Some(&conflict))
                .map(drop),
        }
    }

    pub(super) fn conflict_dialog(&mut self, ctx: &egui::Context) {
        let Some(conflict) = &self.save_conflict else {
            return;
        };
        let (heading, explanation, overwrite) = match conflict.change {
            DiskChange::Modified(_) => (
                "文件已在外部修改",
                "磁盘上的版本已更改。另存副本可以保留两个版本。",
                Some("覆盖磁盘版本"),
            ),
            DiskChange::Missing => (
                "找不到原文件",
                "原文件可能已被移动或删除。你可以另存副本，或在原位置重新创建文件。",
                Some("重新创建"),
            ),
            DiskChange::Redirected => (
                "原路径已指向其他文件",
                "保存会影响另一个文件。请为当前修改选择新位置。",
                None,
            ),
        };
        let escape = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
        let mut decision = None;
        egui::Modal::new(egui::Id::unique("weave-save-conflict"))
            .frame(dialog::frame(ctx))
            .show(ctx, |ui| {
                dialog::prepare(ui);
                dialog::header(ui, heading);
                dialog::body(ui, tr(explanation));
                ui.add(
                    egui::Label::new(RichText::new(conflict.path.to_string_lossy()).size(12.0))
                        .wrap()
                        .selectable(true),
                );
                let (replace, (copy, cancel)) = dialog::split_footer(
                    ui,
                    |ui| overwrite.map(|label| dialog::button(ui, label, ButtonKind::Destructive)),
                    |ui| {
                        let copy = dialog::button(ui, "另存副本", ButtonKind::Primary);
                        let cancel = dialog::button(ui, "取消", ButtonKind::Secondary);
                        (copy, cancel)
                    },
                );
                if !copy.has_focus()
                    && !cancel.has_focus()
                    && !replace.as_ref().is_some_and(|b| b.has_focus())
                {
                    copy.request_focus();
                }
                decision = if escape || cancel.clicked() {
                    Some(Decision::Cancel)
                } else if copy.clicked() {
                    Some(Decision::Copy)
                } else if replace.is_some_and(|b| b.clicked()) {
                    Some(Decision::Replace)
                } else {
                    None
                };
            });
        if let Some(decision) = decision {
            if let Err(error) = self.resolve_conflict(decision) {
                self.error = Some(error);
            }
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::test_app;
    use std::fs;
    use weave_text_editor::edit::{Edit, Selection};

    fn draft(path: &Path) -> (WeaveApp, TabId) {
        fs::write(path, "original").unwrap();
        let mut host = Host::default();
        let id = host.open(path).unwrap();
        let crate::editor::Editor::TextFile(editor) = &mut host.active_mut().unwrap().editor else {
            panic!("text editor")
        };
        editor.apply(Edit {
            range: 0..editor.text().len(),
            text: "my draft".into(),
            selection: Selection::caret(8),
        });
        assert!(host.dirty(id));
        (test_app(host), id)
    }

    #[test]
    fn closing_a_conflicted_tab_waits_for_a_saved_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("meeting.txt");
        let copy = dir.path().join("meeting-local.txt");
        let ctx = egui::Context::default();
        let (mut app, id) = draft(&path);
        fs::write(&path, "external").unwrap();
        app.begin_close(Some(id), false);
        app.advance_close(&ctx);
        assert_eq!(app.close_prompt, Some(id));
        assert!(!app.save(id, false).unwrap());
        assert!(app.save_conflict.is_some());
        app.advance_close(&ctx);
        assert_eq!(app.close_plan.as_ref().unwrap().index, 0);
        app.resolve_conflict(Decision::Copy).unwrap();
        app.complete_file_dialog(FileDialogResult::Cancelled, &ctx);
        assert!(app.host.dirty(id));
        assert_eq!(app.close_prompt, Some(id));
        assert!(!app.save(id, false).unwrap());
        app.resolve_conflict(Decision::Copy).unwrap();
        app.complete_file_dialog(FileDialogResult::Selected(vec![copy.clone()]), &ctx);
        assert!(app.error.is_none());
        assert!(app.close_prompt.is_none());
        assert_eq!(app.close_plan.as_ref().unwrap().index, 1);
        assert_eq!(fs::read_to_string(&path).unwrap(), "external");
        assert_eq!(fs::read_to_string(&copy).unwrap(), "my draft");
        assert_eq!(
            app.settings.recent.first(),
            Some(&copy.canonicalize().unwrap())
        );
        app.advance_close(&ctx);
        assert!(!app.host.documents.contains_key(&id));
    }

    #[test]
    fn replace_only_confirms_the_exact_revision_shown_to_the_user() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        let (mut app, id) = draft(&path);
        fs::write(&path, "first change").unwrap();
        let ctx = egui::Context::default();
        // A Save As of the original name is also a guarded write.
        app.save(id, true).unwrap();
        app.complete_file_dialog(FileDialogResult::Selected(vec![path.clone()]), &ctx);
        assert!(app.save_conflict.is_some());
        fs::write(&path, "later change").unwrap();
        app.resolve_conflict(Decision::Replace).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "later change");
        assert!(app.save_conflict.is_some());
        assert!(app.host.dirty(id));
        app.resolve_conflict(Decision::Replace).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "my draft");
        assert!(app.save_conflict.is_none());
        assert!(!app.host.dirty(id));
        assert!(app.save(id, false).unwrap());
    }

    #[test]
    fn cancel_keeps_the_workspace_and_a_missing_file_can_be_recreated_explicitly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        let ctx = egui::Context::default();
        let (mut app, id) = draft(&path);
        fs::remove_file(&path).unwrap();
        app.begin_close(None, true);
        app.advance_close(&ctx);
        assert!(!app.save(id, false).unwrap());
        assert_eq!(
            app.save_conflict.as_ref().unwrap().change,
            DiskChange::Missing
        );
        app.resolve_conflict(Decision::Cancel).unwrap();
        app.advance_close(&ctx);
        assert!(!app.allow_exit);
        assert!(app.close_plan.is_none());
        assert!(app.host.dirty(id));
        assert!(!path.exists());
        assert!(!app.save(id, false).unwrap());
        app.resolve_conflict(Decision::Replace).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "my draft");
        assert!(!app.host.dirty(id));
    }

    #[test]
    fn deferred_actions_do_not_switch_tabs_during_a_save_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        let ctx = egui::Context::default();
        let (mut app, id) = draft(&path);
        fs::write(&path, "their draft").unwrap();
        app.actions.extend([
            Action::SaveTo(id, path.clone()),
            Action::New(DocumentKind::PlainText),
        ]);
        app.process_actions(&ctx);
        assert!(app.blocking_dialog_open());
        assert_eq!(app.host.workspace.active(), Some(id));
        assert!(app.host.dirty(id));
        assert_eq!(app.actions.len(), 1);
        app.resolve_conflict(Decision::Cancel).unwrap();
        app.process_actions(&ctx);
        assert_ne!(app.host.workspace.active(), Some(id));
        assert!(app.host.dirty(id));
        assert_eq!(fs::read_to_string(path).unwrap(), "their draft");
    }
}
