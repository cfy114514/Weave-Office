//! The design view: the document laid out on a page, painted, and edited in place.

use crate::dom::Document;
use crate::edit::{self, Pos};
use crate::layout::{self, Families, Item, Page};
use crate::style::Border;
use crate::{Canvas, RichApp, Selection, caret};
use egui::epaint::{CornerRadius, RectShape, Shadow};
use egui::{Color32, FontFamily, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};

/// Width of the phone canvas, in points (a common phone's CSS width).
pub const PHONE_WIDTH: f32 = 375.0;
const MARGIN: f32 = 24.0;

#[derive(Default)]
pub struct Cache {
    /// Revision parsed from source (or serialized after a design edit).
    pub(crate) generation: u64,
    pub(crate) doc: Option<Document>,
    pub(crate) ranges: crate::dom::TextRanges,
    /// Content changed in one run. Never use stale hit testing or
    /// selection geometry before the next ensure_page.
    reflow: Option<(usize, f32, Page)>,
    pub(crate) has_scripts: bool,
    pub(crate) selection: Option<crate::Selection>,
    /// The input time of the current frame, for grouping typing into undo steps.
    pub(crate) time: f64,
    /// The page and the width it was laid out at.
    pub(crate) page: Option<(f32, Page)>,
    /// Computed styles of the document's nodes.
    pub(crate) styles: Option<Vec<crate::style::Style>>,
    /// Four formatting toggles share one traversal of the selected text.
    pub(crate) selected_style: Option<(Selection, [bool; 4])>,
    /// Cached with the viewport's current fonts and DPI, like the page's glyphs.
    font_probe: Option<std::sync::Arc<egui::Galley>>,
    /// Characters on the page (for the status bar).
    characters: usize,
    /// Where vertical caret moves keep to, in page coordinates.
    goal_x: Option<f32>,
    /// Text the input method is composing at the caret.
    preedit: String,
    focused: bool,
    ime_generation: u64,
    /// Give the page the keyboard again (after a ribbon click).
    pub(crate) refocus: bool,
    /// Scroll the caret into view after the next layout.
    reveal: bool,
}

impl Cache {
    pub(crate) fn invalidate_run(&mut self, node: usize) {
        if let Some((width, page)) = self.page.take() {
            self.reflow = Some((node, width, page));
        } else if self.reflow.as_ref().is_some_and(|(id, _, _)| *id != node) {
            self.invalidate_page();
        }
    }

    pub(crate) fn invalidate_page(&mut self) {
        if let Some((_, page)) = self.page.take() {
            release_page(page);
        }
        if let Some((_, _, page)) = self.reflow.take() {
            release_page(page);
        }
    }
}

/// Dropping thousands of glyph buffers can itself block multiple frames.
/// At most one large obsolete page is released off-thread, with no backlog.
/// On a busy worker or if spawning fails, release on the current thread.
fn release_page(page: Page) {
    #[cfg(not(target_arch = "wasm32"))]
    if page.items.len() >= 4096 {
        use std::sync::atomic::{AtomicBool, Ordering};
        static BUSY: AtomicBool = AtomicBool::new(false);
        if !BUSY.swap(true, Ordering::AcqRel) {
            let worker = std::thread::Builder::new()
                .name("weave-release-layout".into())
                .spawn(move || {
                    drop(page);
                    BUSY.store(false, Ordering::Release);
                });
            if worker.is_err() {
                BUSY.store(false, Ordering::Release);
            }
        }
    }
}

pub fn show(app: &mut RichApp, ui: &mut Ui) {
    weave_text_editor::ensure_fonts(ui.ctx());
    app.cache.time = ui.input(|i| i.time);
    if app.ribbon_tab.is_some() {
        egui::Panel::top("weave-rich-commands")
            .exact_size(36.0)
            .frame(
                egui::Frame::NONE
                    .fill(ui.visuals().panel_fill)
                    .inner_margin(egui::Margin::symmetric(10, 4)),
            )
            .show(ui, |ui| app.design_ribbon(ui));
    }
    app.sync_document();
    egui::Panel::bottom("weave-rich-status")
        .exact_size(24.0)
        .frame(
            egui::Frame::NONE
                .fill(ui.visuals().panel_fill)
                .inner_margin(egui::Margin::symmetric(10, 2)),
        )
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(egui::RichText::new(app.tr("设计视图")).small());
                ui.separator();
                let count = app.cache.characters;
                let words = if app.zh {
                    format!("{count} 字")
                } else {
                    format!("{count} characters")
                };
                ui.label(egui::RichText::new(words).small().weak());
                if app.cache.has_scripts {
                    ui.separator();
                    ui.label(
                        egui::RichText::new(
                            app.tr("页面使用了脚本或样式表,设计视图只按行内样式显示"),
                        )
                        .small()
                        .weak(),
                    );
                }
            });
        });
    let surround = if ui.visuals().dark_mode {
        Color32::from_gray(30)
    } else {
        Color32::from_gray(236)
    };
    egui::CentralPanel::no_frame()
        .frame(egui::Frame::NONE.fill(surround))
        .show(ui, |ui| canvas(app, ui));
}

