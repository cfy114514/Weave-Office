//! Order positions for operations that visit many nodes. Rebuilding a path
//! from each leaf scans its siblings again and again on long articles.
//!
//! Each node gets an entry and an exit number in a depth-first walk. The
//! boundary before a child sorts at the child's entry, then come its text
//! bytes. A parent's last child boundary sorts at the parent's exit. This
//! matches the path ordering in edit::compare without allocating a path per
//! comparison. The borrow prevents reusing the numbers after an edit.

use super::{Document, NodeId, Pos, ROOT, is_leaf};
use std::ops::Range;

type Key = (usize, usize);

pub(super) struct Order<'a> {
    doc: &'a Document,
    ranks: Vec<Range<usize>>,
    leaves: Vec<NodeId>,
}

impl<'a> Order<'a> {
    pub fn new(doc: &'a Document) -> Self {
        let mut ranks = vec![0..0; doc.nodes.len()];
        let mut leaves = Vec::new();
        let mut stack = vec![(ROOT, false)];
        let mut index = 0;
        while let Some((node, exiting)) = stack.pop() {
            if exiting {
                ranks[node].end = index;
            } else {
                ranks[node].start = index;
                if is_leaf(doc, node) {
                    leaves.push(node);
                }
                stack.push((node, true));
                stack.extend(doc.children(node).iter().rev().map(|&n| (n, false)));
            }
            index += 1;
        }
        Self { doc, ranks, leaves }
    }

    pub fn leaves(&self) -> impl DoubleEndedIterator<Item = NodeId> + '_ {
        self.leaves.iter().copied()
    }

    pub fn key(&self, pos: Pos) -> Key {
        let rank = &self.ranks[pos.node];
        if self.doc.text(pos.node).is_some() {
            return (rank.start, pos.offset + 1);
        }
        let children = self.doc.children(pos.node);
        match children.get(pos.offset) {
            Some(&child) => (self.ranks[child].start, 0),
            None => (rank.end, pos.offset - children.len()),
        }
    }

    /// Text itself, or the two parent boundaries around an element. The
    /// event after an exit is the next sibling's entry or its parent's exit.
    pub fn span(&self, node: NodeId) -> Range<Key> {
        let rank = &self.ranks[node];
        if let Some(text) = self.doc.text(node) {
            (rank.start, 1)..(rank.start, text.len() + 1)
        } else {
            (rank.start, 0)..(rank.end + 1, 0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::Kind;
    use crate::edit::{after, before, compare};

    #[test]
    fn ranks_match_structural_order_after_reparenting_and_splitting() {
        let mut doc = Document::parse(
            "<html><body><p>🙂a<br><img src='x'>b</p><p>c<em>我</em></p></body></html>",
        );
        let body = doc.body();
        let first = doc.find("p").unwrap();
        let em = doc.find("em").unwrap();
        doc.attach(em, first, 1);
        doc.insert(first, 0, Kind::Text("before".into()));
        let detached = doc.insert(body, 0, Kind::Text("gone".into()));
        doc.detach(detached);
        let order = Order::new(&doc);
        let mut positions = Vec::new();
        for node in doc.descendants(ROOT) {
            if node != ROOT {
                assert_eq!(
                    order.span(node),
                    order.key(before(&doc, node))..order.key(after(&doc, node))
                );
            }
            if let Some(s) = doc.text(node) {
                positions.extend(s.char_indices().map(|(i, _)| Pos::new(node, i)));
                positions.push(Pos::new(node, s.len()));
            } else {
                positions.extend((0..=doc.children(node).len()).map(|i| Pos::new(node, i)));
            }
        }
        for &a in &positions {
            for &b in &positions {
                assert_eq!(
                    order.key(a).cmp(&order.key(b)),
                    compare(&doc, a, b),
                    "{a:?} .. {b:?}"
                );
            }
        }
    }
}
