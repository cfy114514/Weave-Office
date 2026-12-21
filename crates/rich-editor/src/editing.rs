//! Editing in the design view: the selection, and the changes typing, the keyboard, the
//! clipboard and the ribbon make to the document.
//!
//! The file's text stays the document. A change edits the parsed tree, serializes it, and
//! applies the difference to the text as one edit, so undo, saving and the source view all
//! keep working on the text. The edited tree is kept (not parsed again) so the selection's
//! nodes stay valid; a change made elsewhere (undo, the source view) parses the text again
//! and carries the selection over by text position or tree path.

use crate::RichApp;
use crate::dom::{Document, ROOT};
use crate::edit::{self, Anchor, Pos};
use crate::style::Style;
use serde_json::{Value, json};
use weave_text_editor::edit::{Edit, Selection as TextSelection};

/// What the design view has selected: `anchor` stays put while `focus` moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: Pos,
    pub focus: Pos,
}

impl Selection {
    pub fn caret(pos: Pos) -> Self {
        Self {
            anchor: pos,
            focus: pos,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.focus
    }
}

/// Reads one flavour of the clipboard.
pub type ReadClipboard = Box<dyn Fn() -> Option<String>>;
/// Puts HTML with its plain-text flavour on the clipboard.
pub type WriteClipboard = Box<dyn Fn(&str, &str) -> bool>;

/// How the host's clipboard is reached (rich HTML in and out).
pub struct ClipboardHooks {
    /// The HTML flavour on the clipboard, if any.
    pub read_html: ReadClipboard,
    /// The plain text on the clipboard, if any.
    pub read_text: ReadClipboard,
    pub write: WriteClipboard,
}

/// Inline formatting the ribbon toggles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    Bold,
    Italic,
    Underline,
    Strike,
}

impl Toggle {
    fn is_on(self, style: &Style) -> bool {
        match self {
            Toggle::Bold => style.bold,
            Toggle::Italic => style.italic,
            Toggle::Underline => style.underline,
            Toggle::Strike => style.strike,
        }
    }

    fn property(self) -> &'static str {
        match self {
            Toggle::Bold => "font-weight",
            Toggle::Italic => "font-style",
            Toggle::Underline | Toggle::Strike => "text-decoration",
        }
    }

    fn on(self) -> &'static str {
        match self {
            Toggle::Bold => "bold",
            Toggle::Italic => "italic",
            Toggle::Underline => "underline",
            Toggle::Strike => "line-through",
        }
    }

    fn off(self) -> &'static str {
        match self {
            Toggle::Bold => "normal",
            Toggle::Italic => "normal",
            Toggle::Underline | Toggle::Strike => "none",
        }
    }
}

/// A formatting edit can split one text node into many or wrap it in a
/// span. On undo/redo those paths disappear, but positions in the unchanged
/// text stream still identify the same characters. Other source edits keep
/// using the structural anchors, clamped to valid UTF-8 boundaries.
fn remap_selection(old: &Document, new: &Document, sel: Selection) -> Option<Selection> {
    fn runs(doc: &Document) -> Vec<(usize, &str)> {
        doc.descendants(ROOT)
            .into_iter()
            .filter_map(|node| doc.text(node).map(|s| (node, s)))
            .collect()
    }
    fn remap(from: &[(usize, &str)], to: &[(usize, &str)], pos: Pos) -> Option<Pos> {
        let i = from.iter().position(|&(node, _)| node == pos.node)?;
        let mut n = pos.offset + from[..i].iter().map(|(_, s)| s.len()).sum::<usize>();
        for &(node, text) in to {
            // At a formatting boundary, stay on the same side as the old caret.
            if n < text.len() || (n == text.len() && pos.offset > 0) {
                return Some(Pos::new(node, n));
            }
            n -= text.len();
        }
        None
    }
    if old.text(sel.anchor.node).is_some() && old.text(sel.focus.node).is_some() {
        let before = runs(old);
        let after = runs(new);
        if before
            .iter()
            .flat_map(|(_, s)| s.bytes())
            .eq(after.iter().flat_map(|(_, s)| s.bytes()))
            && let (Some(anchor), Some(focus)) = (
                remap(&before, &after, sel.anchor),
                remap(&before, &after, sel.focus),
            )
        {
            return Some(Selection { anchor, focus });
        }
    }
    Some(Selection {
        anchor: Anchor::of(old, sel.anchor).resolve(new)?,
        focus: Anchor::of(old, sel.focus).resolve(new)?,
    })
}

