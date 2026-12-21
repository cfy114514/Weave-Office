//! Between document positions and the laid-out page: where a position shows, which position a
//! point or a galley cursor is, and how far a selection reaches on each line.

use crate::dom::Document;
#[cfg(test)]
use crate::edit;
use crate::edit::Pos;
use crate::layout::{Item, Page, Seg, Target};
use egui::text::CCursor;
use egui::{Pos2, Rect, pos2};

/// A caret on the page: a text item and a cursor in its galley.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub item: usize,
    pub cursor: CCursor,
}

fn map(page: &Page, item: usize) -> Option<(&[Seg], Pos2, &egui::Galley)> {
    match page.items.get(item)? {
        Item::Text {
            map, pos, galley, ..
        } if !map.is_empty() => Some((map, *pos, galley)),
        _ => None,
    }
}

/// Text items that hold editable text, in page order.
pub fn text_items(page: &Page) -> impl Iterator<Item = usize> + '_ {
    (0..page.items.len()).filter(|&i| map(page, i).is_some())
}

/// The document position a galley cursor stands for. At a boundary between two stretches the
/// caret belongs to the text before it, so typing continues that text's formatting.
pub fn pos_of(page: &Page, spot: Spot) -> Option<Pos> {
    let (segs, _, _) = map(page, spot.item)?;
    let c = spot.cursor.index.0;
    let at = |seg: &Seg, c: usize| match &seg.target {
        Target::Text { node, bytes } => {
            Pos::new(*node, bytes[(c - seg.chars.start).min(bytes.len() - 1)])
        }
        Target::Break { parent, index } => Pos::new(*parent, *index),
    };
    if let Some(seg) = segs
        .iter()
        .find(|s| matches!(s.target, Target::Text { .. }) && s.chars.start < c && c <= s.chars.end)
    {
        return Some(at(seg, c));
    }
    if let Some(seg) = segs
        .iter()
        .find(|s| s.chars.start <= c && (c < s.chars.end || s.chars.is_empty()))
    {
        return Some(at(seg, c));
    }
    let last = segs.last()?;
    Some(match &last.target {
        Target::Text { node, bytes } => Pos::new(*node, *bytes.last()?),
        Target::Break { parent, index } => Pos::new(*parent, *index),
    })
}

/// Where a document position shows.
pub fn spot_of(page: &Page, doc: &Document, pos: Pos) -> Option<Spot> {
    let found = |item: usize, c: usize| Spot {
        item,
        cursor: CCursor::new(c),
    };
    let node = if doc.text(pos.node).is_some() {
        Some(pos.node)
    } else {
        doc.children(pos.node).get(pos.offset).copied()
    };
    if let Some(&item) = node.and_then(|id| page.locations.get(id))
        && let Some((segs, _, _)) = map(page, item)
    {
        for seg in segs {
            match &seg.target {
                Target::Text { node, bytes } if *node == pos.node => {
                    let k = bytes
                        .binary_search(&pos.offset)
                        .unwrap_or_else(|k| k.saturating_sub(1));
                    return Some(found(item, seg.chars.start + k.min(seg.chars.len())));
                }
                Target::Break { parent, index } if (*parent, *index) == (pos.node, pos.offset) => {
                    return Some(found(item, seg.chars.start));
                }
                _ => {}
            }
        }
    }
    // A position the page does not show (collapsed whitespace, an element boundary): the first
    // shown position after it, else the last before it.
    let order = page.order.bind(doc);
    let key = order.key(pos);
    let mut best_after: Option<(Pos, Spot)> = None;
    let mut best_before: Option<(Pos, Spot)> = None;
    for item in text_items(page) {
        let (segs, _, _) = map(page, item)?;
        for seg in segs {
            let (start, end) = match &seg.target {
                Target::Text { node, bytes } => (
                    Pos::new(*node, bytes[0]),
                    Pos::new(*node, *bytes.last().unwrap_or(&0)),
                ),
                Target::Break { parent, index } => {
                    (Pos::new(*parent, *index), Pos::new(*parent, *index))
                }
            };
            if order.key(start) >= key {
                if best_after.is_none_or(|(p, _)| order.key(start) < order.key(p)) {
                    best_after = Some((start, found(item, seg.chars.start)));
                }
            } else if order.key(end) <= key
                && best_before.is_none_or(|(p, _)| order.key(end) > order.key(p))
            {
                let end_char = match seg.target {
                    Target::Break { .. } => seg.chars.start,
                    _ => seg.chars.end,
                };
                best_before = Some((end, found(item, end_char)));
            }
        }
    }
    best_after.or(best_before).map(|(_, spot)| spot)
}

