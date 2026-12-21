//! A history step contains just the text that changed. The widget, commands
//! and HTML design view share this history and can all undo each other's edits.

use egui::text::CharIndex;
use std::collections::VecDeque;
use std::ops::Range;
use weave_text_format::{LineChange, LineEnding, MixedLines};

const MAX_STEPS: usize = 100;
const MAX_BYTES: usize = 64 << 20;

struct Change {
    at: usize,
    removed: String,
    inserted: String,
    lines: Option<Box<LineChange>>,
}

/// Only documents opened with mixed separators need this map. A deletion
/// can make the file uniform, but undo can restore the original mix even
/// after saving.
struct TrackedLines {
    map: MixedLines,
    fallback: LineEnding,
}

#[derive(Default)]
struct Step {
    changes: Vec<Change>,
    bytes: usize,
}

#[derive(Default)]
pub(super) struct History {
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    bytes: usize,
    lines: Option<TrackedLines>,
    /// First and most recent timestamps of a burst of typing.
    typing: Option<(f64, f64)>,
}

impl History {
    pub fn track(&mut self, map: Option<MixedLines>, fallback: LineEnding) {
        self.lines = map.map(|map| TrackedLines { map, fallback });
    }

    pub fn lines(&self) -> Option<&MixedLines> {
        self.lines.as_ref().map(|lines| &lines.map)
    }

    pub fn uniform(&self) -> Option<LineEnding> {
        self.lines
            .as_ref()
            .and_then(|lines| lines.map.uniform(lines.fallback))
    }

    pub fn available(&self) -> (bool, bool) {
        (!self.undo.is_empty(), !self.redo.is_empty())
    }

    pub fn finish_typing(&mut self) {
        self.typing = None;
    }

    /// An explicit command is a step. Typing groups until a one-second pause
    /// or thirty seconds of continuous input, as in egui's default Undoer.
    pub fn replace(
        &mut self,
        text: &mut String,
        range: Range<usize>,
        inserted: String,
        time: Option<f64>,
    ) -> bool {
        let Some(removed) = text.get(range.clone()) else {
            return false;
        };
        if removed == inserted {
            return false;
        }
        let join = match (self.typing, time) {
            (Some((first, last)), Some(now)) => {
                now >= last && now - last < 1.0 && now - first < 30.0
            }
            _ => false,
        };
        for old in self.redo.drain(..) {
            self.bytes -= old.bytes;
        }
        if !join {
            self.undo.push_back(Step::default());
            self.typing = time.map(|now| (now, now));
        } else if let (Some((_, last)), Some(now)) = (&mut self.typing, time) {
            *last = now;
        }
        let step = self
            .undo
            .back_mut()
            .expect("a change always starts or joins a step");
        let change = Change {
            at: range.start,
            lines: self.lines.as_mut().and_then(|lines| {
                lines
                    .map
                    .edit(text, range.clone(), &inserted, lines.fallback)
                    .map(Box::new)
            }),
            removed: removed.to_owned(),
            inserted,
        };
        let size = change.removed.capacity()
            + change.inserted.capacity()
            + size_of::<Change>()
            + change.lines.as_deref().map_or(0, LineChange::storage_bytes);
        text.replace_range(range, &change.inserted);
        step.changes.push(change);
        step.bytes += size;
        self.bytes += size;
        // Keep at least one complete step, even for a whole-document replacement.
        while self.undo.len() > 1 && (self.undo.len() > MAX_STEPS || self.bytes > MAX_BYTES) {
            if let Some(old) = self.undo.pop_front() {
                self.bytes -= old.bytes;
            }
        }
        true
    }

    pub fn restore(&mut self, text: &mut String, redo: bool) -> Option<usize> {
        self.finish_typing();
        let mut caret = 0;
        if redo {
            let step = self.redo.pop()?;
            for c in &step.changes {
                if let (Some(lines), Some(delta)) = (&mut self.lines, &c.lines) {
                    delta.apply(&mut lines.map, true);
                }
                text.replace_range(c.at..c.at + c.removed.len(), &c.inserted);
                caret = c.at + c.inserted.len();
            }
            self.undo.push_back(step);
        } else {
            let step = self.undo.pop_back()?;
            for c in step.changes.iter().rev() {
                if let (Some(lines), Some(delta)) = (&mut self.lines, &c.lines) {
                    delta.apply(&mut lines.map, false);
                }
                text.replace_range(c.at..c.at + c.inserted.len(), &c.removed);
                caret = c.at + c.removed.len();
            }
            self.redo.push(step);
        }
        Some(caret)
    }
}

/// Record egui's actual insertions and deletions, including IME and paste.
/// Selection replacement can involve several edits during a single pass.
pub(super) struct Buffer<'a> {
    pub text: &'a mut String,
    pub history: &'a mut History,
    pub time: f64,
}

impl egui::TextBuffer for Buffer<'_> {
    fn is_mutable(&self) -> bool {
        true
    }

    fn as_str(&self) -> &str {
        self.text
    }

    fn insert_text(&mut self, text: &str, index: CharIndex) -> usize {
        let at = self.byte_index_from_char_index(index).0;
        self.history
            .replace(self.text, at..at, text.to_owned(), Some(self.time));
        text.chars().count()
    }

    fn delete_char_range(&mut self, range: Range<CharIndex>) {
        let start = self.byte_index_from_char_index(range.start).0;
        let end = self.byte_index_from_char_index(range.end).0;
        self.history
            .replace(self.text, start..end, String::new(), Some(self.time));
    }

    fn type_id(&self) -> std::any::TypeId {
        std::any::TypeId::of::<Buffer<'static>>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::TextBuffer;

    #[test]
    fn grouped_unicode_edits_round_trip_and_a_branch_discards_redo() {
        let mut text = String::new();
        let mut history = History::default();
        let mut buffer = Buffer {
            text: &mut text,
            history: &mut history,
            time: 0.0,
        };
        assert_eq!(buffer.insert_text("测试🦀", CharIndex(0)), 3);
        buffer.time = 0.5;
        buffer.delete_char_range(CharIndex(1)..CharIndex(2));
        buffer.insert_text("x", CharIndex(1));
        assert_eq!(buffer.as_str(), "测x🦀");
        assert_eq!(history.restore(&mut text, false), Some(0));
        assert_eq!(text, "");
        assert_eq!(history.restore(&mut text, true), Some(4));
        assert_eq!(text, "测x🦀");
        assert_eq!(history.restore(&mut text, false), Some(0));
        assert!(history.replace(&mut text, 0..0, "新".into(), None));
        assert_eq!(history.available(), (true, false));
        assert_eq!(history.restore(&mut text, true), None);
        assert_eq!(text, "新");
    }

    #[test]
    fn small_edits_do_not_retain_copies_of_the_document() {
        let mut text = "x".repeat(1 << 20);
        let mut history = History::default();
        for _ in 0..MAX_STEPS + 5 {
            let at = text.len();
            history.replace(&mut text, at..at, "y".into(), None);
        }
        assert!(history.bytes < 16 * 1024);
        assert_eq!(history.undo.len(), MAX_STEPS);
        while history.restore(&mut text, false).is_some() {}
        assert_eq!(text.len(), (1 << 20) + 5);
        assert_eq!(
            history.bytes,
            history.redo.iter().map(|s| s.bytes).sum::<usize>()
        );
    }
}