impl RichApp {
    /// Parse the text again if it changed outside the design view, carrying the selection.
    pub(crate) fn sync_document(&mut self) {
        if self.cache.doc.is_some() && self.cache.generation == self.source.generation() {
            return;
        }
        self.reparse_document();
    }

    fn reparse_document(&mut self) {
        let doc = Document::parse_indexed(self.source.text(), &mut self.cache.ranges);
        self.cache.has_scripts = doc.has_scripts_or_stylesheets();
        if let (Some(old), Some(sel)) = (&self.cache.doc, self.cache.selection) {
            self.cache.selection = remap_selection(old, &doc, sel);
        }
        self.cache.doc = Some(doc);
        self.cache.generation = self.source.generation();
        self.cache.invalidate_page();
        self.cache.styles = None;
        self.cache.selected_style = None;
    }

    /// The parsed document (parsed again if the text changed).
    pub fn document(&mut self) -> &Document {
        self.sync_document();
        self.cache.doc.as_ref().expect("synced")
    }

    pub fn selection(&self) -> Option<Selection> {
        self.cache.selection
    }

    pub fn set_selection(&mut self, selection: Option<Selection>) {
        self.sync_document();
        let doc = self.cache.doc.as_ref().expect("synced");
        self.cache.selection = selection.and_then(|sel| {
            Some(Selection {
                anchor: sel.anchor.clamped(doc)?,
                focus: sel.focus.clamped(doc)?,
            })
        });
    }

    /// The selection, or a caret at the start of the body when there is none.
    fn selection_or_start(&mut self) -> Selection {
        self.sync_document();
        if let Some(sel) = self.cache.selection {
            return sel;
        }
        let doc = self.cache.doc.as_mut().expect("synced");
        let body = doc.body();
        let start = edit::start_of(doc, body);
        Selection::caret(start)
    }

    /// Change the document: `change` gets the ordered selection and returns the new one.
    fn change(&mut self, typing: bool, change: impl FnOnce(&mut Document, Pos, Pos) -> Selection) {
        let sel = self.selection_or_start();
        let doc = self.cache.doc.as_mut().expect("synced");
        let (start, end) = edit::ordered(doc, sel.anchor, sel.focus);
        let selection = change(doc, start, end);
        let (text, live) = doc.serialize_indexed(&mut self.cache.ranges);
        let compact = doc.nodes.len() > live.saturating_mul(2).saturating_add(64);
        self.cache.selection = Some(selection);
        self.commit(text, typing);
        if compact {
            self.reparse_document();
        }
    }

    /// Make `text` the file's text as one edit (typing merges with the typing before it).
    fn commit(&mut self, text: String, typing: bool) {
        let old = self.source.text();
        if old == text {
            // A no-op property removal can still split text at the two
            // selection boundaries. Discard those transient nodes before
            // reusing cached layout and computed styles.
            self.reparse_document();
            return;
        }
        let edit = difference(old, &text, 0);
        if typing {
            self.source.apply_typing(edit, self.cache.time);
        } else {
            self.source.apply(edit);
        }
        self.cache.generation = self.source.generation();
        self.cache.invalidate_page();
        self.cache.styles = None;
        self.cache.selected_style = None;
        self.cache.has_scripts = self
            .cache
            .doc
            .as_ref()
            .is_some_and(Document::has_scripts_or_stylesheets);
    }

    /// A change inside a non-empty text run cannot change the tree,
    /// inherited styles or neighboring paragraphs. Patch just its source
    /// bytes, leaving unrelated markup (including its spelling) untouched.
    fn edit_run(&mut self, start: Pos, end: Pos, text: &str) -> bool {
        if start.node != end.node {
            return false;
        }
        let node = start.node;
        let Some(range) = self.cache.ranges.get(node) else {
            return false;
        };
        let Some(old) = self.source.text().get(range.clone()) else {
            return false;
        };
        let Some(doc) = self.cache.doc.as_mut() else {
            return false;
        };
        let Some(run) = doc.text_mut(node) else {
            return false;
        };
        // An empty or whitespace-only remainder can need wrapper cleanup,
        // a placeholder line break, or a different caret node.
        if run[..start.offset].trim().is_empty() && run[end.offset..].trim().is_empty() {
            return false;
        }
        run.replace_range(start.offset..end.offset, "");
        let caret = edit::insert_text(doc, start, text);
        self.cache.selection = Some(Selection::caret(caret));
        self.cache.selected_style = None;
        let new = doc.serialize_node(node);
        if new != old {
            let patch = difference(old, &new, range.start);
            self.source.apply_typing(patch, self.cache.time);
            self.cache.ranges.resize(node, new.len());
            self.cache.generation = self.source.generation();
            self.cache.invalidate_run(node);
        }
        true
    }

