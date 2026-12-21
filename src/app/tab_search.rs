//! Search the open tabs, including unsaved ones. Take the display names once,
//! on opening. Never rescan directories or open a path to select a result.

use super::*;
use crate::icons::{self, Icon};
use egui::{Align2, FontId, Modifiers, Rect, Sense, vec2};
use weave_workspace::Workspace;

const ROW: f32 = 45.0;

pub(super) struct Search {
    entries: Vec<Entry>,
    rows: Vec<usize>,
    query: String,
    highlighted: usize,
    reveal: bool,
    composing: bool,
    previous_focus: Option<egui::Id>,
}

struct Entry {
    id: TabId,
    kind: DocumentKind,
    dirty: bool,
    title: String,
    location: String,
    name_folded: String,
    path_folded: String,
}

impl WeaveApp {
    pub(super) fn start_tab_search(&mut self, ctx: &egui::Context) {
        if !self.blocking_dialog_open() && !self.host.workspace.tabs().is_empty() {
            self.new_picker = false;
            self.tab_search = Some(Search::new(
                &self.host.workspace,
                ctx.memory(|m| m.focused()),
            ));
            ctx.request_repaint();
        }
    }

    pub(super) fn tab_search_button(&mut self, ui: &mut egui::Ui) {
        let label = if ui.ctx().os().is_mac() {
            tr("搜索标签 (⇧⌘O)")
        } else {
            tr("搜索标签 (Ctrl+Shift+O)")
        };
        if icons::icon_button(ui, Icon::Search, label, 28.0).clicked() {
            self.start_tab_search(ui.ctx());
        }
    }

    pub(super) fn show_tab_search(&mut self, ctx: &egui::Context) -> bool {
        let Some(mut search) = self.tab_search.take() else {
            return false;
        };
        // Close/quit and file errors have priority. Navigation always uses
        // the host action, including split panes and draft validation.
        if self.blocking_dialog_open() || self.editor_blocks_host_navigation() {
            search.restore_focus(ctx);
            return false;
        }
        match search.show(ctx) {
            Choice::Open(id) if self.host.workspace.tab(id).is_some() => {
                self.actions.push_front(Action::Activate(id));
            }
            Choice::Pending => {
                self.tab_search = Some(search);
                return true;
            }
            _ => {}
        }
        search.restore_focus(ctx);
        ctx.request_repaint();
        true
    }
}

#[derive(Debug, PartialEq)]
enum Choice {
    Open(TabId),
    Pending,
    Cancel,
}

impl Search {
    fn new(workspace: &Workspace, previous_focus: Option<egui::Id>) -> Self {
        let entries: Vec<_> = workspace
            .tabs()
            .iter()
            .map(|t| {
                let location = t
                    .path
                    .as_deref()
                    .and_then(Path::parent)
                    .map(tabs::display_path)
                    .unwrap_or_else(|| kind_name(t.kind).to_owned());
                Entry {
                    id: t.id,
                    kind: t.kind,
                    dirty: t.is_dirty(),
                    title: t.title.clone(),
                    name_folded: t.title.to_lowercase(),
                    path_folded: location.to_lowercase(),
                    location,
                }
            })
            .collect();
        let highlighted = entries
            .iter()
            .position(|e| Some(e.id) == workspace.active())
            .unwrap_or(0);
        Self {
            rows: (0..entries.len()).collect(),
            entries,
            query: String::new(),
            highlighted,
            reveal: true,
            composing: false,
            previous_focus,
        }
    }

    fn restore_focus(&self, ctx: &egui::Context) {
        ctx.memory_mut(|m| {
            if let Some(id) = self.previous_focus {
                m.request_focus(id);
            } else {
                m.stop_text_input();
            }
        });
    }

    fn filter(&mut self) {
        let folded = self.query.to_lowercase();
        let words: Vec<_> = folded.split_whitespace().collect();
        self.rows.clear();
        for (i, entry) in self.entries.iter().enumerate() {
            if words
                .iter()
                .all(|word| entry.name_folded.contains(word) || entry.path_folded.contains(word))
            {
                self.rows.push(i);
            }
        }
        // A term matching the filename is more useful than the same term
        // in a shared parent folder. Ties stay in tab order.
        self.rows.sort_by_key(|&i| {
            words
                .iter()
                .filter(|word| !self.entries[i].name_folded.contains(**word))
                .count()
        });
        self.highlighted = 0;
        self.reveal = true;
    }

    fn keys(&mut self, input: &mut egui::InputState) -> (bool, bool, bool, bool) {
        let mut ime = self.composing;
        for e in &input.events {
            if let egui::Event::Ime(event) = e {
                self.composing =
                    matches!(event, egui::ImeEvent::Preedit{text,..} if !text.is_empty());
                ime |= self.composing || matches!(event, egui::ImeEvent::Commit(_));
            }
        }
        if ime {
            return (false, false, false, false);
        }
        (
            input.consume_key(Modifiers::NONE, Key::ArrowUp),
            input.consume_key(Modifiers::NONE, Key::ArrowDown),
            input.consume_key(Modifiers::NONE, Key::Enter),
            input.consume_key(Modifiers::NONE, Key::Escape),
        )
    }