fn families(ctx: &egui::Context) -> Families {
    let bold = FontFamily::Name(weave_text_editor::layout::BOLD_FAMILY.into());
    let mono = FontFamily::Name(weave_text_editor::layout::MONO_FAMILY.into());
    ctx.fonts(|fonts| {
        let defined = &fonts.definitions().families;
        Families {
            regular: FontFamily::Proportional,
            bold: if defined.contains_key(&bold) {
                bold
            } else {
                FontFamily::Proportional
            },
            mono: if defined.contains_key(&mono) {
                mono
            } else {
                FontFamily::Monospace
            },
        }
    })
}

/// Replacing fonts can invalidate glyph coordinates even at the same scale.
fn ensure_page(app: &mut RichApp, ctx: &egui::Context, width: f32) {
    let probe = ctx.fonts_mut(|fonts| {
        fonts.layout_no_wrap("0".into(), egui::FontId::proportional(14.0), Color32::BLACK)
    });
    let same_fonts = app
        .cache
        .font_probe
        .as_ref()
        .is_some_and(|previous| std::sync::Arc::ptr_eq(previous, &probe));
    if let Some((w, _)) = &app.cache.page
        && *w == width
        && same_fonts
    {
        return;
    }
    if let Some(doc) = &app.cache.doc {
        let families = families(ctx);
        let styles = app
            .cache
            .styles
            .get_or_insert_with(|| crate::style::compute_all(doc));
        if let Some((node, w, mut page)) = app.cache.reflow.take() {
            if same_fonts
                && width == w
                && let Some((old, new)) =
                    page.refresh_text(node, doc, styles, ctx, &families, width)
            {
                app.cache.characters = app.cache.characters.saturating_sub(old) + new;
                app.cache.page = Some((width, page));
                return;
            }
            release_page(page);
        }
        if let Some((_, page)) = app.cache.page.take() {
            release_page(page);
        }
        let page = layout::layout_styled(doc, width, ctx, &families, &mut app.images, styles);
        app.images.finish_layout();
        app.cache.characters = page
            .items
            .iter()
            .map(|item| match item {
                Item::Text { galley, map, .. } if !map.is_empty() => {
                    layout::character_count(galley)
                }
                _ => 0,
            })
            .sum();
        app.cache.page = Some((width, page));
        app.cache.font_probe = Some(probe);
    }
}

#[test]
fn page_cache_tracks_the_font_atlas_and_relative_image_folder() {
    let mut app = RichApp::from_bytes("note.html", b"<p>Weave</p><img src='local.png'>").unwrap();
    app.sync_document();
    let render = |app: &mut RichApp, ctx: &egui::Context| {
        ctx.run_ui(Default::default(), |ui| {
            ensure_page(app, ui.ctx(), PHONE_WIDTH)
        })
        .drop_without_applying_deltas();
        app.cache
            .page
            .as_ref()
            .unwrap()
            .1
            .items
            .iter()
            .find_map(|item| {
                if let Item::Text { galley, .. } = item {
                    Some(galley.clone())
                } else {
                    None
                }
            })
            .unwrap()
    };
    let ctx = egui::Context::default();
    let first = render(&mut app, &ctx);
    assert!(std::sync::Arc::ptr_eq(&first, &render(&mut app, &ctx)));
    let fresh = egui::Context::default();
    let next = render(&mut app, &fresh);
    assert!(!std::sync::Arc::ptr_eq(&first, &next));
    app.set_path(Some("elsewhere/note.html".into()));
    assert!(app.cache.page.is_none());
    assert!(!app.dirty());
}

