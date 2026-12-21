//! Editing the HTML tree: typing, deleting, splitting paragraphs, inline and paragraph
//! formatting, copying and pasting fragments.
//!
//! Positions follow the DOM's range model: in a text node the offset is a byte offset into
//! its text; in an element it is a child index (the position before that child).

use crate::dom::{Document, Kind, NodeId, ROOT, is_void};
use crate::style;
use std::cmp::Ordering;

mod order;
pub(crate) use order::{Index, Order};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pos {
    pub node: NodeId,
    pub offset: usize,
}

impl Pos {
    pub fn new(node: NodeId, offset: usize) -> Self {
        Self { node, offset }
    }

    pub(crate) fn clamped(self, doc: &Document) -> Option<Self> {
        let node = doc.nodes.get(self.node)?;
        let offset = match doc.text(self.node) {
            Some(t) => t.floor_char_boundary(self.offset),
            None => self.offset.min(node.children.len()),
        };
        Some(Self::new(self.node, offset))
    }
}

/// A position that survives re-parsing the serialized document: the node's path from the root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Anchor {
    pub path: Vec<usize>,
    pub offset: usize,
}

impl Anchor {
    pub fn of(doc: &Document, pos: Pos) -> Self {
        Self {
            path: doc.path(pos.node),
            offset: pos.offset,
        }
    }

    /// The position in `doc`, clamped to what exists.
    pub fn resolve(&self, doc: &Document) -> Option<Pos> {
        let node = doc.at_path(&self.path)?;
        Pos::new(node, self.offset).clamped(doc)
    }
}

/// Elements that hold paragraphs of text (where Enter splits and alignment applies).
pub fn is_block_tag(name: &str) -> bool {
    matches!(
        name,
        "p" | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "li"
            | "div"
            | "section"
            | "blockquote"
            | "td"
            | "th"
            | "figure"
            | "figcaption"
            | "pre"
            | "body"
            | "article"
            | "header"
            | "footer"
            | "aside"
            | "main"
            | "nav"
            | "dd"
            | "dt"
            | "address"
            | "center"
            | "caption"
            | "html"
            | "ul"
            | "ol"
            | "table"
            | "tr"
            | "tbody"
            | "thead"
            | "tfoot"
            | "hr"
            | "dl"
    )
}

fn is_block(doc: &Document, id: NodeId) -> bool {
    id == ROOT || doc.name(id).is_some_and(is_block_tag)
}

/// The nearest block element around a position.
pub fn block_of(doc: &Document, pos: Pos) -> NodeId {
    let mut at = if doc.text(pos.node).is_some() || !is_block(doc, pos.node) {
        doc.node(pos.node).parent.unwrap_or(ROOT)
    } else {
        pos.node
    };
    while !is_block(doc, at) {
        at = doc.node(at).parent.unwrap_or(ROOT);
    }
    at
}

/// Sort key for a position in document order.
fn key(doc: &Document, pos: Pos) -> Vec<i64> {
    let mut key: Vec<i64> = doc.path(pos.node).into_iter().map(|i| i as i64).collect();
    if doc.text(pos.node).is_some() {
        key.push(pos.offset as i64);
    } else {
        key.push(pos.offset as i64);
        key.push(-1);
    }
    key
}

pub fn compare(doc: &Document, a: Pos, b: Pos) -> Ordering {
    if a.node == b.node {
        return a.offset.cmp(&b.offset);
    }
    key(doc, a).cmp(&key(doc, b))
}

/// `(start, end)` in document order.
pub fn ordered(doc: &Document, a: Pos, b: Pos) -> (Pos, Pos) {
    if compare(doc, a, b) == Ordering::Greater {
        (b, a)
    } else {
        (a, b)
    }
}

fn is_leaf(doc: &Document, id: NodeId) -> bool {
    match &doc.node(id).kind {
        Kind::Text(_) => true,
        Kind::Element { name, .. } => is_void(name),
        _ => false,
    }
}

/// Seek a selection boundary without materializing every descendant.
/// Keep one iterator per ancestor even for very wide bodies.
fn boundary_leaf(doc: &Document, root: NodeId, last: bool) -> Option<NodeId> {
    let mut path = vec![std::slice::from_ref(&root).iter()];
    while let Some(siblings) = path.last_mut() {
        let next = if last {
            siblings.next_back()
        } else {
            siblings.next()
        };
        let Some(&node) = next else {
            path.pop();
            continue;
        };
        if is_leaf(doc, node) {
            if !is_collapsible(doc, node) || (!last && doc.text(node).is_some_and(str::is_empty)) {
                return Some(node);
            }
        } else {
            path.push(doc.children(node).iter());
        }
    }
    None
}

/// Text that layout throws away: whitespace between blocks.
fn is_collapsible(doc: &Document, id: NodeId) -> bool {
    doc.text(id)
        .is_some_and(|t| t.chars().all(|c| matches!(c, ' ' | '\n' | '\t' | '\r')))
}

/// The position just before a leaf, and just after it.
fn before(doc: &Document, leaf: NodeId) -> Pos {
    match doc.text(leaf) {
        Some(_) => Pos::new(leaf, 0),
        None => Pos::new(
            doc.node(leaf).parent.unwrap_or(ROOT),
            doc.index_in_parent(leaf).unwrap_or(0),
        ),
    }
}

fn after(doc: &Document, leaf: NodeId) -> Pos {
    match doc.text(leaf) {
        Some(text) => Pos::new(leaf, text.len()),
        None => Pos::new(
            doc.node(leaf).parent.unwrap_or(ROOT),
            doc.index_in_parent(leaf).map_or(0, |i| i + 1),
        ),
    }
}

/// Make `pos` a position in a text node, splitting nothing: an element position becomes the
/// end of a text node before it or the start of one after it, else a new empty text node.
fn to_text(doc: &mut Document, pos: Pos) -> Pos {
    if doc.text(pos.node).is_some() {
        return pos;
    }
    let children = doc.children(pos.node).to_vec();
    if pos.offset > 0
        && let Some(&prev) = children.get(pos.offset - 1)
        && let Some(text) = doc.text(prev)
    {
        return Pos::new(prev, text.len());
    }
    if let Some(&next) = children.get(pos.offset)
        && doc.text(next).is_some()
    {
        return Pos::new(next, 0);
    }
    let id = doc.insert(pos.node, pos.offset, Kind::Text(String::new()));
    Pos::new(id, 0)
}