    /// Type text over the selection.
    pub fn type_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let sel = self.selection_or_start();
        let (start, end) = edit::ordered(self.document(), sel.anchor, sel.focus);
        if !self.edit_run(start, end, text) {
            self.change(true, |doc, start, end| {
                let at = edit::delete_range(doc, start, end);
                Selection::caret(edit::insert_text(doc, at, text))
            });
        }
    }

    /// Backspace (forward false) or Delete.
    pub fn delete(&mut self, forward: bool) {
        let sel = self.selection_or_start();
        let doc = self.document();
        let range = if !sel.is_empty() {
            Some(edit::ordered(doc, sel.anchor, sel.focus))
        } else if forward {
            edit::forward_range(doc, sel.focus)
        } else {
            edit::backward_range(doc, sel.focus)
        };
        if let Some((start, end)) = range
            && !self.edit_run(start, end, "")
        {
            self.change(true, |doc, _, _| {
                Selection::caret(edit::delete_range(doc, start, end))
            });
        }
    }

    /// Enter splits the paragraph; Shift+Enter breaks the line.
    pub fn enter(&mut self, line_break: bool) {
        self.change(false, |doc, start, end| {
            let at = edit::delete_range(doc, start, end);
            Selection::caret(if line_break {
                edit::insert_break(doc, at)
            } else {
                edit::split_block(doc, at)
            })
        });
    }

    pub fn select_all(&mut self) {
        self.sync_document();
        let doc = self.cache.doc.as_mut().expect("synced");
        let body = doc.body();
        let start = edit::start_of(doc, body);
        let end = edit::end_of(doc, body);
        self.cache.selection = Some(Selection {
            anchor: start,
            focus: end,
        });
    }

    /// The selection as HTML and as plain text, if anything is selected.
    pub fn copy_selection(&mut self) -> Option<(String, String)> {
        self.sync_document();
        let sel = self.cache.selection.filter(|s| !s.is_empty())?;
        let doc = self.cache.doc.as_ref()?;
        Some(edit::clipboard_content(doc, sel.anchor, sel.focus))
    }

    /// Put the selection on the clipboard. Returns the plain text when no host clipboard
    /// took it (the caller then copies the text itself).
    pub(crate) fn copy_to_clipboard(&mut self) -> Option<String> {
        let (html, text) = self.copy_selection()?;
        match &self.clipboard {
            Some(hooks) if (hooks.write)(&html, &text) => None,
            _ => Some(text),
        }
    }

    /// Paste HTML (kept with its inline styles, minus scripts and the like) or plain text.
    pub fn paste(&mut self, html: Option<&str>, text: &str) {
        let html = html.filter(|h| !h.trim().is_empty()).map(str::to_string);
        let text = text.to_string();
        self.change(false, move |doc, start, end| {
            let at = edit::delete_range(doc, start, end);
            Selection::caret(match html {
                Some(html) => edit::insert_html(doc, at, &html),
                None => edit::insert_plain(doc, at, &text),
            })
        });
    }

    /// Paste what the host clipboard holds; `fallback` is the text the window system gave.
    pub(crate) fn paste_from_clipboard(&mut self, fallback: &str) {
        let (html, text) = match &self.clipboard {
            Some(hooks) => ((hooks.read_html)(), (hooks.read_text)()),
            None => (None, None),
        };
        let text = text.unwrap_or_else(|| fallback.to_string());
        self.paste(html.as_deref(), &text);
    }

    /// The computed style of every node (kept until the document changes).
    pub(crate) fn styles(&mut self) -> &[Style] {
        self.sync_document();
        if self.cache.styles.is_none() {
            let doc = self.cache.doc.as_ref().expect("synced");
            self.cache.styles = Some(crate::style::compute_all(doc));
        }
        self.cache.styles.as_deref().expect("computed")
    }

    /// Whether every selected character has the formatting.
    pub fn is_on(&mut self, toggle: Toggle) -> bool {
        self.styles();
        let Some(sel) = self.cache.selection else {
            return false;
        };
        let doc = self.cache.doc.as_ref().expect("synced");
        let styles = self.cache.styles.as_deref().expect("computed");
        if sel.is_empty() {
            return styles.get(sel.focus.node).is_some_and(|s| toggle.is_on(s));
        }
        if let Some((selection, on)) = self.cache.selected_style
            && selection == sel
        {
            return on[toggle as usize];
        }
        let mut on = [true; 4];
        let order = self
            .cache
            .page
            .as_ref()
            .map_or_else(|| edit::Order::new(doc), |(_, page)| page.order.bind(doc));
        let active = edit::all_text_in(doc, &order, styles, sel.anchor, sel.focus, |s| {
            for t in [
                Toggle::Bold,
                Toggle::Italic,
                Toggle::Underline,
                Toggle::Strike,
            ] {
                on[t as usize] &= t.is_on(s);
            }
            on.contains(&true)
        });
        if !active {
            on = [false; 4];
        }
        self.cache.selected_style = Some((sel, on));
        on[toggle as usize]
    }

    /// Bold, italic, underline or strikethrough on or off for the selected text.
    pub fn toggle(&mut self, toggle: Toggle) {
        let on = self.is_on(toggle);
        self.change(false, |doc, start, end| {
            if start == end {
                return Selection::caret(start);
            }
            let (mut s, mut e) = edit::style_range(doc, start, end, toggle.property(), None);
            let still = edit::all_text(doc, s, e, |st| toggle.is_on(st));
            if on && still {
                (s, e) = edit::style_range(doc, s, e, toggle.property(), Some(toggle.off()));
            } else if !on && !still {
                (s, e) = edit::style_range(doc, s, e, toggle.property(), Some(toggle.on()));
            }
            Selection {
                anchor: s,
                focus: e,
            }
        });
    }

    /// Set (or with `None` remove) an inline style property on the selected text.
    pub fn style_text(&mut self, property: &str, value: Option<&str>) {
        self.change(false, |doc, start, end| {
            if start == end {
                return Selection::caret(start);
            }
            let (s, e) = edit::style_range(doc, start, end, property, value);
            Selection {
                anchor: s,
                focus: e,
            }
        });
    }

    /// Remove inline formatting from the selected text.
    pub fn clear_formatting(&mut self) {
        self.change(false, |doc, start, end| {
            if start == end {
                return Selection::caret(start);
            }
            let (s, e) = edit::inline_properties(
                doc,
                start,
                end,
                &[
                    "font-weight",
                    "font-style",
                    "text-decoration",
                    "color",
                    "background-color",
                    "font-size",
                    "letter-spacing",
                ],
                None,
            );
            Selection {
                anchor: s,
                focus: e,
            }
        });
    }

    /// Set a style property on the paragraphs the selection touches.
    pub fn style_paragraphs(&mut self, property: &str, value: Option<&str>) {
        self.change(false, |doc, start, end| {
            edit::style_blocks(doc, start, end, property, value);
            Selection {
                anchor: start,
                focus: end,
            }
        });
    }

    /// Turn the selected paragraphs into headings, quotes or body text.
    pub fn set_paragraph_kind(&mut self, tag: &str) {
        self.change(false, |doc, start, end| {
            edit::set_block_tag(doc, start, end, tag);
            Selection {
                anchor: start,
                focus: end,
            }
        });
    }

    /// The paragraph tag at the caret (`p`, `h1`…).
    pub fn paragraph_kind(&mut self) -> Option<String> {
        self.sync_document();
        let sel = self.cache.selection?;
        let doc = self.cache.doc.as_ref()?;
        let block = edit::block_of(doc, sel.focus);
        (block != ROOT).then(|| doc.name(block).unwrap_or("p").to_string())
    }

    /// Design-view commands; `None` when the id is not one of them.
    pub(crate) fn design_command(
        &mut self,
        id: &str,
        params: &Value,
    ) -> Option<Result<Value, String>> {
        let value = params.get("value").and_then(Value::as_str);
        match id {
            "edit.selectAll" => self.select_all(),
            "edit.undo" | "edit.redo" => {
                let result = self.source.command(id, params.clone());
                self.sync_document();
                return Some(result);
            }
            "format.bold" => self.toggle(Toggle::Bold),
            "format.italic" => self.toggle(Toggle::Italic),
            "format.underline" => self.toggle(Toggle::Underline),
            "format.strikethrough" => self.toggle(Toggle::Strike),
            "format.clear" => self.clear_formatting(),
            "format.color" => self.style_text("color", value),
            "format.highlight" => self.style_text("background-color", value),
            "format.fontSize" => {
                let size = params.get("value").and_then(|v| {
                    v.as_f64()
                        .map(|n| format!("{n}px"))
                        .or_else(|| v.as_str().map(str::to_string))
                });
                self.style_text("font-size", size.as_deref());
            }
            "paragraph.align" => {
                let align = match value {
                    Some("center" | "right" | "justify") => value,
                    _ => None,
                };
                self.style_paragraphs("text-align", align);
            }
            "paragraph.lineHeight" => {
                let height = params.get("value").and_then(|v| {
                    v.as_f64()
                        .map(|n| n.to_string())
                        .or_else(|| v.as_str().map(str::to_string))
                });
                self.style_paragraphs("line-height", height.as_deref());
            }
            "paragraph.indent" => {
                let on = params.get("value").and_then(Value::as_bool).unwrap_or(true);
                self.style_paragraphs("text-indent", on.then_some("2em"));
            }
            "paragraph.style" => {
                let tag = match value {
                    Some(t @ ("p" | "h1" | "h2" | "h3" | "h4" | "blockquote")) => t,
                    _ => return Some(Err("paragraph.style takes p, h1–h4 or blockquote".into())),
                };
                self.set_paragraph_kind(tag);
            }
            "edit.insertText" => {
                let text = params.get("text").and_then(Value::as_str).unwrap_or("");
                self.type_text(text);
            }
            "edit.paste" => {
                let html = params.get("html").and_then(Value::as_str);
                let text = params.get("text").and_then(Value::as_str).unwrap_or("");
                self.paste(html, text);
            }
            "edit.copy" => {
                let copied = self.copy_selection();
                return Some(Ok(match copied {
                    Some((html, text)) => json!({ "html": html, "text": text }),
                    None => json!({}),
                }));
            }
            _ => return None,
        }
        Some(Ok(json!({})))
    }
}

