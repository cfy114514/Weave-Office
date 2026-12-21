//! Recovery is opt-in per document. Nothing is deleted by dismissing the prompt.

use super::*;
use crate::recovery::{Found, Manifest};
use egui::{Modifiers, Sense, vec2};

const ROW: f32 = 46.0;

pub(super) struct Prompt {
    selected: Vec<bool>,
    confirming_delete: bool,
}

enum Choice {
    Restore,
    Later,
    Delete,
}

impl WeaveApp {
    /// A failed recovery write is unrelated to an explicit save. Keep the
    /// editor usable and never take focus or replace a pending save prompt.
    pub(super) fn show_recovery_warning(&mut self, ui: &mut egui::Ui) {
        let (message, detail) = if let Some(error) = &self.recovery_unavailable {
            (tr("自动恢复不可用，请及时手动保存。"), error.as_str())
        } else if let Some(error) = self.recovery.as_ref().and_then(|run| run.failures().next()) {
            (tr("恢复副本写入失败，请及时手动保存。"), error)
        } else {
            return;
        };
        let tint = if ui.visuals().dark_mode {
            Color32::from_rgb(70, 53, 26)
        } else {
            Color32::from_rgb(255, 243, 211)
        };
        let enabled = !self.host_dialog_open() && !self.editor_blocks_host_navigation();
        let mut details = false;
        egui::Panel::bottom("weave-recovery-warning")
            .exact_size(32.0)
            .frame(
                egui::Frame::NONE
                    .fill(tint)
                    .inner_margin(egui::Margin::symmetric(10, 4)),
            )
            .show(ui, |ui| {
                ui.set_style(crate::theme::style(ui.ctx()));
                ui.horizontal_centered(|ui| {
                    details = ui
                        .add_enabled(enabled, egui::Button::new(tr("查看详情")))
                        .clicked();
                    ui.add(egui::Label::new(message).truncate())
                        .on_hover_text(detail);
                });
            });
        if details {
            let errors = match &self.recovery {
                Some(run) => run.failures().collect::<Vec<_>>().join("\n"),
                None => detail.to_owned(),
            };
            self.error = Some(format!("{message}\n\n{errors}"));
        }
    }

    pub(super) fn show_recovery(&mut self, ctx: &egui::Context) {
        let (Some(recovery), Some(prompt)) = (&mut self.recovery, &mut self.restore_prompt) else {
            return;
        };
        match prompt.show(ctx, recovery.found()) {
            Some(Choice::Restore) => self.restore_recovered(),
            Some(Choice::Later) => {
                recovery.finish_prompt();
                self.restore_prompt = None;
            }
            Some(Choice::Delete) => {
                let failures = recovery.discard_selected(&prompt.selected);
                if !failures.is_empty() {
                    self.error = Some(format!(
                        "{}\n{}",
                        tr("部分恢复副本未能删除。"),
                        failures.join("\n")
                    ));
                }
                self.restore_prompt = None;
            }
            None => {}
        }
    }

    /// Reopen the chosen drafts, retaining the complete original bytes. Failed
    /// and unchecked pairs stay available at the next launch.
    pub fn restore_recovered(&mut self) {
        let selection = self.restore_prompt.take();
        let Some(recovery) = self.recovery.as_mut() else {
            return;
        };
        let mut errors = Vec::new();
        for index in 0..recovery.found().len() {
            if selection.as_ref().is_some_and(|p| !p.selected[index]) {
                continue;
            }
            let found = recovery.found()[index].clone();
            let Some(kind) = found.manifest.document_kind() else {
                continue;
            };
            let title = &found.manifest.title;
            if !found.unchanged() {
                errors.push(tr("恢复副本已改变，已跳过 {title}。").replace("{title}", title));
                continue;
            }
            match self
                .host
                .restore(kind, title, &found.file, found.manifest.origin.as_deref())
            {
                Ok(id) => {
                    self.reveal_tab = Some(id);
                    if let Err(error) = recovery.adopt(id, &found) {
                        errors.push(
                            tr("已打开 {title}，但无法转存恢复副本。原副本已保留。{error}")
                                .replace("{title}", title)
                                .replace("{error}", &error.to_string()),
                        );
                    }
                }
                Err(error) => errors.push(
                    tr("无法恢复 {title}：{error}")
                        .replace("{title}", title)
                        .replace("{error}", &error),
                ),
            }
        }
        recovery.finish_prompt();
        if !errors.is_empty() {
            self.error = Some(errors.join("\n"));
        }
    }
}

