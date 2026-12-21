//! Only visible tabs need text layout, drawing, accessibility nodes and hit tests.
//! The scroll extent and the position of a hidden tab follow from the fixed pitch.

use super::*;
use weave_workspace::{Tab, Workspace};

const WIDTH: f32 = 198.0;
const GAP: f32 = 2.0;
const STEP: f32 = WIDTH + GAP;
const BUTTONS: f32 = 42.0 + 28.0 + 56.0 + 3.0 * 4.0; // New, Search, Split and gaps

impl WeaveApp {
    pub(super) fn file_tabs(&mut self, ui: &mut egui::Ui) {
        let workspace = &self.host.workspace;
        let tabs = workspace.tabs();
        if tabs.is_empty() {
            ui.label(RichText::new("Weave Office").size(13.0));
            ui.add_space(12.0);
            self.tab_scroll = 0.0;
            self.reveal_tab = None;
            return;
        }
        let extent = tabs.len() as f32 * STEP - GAP;
        let width = (ui.available_width() - BUTTONS).max(1.0);
        if let Some(index) = self
            .reveal_tab
            .take()
            .and_then(|id| tabs.iter().position(|t| t.id == id))
        {
            let left = index as f32 * STEP;
            if left < self.tab_scroll || left + WIDTH > self.tab_scroll + width {
                self.tab_scroll = left + (WIDTH - width) * 0.5;
            }
        }
        self.tab_scroll = self.tab_scroll.clamp(0.0, (extent - width).max(0.0));
        let area = egui::ScrollArea::horizontal()
            .id_salt("file-tabs")
            .max_width(width)
            .min_scrolled_width(1.0)
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .animated(false)
            .horizontal_scroll_offset(self.tab_scroll)
            .show_viewport(ui, |ui, viewport| {
                let (strip, _) =
                    ui.allocate_exact_size(egui::vec2(extent, 28.0), egui::Sense::hover());
                let first = (viewport.left() / STEP).floor() as usize;
                let end = ((viewport.right() / STEP).ceil() as usize).min(tabs.len());
                for (index, tab) in tabs.iter().enumerate().take(end).skip(first) {
                    let rect = egui::Rect::from_min_size(
                        strip.min + egui::vec2(index as f32 * STEP, 0.0),
                        egui::vec2(WIDTH, 28.0),
                    );
                    tab_button(ui, rect, tab, workspace, &mut self.actions);
                }
            });
        self.tab_scroll = area.state.clamped_offset().x;
    }
}