fn canvas(app: &mut RichApp, ui: &mut Ui) {
    let available = ui.available_width();
    let width = match app.canvas {
        Canvas::Phone => PHONE_WIDTH,
        Canvas::Desktop => (available - MARGIN * 2.0).clamp(320.0, 1200.0),
    }
    .round();
    ensure_page(app, ui.ctx(), width);
    let Some((_, page)) = &app.cache.page else {
        return;
    };
    let size = page.size;
    egui::ScrollArea::both()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let total = vec2(
                (size.x + MARGIN * 2.0).max(ui.available_width()),
                size.y + MARGIN * 2.0,
            );
            let (rect, response) = ui.allocate_exact_size(total, Sense::click_and_drag());
            let left = if size.x + MARGIN * 2.0 <= rect.width() {
                rect.center().x - size.x / 2.0
            } else {
                rect.min.x + MARGIN
            };
            let origin = pos2(left.round(), rect.min.y + MARGIN);
            if response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
            }
            pointer(app, ui, &response, origin);
            if std::mem::take(&mut app.cache.refocus) {
                response.request_focus();
            }
            let focused = response.has_focus();
            if focused && !app.cache.focused {
                app.cache.ime_generation = app.cache.ime_generation.wrapping_add(1).max(1);
            }
            app.cache.focused = focused;
            if focused {
                ui.memory_mut(|m| {
                    m.set_focus_lock_filter(
                        response.id,
                        egui::EventFilter {
                            tab: true,
                            horizontal_arrows: true,
                            vertical_arrows: true,
                            escape: false,
                        },
                    )
                });
                keyboard(app, ui);
            }
            app.sync_document();
            ensure_page(app, ui.ctx(), width);
            let Some((_, page)) = app.cache.page.take() else {
                return;
            };
            let sheet = Rect::from_min_size(origin, page.size);
            let painter = ui.painter_at(ui.clip_rect());
            painter.add(
                Shadow {
                    offset: [0, 2],
                    blur: 12,
                    spread: 0,
                    color: Color32::from_black_alpha(40),
                }
                .as_shape(sheet, CornerRadius::same(2)),
            );
            painter.rect_filled(sheet, 2.0, page.background.unwrap_or(Color32::WHITE));
            let visible = ui.clip_rect();
            for index in page.candidates(visible.translate(-origin.to_vec2())) {
                let item = &page.items[index];
                let moved = item.rect().translate(origin.to_vec2());
                if !moved.intersects(visible) && moved.is_finite() {
                    continue;
                }
                paint(app, ui, &painter, item, origin.to_vec2());
            }
            app.images.finish_paint();
            paint_selection(app, ui, &painter, &page, origin, focused, response.id);
            app.cache.page = Some((width, page));
        });
}

/// Clicks place the caret, drags select, Shift+click extends, double and triple clicks select
/// a word and a paragraph.
fn pointer(app: &mut RichApp, ui: &Ui, response: &egui::Response, origin: Pos2) {
    let Some(point) = response.interact_pointer_pos() else {
        return;
    };
    let Some((_, page)) = &app.cache.page else {
        return;
    };
    let Some(doc) = &app.cache.doc else {
        return;
    };
    let Some(pos) = caret::hit(page, point - origin.to_vec2()).and_then(|s| caret::pos_of(page, s))
    else {
        return;
    };
    let pressed = ui.input(|i| i.pointer.primary_pressed());
    let shift = ui.input(|i| i.modifiers.shift);
    if response.triple_clicked() {
        let block = edit::block_of(doc, pos);
        let start = edit::start_of(doc, block);
        let end = edit::end_of(doc, block);
        app.cache.selection = Some(Selection {
            anchor: start,
            focus: end,
        });
    } else if response.double_clicked() {
        app.cache.selection = Some(word_at(doc, pos));
    } else if pressed {
        response.request_focus();
        app.cache.preedit.clear();
        app.cache.selection = Some(match (shift, app.cache.selection) {
            (true, Some(sel)) => Selection {
                anchor: sel.anchor,
                focus: pos,
            },
            _ => Selection::caret(pos),
        });
        app.cache.goal_x = None;
    } else if response.dragged()
        && let Some(sel) = app.cache.selection
    {
        app.cache.selection = Some(Selection {
            anchor: sel.anchor,
            focus: pos,
        });
    }
}