/// Insert typed text. Spaces that HTML would collapse become non-breaking spaces.
pub fn insert_text(doc: &mut Document, pos: Pos, text: &str) -> Pos {
    if text.is_empty() {
        return pos;
    }
    // The line break that holds an empty paragraph open goes once it has text.
    let block = block_of(doc, pos);
    if !has_content(doc, block) && !has_child_block(doc, block) {
        let breaks: Vec<NodeId> = doc
            .descendants(block)
            .into_iter()
            .filter(|&n| doc.name(n) == Some("br"))
            .collect();
        if let [only] = breaks[..] {
            let pos_before = pos.node == doc.node(only).parent.unwrap_or(ROOT)
                && doc.index_in_parent(only).is_some_and(|i| pos.offset <= i);
            if pos_before || doc.text(pos.node).is_some() {
                doc.detach(only);
            }
        }
    }
    let pos = to_text(doc, pos);
    let current = doc.text(pos.node).unwrap_or("");
    let before = current[..pos.offset].chars().next_back();
    let after = current[pos.offset..].chars().next();
    let mut out = String::with_capacity(text.len());
    let mut previous = before;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let next = chars.peek().copied().or(after);
        let c = if c == '\t'
            || c == ' '
                && (previous.is_none_or(|p| p == ' ' || p == '\u{a0}')
                    || next.is_none_or(|n| n == ' '))
        {
            '\u{a0}'
        } else {
            c
        };
        out.push(c);
        previous = Some(c);
    }
    // A plain space typed after a non-breaking one lets the pair wrap again.
    if let Some(t) = doc.text_mut(pos.node) {
        t.insert_str(pos.offset, &out);
    }
    Pos::new(pos.node, pos.offset + out.len())
}

/// Delete what is between two positions, merging the end's paragraph into the start's.
pub fn delete_range(doc: &mut Document, a: Pos, b: Pos) -> Pos {
    let (start, end) = ordered(doc, a, b);
    if start == end {
        return start;
    }
    let start_block = block_of(doc, start);
    let end_block = block_of(doc, end);
    remove_between(doc, start, end);
    // The caret lives in a text node so merging and cleanup cannot move it.
    let caret = to_text(doc, start);
    if start_block != end_block
        && doc.contains(ROOT, end_block)
        && !doc.contains(end_block, start_block)
        && !doc.contains(start_block, end_block)
    {
        merge_blocks(doc, start_block, end_block);
    }
    cleanup(doc, start_block, Some(caret.node));
    // An empty caret node does not keep empty inline tags around it.
    if doc.text(caret.node) == Some("") {
        while let Some(parent) = doc.node(caret.node).parent
            && parent != start_block
            && !is_block(doc, parent)
            && doc.children(parent).len() == 1
        {
            let grand = doc.node(parent).parent.unwrap_or(ROOT);
            let at = doc.index_in_parent(parent).unwrap_or(0);
            doc.detach(parent);
            doc.attach(caret.node, grand, at);
        }
    }
    caret
}

/// Remove what lies between two positions, without merging paragraphs: the ends of the two
/// boundary text nodes and every node wholly inside. Whitespace between blocks stays, so the
/// source keeps its line breaks.
fn remove_between(doc: &mut Document, start: Pos, end: Pos) {
    if start == end {
        return;
    }
    if start.node == end.node
        && let Some(text) = doc.text_mut(start.node)
    {
        if start.offset < end.offset {
            text.replace_range(start.offset..end.offset, "");
        }
        return;
    }
    let order = Order::new(doc);
    let (sk, ek) = (order.key(start), order.key(end));
    if sk >= ek {
        return;
    }
    // Decide everything before changing anything: removing a node shifts its siblings' keys.
    let mut doomed = Vec::new();
    let mut stack = vec![ROOT];
    while let Some(node) = stack.pop() {
        if node != ROOT {
            let span = order.span(node);
            let (b, a) = (span.start, span.end);
            if a <= sk || b >= ek {
                continue;
            }
            if b >= sk && a <= ek && node != start.node && node != end.node {
                let between_blocks = is_collapsible(doc, node)
                    && doc
                        .node(node)
                        .parent
                        .is_some_and(|p| has_child_block(doc, p));
                if !between_blocks {
                    doomed.push(node);
                }
                continue;
            }
        }
        stack.extend(doc.children(node).iter().rev());
    }
    if let Some(text) = doc.text_mut(start.node) {
        text.truncate(start.offset);
    }
    if let Some(text) = doc.text_mut(end.node) {
        text.replace_range(..end.offset, "");
    }
    doc.detach_many(&doomed);
}

/// Move `from`'s content to the end of `into` and remove `from` (and wrappers it leaves empty).
fn merge_blocks(doc: &mut Document, into: NodeId, from: NodeId) {
    // A placeholder line break in an empty paragraph goes away when text joins it.
    if let Some(&last) = doc
        .children(into)
        .iter()
        .rev()
        .find(|&&c| doc.text(c).is_none_or(|t| !t.is_empty()))
        && doc.name(last) == Some("br")
        && has_content(doc, from)
    {
        doc.detach(last);
    }
    let children = doc.children(from).to_vec();
    if doc.contains(from, into) {
        return;
    }
    for child in children {
        let index = doc.children(into).len();
        doc.attach(child, into, index);
    }
    let mut parent = doc.node(from).parent;
    doc.detach(from);
    while let Some(p) = parent {
        if p == ROOT
            || doc.contains(p, into)
            || has_content(doc, p)
            || !doc.children(p).iter().all(|&c| is_collapsible(doc, c))
        {
            break;
        }
        parent = doc.node(p).parent;
        doc.detach(p);
    }
}

/// Whether a subtree shows anything: non-whitespace text, a picture, a rule.
fn has_content(doc: &Document, id: NodeId) -> bool {
    doc.descendants(id)
        .into_iter()
        .any(|n| match &doc.node(n).kind {
            Kind::Text(t) => !t.chars().all(|c| matches!(c, ' ' | '\n' | '\t' | '\r')),
            Kind::Element { name, .. } => {
                matches!(name.as_str(), "img" | "hr" | "video" | "iframe" | "svg")
            }
            _ => false,
        })
}

/// Remove empty inline wrappers and empty text nodes under `id`; keep an emptied paragraph
/// one line tall with a `<br>`.
fn cleanup(doc: &mut Document, id: NodeId, keep: Option<NodeId>) {
    if !doc.contains(ROOT, id) {
        return;
    }
    for node in doc.descendants(id).into_iter().rev() {
        if node == id || Some(node) == keep {
            continue;
        }
        let remove = match &doc.node(node).kind {
            Kind::Text(t) => t.is_empty(),
            Kind::Element { name, .. } => {
                !is_void(name) && !is_block_tag(name) && doc.children(node).is_empty()
            }
            _ => false,
        };
        if remove {
            doc.detach(node);
        }
    }
    if is_block(doc, id) && id != ROOT && !has_content(doc, id) && !has_child_block(doc, id) {
        let has_br = doc
            .descendants(id)
            .iter()
            .any(|&n| doc.name(n) == Some("br"));
        if !has_br {
            let index = doc.children(id).len();
            doc.insert(id, index, element("br", Vec::new()));
        }
    }
}