impl Prompt {
    pub(super) fn new(count: usize) -> Option<Self> {
        (count != 0).then(|| Self {
            selected: vec![true; count],
            confirming_delete: false,
        })
    }

    fn show(&mut self, ctx: &egui::Context, drafts: &[Found]) -> Option<Choice> {
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            if std::mem::take(&mut self.confirming_delete) {
                return None;
            }
            return Some(Choice::Later);
        }
        let mut choice = None;
        let id = egui::Id::unique("weave-restore").with(self.confirming_delete);
        egui::Modal::new(id)
            .frame(dialog::frame(ctx))
            .show(ctx, |ui| {
                dialog::prepare(ui);
                if self.confirming_delete {
                    choice = self.confirm_delete(ui, drafts);
                    return;
                }
                dialog::header(ui, tr("恢复未保存的文档？"));
                dialog::body(
                    ui,
                    tr("恢复副本不会改动原件。未勾选的副本下次启动时再提醒。"),
                );
                let mut count = self.selected.iter().filter(|&&s| s).count();
                ui.horizontal(|ui| {
                    let mut all = count == drafts.len();
                    if ui
                        .add(
                            egui::Checkbox::new(&mut all, tr("全选"))
                                .indeterminate(count > 0 && count < drafts.len()),
                        )
                        .changed()
                    {
                        self.selected.fill(all);
                        count = if all { drafts.len() } else { 0 };
                    }
                    ui.weak(format!("{count} / {}", drafts.len()));
                });
                self.list(ui, drafts);
                let (delete, (restore, later)) = dialog::split_footer(
                    ui,
                    |ui| {
                        ui.add_enabled_ui(count > 0, |ui| {
                            dialog::button(ui, tr("删除所选…"), ButtonKind::Destructive)
                        })
                        .inner
                    },
                    |ui| {
                        let recover = ui
                            .add_enabled_ui(count > 0, |ui| {
                                dialog::button(ui, tr("恢复所选"), ButtonKind::Primary)
                            })
                            .inner;
                        let later = dialog::button(ui, tr("下次再说"), ButtonKind::Secondary);
                        (recover, later)
                    },
                );
                if ui.memory(|m| m.focused().is_none()) {
                    if count == 0 {
                        later.request_focus()
                    } else {
                        restore.request_focus()
                    }
                }
                if restore.clicked() {
                    choice = Some(Choice::Restore);
                } else if later.clicked() {
                    choice = Some(Choice::Later);
                } else if delete.clicked() {
                    self.confirming_delete = true;
                    delete.surrender_focus();
                }
            });
        choice
    }

    fn list(&mut self, ui: &mut egui::Ui, drafts: &[Found]) {
        let height = (ui.ctx().content_rect().height() - 320.0).clamp(ROW, ROW * 7.0);
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical()
                .max_height(height)
                .auto_shrink([false, true])
                .show_rows(ui, ROW, drafts.len(), |ui, rows| {
                    for i in rows {
                        ui.push_id(i, |ui| {
                            draft_row(ui, &drafts[i].manifest, Some(&mut self.selected[i]));
                        });
                    }
                });
        });
    }

    fn confirm_delete(&mut self, ui: &mut egui::Ui, drafts: &[Found]) -> Option<Choice> {
        let chosen: Vec<_> = drafts
            .iter()
            .zip(&self.selected)
            .filter_map(|(draft, &checked)| checked.then_some(&draft.manifest))
            .collect();
        let count = chosen.len();
        dialog::header(
            ui,
            &tr("删除所选的 {count} 份恢复副本？").replace("{count}", &count.to_string()),
        );
        dialog::body(ui, tr("删除后无法撤销。原件和未勾选的副本不会被删除。"));
        egui::ScrollArea::vertical()
            .max_height((ui.ctx().content_rect().height() - 260.0).clamp(ROW, ROW * 5.0))
            .show_rows(ui, ROW, chosen.len(), |ui, visible| {
                for i in visible {
                    draft_row(ui, chosen[i], None);
                }
            });
        let (delete, cancel) = dialog::split_footer(
            ui,
            |ui| dialog::button(ui, tr("删除副本"), ButtonKind::Destructive),
            |ui| dialog::button(ui, tr("取消"), ButtonKind::Primary),
        );
        if ui.memory(|m| m.focused().is_none()) {
            cancel.request_focus();
        }
        if cancel.clicked() {
            self.confirming_delete = false;
        } else if delete.clicked() {
            return Some(Choice::Delete);
        }
        None
    }
}