/// The word (a run of letters and digits, or of CJK characters) around a position.
fn word_at(doc: &Document, pos: Pos) -> Selection {
    let Some(text) = doc.text(pos.node) else {
        return Selection::caret(pos);
    };
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut start = pos.offset;
    while let Some(c) = text[..start].chars().next_back()
        && is_word(c)
    {
        start -= c.len_utf8();
    }
    let mut end = pos.offset;
    while let Some(c) = text[end..].chars().next()
        && is_word(c)
    {
        end += c.len_utf8();
    }
    if start == end
        && let Some(c) = text[end..].chars().next()
    {
        end += c.len_utf8();
    }
    Selection {
        anchor: Pos::new(pos.node, start),
        focus: Pos::new(pos.node, end),
    }
}

#[derive(Clone, Copy)]
enum Move {
    Char(bool),
    Line(bool),
    LineEdge(bool),
    DocumentEdge(bool),
}

fn keyboard(app: &mut RichApp, ui: &Ui) {
    let events = ui.input(|i| i.events.clone());
    for event in events {
        match event {
            egui::Event::Text(text) if app.cache.preedit.is_empty() => {
                app.type_text(&text);
                app.cache.reveal = true;
            }
            egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => {
                app.cache.preedit = text;
            }
            egui::Event::Ime(egui::ImeEvent::Commit(text)) => {
                app.cache.preedit.clear();
                if text == "\n" || text == "\r" {
                    continue;
                }
                app.type_text(&text);
                app.cache.reveal = true;
            }
            egui::Event::Copy => {
                if let Some(text) = app.copy_to_clipboard() {
                    ui.ctx().copy_text(text);
                }
            }
            egui::Event::Cut if app.selection().is_some_and(|s| !s.is_empty()) => {
                if let Some(text) = app.copy_to_clipboard() {
                    ui.ctx().copy_text(text);
                }
                app.delete(false);
                app.cache.reveal = true;
            }
            egui::Event::Paste(text) => {
                app.paste_from_clipboard(&text);
                app.cache.reveal = true;
            }
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                if !app.cache.preedit.is_empty() {
                    continue;
                }
                key_press(app, key, modifiers);
            }
            _ => {}
        }
    }
}

fn key_press(app: &mut RichApp, key: egui::Key, modifiers: egui::Modifiers) {
    use egui::Key;
    let command = modifiers.command;
    let shift = modifiers.shift;
    // Word-wise moves (Alt on macOS, Ctrl elsewhere) move by character for now.
    let line_edge = if cfg!(target_os = "macos") {
        modifiers.mac_cmd
    } else {
        false
    };
    let run = |app: &mut RichApp, id: &str| {
        let _ = app.command(id, serde_json::json!({}));
    };
    match key {
        Key::Backspace => app.delete(false),
        Key::Delete => app.delete(true),
        Key::Enter => app.enter(shift),
        Key::Tab => app.type_text("\u{a0}\u{a0}\u{a0}\u{a0}"),
        Key::Escape => {
            if let Some(sel) = app.cache.selection {
                app.cache.selection = Some(Selection::caret(sel.focus));
            }
            return;
        }
        Key::A if command => {
            app.select_all();
            return;
        }
        Key::B if command => run(app, "format.bold"),
        Key::I if command => run(app, "format.italic"),
        Key::U if command => run(app, "format.underline"),
        Key::Z if command && shift => run(app, "edit.redo"),
        Key::Y if command => run(app, "edit.redo"),
        Key::Z if command => run(app, "edit.undo"),
        Key::ArrowLeft if line_edge => move_caret(app, Move::LineEdge(false), shift),
        Key::ArrowRight if line_edge => move_caret(app, Move::LineEdge(true), shift),
        Key::ArrowUp if command => move_caret(app, Move::DocumentEdge(false), shift),
        Key::ArrowDown if command => move_caret(app, Move::DocumentEdge(true), shift),
        Key::Home if command => move_caret(app, Move::DocumentEdge(false), shift),
        Key::End if command => move_caret(app, Move::DocumentEdge(true), shift),
        Key::ArrowLeft => move_caret(app, Move::Char(false), shift),
        Key::ArrowRight => move_caret(app, Move::Char(true), shift),
        Key::ArrowUp => move_caret(app, Move::Line(false), shift),
        Key::ArrowDown => move_caret(app, Move::Line(true), shift),
        Key::Home => move_caret(app, Move::LineEdge(false), shift),
        Key::End => move_caret(app, Move::LineEdge(true), shift),
        _ => return,
    }
    app.cache.reveal = true;
}