fn has_child_block(doc: &Document, id: NodeId) -> bool {
    doc.children(id)
        .iter()
        .any(|&c| doc.name(c).is_some_and(is_block_tag))
}

fn element(name: &str, attrs: Vec<(String, String)>) -> Kind {
    Kind::Element {
        name: name.into(),
        attrs,
    }
}

/// The range Backspace deletes at `pos`.
pub fn backward_range(doc: &Document, pos: Pos) -> Option<(Pos, Pos)> {
    if let Some(text) = doc.text(pos.node)
        && pos.offset > 0
    {
        let previous = text[..pos.offset]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i);
        return Some((Pos::new(pos.node, previous), pos));
    }
    let order = Order::new(doc);
    let here = order.key(pos);
    let block = block_of(doc, pos);
    let leaf = order.leaves().rfind(|&l| {
        !is_collapsible(doc, l)
            && order.span(l).end <= here
            && doc.text(l).is_none_or(|t| !t.is_empty())
    })?;
    let leaf_block = block_of(doc, before(doc, leaf));
    if leaf_block != block && !doc.contains(leaf_block, block) {
        // At the start of a paragraph: join it to the one before.
        return Some((after(doc, leaf), pos));
    }
    match doc.text(leaf) {
        Some(text) => {
            let previous = text.char_indices().next_back().map_or(0, |(i, _)| i);
            Some((Pos::new(leaf, previous), pos))
        }
        None => Some((before(doc, leaf), pos)),
    }
}

/// The range Delete removes at `pos`.
pub fn forward_range(doc: &Document, pos: Pos) -> Option<(Pos, Pos)> {
    if let Some(text) = doc.text(pos.node)
        && pos.offset < text.len()
    {
        let next = text[pos.offset..].chars().next().map_or(0, char::len_utf8);
        return Some((pos, Pos::new(pos.node, pos.offset + next)));
    }
    let order = Order::new(doc);
    let here = order.key(pos);
    let block = block_of(doc, pos);
    let leaf = order
        .leaves()
        .filter(|&l| !is_collapsible(doc, l))
        .filter(|&l| doc.text(l).is_none_or(|t| !t.is_empty()))
        .find(|&l| order.span(l).start >= here)?;
    let leaf_block = block_of(doc, before(doc, leaf));
    if leaf_block != block && !doc.contains(block, leaf_block) {
        return Some((pos, before(doc, leaf)));
    }
    match doc.text(leaf) {
        Some(text) => {
            let next = text.chars().next().map_or(0, char::len_utf8);
            Some((pos, Pos::new(leaf, next)))
        }
        None => Some((pos, after(doc, leaf))),
    }
}

/// Split the paragraph at `pos` (Enter). Returns the start of the new paragraph.
#[allow(clippy::unnecessary_to_owned)] // the children move while the copy is walked
pub fn split_block(doc: &mut Document, pos: Pos) -> Pos {
    let block = block_of(doc, pos);
    if block == ROOT
        || matches!(
            doc.name(block),
            Some("body" | "html" | "td" | "th" | "ul" | "ol" | "table" | "tr" | "tbody" | "thead")
        )
    {
        return insert_break(doc, pos);
    }
    let (container, index) = split_to(doc, pos, block);
    debug_assert_eq!(container, block);
    let new = doc.clone_shallow(block);
    let parent = doc.node(block).parent.unwrap_or(ROOT);
    let at = doc.index_in_parent(block).map_or(0, |i| i + 1);
    doc.attach(new, parent, at);
    for child in doc.children(block)[index..].to_vec() {
        let i = doc.children(new).len();
        doc.attach(child, new, i);
    }
    // Enter at the end of a heading continues with a paragraph.
    if doc
        .name(new)
        .is_some_and(|n| matches!(n, "h1" | "h2" | "h3" | "h4" | "h5" | "h6"))
        && !has_content(doc, new)
    {
        doc.rename(new, "p");
        doc.set_attr(new, "style", None);
    }
    cleanup(doc, block, None);
    cleanup(doc, new, None);
    start_of(doc, new)
}

/// Split the tree from `pos` up to `until`, so `pos` falls between two children of `until`.
/// Returns `(until, index)` of that boundary.
#[allow(clippy::unnecessary_to_owned)] // the children move while the copy is walked
fn split_to(doc: &mut Document, pos: Pos, until: NodeId) -> (NodeId, usize) {
    let (mut parent, mut index) = match doc.text(pos.node) {
        Some(text) => {
            let tail = text[pos.offset..].to_string();
            let head = text[..pos.offset].to_string();
            let parent = doc.node(pos.node).parent.unwrap_or(ROOT);
            let at = doc.index_in_parent(pos.node).unwrap_or(0);
            if let Some(t) = doc.text_mut(pos.node) {
                *t = head;
            }
            doc.insert(parent, at + 1, Kind::Text(tail));
            (parent, at + 1)
        }
        None => (pos.node, pos.offset),
    };
    while parent != until && parent != ROOT {
        let grand = doc.node(parent).parent.unwrap_or(ROOT);
        let at = doc.index_in_parent(parent).unwrap_or(0);
        let copy = doc.clone_shallow(parent);
        doc.attach(copy, grand, at + 1);
        for child in doc.children(parent)[index..].to_vec() {
            let i = doc.children(copy).len();
            doc.attach(child, copy, i);
        }
        parent = grand;
        index = at + 1;
    }
    (parent, index)
}

/// The first caret position inside `id`.
pub fn start_of(doc: &Document, id: NodeId) -> Pos {
    match boundary_leaf(doc, id, false) {
        Some(leaf) => before(doc, leaf),
        None => Pos::new(id, 0),
    }
}

/// The last caret position inside `id`.
pub fn end_of(doc: &Document, id: NodeId) -> Pos {
    match boundary_leaf(doc, id, true) {
        Some(leaf) if doc.name(leaf) == Some("br") => before(doc, leaf),
        Some(leaf) => after(doc, leaf),
        None => Pos::new(id, doc.children(id).len()),
    }
}

/// Insert a line break (Shift+Enter).
pub fn insert_break(doc: &mut Document, pos: Pos) -> Pos {
    let (parent, index) = match doc.text(pos.node) {
        Some(_) => {
            let block = doc.node(pos.node).parent.unwrap_or(ROOT);
            split_to(doc, pos, block)
        }
        None => (pos.node, pos.offset),
    };
    doc.insert(parent, index, element("br", Vec::new()));
    // A break at the very end needs a second one to show the new line.
    let rest_visible = doc.children(parent)[index + 1..]
        .iter()
        .any(|&c| has_content(doc, c) || doc.name(c) == Some("br"));
    if !rest_visible {
        doc.insert(parent, index + 1, element("br", Vec::new()));
    }
    Pos::new(parent, index + 1)
}