fn difference(old: &str, new: &str, base: usize) -> Edit {
    let prefix = common_prefix(old, new);
    let suffix = common_suffix(&old[prefix..], &new[prefix..]);
    Edit {
        range: base + prefix..base + old.len() - suffix,
        text: new[prefix..new.len() - suffix].to_string(),
        selection: TextSelection::caret(base + new.len() - suffix),
    }
}

fn common_prefix(a: &str, b: &str) -> usize {
    let mut n = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
    while !a.is_char_boundary(n) || !b.is_char_boundary(n) {
        n -= 1;
    }
    n
}

fn common_suffix(a: &str, b: &str) -> usize {
    let mut n = a
        .bytes()
        .rev()
        .zip(b.bytes().rev())
        .take_while(|(x, y)| x == y)
        .count();
    while !a.is_char_boundary(a.len() - n) || !b.is_char_boundary(b.len() - n) {
        n -= 1;
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(html: &str) -> RichApp {
        RichApp::from_bytes("a.html", html.as_bytes()).unwrap()
    }

    fn caret_in(app: &mut RichApp, needle: &str, offset: usize) {
        let doc = app.document();
        let node = doc
            .descendants(ROOT)
            .into_iter()
            .find(|&n| doc.text(n).is_some_and(|t| t.contains(needle)))
            .unwrap();
        let base = doc.text(node).unwrap().find(needle).unwrap();
        app.set_selection(Some(Selection::caret(Pos::new(node, base + offset))));
    }

    #[test]
    fn typing_changes_the_file_and_undoes() {
        let mut app = app("<p>ab</p>\n");
        caret_in(&mut app, "ab", 1);
        app.type_text("X");
        app.type_text("Y");
        assert_eq!(app.text(), "<p>aXYb</p>\n");
        assert!(app.dirty());
        app.enter(false);
        assert_eq!(app.text(), "<p>aXY</p><p>b</p>\n");
        app.delete(false);
        assert_eq!(app.text(), "<p>aXYb</p>\n");
        app.command("edit.undo", json!({})).unwrap();
        assert_eq!(app.text(), "<p>aXY</p><p>b</p>\n");
        // The caret survives the reparse and typing goes on.
        app.type_text("Z");
        assert!(app.text().contains("Z"), "{}", app.text());
    }

    #[test]
    fn clear_keeps_links_identity_and_unrelated_css_including_semicolons() {
        let source = r##"<p><a href="#target">跳转</a><span id="target" class="entry" lang="zh" data-index="3" style="color: red; --Case: 'a;b'; font-weight: bold; background-image: url(data:image/svg+xml;base64,abc); padding: 1px !important">项目</span></p>"##;
        let mut app = app(source);
        app.select_all();
        app.clear_formatting();
        assert_eq!(
            app.text(),
            r##"<p><a href="#target">跳转</a><span id="target" class="entry" lang="zh" data-index="3" style="--Case: 'a;b'; background-image: url(data:image/svg+xml;base64,abc); padding: 1px !important">项目</span></p>"##
        );
        let selected = app.copy_selection().unwrap().1;
        assert_eq!(selected, "跳转项目");
        app.command("edit.undo", json!({})).unwrap();
        assert_eq!(app.text(), source);
        app.command("edit.redo", json!({})).unwrap();
        assert_eq!(app.copy_selection().unwrap().1, selected);
    }

    #[test]
    fn clearing_only_the_middle_of_a_styled_run_preserves_both_ends_and_one_id() {
        let mut app =
            app(r#"<p><span id="x" style="color: red; font-weight: bold">甲乙丙</span></p>"#);
        caret_in(&mut app, "甲乙丙", "甲".len());
        let start = app.selection().unwrap().focus;
        app.set_selection(Some(Selection {
            anchor: Pos::new(start.node, "甲乙".len()),
            focus: start,
        }));
        app.clear_formatting();
        assert_eq!(
            app.text(),
            r#"<p><span id="x"><span style="color: red; font-weight: bold">甲</span>乙<span style="color: red; font-weight: bold">丙</span></span></p>"#
        );
        assert_eq!(app.copy_selection().unwrap().1, "乙");
        assert!(!app.is_on(Toggle::Bold));
        app.command("edit.undo", json!({})).unwrap();
        assert_eq!(app.copy_selection().unwrap().1, "乙");
        assert!(app.is_on(Toggle::Bold));
    }

    #[test]
    fn clearing_plain_text_does_not_accumulate_detached_nodes_or_lose_a_span_id() {
        let source = r#"<p><span id="anchor">untouched</span> plain text</p>"#;
        let mut app = app(source);
        let nodes = app.document().nodes.len();
        app.select_all();
        app.clear_formatting();
        assert_eq!(app.text(), source);
        caret_in(&mut app, "plain", 1);
        let start = app.selection().unwrap().focus;
        app.set_selection(Some(Selection {
            anchor: start,
            focus: Pos::new(start.node, start.offset + 3),
        }));
        for _ in 0..8 {
            app.clear_formatting();
            assert_eq!(app.document().nodes.len(), nodes);
            assert_eq!(app.copy_selection().unwrap().1, "lai");
            assert!(!app.is_on(Toggle::Bold));
        }
        assert_eq!(app.text(), source);
    }

    #[test]
    fn many_sibling_styles_preserve_links_and_the_exact_selection_on_undo() {
        let html = format!("<p>{}</p>", r#"# <a href="ref">引用</a>"#.repeat(500));
        let mut app = app(&html);
        app.select_all();
        let expected = app.copy_selection().unwrap().1;
        app.style_text("color", Some("#123456"));
        let styled = app.text().to_owned();
        assert_eq!(styled.matches("color: #123456").count(), 1000);
        app.clear_formatting();
        assert_eq!(app.text(), html);
        assert_eq!(app.copy_selection().unwrap().1, expected);
        app.command("edit.undo", json!({})).unwrap();
        assert_eq!(app.text(), styled);
        app.command("edit.redo", json!({})).unwrap();
        assert_eq!(app.text(), html);
        assert_eq!(app.copy_selection().unwrap().1, expected);
    }

    #[test]
    fn formatting_a_selection() {
        let mut app = app("<p>abcd</p>");
        caret_in(&mut app, "abcd", 1);
        let start = app.selection().unwrap().focus;
        app.set_selection(Some(Selection {
            anchor: start,
            focus: Pos::new(start.node, 3),
        }));
        app.command("format.bold", json!({})).unwrap();
        assert_eq!(
            app.text(),
            "<p>a<span style=\"font-weight: bold\">bc</span>d</p>"
        );
        assert!(app.is_on(Toggle::Bold));
        app.command("format.bold", json!({})).unwrap();
        assert_eq!(app.text(), "<p>abcd</p>");
        app.command("paragraph.align", json!({"value": "center"}))
            .unwrap();
        assert_eq!(app.text(), "<p style=\"text-align: center\">abcd</p>");
        app.command("paragraph.style", json!({"value": "h2"}))
            .unwrap();
        assert_eq!(app.text(), "<h2 style=\"text-align: center\">abcd</h2>");
    }

    #[test]
    fn bold_inside_bold_text_turns_off() {
        let mut app = app("<p><b>abcd</b></p>");
        caret_in(&mut app, "abcd", 0);
        let start = app.selection().unwrap().focus;
        app.set_selection(Some(Selection {
            anchor: start,
            focus: Pos::new(start.node, 2),
        }));
        assert!(app.is_on(Toggle::Bold));
        app.toggle(Toggle::Bold);
        assert!(!app.is_on(Toggle::Bold));
        assert_eq!(
            app.text(),
            "<p><b><span style=\"font-weight: normal\">ab</span>cd</b></p>"
        );
    }

    #[test]
    fn copy_and_paste() {
        let mut app = app("<p>a<b>bc</b></p><p>x</p>");
        caret_in(&mut app, "bc", 0);
        let start = app.selection().unwrap().focus;
        app.set_selection(Some(Selection {
            anchor: start,
            focus: Pos::new(start.node, 2),
        }));
        let (html, text) = app.copy_selection().unwrap();
        assert_eq!(html, "<b>bc</b>");
        assert_eq!(text, "bc");
        caret_in(&mut app, "x", 1);
        app.paste(Some(&html), &text);
        assert_eq!(app.text(), "<p>a<b>bc</b></p><p>x<b>bc</b></p>");
        app.paste(None, "1\n2");
        // Typing after pasted bold text stays bold, as it would after typing it.
        assert_eq!(app.text(), "<p>a<b>bc</b></p><p>x<b>bc1</b></p><p>2</p>");
    }

    #[test]
    fn select_all_and_type() {
        let mut app = app("<body><h1>T</h1><p>body</p></body>");
        app.select_all();
        app.type_text("new");
        assert_eq!(app.text(), "<body><h1>new</h1></body>");
    }

    #[test]
    fn selected_style_tracks_selection_content_undo_and_all_four_toggles() {
        let mut app = app("<p><b><i><u><s>中文</s></u></i></b>xyz</p>");
        let toggles = [
            Toggle::Bold,
            Toggle::Italic,
            Toggle::Underline,
            Toggle::Strike,
        ];
        let read = |app: &mut RichApp| toggles.map(|t| app.is_on(t));
        app.select_all();
        assert_eq!(read(&mut app), [false; 4]);
        caret_in(&mut app, "中文", 0);
        let start = app.selection().unwrap().focus;
        let selection = Selection {
            anchor: Pos::new(start.node, "中文".len()),
            focus: start,
        };
        app.set_selection(Some(selection));
        assert_eq!(read(&mut app), [true; 4]);
        assert_eq!(app.copy_selection().unwrap().1, "中文");
        app.toggle(Toggle::Bold);
        assert_eq!(read(&mut app), [false, true, true, true]);
        app.command("edit.undo", json!({})).unwrap();
        assert_eq!(app.copy_selection().unwrap().1, "中文");
        assert_eq!(read(&mut app), [true; 4]);
        app.command("edit.redo", json!({})).unwrap();
        assert_eq!(read(&mut app), [false, true, true, true]);
        assert_eq!(app.copy_selection().unwrap().1, "中文");
        app.select_all();
        assert_eq!(read(&mut app), [false; 4]);
    }

    #[test]
    fn formatting_undo_keeps_a_partial_unicode_selection_when_text_nodes_merge() {
        let mut app = app("<p>Start 中🙂文 end</p>");
        caret_in(&mut app, "中", 0);
        let start = app.selection().unwrap().focus;
        let end = Pos::new(start.node, start.offset + "中🙂文".len());
        app.set_selection(Some(Selection {
            anchor: start,
            focus: end,
        }));
        app.toggle(Toggle::Italic);
        assert!(app.is_on(Toggle::Italic));
        for id in ["edit.undo", "edit.redo", "edit.undo"] {
            app.command(id, json!({})).unwrap();
            assert_eq!(app.copy_selection().unwrap().1, "中🙂文");
            assert_eq!(app.is_on(Toggle::Italic), id == "edit.redo");
        }
        app.type_text("替换");
        assert_eq!(app.text(), "<p>Start 替换 end</p>");
    }

    #[test]
    fn an_explicit_selection_never_splits_a_character_or_uses_an_absent_node() {
        let mut app = app("<p>á🙂</p>");
        caret_in(&mut app, "á", 0);
        let node = app.selection().unwrap().focus.node;
        app.set_selection(Some(Selection {
            anchor: Pos::new(node, 1),
            focus: Pos::new(node, usize::MAX),
        }));
        assert_eq!(app.copy_selection().unwrap().1, "á🙂");
        app.set_selection(Some(Selection::caret(Pos::new(usize::MAX, 0))));
        assert!(app.selection().is_none());
    }

    #[test]
    fn repeated_formatting_reclaims_detached_spans_without_losing_the_selection() {
        let html = format!("<p>{}</p>", "示例 <em>text</em>".repeat(75));
        let mut app = app(&html);
        let initial = app.document().nodes.len();
        app.select_all();
        let expected = app.copy_selection().unwrap().1;
        for _ in 0..10 {
            app.style_text("color", Some("blue"));
            app.clear_formatting();
            assert!(app.document().nodes.len() <= initial * 2 + 64);
            assert_eq!(app.text(), html);
            assert_eq!(app.copy_selection().unwrap().1, expected);
        }
        app.type_text("短");
        assert_eq!(app.copy_selection(), None);
        assert!(app.document().nodes.len() < 16);
        app.type_text("文");
        assert!(app.text().contains("短文"));
    }
    #[test]
    fn typing_only_rewrites_the_edited_run_and_shifts_later_source_ranges() {
        let html = "<!DOCTYPE html>\n<P title='原样'>甲乙</P><!-- keep -->\n<P>二 &amp; 三</P>\n<P>last</P>";
        let mut a = app(html);
        caret_in(&mut a, "甲乙", "甲".len());
        a.type_text("<🙂&");
        let after = html.replace("甲乙", "甲&lt;🙂&amp;乙");
        assert_eq!(a.text(), after);
        caret_in(&mut a, "last", 1);
        a.type_text("X");
        caret_in(&mut a, "二 & 三", "二 ".len());
        a.delete(true);
        assert_eq!(
            a.text(),
            after
                .replace("last", "lXast")
                .replace("二 &amp; 三", "二  三")
        );
        caret_in(&mut a, "lXast", 2);
        a.delete(false);
        assert_eq!(a.text(), after.replace("二 &amp; 三", "二  三"));
        for _ in 0..4 {
            if !a.dirty() {
                break;
            }
            a.command("edit.undo", json!({})).unwrap();
        }
        assert_eq!(a.text(), html);
    }

    #[test]
    fn patches_after_structural_edits_and_reparse_target_the_right_runs() {
        let mut a = app("<p>abc</p><p>def</p><p>ghi</p>");
        caret_in(&mut a, "abc", 1);
        a.enter(false);
        assert_eq!(a.text(), "<p>a</p><p>bc</p><p>def</p><p>ghi</p>");
        // The split run was created after the last paragraph in arena order.
        caret_in(&mut a, "bc", 1);
        a.type_text("🦀");
        caret_in(&mut a, "ghi", 1);
        a.type_text("中文");
        assert_eq!(a.text(), "<p>a</p><p>b🦀c</p><p>def</p><p>g中文hi</p>");
        a.command("edit.undo", json!({})).unwrap();
        a.command("edit.redo", json!({})).unwrap();
        caret_in(&mut a, "def", 2);
        a.delete(false);
        assert_eq!(a.text(), "<p>a</p><p>b🦀c</p><p>df</p><p>g中文hi</p>");
    }

    #[test]
    fn noncontiguous_text_after_a_stray_end_tag_is_never_patched_in_place() {
        let mut a = app("<p>左</oops>右</p><p>middle</p>");
        caret_in(&mut a, "左右", "左".len());
        assert!(
            a.cache
                .ranges
                .get(a.selection().unwrap().anchor.node)
                .is_none()
        );
        a.type_text("边");
        assert_eq!(a.text(), "<p>左边右</p><p>middle</p>");
        a.command("edit.undo", json!({})).unwrap();
        assert_eq!(a.text(), "<p>左</oops>右</p><p>middle</p>");
    }
}