/// The caret rectangle of a spot, in page coordinates.
pub fn caret_rect(page: &Page, spot: Spot) -> Option<Rect> {
    let (_, pos, galley) = map(page, spot.item)?;
    Some(galley.pos_from_cursor(spot.cursor).translate(pos.to_vec2()))
}

/// The spot nearest a point on the page.
pub fn hit(page: &Page, point: Pos2) -> Option<Spot> {
    let mut best: Option<(f32, f32, usize)> = None;
    for item in text_items(page) {
        let rect = page.items[item].rect();
        let dy = if point.y < rect.min.y {
            rect.min.y - point.y
        } else if point.y > rect.max.y {
            point.y - rect.max.y
        } else {
            0.0
        };
        let dx = if point.x < rect.min.x {
            rect.min.x - point.x
        } else if point.x > rect.max.x {
            point.x - rect.max.x
        } else {
            0.0
        };
        if best.is_none_or(|(by, bx, _)| (dy, dx) < (by, bx)) {
            best = Some((dy, dx, item));
        }
    }
    let (_, _, item) = best?;
    let (_, pos, galley) = map(page, item)?;
    Some(Spot {
        item,
        cursor: galley.cursor_from_pos(point - pos),
    })
}

/// One character left or right, crossing into the neighbouring text item at the ends.
pub fn step(page: &Page, spot: Spot, forward: bool) -> Spot {
    let Some((_, _, galley)) = map(page, spot.item) else {
        return spot;
    };
    let c = spot.cursor.index.0;
    let len = galley.end().index.0;
    if forward && c < len {
        return Spot {
            item: spot.item,
            cursor: CCursor::new(c + 1),
        };
    }
    if !forward && c > 0 {
        return Spot {
            item: spot.item,
            cursor: CCursor::new(c - 1),
        };
    }
    let next = if forward {
        (spot.item + 1..page.items.len()).find(|&i| map(page, i).is_some())
    } else {
        (0..spot.item).rev().find(|&i| map(page, i).is_some())
    };
    match next {
        Some(item) => {
            let (_, _, galley) = map(page, item).expect("text item");
            Spot {
                item,
                cursor: if forward {
                    galley.begin()
                } else {
                    galley.end()
                },
            }
        }
        None => spot,
    }
}

/// One line up or down at horizontal position `x` (page coordinates).
pub fn line(page: &Page, spot: Spot, down: bool, x: f32) -> Spot {
    let Some((_, pos, galley)) = map(page, spot.item) else {
        return spot;
    };
    let rect = galley.pos_from_cursor(spot.cursor).translate(pos.to_vec2());
    let local = x - pos.x;
    let (moved, _) = if down {
        galley.cursor_down_one_row(&spot.cursor, Some(local))
    } else {
        galley.cursor_up_one_row(&spot.cursor, Some(local))
    };
    let moved_rect = galley.pos_from_cursor(moved).translate(pos.to_vec2());
    if (moved_rect.center().y - rect.center().y).abs() > 1.0 {
        return Spot {
            item: spot.item,
            cursor: moved,
        };
    }
    // The first or last line of this item: the nearest item above or below.
    let mut best: Option<(f32, f32, usize)> = None;
    for item in text_items(page) {
        if item == spot.item {
            continue;
        }
        let r = page.items[item].rect();
        let gap = if down {
            r.min.y - rect.max.y
        } else {
            rect.min.y - r.max.y
        };
        if gap < -1.0 {
            continue;
        }
        let dx = if x < r.min.x {
            r.min.x - x
        } else if x > r.max.x {
            x - r.max.x
        } else {
            0.0
        };
        if best.is_none_or(|(bg, bx, _)| (gap.max(0.0), dx) < (bg, bx)) {
            best = Some((gap.max(0.0), dx, item));
        }
    }
    let Some((_, _, item)) = best else {
        return Spot {
            item: spot.item,
            cursor: if down { galley.end() } else { galley.begin() },
        };
    };
    let (_, pos, galley) = map(page, item).expect("text item");
    let y = if down {
        galley.rect.min.y + 1.0
    } else {
        galley.rect.max.y - 1.0
    };
    Spot {
        item,
        cursor: galley.cursor_from_pos(pos2(x, pos.y + y) - pos),
    }
}