/// Change one property in an element's `style` attribute (`None` removes it).
pub fn set_style_property(doc: &mut Document, id: NodeId, property: &str, value: Option<&str>) {
    change_declarations(doc, id, &[property], value);
}

/// Preserve unedited declarations (including !important and custom-property
/// case) as written. Return the removed declarations for a partial selection.
fn change_declarations(
    doc: &mut Document,
    id: NodeId,
    properties: &[&str],
    value: Option<&str>,
) -> Option<String> {
    let css = doc.attr(id, "style").unwrap_or_default();
    if css.is_empty() && value.is_none() {
        return None;
    }
    let (removed, mut keep): (Vec<_>, Vec<_>) = style::declaration_items(css).partition(|item| {
        item.split_once(':').is_some_and(|(name, _)| {
            properties
                .iter()
                .any(|p| name.trim().eq_ignore_ascii_case(p))
        })
    });
    if removed.is_empty() && value.is_none() {
        return None;
    }
    let added;
    if let Some(value) = value {
        added = format!("{}: {value}", properties[0]);
        keep.push(&added);
    }
    let updated = keep.join("; ");
    let removed = (!removed.is_empty()).then(|| removed.join("; "));
    doc.set_attr(id, "style", (!updated.is_empty()).then_some(&updated));
    removed
}

/// Text nodes covered by a range, split at its ends so each lies wholly inside.
/// Returns them in order, with the range re-expressed over them.
fn covered_text(doc: &mut Document, start: Pos, end: Pos) -> Vec<NodeId> {
    let (start, end) = ordered(doc, start, end);
    let mut end = end;
    // Split the end first so the start's offsets stay valid.
    if let Some(text) = doc.text(end.node)
        && end.offset < text.len()
        && end.offset > 0
    {
        let tail = text[end.offset..].to_string();
        let head = text[..end.offset].to_string();
        let parent = doc.node(end.node).parent.unwrap_or(ROOT);
        let at = doc.index_in_parent(end.node).unwrap_or(0);
        if let Some(t) = doc.text_mut(end.node) {
            *t = head;
        }
        doc.insert(parent, at + 1, Kind::Text(tail));
    }
    let mut start = start;
    if let Some(text) = doc.text(start.node)
        && start.offset > 0
        && start.offset < text.len()
    {
        let tail = text[start.offset..].to_string();
        let head = text[..start.offset].to_string();
        let parent = doc.node(start.node).parent.unwrap_or(ROOT);
        let at = doc.index_in_parent(start.node).unwrap_or(0);
        if let Some(t) = doc.text_mut(start.node) {
            *t = head;
        }
        let new = doc.insert(parent, at + 1, Kind::Text(tail));
        if end.node == start.node {
            end = Pos::new(new, end.offset - start.offset);
        }
        start = Pos::new(new, 0);
    }
    let order = Order::new(doc);
    let start_key = order.key(start);
    let end_key = order.key(end);
    order
        .leaves()
        .filter(|&l| doc.text(l).is_some_and(|t| !t.is_empty()) && !is_collapsible(doc, l))
        .filter(|&l| {
            let span = order.span(l);
            span.start >= start_key && span.end <= end_key
        })
        .collect()
}

/// Set an inline CSS property on the text in a range. Returns the range over the same text.
pub fn style_range(
    doc: &mut Document,
    a: Pos,
    b: Pos,
    property: &str,
    value: Option<&str>,
) -> (Pos, Pos) {
    inline_properties(doc, a, b, &[property], value)
}

/// Apply one value or clear several properties in a single selection walk.
/// Child slots stay valid while replacing a text node by a span or vice versa.
/// Defer the two possible multi-child boundary unwraps until after that walk.
pub(super) fn inline_properties(
    doc: &mut Document,
    a: Pos,
    b: Pos,
    properties: &[&str],
    value: Option<&str>,
) -> (Pos, Pos) {
    let texts = covered_text(doc, a, b);
    let slots = doc.child_slots();
    let mut selected = None;
    let mut expanded = Vec::new();
    let mut last_span = None;
    let styled_span = |css: String| element("span", vec![("style".to_string(), css)]);
    for &text in &texts {
        let parent = doc.node(text).parent.unwrap_or(ROOT);
        let span = doc.name(parent) == Some("span");
        let single = doc.children(parent).len() == 1;
        if let Some(value) = value {
            if span && single {
                change_declarations(doc, parent, properties, Some(value));
            } else {
                doc.wrap_at(
                    text,
                    slots[text],
                    styled_span(format!("{}: {value}", properties[0])),
                );
            }
            continue;
        }

        // Clearing plain text is a no-op. In particular, never allocate
        // a temporary wrapper for every property of every unstyled run.
        if !span || last_span == Some(parent) {
            continue;
        }
        last_span = Some(parent);
        if !single
            && !doc
                .children(parent)
                .iter()
                .all(|&node| doc.text(node).is_some())
        {
            continue;
        }
        let Some(removed) = change_declarations(doc, parent, properties, None) else {
            continue;
        };
        if !single {
            // A boundary split left unselected text in the same span.
            // Keep any identity attributes on the original span and move
            // only the cleared declarations to the unselected fragments.
            let selected = selected.get_or_insert_with(|| {
                let mut mask = vec![false; slots.len()];
                for &id in &texts {
                    mask[id] = true;
                }
                mask
            });
            for child in doc.children(parent).to_vec() {
                if !selected[child] {
                    doc.wrap_at(child, slots[child], styled_span(removed.clone()));
                }
            }
        }
        if matches!(&doc.node(parent).kind, Kind::Element {attrs, ..} if attrs.is_empty()) {
            if single {
                doc.unwrap_at(parent, slots[parent]);
            } else {
                expanded.push(parent);
            }
        }
    }
    for parent in expanded {
        unwrap(doc, parent);
    }
    match (texts.first(), texts.last()) {
        (Some(&first), Some(&last)) => (
            Pos::new(first, 0),
            Pos::new(last, doc.text(last).map_or(0, str::len)),
        ),
        _ => ordered(doc, a, b),
    }
}

/// Replace an element by its children.
fn unwrap(doc: &mut Document, id: NodeId) {
    let Some(parent) = doc.node(id).parent else {
        return;
    };
    let at = doc.index_in_parent(id).unwrap_or(0);
    for (i, child) in doc.children(id).to_vec().into_iter().enumerate() {
        doc.attach(child, parent, at + 1 + i);
    }
    doc.detach(id);
}

/// Whether every piece of text in a range has a computed property (for toggles).
pub fn all_text<F: Fn(&style::Style) -> bool>(doc: &Document, a: Pos, b: Pos, test: F) -> bool {
    all_text_with(doc, &style::compute_all(doc), a, b, test)
}

/// [`all_text`] with the document's computed styles at hand.
pub fn all_text_with<F: FnMut(&style::Style) -> bool>(
    doc: &Document,
    styles: &[style::Style],
    a: Pos,
    b: Pos,
    test: F,
) -> bool {
    all_text_in(doc, &Order::new(doc), styles, a, b, test)
}