    fn field(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add_space(5.0);
            let (icon, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
            icons::paint(
                ui.painter(),
                icon,
                Icon::Search,
                ui.visuals().weak_text_color(),
            );
            let width = (ui.available_width() - 38.0).max(1.0);
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .hint_text(tr("搜索已打开的文件名或目录…"))
                    .font(FontId::proportional(15.0))
                    .frame(egui::Frame::NONE)
                    .margin(vec2(2.0, 7.0))
                    .desired_width(width),
            );
            let clear = !self.query.is_empty()
                && icons::icon_button(ui, Icon::Close, tr("清除搜索"), 28.0).clicked();
            if clear {
                self.query.clear();
            }
            if !field.has_focus() || clear {
                field.request_focus();
            }
            if field.changed() || clear {
                self.filter();
            }
        });
        ui.separator();
    }

    fn show(&mut self, ctx: &egui::Context) -> Choice {
        let id = egui::Id::unique("weave-search-open-tabs");
        let (up, down, enter, cancel) = ctx.input_mut(|input| self.keys(input));
        if cancel {
            return Choice::Cancel;
        }
        let width = (ctx.content_rect().width() - 40.0).clamp(1.0, 560.0);
        let max_height = (ctx.content_rect().height() - 170.0).clamp(ROW, ROW * 8.0);
        let mut choice = Choice::Pending;
        let modal = egui::Modal::new(id)
            .area(
                egui::Modal::default_area(id)
                    .anchor(Align2::CENTER_TOP, vec2(0.0, 56.0))
                    .default_width(width),
            )
            .backdrop_color(Color32::from_black_alpha(45))
            .frame(
                egui::Frame::popup(&ctx.global_style())
                    .inner_margin(egui::Margin::same(8))
                    .corner_radius(9),
            )
            .show(ctx, |ui| {
                ui.set_width(width);
                self.field(ui);
                let count = self.rows.len();
                if count == 0 {
                    ui.label(RichText::new(tr("没有匹配的标签")).weak());
                    return;
                }
                if up || down {
                    self.highlighted = (self.highlighted + if up { count - 1 } else { 1 }) % count;
                    self.reveal = true;
                }
                if enter {
                    choice = Choice::Open(self.entries[self.rows[self.highlighted]].id);
                }
                let mut list = egui::ScrollArea::vertical()
                    .max_height(max_height)
                    .animated(false);
                if std::mem::take(&mut self.reveal) {
                    let center = (self.highlighted as f32 + 0.5) * ROW;
                    let bottom = (count as f32 * ROW - max_height).max(0.0);
                    list =
                        list.vertical_scroll_offset((center - max_height * 0.5).clamp(0.0, bottom));
                }
                ui.spacing_mut().item_spacing.y = 0.0;
                list.show_rows(ui, ROW, count, |ui, visible| {
                    for row in visible {
                        let entry = &self.entries[self.rows[row]];
                        if entry.button(ui, row == self.highlighted) {
                            choice = Choice::Open(entry.id);
                        }
                    }
                });
                ui.add_space(5.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr("↑ ↓ 选择    Enter 切换    Esc 取消"))
                            .small()
                            .weak(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{} / {count}", self.highlighted + 1))
                                .small()
                                .weak(),
                        );
                    });
                });
            });
        if modal.backdrop_response.clicked() {
            Choice::Cancel
        } else {
            choice
        }
    }
}