/// The confirmation uses the same names and folders, with no editable controls.
fn draft_row(ui: &mut egui::Ui, meta: &Manifest, mut selected: Option<&mut bool>) {
    let Some(kind) = meta.document_kind() else {
        return;
    };
    let location = meta
        .origin
        .as_deref()
        .and_then(Path::parent)
        .map(tabs::display_path)
        .unwrap_or_else(|| kind_name(kind).to_owned());
    ui.horizontal(|ui| {
        let sense = if let Some(checked) = selected.as_deref_mut() {
            let check = ui.checkbox(checked, "");
            check.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::CheckBox,
                    ui.is_enabled(),
                    *checked,
                    format!("{}  {location}", meta.title),
                )
            });
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, row) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), sense);
        if let Some(checked) = selected {
            if row.hovered() {
                ui.painter().rect_filled(
                    rect.shrink(1.0),
                    4,
                    ui.visuals().widgets.hovered.weak_bg_fill,
                );
            }
            if row.clicked() {
                *checked = !*checked;
            }
        }
        if tabs::document_caption(ui, rect, kind, &meta.title, &location, false) {
            row.on_hover_ui(|ui| {
                ui.label(&meta.title);
                ui.weak(&location);
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app::tests::test_app, recovery::Recovery};

    #[test]
    fn unavailable_recovery_is_visible_without_opening_a_modal() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("personal.txt");
        std::fs::write(&file, "unchanged").unwrap();
        let mut app = test_app(Host::default());
        let ctx = egui::Context::default();
        let remaining_height = |app: &mut WeaveApp| {
            let mut height = 0.0;
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(800.0, 550.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    app.show_recovery_warning(ui);
                    height = ui.available_height();
                },
            )
            .drop_without_applying_deltas();
            height
        };
        let baseline = remaining_height(&mut app);
        app.enable_recovery_in(&file);
        assert!(app.recovery_unavailable.is_some());
        assert!(remaining_height(&mut app) < baseline);
        assert!(!app.host_dialog_open());
        app.enable_recovery_in(root.path());
        assert!(app.recovery_unavailable.is_none());
        assert_eq!(remaining_height(&mut app), baseline);
        assert_eq!(std::fs::read_to_string(file).unwrap(), "unchanged");
    }

    fn crashed(root: &Path, count: usize) -> WeaveApp {
        let mut workspace = weave_workspace::Workspace::default();
        let mut run = Recovery::open(root).unwrap();
        for i in 0..count {
            let name = "销售报告.txt";
            let id = workspace.add(DocumentKind::PlainText, name, None).unwrap();
            let source = root.join(format!("case{i:02}")).join(name);
            run.copy(
                id,
                DocumentKind::PlainText,
                name,
                Some(&source),
                Box::new(move || Ok(format!("unsaved {i}").into_bytes())),
                std::time::Instant::now(),
            );
        }
        run.crash();
        let mut app = test_app(Host::default());
        app.enable_recovery_in(root);
        assert_eq!(app.recovery.as_ref().unwrap().found().len(), count);
        app
    }

    fn frame(app: &mut WeaveApp, ctx: &egui::Context, key: Option<Key>) {
        let events = key
            .into_iter()
            .map(|key| egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            })
            .collect();
        ctx.run_ui(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(800.0, 550.0),
                )),
                focused: true,
                ..Default::default()
            },
            |ui| app.dialogs(ui.ctx()),
        )
        .drop_without_applying_deltas();
    }

    #[test]
    fn escape_from_delete_goes_back_then_defers_every_copy() {
        let root = tempfile::tempdir().unwrap();
        let mut app = crashed(root.path(), 40);
        let ctx = egui::Context::default();
        for _ in 0..3 {
            frame(&mut app, &ctx, None);
        }
        app.restore_prompt.as_mut().unwrap().confirming_delete = true;
        frame(&mut app, &ctx, None);
        frame(&mut app, &ctx, Some(Key::Escape));
        assert!(!app.restore_prompt.as_ref().unwrap().confirming_delete);
        assert!(app.blocking_dialog_open());
        frame(&mut app, &ctx, Some(Key::Escape));
        assert!(!app.blocking_dialog_open());
        assert!(app.host.workspace.tabs().is_empty());
        assert_eq!(Recovery::open(root.path()).unwrap().found().len(), 40);
    }

    #[test]
    fn delete_confirmation_defaults_to_cancel() {
        let root = tempfile::tempdir().unwrap();
        let mut app = crashed(root.path(), 2);
        let ctx = egui::Context::default();
        let prompt = app.restore_prompt.as_mut().unwrap();
        prompt.selected[0] = false;
        prompt.confirming_delete = true;
        for _ in 0..3 {
            frame(&mut app, &ctx, None);
        }
        frame(&mut app, &ctx, Some(Key::Enter));
        let prompt = app.restore_prompt.as_ref().unwrap();
        assert!(!prompt.confirming_delete);
        assert_eq!(prompt.selected, [false, true]);
        assert!(app.host.workspace.tabs().is_empty());
        frame(&mut app, &ctx, Some(Key::Escape));
        assert_eq!(Recovery::open(root.path()).unwrap().found().len(), 2);
    }

    #[test]
    fn selecting_one_of_many_restores_only_its_bytes_and_releases_the_other_copies() {
        let root = tempfile::tempdir().unwrap();
        let mut app = crashed(root.path(), 12);
        let from = root.path().join("case07").join("销售报告.txt");
        let prompt = app.restore_prompt.as_mut().unwrap();
        for (selected, found) in prompt
            .selected
            .iter_mut()
            .zip(app.recovery.as_ref().unwrap().found())
        {
            *selected = found.manifest.origin.as_ref() == Some(&from);
        }
        app.restore_recovered();
        assert!(app.error.is_none(), "{:?}", app.error);
        assert_eq!(app.host.workspace.tabs().len(), 1);
        let id = app.host.workspace.active().unwrap();
        assert_eq!(app.host.origin(id), Some(from.as_path()));
        assert!(app.host.path(id).is_none() && app.host.dirty(id));
        let local = app
            .recovery
            .as_ref()
            .unwrap()
            .dir()
            .join(format!("{}.txt", id.get()));
        assert_eq!(std::fs::read(local).unwrap(), b"unsaved 7");
        let next = Recovery::open(root.path()).unwrap();
        assert_eq!(next.found().len(), 11);
        assert!(
            next.found()
                .iter()
                .all(|d| d.manifest.origin.as_ref() != Some(&from))
        );
    }

    #[test]
    fn a_changed_draft_is_kept_without_opening_the_replacement() {
        let root = tempfile::tempdir().unwrap();
        let mut app = crashed(root.path(), 1);
        let copy = app.recovery.as_ref().unwrap().found()[0].file.clone();
        std::fs::write(&copy, b"changed during the prompt").unwrap();
        app.restore_recovered();
        assert!(app.error.is_some());
        assert!(app.host.workspace.tabs().is_empty());
        assert_eq!(std::fs::read(copy).unwrap(), b"changed during the prompt");
        assert_eq!(Recovery::open(root.path()).unwrap().found().len(), 1);
    }
}