pub(super) fn all_text_in<F: FnMut(&style::Style) -> bool>(
    doc: &Document,
    order: &Order<'_>,
    styles: &[style::Style],
    a: Pos,
    b: Pos,
    mut test: F,
) -> bool {
    let (start, end) = order.ordered(a, b);
    let (sk, ek) = (order.key(start), order.key(end));
    let mut any = false;
    for leaf in order.leaves() {
        let Some(text) = doc.text(leaf) else { continue };
        if text.trim().is_empty() {
            continue;
        }
        let span = order.span(leaf);
        if span.end <= sk || span.start >= ek {
            continue;
        }
        any = true;
        if !test(&styles[leaf]) {
            return false;
        }
    }
    any
}

/// The blocks a range touches (innermost text blocks).
pub fn blocks_in(doc: &Document, a: Pos, b: Pos) -> Vec<NodeId> {
    let (start, end) = ordered(doc, a, b);
    let mut out = vec![block_of(doc, start)];
    let mut seen = vec![false; doc.nodes.len()];
    seen[out[0]] = true;
    let order = Order::new(doc);
    let (sk, ek) = (order.key(start), order.key(end));
    for leaf in order.leaves() {
        if is_collapsible(doc, leaf) {
            continue;
        }
        let k = order.span(leaf).start;
        if k >= sk && k < ek {
            let block = block_of(doc, before(doc, leaf));
            if !seen[block] {
                seen[block] = true;
                out.push(block);
            }
        }
    }
    out.retain(|&b| b != ROOT);
    out
}