/// The start or end of the spot's visual line.
pub fn line_edge(page: &Page, spot: Spot, end: bool) -> Spot {
    let Some((_, _, galley)) = map(page, spot.item) else {
        return spot;
    };
    Spot {
        item: spot.item,
        cursor: if end {
            galley.cursor_end_of_row(&spot.cursor)
        } else {
            galley.cursor_begin_of_row(&spot.cursor)
        },
    }
}

/// The characters of each text item a selection covers, as `(item, start..end)`.
pub fn selected(
    page: &Page,
    doc: &Document,
    a: Pos,
    b: Pos,
) -> Vec<(usize, std::ops::Range<usize>)> {
    selected_in(page, doc, a, b, Rect::EVERYTHING)
}

/// Resolve only text that can be painted. The full selection stays in document
/// coordinates so scrolling, formatting and copying still include offscreen text.
pub(crate) fn selected_in(
    page: &Page,
    doc: &Document,
    a: Pos,
    b: Pos,
    clip: Rect,
) -> Vec<(usize, std::ops::Range<usize>)> {
    if a == b {
        return Vec::new();
    }
    let order = page.order.bind(doc);
    let (start, end) = order.ordered(a, b);
    let (sk, ek) = (order.key(start), order.key(end));
    let mut out = Vec::new();
    for item in page.candidates(clip) {
        let Some((segs, _, _)) = map(page, item) else {
            continue;
        };
        let rect = page.items[item].rect();
        if rect.min.y > clip.max.y || rect.max.y < clip.min.y {
            continue;
        }
        let mut range: Option<std::ops::Range<usize>> = None;
        for seg in segs {
            let mut add = |from: usize, to: usize| {
                if from < to {
                    range = Some(match range.take() {
                        Some(r) => r.start.min(from)..r.end.max(to),
                        None => from..to,
                    });
                }
            };
            match &seg.target {
                Target::Text { node, bytes } => {
                    // Offsets are monotone, including collapsed whitespace. A
                    // character is selected when both byte boundaries fit.
                    let from = if *node == start.node {
                        bytes.partition_point(|&b| b < start.offset)
                    } else if order.key(Pos::new(*node, 0)) < sk {
                        continue;
                    } else {
                        0
                    };
                    let to = if *node == end.node {
                        bytes
                            .partition_point(|&b| b <= end.offset)
                            .saturating_sub(1)
                    } else if order.key(Pos::new(*node, 0)) > ek {
                        continue;
                    } else {
                        seg.chars.len()
                    };
                    add(seg.chars.start + from, seg.chars.start + to);
                }
                Target::Break { parent, index } => {
                    let before = Pos::new(*parent, *index);
                    let after = Pos::new(*parent, index + 1);
                    if order.key(before) >= sk && order.key(after) <= ek {
                        add(seg.chars.start, seg.chars.end);
                    }
                }
            }
        }
        if let Some(range) = range {
            out.push((item, range));
        }
    }
    out
}

/// Rectangles (page coordinates) covering characters `range` of a text item, one per row.
pub fn range_rects(page: &Page, item: usize, range: std::ops::Range<usize>) -> Vec<Rect> {
    range_rects_in(page, item, range, Rect::EVERYTHING)
}