fn move_caret(app: &mut RichApp, how: Move, extend: bool) {
    app.sync_document();
    let Some((_, page)) = &app.cache.page else {
        return;
    };
    let Some(doc) = &app.cache.doc else {
        return;
    };
    let Some(sel) = app.cache.selection else {
        return;
    };
    // Left or Right with a selection goes to its start or end.
    if let Move::Char(forward) = how
        && !extend
        && !sel.is_empty()
    {
        let (start, end) = edit::ordered(doc, sel.anchor, sel.focus);
        app.cache.selection = Some(Selection::caret(if forward { end } else { start }));
        app.cache.goal_x = None;
        return;
    }
    let target = match how {
        Move::DocumentEdge(end) => {
            let body = doc.body();
            if end {
                Some(edit::end_of(doc, body))
            } else {
                Some(edit::start_of(doc, body))
            }
        }
        _ => {
            let Some(spot) = caret::spot_of(page, doc, sel.focus) else {
                return;
            };
            let moved = match how {
                Move::Char(forward) => caret::step(page, spot, forward),
                Move::Line(down) => {
                    let x = app.cache.goal_x.unwrap_or_else(|| {
                        caret::caret_rect(page, spot).map_or(0.0, |r| r.center().x)
                    });
                    app.cache.goal_x = Some(x);
                    caret::line(page, spot, down, x)
                }
                Move::LineEdge(end) => caret::line_edge(page, spot, end),
                Move::DocumentEdge(_) => spot,
            };
            caret::pos_of(page, moved)
        }
    };
    if !matches!(how, Move::Line(_)) {
        app.cache.goal_x = None;
    }
    let Some(pos) = target else {
        return;
    };
    app.cache.selection = Some(if extend {
        Selection {
            anchor: sel.anchor,
            focus: pos,
        }
    } else {
        Selection::caret(pos)
    });
}

/// The selection's highlight, the caret, the input method's text and its position.
fn paint_selection(
    app: &mut RichApp,
    ui: &Ui,
    painter: &egui::Painter,
    page: &Page,
    origin: Pos2,
    focused: bool,
    id: egui::Id,
) {
    let (Some(sel), Some(doc)) = (app.cache.selection, &app.cache.doc) else {
        return;
    };
    let offset = origin.to_vec2();
    let highlight = if focused {
        Color32::from_rgba_unmultiplied(40, 120, 255, 70)
    } else {
        Color32::from_rgba_unmultiplied(120, 120, 120, 50)
    };
    let clip = painter.clip_rect().translate(-offset);
    for (item, range) in caret::selected_in(page, doc, sel.anchor, sel.focus, clip) {
        for rect in caret::range_rects_in(page, item, range, clip) {
            painter.rect_filled(rect.translate(offset), 0.0, highlight);
        }
    }
    let Some(spot) = caret::spot_of(page, doc, sel.focus) else {
        return;
    };
    let Some(caret) = caret::caret_rect(page, spot) else {
        return;
    };
    let caret = caret.translate(offset);
    if std::mem::take(&mut app.cache.reveal) {
        ui.scroll_to_rect(caret.expand(24.0), None);
    }
    if !focused {
        return;
    }
    let mut caret_rect = caret;
    if !app.cache.preedit.is_empty() {
        // The composition shows at the caret, underlined, over the text after it.
        let height = caret.height().max(12.0);
        let galley = painter.layout_no_wrap(
            app.cache.preedit.clone(),
            egui::FontId::proportional((height * 0.75).clamp(12.0, 32.0)),
            Color32::from_gray(20),
        );
        let at = pos2(caret.min.x, caret.max.y - galley.size().y);
        let rect = Rect::from_min_size(at, galley.size());
        painter.rect_filled(rect.expand(1.0), 2.0, Color32::from_rgb(255, 255, 240));
        painter.galley(at, galley, Color32::from_gray(20));
        painter.line_segment(
            [rect.left_bottom(), rect.right_bottom()],
            Stroke::new(1.0, Color32::from_gray(60)),
        );
        caret_rect =
            Rect::from_min_max(pos2(rect.max.x, caret.min.y), pos2(rect.max.x, caret.max.y));
    } else {
        painter.line_segment(
            [caret.center_top(), caret.center_bottom()],
            Stroke::new(1.5, Color32::from_rgb(20, 20, 20)),
        );
    }
    let to_global = ui
        .ctx()
        .layer_transform_to_global(ui.layer_id())
        .unwrap_or_default();
    let generation = app.cache.ime_generation.max(1);
    ui.ctx().output_mut(|o| {
        o.ime = Some(egui::output::IMEOutput::new(
            id,
            generation,
            egui::IMEPurpose::Normal,
            to_global * ui.clip_rect(),
            to_global * caret_rect,
        ));
    });
}