fn tab_button(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    tab: &Tab,
    workspace: &Workspace,
    actions: &mut VecDeque<Action>,
) {
    let (id, kind, title, dirty) = (tab.id, tab.kind, tab.title.as_str(), tab.is_dirty());
    let selected = workspace.active() == Some(id);
    let body = egui::Rect::from_min_max(rect.min, rect.max - egui::vec2(28.0, 0.0));
    let response = ui.interact(
        body,
        ui.scope_id().with(("file-tab", id)),
        egui::Sense::click_and_drag(),
    );
    response.widget_info(|| {
        let caption = if dirty {
            format!("{title} •")
        } else {
            title.to_owned()
        };
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, caption)
    });
    let fill = if selected {
        ui.visuals().window_fill()
    } else if response.hovered() {
        ui.visuals().widgets.hovered.weak_bg_fill
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(
        rect,
        egui::CornerRadius {
            nw: 5,
            ne: 5,
            sw: 0,
            se: 0,
        },
        fill,
    );
    if !selected {
        ui.painter().vline(
            rect.right(),
            rect.y_range().shrink(6.0),
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
    }
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 17.0, rect.center().y),
        egui::vec2(20.0, 20.0),
    );
    crate::icons::document(ui.painter(), icon_rect, kind);
    let icon_response = ui.interact(
        icon_rect,
        ui.scope_id().with(("file-icon", id)),
        egui::Sense::hover(),
    );
    icon_response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Image,
            true,
            tr("{kind}图标").replace("{kind}", kind_name(kind)),
        )
    });
    // Ellipsize only once. Leave a separate spot for the dirty marker
    // so even the longest filename cannot hide an unsaved edit.
    if dirty {
        ui.painter().circle_filled(
            egui::pos2(body.right() - 7.0, body.center().y),
            3.0,
            ui.visuals().hyperlink_color,
        );
    }
    let mut job = egui::text::LayoutJob::simple(
        title.to_owned(),
        egui::FontId::proportional(13.0),
        ui.visuals().text_color(),
        body.width() - if dirty { 48.0 } else { 38.0 },
    );
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(
        egui::pos2(rect.left() + 32.0, rect.center().y - galley.size().y / 2.0),
        galley,
        ui.visuals().text_color(),
    );
    if response.clicked() {
        actions.push_back(Action::Activate(id));
    }
    response.dnd_set_drag_payload(id);
    if let Some(from) = response.dnd_release_payload::<TabId>() {
        actions.push_back(Action::Reorder(*from, id));
    }
    response.context_menu(|ui| {
        if ui.button(tr("关闭")).clicked() {
            actions.push_back(Action::Close(vec![id], false));
            ui.close();
        }
        if ui.button(tr("关闭其他标签")).clicked() {
            let ids = workspace
                .tabs()
                .iter()
                .filter(|t| t.id != id)
                .map(|t| t.id)
                .collect();
            actions.push_back(Action::Close(ids, false));
            ui.close();
        }
        if ui.button(tr("在右侧打开")).clicked() {
            actions.push_back(Action::Split(
                crate::panes::SplitAxis::LeftRight,
                Some(id),
                None,
            ));
            ui.close();
        }
        if ui.button(tr("在下方打开")).clicked() {
            actions.push_back(Action::Split(
                crate::panes::SplitAxis::TopBottom,
                Some(id),
                None,
            ));
            ui.close();
        }
    });
    response.on_hover_ui(|ui| {
        if let Some(path) = tab.path.as_deref() {
            ui.label(display_path(path));
        } else {
            ui.label(title);
        }
    });
    let close_rect =
        egui::Rect::from_min_max(egui::pos2(rect.right() - 28.0, rect.top()), rect.max);
    let close = ui.interact(
        close_rect,
        ui.scope_id().with(("file-close", id)),
        egui::Sense::click(),
    );
    close.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            ui.is_enabled(),
            tr("关闭 {title}").replace("{title}", title),
        )
    });
    if close.hovered() {
        ui.painter().rect_filled(
            close_rect.shrink(4.0),
            3,
            ui.visuals().widgets.hovered.weak_bg_fill,
        );
    }
    crate::icons::paint(
        ui.painter(),
        egui::Rect::from_center_size(close_rect.center(), egui::vec2(13.0, 13.0)),
        crate::icons::Icon::Close,
        ui.visuals().weak_text_color(),
    );
    if close.on_hover_text(tr("关闭标签")).clicked() {
        actions.push_back(Action::Close(vec![id], false));
    }
}

/// Show normal drive and UNC names, retaining verbatim paths for all I/O.
pub(super) fn display_path(path: &Path) -> String {
    let name = path.to_string_lossy();
    if cfg!(windows) {
        if let Some(tail) = name.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{tail}");
        }
        if let Some(tail) = name.strip_prefix(r"\\?\")
            && tail.as_bytes().get(1) == Some(&b':')
        {
            return tail.to_owned();
        }
    }
    name.into_owned()
}

/// Draw the two-line label shared by the tab finder and recovery picker.
/// Returns whether the text was clipped and needs a full-path tooltip.
pub(super) fn document_caption(
    ui: &egui::Ui,
    rect: egui::Rect,
    kind: DocumentKind,
    label: &str,
    location: &str,
    selected: bool,
) -> bool {
    use crate::icons;
    use egui::{FontId, Rect, vec2};
    let visuals = ui.visuals();
    icons::document(
        ui.painter(),
        Rect::from_center_size(rect.left_center() + vec2(20.0, 0.0), vec2(22.0, 22.0)),
        kind,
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
    let mut title = egui::text::LayoutJob::simple(
        label.to_owned(),
        FontId::proportional(14.0),
        color,
        (rect.right() - 8.0 - left).max(1.0),
    );
    title.wrap.max_rows = 1;
    title.wrap.break_anywhere = true;
    let title = clip.layout_job(title);
    let elided = title.elided;
    let top = rect.center().y - 8.5 - title.size().y * 0.5;
    clip.galley(egui::pos2(left, top), title, color);
    // Keep the immediate parent visible for same-named files under long prefixes.
    let font = FontId::proportional(12.0);
    let galley = clip.layout_no_wrap(location.to_owned(), font, detail);
    let path_rect = Rect::from_min_max(
        egui::pos2(left, rect.top()),
        rect.right_bottom() - vec2(8.0, 0.0),
    );
    let x = left.min(path_rect.right() - galley.size().x);
    let y = rect.center().y + 9.0 - galley.size().y * 0.5;
    clip.with_clip_rect(path_rect)
        .galley(egui::pos2(x, y), galley, detail);
    x < left || elided
}