/// Turn the blocks in a range into `tag` (`p`, `h1`…), keeping their other styles.
pub fn set_block_tag(doc: &mut Document, a: Pos, b: Pos, tag: &str) {
    for block in blocks_in(doc, a, b) {
        if !matches!(
            doc.name(block),
            Some("p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "div" | "section" | "blockquote")
        ) {
            continue;
        }
        // A heading's size comes from the tag; drop sizes set on the paragraph.
        set_style_property(doc, block, "font-size", None);
        set_style_property(doc, block, "font-weight", None);
        doc.rename(block, tag);
    }
}

pub fn style_blocks(doc: &mut Document, a: Pos, b: Pos, property: &str, value: Option<&str>) {
    for block in blocks_in(doc, a, b) {
        set_style_property(doc, block, property, value);
    }
}

/// A common copy covers a few runs of a single paragraph. Limit both
/// clipboard representations to that block, regardless of document size.
/// The boundary IDs must follow the import, including positions at a <br>.
pub(super) fn clipboard_content(doc: &Document, a: Pos, b: Pos) -> (String, String) {
    let block = block_of(doc, a);
    if block != ROOT && block == block_of(doc, b) && !has_child_block(doc, block) {
        let mut fragment = Document::new();
        let (mut from, mut to) = (None, None);
        let root = fragment.import_with(doc, block, &mut |old, new| {
            if old == a.node {
                from = Some(Pos::new(new, a.offset));
            }
            if old == b.node {
                to = Some(Pos::new(new, b.offset));
            }
        });
        if let (Some(from), Some(to)) = (from, to) {
            fragment.attach(root, ROOT, 0);
            let text = range_text(&fragment, from, to);
            let (start, end) = ordered(&fragment, from, to);
            return (trimmed_html(fragment, start, end, Some(root)), text);
        }
    }
    (range_html(doc, a, b), range_text(doc, a, b))
}

/// The text of a range, paragraphs on their own lines.
pub fn range_text(doc: &Document, a: Pos, b: Pos) -> String {
    let (start, end) = ordered(doc, a, b);
    let order = Order::new(doc);
    let (sk, ek) = (order.key(start), order.key(end));
    let mut out = String::new();
    let mut last_block = None;
    let mut space = false;
    for leaf in order.leaves() {
        let span = order.span(leaf);
        if span.end <= sk || span.start >= ek {
            continue;
        }
        let block = block_of(doc, before(doc, leaf));
        if is_collapsible(doc, leaf) && doc.name(block) != Some("pre") {
            // A space between two differently styled words belongs to the
            // clipboard. Indentation between paragraphs does not.
            space = last_block == Some(block) && !out.ends_with(char::is_whitespace);
            continue;
        }
        if last_block.is_some_and(|b| b != block) {
            out.push('\n');
            space = false;
        }
        match doc.text(leaf) {
            Some(text) => {
                let from = if leaf == start.node { start.offset } else { 0 };
                let to = if leaf == end.node {
                    end.offset
                } else {
                    text.len()
                };
                let content = &text[from.min(to)..to];
                if space && !content.starts_with(char::is_whitespace) {
                    out.push(' ');
                }
                if content.contains('\u{a0}') {
                    out.push_str(&content.replace('\u{a0}', " "));
                } else {
                    out.push_str(content);
                }
            }
            None if doc.name(leaf) == Some("br") => out.push('\n'),
            None => {}
        }
        space = false;
        last_block = Some(block);
    }
    out
}

/// The HTML of a range: its nodes with their inline styles, cut at the ends.
pub fn range_html(doc: &Document, a: Pos, b: Pos) -> String {
    let (start, end) = ordered(doc, a, b);
    let block = block_of(doc, start);
    let paragraph = (block != ROOT && block == block_of(doc, end) && !has_child_block(doc, block))
        .then_some(block);
    if paragraph.is_none()
        && let Some(markup) = complete_blocks(doc, start, end)
    {
        return markup;
    }
    trimmed_html(doc.clone(), start, end, paragraph)
}

/// A selection covering complete paragraphs needs neither a second DOM
/// nor two destructive trimming passes. Use this only for siblings whose
/// markup the general path would leave intact, including inline spaces.
fn complete_blocks(doc: &Document, start: Pos, end: Pos) -> Option<String> {
    fn edge(doc: &Document, mut node: NodeId, first: bool) -> Option<NodeId> {
        while !is_block(doc, node) {
            let parent = doc.node(node).parent?;
            let siblings = doc.children(parent);
            let boundary = if first {
                siblings.first()
            } else {
                siblings.last()
            };
            if boundary != Some(&node) {
                return None;
            }
            node = parent;
        }
        Some(node)
    }
    // Empty elements can be removed by the normal clipboard cleanup.
    // Be conservative about non-text content and unusual wrappers.
    fn intact(doc: &Document, id: NodeId, depth: usize) -> bool {
        if depth == 0 {
            return false;
        }
        match &doc.node(id).kind {
            Kind::Text(_) => !is_collapsible(doc, id),
            Kind::Element { name, .. } if is_void(name) => {
                matches!(name.as_str(), "img" | "hr" | "br")
            }
            Kind::Element { .. } => {
                let mut visible = false;
                for &c in doc.children(id) {
                    if is_collapsible(doc, c) {
                        continue;
                    }
                    if !intact(doc, c, depth - 1) {
                        return false;
                    }
                    visible = true;
                }
                visible
            }
            _ => false,
        }
    }
    if start.offset != 0
        || doc.text(start.node)?.is_empty()
        || end.offset != doc.text(end.node)?.len()
    {
        return None;
    }
    let first = edge(doc, start.node, true)?;
    let last = edge(doc, end.node, false)?;
    let parent = doc.node(first).parent?;
    if first == last || doc.node(last).parent != Some(parent) || parent != doc.body() {
        return None;
    }
    let blocks = doc
        .children(parent)
        .get(doc.index_in_parent(first)?..=doc.index_in_parent(last)?)?;
    let mut out = String::new();
    for &id in blocks {
        if is_collapsible(doc, id) {
            continue;
        }
        if !is_block(doc, id) || !intact(doc, id, 64) {
            return None;
        }
        doc.append_node(id, &mut out);
    }
    Some(out)
}

fn trimmed_html(mut copy: Document, start: Pos, end: Pos, paragraph: Option<NodeId>) -> String {
    // Trimming the prefix always performs the empty-wrapper cleanup.
    let last = end_of(&copy, ROOT);
    if compare(&copy, last, end).is_gt() {
        trim_outside(&mut copy, end, last);
    }
    trim_outside(&mut copy, Pos::new(ROOT, 0), start);
    let one_paragraph = paragraph.is_some();
    let mut root = paragraph
        .filter(|&block| copy.contains(ROOT, block))
        .unwrap_or_else(|| copy.body());
    // Descend through lone wrappers (sections and inline elements) around the content.
    let mut descend = !one_paragraph;
    while descend {
        let visible: Vec<NodeId> = copy
            .children(root)
            .iter()
            .copied()
            .filter(|&c| !is_collapsible(&copy, c) && has_content_or_break(&copy, c))
            .collect();
        if visible.len() == 1
            && copy
                .name(visible[0])
                .is_some_and(|n| !is_block_tag(n) || n == "section" || n == "div")
        {
            root = visible[0];
            if copy.text(root).is_some() {
                root = copy.node(root).parent.unwrap_or(ROOT);
                descend = false;
            }
        } else {
            descend = false;
        }
    }
    let mut out = String::new();
    let mut spaces = String::new();
    for &child in copy.children(root) {
        if has_content_or_break(&copy, child) {
            if !out.is_empty() {
                out.push_str(&spaces);
            }
            spaces.clear();
            copy.append_node(child, &mut out);
        } else if one_paragraph && is_collapsible(&copy, child) {
            spaces.push_str(copy.text(child).unwrap_or_default());
        }
    }
    out
}

fn has_content_or_break(doc: &Document, id: NodeId) -> bool {
    has_content(doc, id)
        || doc
            .descendants(id)
            .iter()
            .any(|&n| doc.name(n) == Some("br"))
}

/// Remove the content between two positions without merging paragraphs.
fn trim_outside(doc: &mut Document, start: Pos, end: Pos) {
    remove_between(doc, start, end);
    // Blocks left empty are dropped.
    let mut empty = Vec::new();
    for node in doc.descendants(ROOT).into_iter().rev() {
        if node != ROOT
            && doc
                .name(node)
                .is_some_and(|n| !is_void(n) && !matches!(n, "html" | "body" | "head"))
            && !has_content_or_break(doc, node)
            && doc
                .descendants(node)
                .iter()
                .all(|&n| doc.text(n).is_none_or(|t| t.trim().is_empty()))
        {
            empty.push(node);
        }
    }
    doc.detach_many(&empty);
}

/// Elements and attributes a paste keeps out.
fn sanitize(doc: &mut Document) {
    for node in doc.descendants(ROOT) {
        match &doc.node(node).kind {
            Kind::Comment(_) | Kind::Declaration(_) | Kind::Raw(_) => doc.detach(node),
            Kind::Element { name, .. } => {
                if matches!(
                    name.as_str(),
                    "script"
                        | "style"
                        | "meta"
                        | "link"
                        | "title"
                        | "head"
                        | "iframe"
                        | "object"
                        | "embed"
                        | "form"
                        | "input"
                        | "button"
                        | "textarea"
                        | "select"
                ) {
                    doc.detach(node);
                    continue;
                }
                if let Kind::Element { attrs, .. } = &mut doc.nodes[node].kind {
                    attrs.retain(|(k, v)| {
                        !k.starts_with("on")
                            && !matches!(k.as_str(), "class" | "id" | "contenteditable")
                            && (k != "href"
                                || !v
                                    .trim_start()
                                    .to_ascii_lowercase()
                                    .starts_with("javascript:"))
                    });
                }
            }
            _ => {}
        }
    }
}

/// Paste HTML at `pos`. Returns the caret after the pasted content.
pub fn insert_html(doc: &mut Document, pos: Pos, html: &str) -> Pos {
    let mut fragment = Document::parse(html);
    sanitize(&mut fragment);
    let root = fragment.body();
    let top: Vec<NodeId> = fragment
        .children(root)
        .iter()
        .copied()
        .filter(|&c| fragment.node(c).parent.is_some())
        .collect();
    let has_blocks = top
        .iter()
        .any(|&c| fragment.name(c).is_some_and(is_block_tag));
    if !has_blocks {
        // Inline content goes in at the caret.
        let (parent, mut index) = match doc.text(pos.node) {
            Some(_) => {
                let parent = doc.node(pos.node).parent.unwrap_or(ROOT);
                split_to(doc, pos, parent)
            }
            None => (pos.node, pos.offset),
        };
        let mut last = None;
        for c in top {
            let copy = doc.import(&fragment, c);
            doc.attach(copy, parent, index);
            index += 1;
            last = Some(copy);
        }
        return match last {
            Some(node) => end_after(doc, node),
            None => pos,
        };
    }
    // Blocks: split the paragraph and put them between the halves.
    let block = block_of(doc, pos);
    let start = split_block(doc, pos);
    let new_block = block_of(doc, start);
    let parent = doc.node(new_block).parent.unwrap_or(ROOT);
    let mut index = doc.index_in_parent(new_block).unwrap_or(0);
    let mut last = None;
    let mut pending: Vec<NodeId> = Vec::new();
    let flush = |doc: &mut Document,
                 pending: &mut Vec<NodeId>,
                 index: &mut usize,
                 last: &mut Option<NodeId>| {
        if pending.is_empty() {
            return;
        }
        let p = doc.insert(parent, *index, element("p", Vec::new()));
        for (i, n) in pending.drain(..).enumerate() {
            doc.attach(n, p, i);
        }
        *index += 1;
        *last = Some(p);
    };
    for c in top {
        let copy = doc.import(&fragment, c);
        if doc.name(copy).is_some_and(is_block_tag) {
            flush(doc, &mut pending, &mut index, &mut last);
            doc.attach(copy, parent, index);
            index += 1;
            last = Some(copy);
        } else if !(doc.text(copy).is_some_and(|t| t.trim().is_empty())) {
            pending.push(copy);
        }
    }
    flush(doc, &mut pending, &mut index, &mut last);
    // The halves left empty by the split are removed.
    for half in [block, new_block] {
        if doc.contains(ROOT, half) && !has_content(doc, half) && !has_child_block(doc, half) {
            doc.detach(half);
        }
    }
    match last {
        Some(node) => end_of(doc, node),
        None => start,
    }
}

fn end_after(doc: &Document, node: NodeId) -> Pos {
    match doc.text(node) {
        Some(text) => Pos::new(node, text.len()),
        None => {
            if doc.children(node).is_empty() || is_void(doc.name(node).unwrap_or("")) {
                after(doc, node)
            } else {
                end_of(doc, node)
            }
        }
    }
}

/// Paste plain text: one paragraph per line.
pub fn insert_plain(doc: &mut Document, pos: Pos, text: &str) -> Pos {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut caret = pos;
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            caret = split_block(doc, caret);
        }
        caret = insert_text(doc, caret, line);
    }
    caret
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(html: &str) -> Document {
        Document::parse(html)
    }

    /// The position `marker` bytes into the text node holding `needle`.
    fn at(doc: &Document, needle: &str, offset: usize) -> Pos {
        let node = doc
            .descendants(ROOT)
            .into_iter()
            .find(|&n| doc.text(n).is_some_and(|t| t.contains(needle)))
            .expect("text exists");
        let base = doc.text(node).unwrap().find(needle).unwrap();
        Pos::new(node, base + offset)
    }

    #[test]
    fn typing_inserts_text_and_protects_spaces() {
        let mut d = doc("<p>ab</p>");
        let p = at(&d, "ab", 1);
        let caret = insert_text(&mut d, p, "X");
        assert_eq!(d.serialize(), "<p>aXb</p>");
        let caret = insert_text(&mut d, caret, " ");
        assert_eq!(d.serialize(), "<p>aX b</p>");
        insert_text(&mut d, caret, " ");
        assert_eq!(d.serialize(), "<p>aX &nbsp;b</p>");
        let mut empty = doc("<p><br></p>");
        let p = d_first_block(&empty);
        insert_text(&mut empty, Pos::new(p, 0), "你好");
        assert_eq!(empty.serialize(), "<p>你好</p>");
    }

    fn d_first_block(d: &Document) -> NodeId {
        d.find("p").unwrap()
    }

    #[test]
    fn backspace_within_text_and_across_paragraphs() {
        let mut d = doc("<p>ab</p>\n<p>cd</p>");
        let p = at(&d, "cd", 0);
        let (a, b) = backward_range(&d, p).unwrap();
        let caret = delete_range(&mut d, a, b);
        assert_eq!(d.serialize(), "<p>abcd</p>\n");
        assert_eq!(
            d.text(caret.node).unwrap()[..caret.offset].to_string(),
            "ab"
        );
        let (a, b) = backward_range(&d, caret).unwrap();
        delete_range(&mut d, a, b);
        assert_eq!(d.serialize(), "<p>acd</p>\n");
    }

    #[test]
    fn backspace_joins_into_an_empty_paragraph() {
        let mut d = doc("<p><br></p><p>x</p>");
        let p = at(&d, "x", 0);
        let (a, b) = backward_range(&d, p).unwrap();
        delete_range(&mut d, a, b);
        assert_eq!(d.serialize(), "<p>x</p>");
    }

    #[test]
    fn delete_forward_joins_the_next_paragraph() {
        let mut d = doc("<p>ab</p><p><strong>cd</strong></p>");
        let p = at(&d, "ab", 2);
        let (a, b) = forward_range(&d, p).unwrap();
        delete_range(&mut d, a, b);
        assert_eq!(d.serialize(), "<p>ab<strong>cd</strong></p>");
    }

    #[test]
    fn deleting_a_range_across_styles_and_paragraphs() {
        let mut d = doc("<p>a<b>bc</b>d</p><section><p>ef</p><p>gh</p></section>");
        let s = at(&d, "bc", 1);
        let e = at(&d, "gh", 1);
        delete_range(&mut d, s, e);
        assert_eq!(d.serialize(), "<p>a<b>b</b>h</p>");
    }

    #[test]
    fn deleting_everything_in_a_paragraph_keeps_it_open() {
        let mut d = doc("<p><span>ab</span></p>");
        let s = at(&d, "ab", 0);
        let e = at(&d, "ab", 2);
        delete_range(&mut d, s, e);
        assert_eq!(d.serialize(), "<p><br></p>");
    }

    #[test]
    fn enter_splits_paragraphs_and_inline_styles() {
        let mut d = doc("<p style=\"color: red\">a<b>bc</b>d</p>");
        let p = at(&d, "bc", 1);
        let caret = split_block(&mut d, p);
        assert_eq!(
            d.serialize(),
            "<p style=\"color: red\">a<b>b</b></p><p style=\"color: red\"><b>c</b>d</p>"
        );
        assert_eq!(d.text(caret.node), Some("c"));
        assert_eq!(caret.offset, 0);
    }

    #[test]
    fn enter_at_ends() {
        let mut d = doc("<h2>标题</h2>");
        let p = at(&d, "标题", "标题".len());
        let caret = split_block(&mut d, p);
        assert_eq!(d.serialize(), "<h2>标题</h2><p><br></p>");
        insert_text(&mut d, caret, "正文");
        assert_eq!(d.serialize(), "<h2>标题</h2><p>正文</p>");
        let mut d = doc("<p>x</p>");
        let p = at(&d, "x", 0);
        split_block(&mut d, p);
        assert_eq!(d.serialize(), "<p><br></p><p>x</p>");
    }

    #[test]
    fn shift_enter_inserts_a_break() {
        let mut d = doc("<p>ab</p>");
        let p = at(&d, "ab", 1);
        insert_break(&mut d, p);
        assert_eq!(d.serialize(), "<p>a<br>b</p>");
        let mut d = doc("<p>ab</p>");
        let p = at(&d, "ab", 2);
        insert_break(&mut d, p);
        assert_eq!(d.serialize(), "<p>ab<br><br></p>");
    }

    #[test]
    fn inline_style_wraps_and_reuses_spans() {
        let mut d = doc("<p>abcd</p>");
        let s = at(&d, "abcd", 1);
        let e = at(&d, "abcd", 3);
        let (s, e) = style_range(&mut d, s, e, "font-weight", Some("bold"));
        assert_eq!(
            d.serialize(),
            "<p>a<span style=\"font-weight: bold\">bc</span>d</p>"
        );
        assert!(all_text(&d, s, e, |st| st.bold));
        style_range(&mut d, s, e, "color", Some("#ff0000"));
        assert_eq!(
            d.serialize(),
            "<p>a<span style=\"font-weight: bold; color: #ff0000\">bc</span>d</p>"
        );
        style_range(&mut d, s, e, "font-weight", None);
        style_range(&mut d, s, e, "color", None);
        assert_eq!(d.serialize(), "<p>abcd</p>");
    }

    #[test]
    fn block_formatting() {
        let mut d = doc("<p style=\"font-size: 20px\">a</p><p>b</p>");
        let s = at(&d, "a", 0);
        let e = at(&d, "b", 1);
        style_blocks(&mut d, s, e, "text-align", Some("center"));
        assert_eq!(
            d.serialize(),
            "<p style=\"font-size: 20px; text-align: center\">a</p><p style=\"text-align: center\">b</p>"
        );
        set_block_tag(&mut d, s, s, "h2");
        assert_eq!(
            d.serialize(),
            "<h2 style=\"text-align: center\">a</h2><p style=\"text-align: center\">b</p>"
        );
    }

    #[test]
    fn copying_a_range() {
        let d = doc("<body><p>ab<b>cd</b></p><p style=\"color: red\">ef</p></body>");
        let s = at(&d, "cd", 1);
        let e = at(&d, "ef", 1);
        assert_eq!(range_text(&d, s, e), "d\ne");
        assert_eq!(
            range_html(&d, s, e),
            "<p><b>d</b></p><p style=\"color: red\">e</p>"
        );
        let s = at(&d, "ab", 1);
        let e = at(&d, "cd", 1);
        assert_eq!(range_html(&d, s, e), "b<b>c</b>");
    }

    #[test]
    fn pasting_inline_and_block_html() {
        let mut d = doc("<p>ab</p>");
        let p = at(&d, "ab", 1);
        insert_html(&mut d, p, "<b onclick=\"x\" class=\"c\">X</b>");
        assert_eq!(d.serialize(), "<p>a<b>X</b>b</p>");
        let mut d = doc("<p>ab</p>");
        let p = at(&d, "ab", 1);
        let caret = insert_html(
            &mut d,
            p,
            "<meta charset=utf-8><h2>T</h2><p>P</p><script>x</script>",
        );
        assert_eq!(d.serialize(), "<p>a</p><h2>T</h2><p>P</p><p>b</p>");
        assert_eq!(d.text(caret.node), Some("P"));
    }

    #[test]
    fn pasting_plain_lines() {
        let mut d = doc("<p>ab</p>");
        let p = at(&d, "ab", 1);
        insert_plain(&mut d, p, "1\n2");
        assert_eq!(d.serialize(), "<p>a1</p><p>2b</p>");
    }

    #[test]
    fn anchors_survive_reparsing() {
        let d = doc("<p>a</p><p>b<i>cd</i></p>");
        let p = at(&d, "cd", 1);
        let anchor = Anchor::of(&d, p);
        let again = Document::parse(&d.serialize());
        let resolved = anchor.resolve(&again).unwrap();
        assert_eq!(again.text(resolved.node), Some("cd"));
        assert_eq!(resolved.offset, 1);
    }

    #[test]
    fn ordering() {
        let d = doc("<p>ab</p><p>cd</p>");
        let a = at(&d, "ab", 1);
        let b = at(&d, "cd", 0);
        assert_eq!(compare(&d, a, b), Ordering::Less);
        assert_eq!(ordered(&d, b, a), (a, b));
        let p = d.find("p").unwrap();
        assert_eq!(
            compare(&d, Pos::new(p, 0), Pos::new(d.children(p)[0], 0)),
            Ordering::Less
        );
    }

    #[test]
    fn clipboard_keeps_spaces_between_inline_elements_and_skips_indentation() {
        let d = doc("<p><strong>one</strong> <em>two</em></p>\n  <p>three</p>");
        let start = at(&d, "one", 0);
        let end = at(&d, "two", 3);
        let (markup, plain) = clipboard_content(&d, end, start);
        assert_eq!(markup, "<strong>one</strong> <em>two</em>");
        assert_eq!(plain, "one two");
        assert_eq!(range_text(&d, start, at(&d, "three", 5)), "one two\nthree");
    }

    #[test]
    fn paragraph_copy_matches_the_full_tree_at_all_text_and_break_boundaries() {
        let d = doc(
            r#"<p>earlier</p><section><p><b>中a</b> b &amp; <a href="x">文</a><br>tail</p></section><p>later</p>"#,
        );
        let block = block_of(&d, at(&d, "文", 0));
        let mut points = vec![];
        for node in d.descendants(block) {
            if let Some(text) = d.text(node) {
                points.extend(text.char_indices().map(|(i, _)| Pos::new(node, i)));
                points.push(Pos::new(node, text.len()));
            } else if d.name(node) == Some("br") {
                points.push(before(&d, node));
                points.push(after(&d, node));
            }
        }
        for &a in &points {
            for &b in &points {
                if a != b {
                    assert_eq!(
                        clipboard_content(&d, a, b),
                        (range_html(&d, a, b), range_text(&d, a, b)),
                        "{a:?}..{b:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn selection_edges_skip_nested_empty_elements_and_boundary_whitespace() {
        let d = doc(
            "<body> \n<div>  <span></span>  <a>abc</a></div> <section><img src='a'><br> </section>\n</body>",
        );
        let start = start_of(&d, d.body());
        let end = end_of(&d, d.body());
        assert_eq!(start, at(&d, "abc", 0));
        assert_eq!(end, before(&d, d.find("br").unwrap()));
    }
    #[test]
    fn complete_blocks_copy_agrees_with_trimming_in_both_directions() {
        let d = doc(
            "<p>other</p><h2><b>甲</b> &amp; β</h2>\n<p>mid <a href='x'>lin<br>k</a></p><p>c <em>end</em></p><p>tail</p>",
        );
        let start = at(&d, "甲", 0);
        let end = at(&d, "end", 3);
        let expected = trimmed_html(d.clone(), start, end, None);
        assert_eq!(complete_blocks(&d, start, end).unwrap(), expected);
        assert_eq!(range_html(&d, end, start), expected);
        assert_eq!(range_html(&d, start, end), expected);
        let cut = at(&d, "end", 2);
        assert!(complete_blocks(&d, start, cut).is_none());
        assert_eq!(
            range_html(&d, start, cut),
            trimmed_html(d.clone(), start, cut, None)
        );
        let d = doc("<p>a<span></span></p><p>b</p>");
        let (a, b) = (at(&d, "a", 0), at(&d, "b", 1));
        assert!(complete_blocks(&d, a, b).is_none());
        assert_eq!(range_html(&d, a, b), "<p>a</p><p>b</p>");
    }
}