pub(crate) fn range_rects_in(
    page: &Page,
    item: usize,
    range: std::ops::Range<usize>,
    clip: Rect,
) -> Vec<Rect> {
    let Some((_, pos, galley)) = map(page, item) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut row_start = 0;
    for row in &galley.rows {
        let top = pos.y + row.min_y();
        let bottom = pos.y + row.max_y();
        if row_start >= range.end || top > clip.bottom() {
            break;
        }
        let count = row.char_count_including_newline().0;
        let row_end = row_start + count;
        let from = range.start.max(row_start);
        let to = range.end.min(row_end);
        if bottom >= clip.top() && (from < to || (count == 0 && range.start <= row_start)) {
            let newline = row.ends_with_newline && to == row_end;
            let end = if newline { to - 1 } else { to };
            let x = pos.x + row.pos.x;
            // Work in this row, not from character zero in the whole galley.
            // A logical range can cover multiple visual spans in mixed RTL/LTR text.
            let spans = row.x_ranges((from - row_start).into()..(end - row_start).into());
            for span in spans {
                out.push(Rect::from_min_max(
                    pos2(x + span.min, top),
                    pos2(x + span.max, bottom),
                ));
            }
            if newline || count == 0 {
                let edge = if row.rtl_paragraph {
                    x - 4.0
                } else {
                    x + row.size.x
                };
                out.push(Rect::from_min_max(
                    pos2(edge, top),
                    pos2(edge + 4.0, bottom),
                ));
            }
        }
        row_start = row_end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Families, layout};

    fn page(doc: &Document, width: f32) -> Page {
        let ctx = egui::Context::default();
        let mut page = None;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            page = Some(layout(doc, width, ui.ctx(), &Families::default(), &mut ()));
        });
        output.textures_delta.clear();
        page.unwrap()
    }

    fn text_node(doc: &Document, needle: &str) -> usize {
        doc.descendants(crate::dom::ROOT)
            .into_iter()
            .find(|&n| doc.text(n).is_some_and(|t| t.contains(needle)))
            .unwrap()
    }

    #[test]
    fn positions_round_trip_through_the_page() {
        let doc = Document::parse("<p>a  b<b>cd</b></p><p><br></p><p>x<br><br></p>");
        let page = page(&doc, 300.0);
        let ab = text_node(&doc, "a  b");
        let cd = text_node(&doc, "cd");
        // "a  b" shows as "a b": the second space has no character of its own.
        let spot = spot_of(&page, &doc, Pos::new(ab, 3)).unwrap();
        assert_eq!(spot.cursor.index.0, 2);
        assert_eq!(pos_of(&page, spot), Some(Pos::new(ab, 1 + 2)));
        // Between "b" and "cd" the caret stays with the text before it.
        let spot = spot_of(&page, &doc, Pos::new(cd, 0)).unwrap();
        assert_eq!(spot.cursor.index.0, 3);
        assert_eq!(pos_of(&page, spot), Some(Pos::new(ab, 4)));
        assert_eq!(
            pos_of(&page, step(&page, spot, true)),
            Some(Pos::new(cd, 1))
        );
        // An empty paragraph's caret stands before its <br>.
        let p2 = doc.children(doc.body()).to_vec()[1];
        let spot = spot_of(&page, &doc, Pos::new(p2, 0)).unwrap();
        assert_eq!(pos_of(&page, spot), Some(Pos::new(p2, 0)));
        // The second line of "x<br><br>" is a caret stop before the last <br>.
        let p3 = doc.children(doc.body()).to_vec()[2];
        let spot = spot_of(&page, &doc, Pos::new(p3, 2)).unwrap();
        assert_eq!(pos_of(&page, spot), Some(Pos::new(p3, 2)));
        assert_eq!(spot.cursor.index.0, 2);
    }

    #[test]
    fn moving_between_paragraphs() {
        let doc = Document::parse("<p>ab</p><p>cd</p>");
        let page = page(&doc, 300.0);
        let ab = text_node(&doc, "ab");
        let cd = text_node(&doc, "cd");
        let end = spot_of(&page, &doc, Pos::new(ab, 2)).unwrap();
        let next = step(&page, end, true);
        assert_eq!(pos_of(&page, next), Some(Pos::new(cd, 0)));
        assert_eq!(
            pos_of(&page, step(&page, next, false)),
            Some(Pos::new(ab, 2))
        );
        let x = caret_rect(&page, end).unwrap().center().x;
        let down = line(&page, end, true, x);
        assert_eq!(pos_of(&page, down), Some(Pos::new(cd, 2)));
        let up = line(&page, down, false, x);
        assert_eq!(pos_of(&page, up), Some(Pos::new(ab, 2)));
        // A click far below the text lands on the last line.
        let hit = hit(&page, pos2(1.0, 500.0)).unwrap();
        assert_eq!(hit.item, down.item);
    }

    #[test]
    fn selection_covers_characters() {
        let doc = Document::parse("<p>ab</p><p>cd</p>");
        let page = page(&doc, 300.0);
        let ab = text_node(&doc, "ab");
        let cd = text_node(&doc, "cd");
        let parts = selected(&page, &doc, Pos::new(cd, 1), Pos::new(ab, 1));
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].1, 1..2);
        assert_eq!(parts[1].1, 0..1);
        assert_eq!(range_rects(&page, parts[0].0, parts[0].1.clone()).len(), 1);
    }

    /// Slow definition of a selection, checked against the segment algorithm
    /// at every combination of valid boundaries in the fixture.
    fn selected_by_character(
        page: &Page,
        doc: &Document,
        a: Pos,
        b: Pos,
    ) -> Vec<(usize, std::ops::Range<usize>)> {
        let (start, end) = edit::ordered(doc, a, b);
        if start == end {
            return vec![];
        }
        let mut out = Vec::new();
        for item in text_items(page) {
            let (segs, _, _) = map(page, item).unwrap();
            let mut first = usize::MAX;
            let mut last = 0;
            for seg in segs {
                for c in seg.chars.clone() {
                    let k = c - seg.chars.start;
                    let (before, after) = match &seg.target {
                        Target::Text { node, bytes } => {
                            (Pos::new(*node, bytes[k]), Pos::new(*node, bytes[k + 1]))
                        }
                        Target::Break { parent, index } => {
                            (Pos::new(*parent, *index), Pos::new(*parent, index + 1))
                        }
                    };
                    if edit::compare(doc, before, start).is_ge()
                        && edit::compare(doc, after, end).is_le()
                    {
                        first = first.min(c);
                        last = last.max(c + 1);
                    }
                }
            }
            if first < last {
                out.push((item, first..last));
            }
        }
        out
    }

    #[test]
    fn segment_selection_matches_every_character_in_both_directions() {
        let doc = Document::parse(
            "<body><p>  文  🙂 <b>e\u{301}</b><br>ab</p><pre>\tZ\r\nאa</pre><p></p></body>",
        );
        let page = page(&doc, 70.0);
        let mut positions = Vec::new();
        for node in doc.descendants(crate::dom::ROOT) {
            if let Some(t) = doc.text(node) {
                positions.extend(t.char_indices().map(|(i, _)| Pos::new(node, i)));
                positions.push(Pos::new(node, t.len()));
            } else {
                positions.extend((0..=doc.children(node).len()).map(|i| Pos::new(node, i)));
            }
        }
        for &a in &positions {
            for &b in &positions {
                assert_eq!(
                    selected(&page, &doc, a, b),
                    selected_by_character(&page, &doc, a, b),
                    "{a:?}..{b:?}"
                );
            }
        }
    }

    #[test]
    fn visible_highlights_match_the_whole_selection_across_wraps_breaks_and_scroll() {
        let doc =
            Document::parse(&"<p>abc אבג xyz<br>中文 ✓&nbsp;weave office text</p>".repeat(75));
        let page = page(&doc, 100.0);
        let start = edit::start_of(&doc, doc.body());
        let end = edit::end_of(&doc, doc.body());
        let all: Vec<_> = selected(&page, &doc, start, end)
            .into_iter()
            .flat_map(|(item, range)| range_rects(&page, item, range))
            .collect();
        assert!(all.len() >= 150);
        assert!(
            all.iter()
                .all(|rect| rect.is_finite() && rect.width() >= 0.0 && rect.height() > 0.0)
        );
        for top in [0.0, 87.0, page.size.y * 0.5, page.size.y - 120.0] {
            let clip = Rect::from_min_max(pos2(-500.0, top), pos2(500.0, top + 96.0));
            let rows = selected_in(&page, &doc, end, start, clip);
            assert!(rows.len() < 10);
            let visible: Vec<_> = rows
                .into_iter()
                .flat_map(|(item, range)| range_rects_in(&page, item, range, clip))
                .collect();
            let expected: Vec<_> = all.iter().copied().filter(|r| r.intersects(clip)).collect();
            assert!(!expected.is_empty());
            assert_eq!(visible, expected);
        }
    }

    #[test]
    fn viewport_bands_preserve_paint_order_in_multicolumn_tables() {
        let cell = "<p>Multi-line 文字<br>more</p>".repeat(42);
        let doc = Document::parse(&format!(
            "<table><tr><td>{cell}</td><td>{cell}</td></tr></table><p>End</p>"
        ));
        let page = page(&doc, 480.0);
        assert!(page.items.len() > 80);
        for top in [0.0, 163.0, page.size.y * 0.45, page.size.y - 110.0] {
            let clip = Rect::from_min_max(pos2(-10.0, top), pos2(510.0, top + 100.0));
            let visible = |&i: &usize| page.items[i].rect().intersects(clip);
            let expected: Vec<_> = (0..page.items.len()).filter(visible).collect();
            let clipped: Vec<_> = page.candidates(clip).filter(visible).collect();
            assert_eq!(clipped, expected);
            assert!(!expected.is_empty());
        }
        let end = Pos::new(text_node(&doc, "End"), 3);
        assert_eq!(pos_of(&page, spot_of(&page, &doc, end).unwrap()), Some(end));
    }
}