fn paint(app: &mut RichApp, ui: &Ui, painter: &egui::Painter, item: &Item, offset: Vec2) {
    match item {
        Item::Box {
            rect,
            fill,
            border,
            radius,
            ..
        } => {
            if !rect.is_finite() {
                return;
            }
            let rect = rect.translate(offset);
            let radius = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
            if let Some(fill) = fill {
                painter.rect_filled(rect, radius, *fill);
            }
            paint_border(painter, rect, border, radius);
        }
        Item::Text { pos, galley, .. } => {
            painter.galley(*pos + offset, galley.clone(), Color32::BLACK);
        }
        Item::Image {
            rect,
            src,
            alt,
            radius,
            ..
        } => {
            let rect = rect.translate(offset);
            match app.images.texture(ui.ctx(), src) {
                Some(texture) => {
                    let shape = RectShape::filled(rect, *radius, Color32::WHITE)
                        .with_texture(texture.id(), Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)));
                    painter.add(shape);
                }
                None => {
                    painter.rect_filled(rect, *radius, Color32::from_gray(232));
                    painter.rect_stroke(
                        rect,
                        *radius,
                        Stroke::new(1.0, Color32::from_gray(205)),
                        StrokeKind::Inside,
                    );
                    let label = if alt.is_empty() { "🖼" } else { alt.as_str() };
                    painter.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        label,
                        egui::FontId::proportional(13.0),
                        Color32::from_gray(120),
                    );
                }
            }
        }
    }
}

fn paint_border(painter: &egui::Painter, rect: Rect, border: &[Border; 4], radius: f32) {
    if border.iter().all(|b| b.width == 0.0) {
        return;
    }
    let uniform = border.iter().all(|b| *b == border[0]);
    if uniform && !border[0].dashed {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(border[0].width, border[0].color),
            StrokeKind::Inside,
        );
        return;
    }
    // Sides drawn one by one: top, right, bottom, left.
    let [top, right, bottom, left] = *border;
    let sides = [
        (
            top,
            Rect::from_min_max(rect.min, pos2(rect.max.x, rect.min.y + top.width)),
        ),
        (
            right,
            Rect::from_min_max(pos2(rect.max.x - right.width, rect.min.y), rect.max),
        ),
        (
            bottom,
            Rect::from_min_max(pos2(rect.min.x, rect.max.y - bottom.width), rect.max),
        ),
        (
            left,
            Rect::from_min_max(rect.min, pos2(rect.min.x + left.width, rect.max.y)),
        ),
    ];
    for (side, strip) in sides {
        if side.width <= 0.0 {
            continue;
        }
        if side.dashed {
            let horizontal = strip.width() >= strip.height();
            let (a, b) = if horizontal {
                (
                    pos2(strip.min.x, strip.center().y),
                    pos2(strip.max.x, strip.center().y),
                )
            } else {
                (
                    pos2(strip.center().x, strip.min.y),
                    pos2(strip.center().x, strip.max.y),
                )
            };
            let dash = (side.width * 3.0).max(3.0);
            painter.extend(egui::Shape::dashed_line(
                &[a, b],
                Stroke::new(side.width, side.color),
                dash,
                dash,
            ));
        } else {
            painter.rect_filled(strip, 0.0, side.color);
        }
    }
}

#[cfg(test)]
mod reflow_tests {
    use super::*;
    use std::sync::Arc;