impl Entry {
    fn button(&self, ui: &mut egui::Ui, selected: bool) -> bool {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        let response = ui.interact(rect, ui.scope_id().with(self.id), Sense::click());
        let label = if self.dirty {
            format!("• {}", self.title)
        } else {
            self.title.clone()
        };
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::Button,
                true,
                selected,
                format!("{label}  {}", self.location),
            )
        });
        let visuals = ui.visuals();
        if selected || response.hovered() {
            let fill = if selected {
                visuals.selection.bg_fill
            } else {
                visuals.widgets.hovered.weak_bg_fill
            };
            ui.painter().rect_filled(rect.shrink(1.0), 5, fill);
        }
        icons::document(
            ui.painter(),
            Rect::from_center_size(rect.left_center() + vec2(20.0, 0.0), vec2(22.0, 22.0)),
            self.kind,
        );
        let color = if selected {
            visuals.selection.stroke.color
        } else {
            visuals.text_color()
        };
        let detail = if selected {
            color
        } else {
            visuals.weak_text_color()
        };
        let clip = ui.painter().with_clip_rect(rect.shrink2(vec2(8.0, 0.0)));
        let left = rect.left() + 38.0;
        let title_rect = clip.text(
            egui::pos2(left, rect.center().y - 8.5),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(14.0),
            color,
        );
        // Keep the immediate parent visible for same-named files under long prefixes.
        let font = FontId::proportional(12.0);
        let galley = clip.layout_no_wrap(self.location.clone(), font, detail);
        let path_rect = Rect::from_min_max(
            egui::pos2(left, rect.top()),
            rect.right_bottom() - vec2(8.0, 0.0),
        );
        let x = left.min(path_rect.right() - galley.size().x);
        let y = rect.center().y + 9.0 - galley.size().y * 0.5;
        clip.with_clip_rect(path_rect)
            .galley(egui::pos2(x, y), galley, detail);
        if x < left || title_rect.right() > path_rect.right() {
            response
                .on_hover_ui(|ui| {
                    ui.label(&self.title);
                    ui.weak(&self.location);
                })
                .clicked()
        } else {
            response.clicked()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Workspace {
        let mut w = Workspace::default();
        for (path, title) in [
            ("north/4", "收支.csv"),
            ("south/3", "收支.csv"),
            ("south", "North.txt"),
        ] {
            w.add(
                DocumentKind::PlainText,
                title,
                Some(Path::new(path).join(title)),
            )
            .unwrap();
        }
        w.add(DocumentKind::Markdown, "Draft", None).unwrap();
        w
    }

    #[test]
    fn match_file_and_parent_in_either_order_and_prefer_a_filename() {
        let workspace = names();
        let mut search = Search::new(&workspace, None);
        assert_eq!(search.highlighted, 3);
        for (q, expected) in [
            ("收支", vec![0, 1]),
            ("sOUTH  收支 ", vec![1]),
            ("收支 South", vec![1]),
            ("north", vec![2, 0]),
            ("DRAFT", vec![3]),
            ("draft not here", vec![]),
            ("  ", vec![0, 1, 2, 3]),
        ] {
            search.query = q.to_owned();
            search.filter();
            assert_eq!(search.rows, expected, "{q}");
        }
    }

    fn show(search: &mut Search, ctx: &egui::Context, events: Vec<egui::Event>) -> Choice {
        let input = egui::RawInput {
            events,
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))),
            focused: true,
            ..Default::default()
        };
        let mut result = Choice::Pending;
        ctx.run_ui(input, |ui| {
            let choice = search.show(ui.ctx());
            if choice != Choice::Pending {
                result = choice;
            }
        })
        .textures_delta
        .clear();
        result
    }

    fn press(key: Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    #[test]
    fn keyboard_wrap_filter_empty_and_cancel() {
        let workspace = names();
        let ctx = egui::Context::default();
        let mut search = Search::new(&workspace, None);
        assert_eq!(show(&mut search, &ctx, vec![]), Choice::Pending);
        show(&mut search, &ctx, vec![press(Key::ArrowDown)]);
        assert_eq!(search.highlighted, 0);
        show(&mut search, &ctx, vec![press(Key::ArrowUp)]);
        assert_eq!(search.highlighted, 3);
        show(&mut search, &ctx, vec![egui::Event::Text("支".to_owned())]);
        assert_eq!(search.rows, vec![0, 1]);
        show(&mut search, &ctx, vec![press(Key::ArrowDown)]);
        let id = workspace.tabs()[1].id;
        assert_eq!(
            show(&mut search, &ctx, vec![press(Key::Enter)]),
            Choice::Open(id)
        );
        show(&mut search, &ctx, vec![egui::Event::Text("x".to_owned())]);
        assert!(search.rows.is_empty());
        assert_eq!(
            show(&mut search, &ctx, vec![press(Key::Enter)]),
            Choice::Pending
        );
        assert_eq!(
            show(&mut search, &ctx, vec![press(Key::Escape)]),
            Choice::Cancel
        );
    }

    #[test]
    fn committing_ime_text_never_opens_a_tab_in_the_same_frame() {
        let workspace = names();
        let ctx = egui::Context::default();
        let mut search = Search::new(&workspace, None);
        show(&mut search, &ctx, vec![]);
        let preedit = egui::Event::Ime(egui::ImeEvent::Preedit {
            text: "shou".into(),
            active_range_chars: None,
        });
        assert_eq!(show(&mut search, &ctx, vec![preedit]), Choice::Pending);
        let commit = egui::Event::Ime(egui::ImeEvent::Commit("收".into()));
        assert_eq!(
            show(&mut search, &ctx, vec![commit, press(Key::Enter)]),
            Choice::Pending
        );
        assert_eq!(search.rows, vec![0, 1]);
        assert_eq!(
            show(&mut search, &ctx, vec![press(Key::Enter)]),
            Choice::Open(workspace.tabs()[0].id)
        );
    }
}