    fn draw(app: &mut RichApp, ctx: &egui::Context, width: f32) {
        app.sync_document();
        ctx.run_ui(Default::default(), |ui| {
            ensure_page(app, ui.ctx(), width);
            let page = &app.cache.page.as_ref().unwrap().1;
            let doc = app.cache.doc.as_ref().unwrap();
            let full = layout::layout(doc, width, ui.ctx(), &families(ui.ctx()), &mut ());
            assert_eq!(full.size, page.size);
            assert_eq!(full.locations, page.locations);
            assert_eq!(full.items.len(), page.items.len());
            let mut characters = 0;
            for (item, rebuilt) in page.items.iter().zip(&full.items) {
                assert_eq!(item.rect(), rebuilt.rect());
                match (item, rebuilt) {
                    (
                        Item::Text { galley, map, .. },
                        Item::Text {
                            galley: fresh,
                            map: segs,
                            ..
                        },
                    ) => {
                        assert_eq!(map, segs);
                        assert_eq!(galley.job, fresh.job);
                        if !map.is_empty() {
                            characters += layout::character_count(galley);
                        }
                    }
                    (Item::Box { .. }, Item::Box { .. })
                    | (Item::Image { .. }, Item::Image { .. }) => {}
                    _ => panic!("unexpected item kind"),
                }
            }
            assert_eq!(app.cache.characters, characters);
        })
        .drop_without_applying_deltas();
    }

    fn target(app: &mut RichApp, s: &str) {
        let doc = app.document();
        let node = (0..doc.nodes.len())
            .find(|&i| doc.text(i) == Some(s))
            .unwrap();
        let offset = s.chars().next().unwrap().len_utf8();
        app.set_selection(Some(Selection::caret(Pos::new(node, offset))));
    }

    fn last_run(app: &RichApp) -> Arc<[layout::Seg]> {
        let page = &app.cache.page.as_ref().unwrap().1;
        page.items
            .iter()
            .rev()
            .find_map(|item| match item {
                Item::Text { map, .. } => Some(map.clone()),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn typing_keeps_unchanged_paragraphs_but_rebuilds_on_wrap_resize_and_font_change() {
        let mut app = RichApp::from_bytes(
            "edit.html",
            "<html><body><p>text <b>中文</b> <a href='a'>go</a></p><p>last</p></body></html>"
                .as_bytes(),
        )
        .unwrap();
        let ctx = egui::Context::default();
        draw(&mut app, &ctx, PHONE_WIDTH);
        let first = last_run(&app);
        target(&mut app, "中文");
        app.type_text("好");
        app.type_text("🙂");
        assert!(app.cache.page.is_none());
        draw(&mut app, &ctx, PHONE_WIDTH);
        assert!(Arc::ptr_eq(&first, &last_run(&app)));
        app.delete(false);
        draw(&mut app, &ctx, PHONE_WIDTH);
        assert!(Arc::ptr_eq(&first, &last_run(&app)));
        app.type_text(&"line ".repeat(65));
        draw(&mut app, &ctx, PHONE_WIDTH);
        let wrapped = last_run(&app);
        assert!(!Arc::ptr_eq(&first, &wrapped));
        app.type_text("x");
        draw(&mut app, &ctx, 200.0);
        let narrow = last_run(&app);
        assert!(!Arc::ptr_eq(&wrapped, &narrow));
        app.type_text("y");
        draw(&mut app, &egui::Context::default(), 200.0);
        assert!(!Arc::ptr_eq(&narrow, &last_run(&app)));
    }

    #[test]
    fn separate_runs_and_nested_layout_match_a_full_rebuild() {
        for html in [
            "<p>ab<br>cd</p><p>last</p>",
            "<div style='display:flex'><p>ab</p><p>cd</p></div><p>last</p>",
            "<table><tr><td>ab</td><td>cd</td></tr></table><p>last</p>",
            "<p>ab<img src='local.png'>cd</p><p>last</p>",
        ] {
            let mut app = RichApp::from_bytes("edit.html", html.as_bytes()).unwrap();
            let ctx = egui::Context::default();
            draw(&mut app, &ctx, PHONE_WIDTH);
            target(&mut app, "ab");
            app.type_text("xyz");
            draw(&mut app, &ctx, PHONE_WIDTH);
            target(&mut app, "cd");
            app.type_text("!");
            target(&mut app, "last");
            app.delete(true);
            draw(&mut app, &ctx, PHONE_WIDTH);
        }
    }
}
