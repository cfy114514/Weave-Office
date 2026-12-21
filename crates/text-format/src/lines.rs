//! Keep the original separator for each line, independently of the character
//! encoding. Uniform files require no per-line storage.
use super::LineEnding;
use std::{borrow::Cow, ops::Range, sync::Arc};

/// One entry per separator, only for sources that used more than one kind.
/// Recovery snapshots can share the immutable map with the foreground editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MixedLines {
    counts: [usize; 3],
    breaks: Arc<Vec<LineEnding>>,
}

/// The separator difference for one edit to a normalized document.
/// Keep only the deleted endings. Added endings all share the same style.
pub struct LineChange {
    at: usize,
    removed: Box<[LineEnding]>,
    added: usize,
    style: LineEnding,
}

impl LineChange {
    /// Account for the delta in a bounded undo history.
    pub fn storage_bytes(&self) -> usize {
        size_of::<Self>() + size_of_val(self.removed.as_ref())
    }

    /// Apply this change to the corresponding revision, in either direction.
    pub fn apply(&self, lines: &mut MixedLines, redo: bool) {
        if redo {
            lines.splice(
                self.at..self.at + self.removed.len(),
                std::iter::repeat_n(self.style, self.added),
            );
        } else {
            lines.splice(self.at..self.at + self.added, self.removed.iter().copied());
        }
    }
}

impl LineEnding {
    fn separator(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
            Self::Cr => "\r",
        }
    }
}

fn count_byte(text: &str, byte: u8) -> usize {
    text.bytes().filter(|&c| c == byte).count()
}

pub(super) fn inspect(text: &str) -> (LineEnding, Option<MixedLines>) {
    let cr = count_byte(text, b'\r');
    if cr == 0 {
        return (
            if text.contains('\n') {
                LineEnding::Lf
            } else {
                super::Format::default().line_ending
            },
            None,
        );
    }
    let lf = count_byte(text, b'\n');
    if lf == 0 {
        return (LineEnding::Cr, None);
    }
    let pairs = text.matches("\r\n").count();
    if pairs == cr && pairs == lf {
        return (LineEnding::CrLf, None);
    }
    let default = if pairs > lf - pairs && pairs >= cr - pairs {
        LineEnding::CrLf
    } else if cr > lf {
        LineEnding::Cr
    } else {
        LineEnding::Lf
    };
    let mut breaks = Vec::with_capacity(cr + lf - pairs);
    let mut chars = text.bytes().peekable();
    while let Some(b) = chars.next() {
        match b {
            b'\r' if chars.next_if_eq(&b'\n').is_some() => breaks.push(LineEnding::CrLf),
            b'\r' => breaks.push(LineEnding::Cr),
            b'\n' => breaks.push(LineEnding::Lf),
            _ => {}
        }
    }
    let mut counts = [0; 3];
    counts[LineEnding::Cr as usize] = cr - pairs;
    counts[LineEnding::Lf as usize] = lf - pairs;
    counts[LineEnding::CrLf as usize] = pairs;
    (
        default,
        Some(MixedLines {
            counts,
            breaks: Arc::new(breaks),
        }),
    )
}

impl MixedLines {
    fn splice(&mut self, range: Range<usize>, inserted: impl Iterator<Item = LineEnding>) {
        for &style in &self.breaks[range.clone()] {
            self.counts[style as usize] -= 1;
        }
        Arc::make_mut(&mut self.breaks).splice(
            range,
            inserted.inspect(|&style| self.counts[style as usize] += 1),
        );
    }

    /// Track the actual edit range, even where surrounding lines have the
    /// same contents. Ordinary typing does not scan the document or copy the
    /// map. Both strings use normalized LF separators.
    pub fn edit(
        &mut self,
        text: &str,
        range: Range<usize>,
        inserted: &str,
        fallback: LineEnding,
    ) -> Option<LineChange> {
        let removed = text.get(range.clone())?;
        let old = count_byte(removed, b'\n');
        let new = count_byte(inserted, b'\n');
        if old == new {
            return None;
        }
        // Count from the nearer end. Appending a line is independent of
        // the size of the preceding document.
        let start = if range.start <= text.len() - range.end {
            count_byte(&text[..range.start], b'\n')
        } else {
            self.breaks
                .len()
                .checked_sub(old + count_byte(&text[range.end..], b'\n'))?
        };
        let at = start + retained(removed, inserted, old.min(new));
        let change = LineChange {
            at,
            removed: self.breaks.get(at..at + old.saturating_sub(new))?.into(),
            added: new.saturating_sub(old),
            style: self
                .breaks
                .get(at.saturating_sub(1))
                .copied()
                .unwrap_or(fallback),
        };
        change.apply(self, true);
        Some(change)
    }

    /// Match the unchanged lines on both sides of an edit. After inserting
    /// or removing lines, old separators belong to the unchanged tail, not
    /// to the rows that happen to be at their former indices. For callers
    /// without the exact edit range, such as a complete CLI replacement.
    /// `before` may be raw or normalized. `after` must use LF.
    pub fn aligned(&self, before: &str, after: &str) -> Self {
        let count = count_byte(after, b'\n');
        let old = self.breaks.as_slice();
        if count == old.len() {
            return self.clone();
        }
        let normalized;
        let before = if before.contains('\r') {
            normalized = before.replace("\r\n", "\n").replace('\r', "\n");
            normalized.as_str()
        } else {
            before
        };
        let keep = retained(before, after, count.min(old.len()));
        let suffix = count.min(old.len()) - keep;
        let mut breaks = Vec::with_capacity(count);
        breaks.extend_from_slice(&old[..keep]);
        // Newly inserted lines inherit the previous separator. At the
        // start of a file, use the first one in the original document.
        let fill = breaks
            .last()
            .or_else(|| old.first())
            .copied()
            .unwrap_or(LineEnding::Lf);
        breaks.resize(count - suffix, fill);
        breaks.extend_from_slice(&old[old.len() - suffix..]);
        let mut counts = [0; 3];
        for &style in &breaks {
            counts[style as usize] += 1;
        }
        Self {
            counts,
            breaks: Arc::new(breaks),
        }
    }

    /// A shortened file may no longer need a per-line map.
    pub fn uniform(&self, fallback: LineEnding) -> Option<LineEnding> {
        let style = self.breaks.first().copied().unwrap_or(fallback);
        (self.counts[style as usize] == self.breaks.len()).then_some(style)
    }
}

/// Number of shared separators to keep ahead of the insertion or deletion.
fn retained(before: &str, after: &str, shared: usize) -> usize {
    if shared == 0 {
        return 0;
    }
    // The final unterminated fragment has no separator to carry over.
    fn lines(s: &str) -> impl DoubleEndedIterator<Item = &str> {
        s[..s.rfind('\n').map_or(0, |i| i + 1)].split_inclusive('\n')
    }
    let prefix = lines(before)
        .zip(lines(after))
        .take_while(|(a, b)| a == b)
        .count();
    // In a run of identical lines, prefer the prefix and don't reuse
    // one separator for both ends.
    let suffix = lines(before)
        .rev()
        .zip(lines(after).rev())
        .take(shared.saturating_sub(prefix))
        .take_while(|(a, b)| a == b)
        .count();
    shared - suffix
}

/// Reconstruct the line separators of an edited copy of a raw source.
pub fn restore_line_endings<'a>(raw: &str, edited: &'a str) -> Cow<'a, str> {
    if !raw.contains('\r') {
        return Cow::Borrowed(edited);
    }
    let (ending, mixed) = inspect(raw);
    let mixed = mixed.map(|lines| lines.aligned(raw, edited));
    render(edited, ending, mixed.as_ref())
}

pub(super) fn render<'a>(
    text: &'a str,
    ending: LineEnding,
    mixed: Option<&MixedLines>,
) -> Cow<'a, str> {
    let Some(MixedLines { breaks, .. }) = mixed else {
        return if ending == LineEnding::Lf {
            Cow::Borrowed(text)
        } else {
            Cow::Owned(text.replace('\n', ending.separator()))
        };
    };
    let mut output = String::with_capacity(text.len() + breaks.len());
    let mut lines = text.split('\n');
    output.push_str(lines.next().unwrap_or_default());
    for (i, line) in lines.enumerate() {
        let separator = breaks
            .get(i)
            .or_else(|| breaks.last())
            .copied()
            .unwrap_or(ending);
        // Deleting the text between a bare CR and an LF must not fuse
        // two line endings into a single CRLF on the next open.
        if separator == LineEnding::Lf && output.ends_with('\r') {
            output.push('\r');
        }
        output.push_str(separator.separator());
        output.push_str(line);
    }
    Cow::Owned(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode, decode_source, encode_with_lines};

    #[test]
    fn only_structural_edits_detach_a_shared_map_and_undo_stores_the_delta() {
        let raw = "x\r\n".repeat(100_000) + "y\nz\r";
        let (text, format, lines) = decode_source(raw.as_bytes()).unwrap();
        let original = lines.unwrap();
        let mut lines = original.clone();
        let end = text.len();
        let fallback = format.line_ending;
        assert!(lines.edit(&text, 0..1, "other", fallback).is_none());
        assert!(lines.edit(&text, 0..4, "x\ny\n", fallback).is_none());
        assert!(Arc::ptr_eq(&lines.breaks, &original.breaks));
        let change = lines.edit(&text, end - 4..end, "", fallback).unwrap();
        assert_eq!(
            change.storage_bytes(),
            size_of::<LineChange>() + 2 * size_of::<LineEnding>()
        );
        assert_eq!(lines.uniform(fallback), Some(LineEnding::CrLf));
        assert_eq!(original.uniform(fallback), None);
        let shortened = lines.clone();
        change.apply(&mut lines, false);
        assert_eq!(lines, original);
        change.apply(&mut lines, true);
        assert_eq!(lines, shortened);
    }

    #[test]
    fn mixed_separators_move_with_unchanged_lines_after_an_edit() {
        let raw = "甲\r\nB\nC\rD\r\nlast";
        for (edited, expected) in [
            ("甲\nC\nD\nlast", "甲\r\nC\rD\r\nlast"),
            ("B\nC\nD\nlast", "B\nC\rD\r\nlast"),
            ("新\n甲\nB\nC\nD\nlast", "新\r\n甲\r\nB\nC\rD\r\nlast"),
            ("甲\nB\n新\nC\nD\nlast", "甲\r\nB\n新\nC\rD\r\nlast"),
            ("甲\nB1\nB2\nC\nD\nlast", "甲\r\nB1\nB2\nC\rD\r\nlast"),
            ("甲\nB\nC\nD\nlast\n", "甲\r\nB\nC\rD\r\nlast\r\n"),
            ("甲\n", "甲\r\n"),
            ("", ""),
        ] {
            assert_eq!(restore_line_endings(raw, edited), expected, "{edited:?}");
        }
        assert_eq!(restore_line_endings("a\ra\na\r\n", "a\na\n"), "a\ra\n");
    }

    #[test]
    fn every_short_combination_round_trips_including_an_emptied_line() {
        for a in ["\r", "\n", "\r\n"] {
            for b in ["\r", "\n", "\r\n"] {
                for c in ["\r", "\n", "\r\n"] {
                    let raw = format!("一{a}two{b}三{c}");
                    let (text, format, map) = decode_source(raw.as_bytes()).unwrap();
                    assert_eq!(text, "一\ntwo\n三\n");
                    assert_eq!(map.is_some(), a != b || b != c);
                    assert_eq!(
                        encode_with_lines(&text, format, map.as_ref()).unwrap(),
                        raw.as_bytes()
                    );
                    let edited = "一\n\n三\n";
                    let encoded = encode_with_lines(edited, format, map.as_ref()).unwrap();
                    assert_eq!(decode(&encoded).unwrap().0, edited, "{raw:?}");
                    assert_eq!(restore_line_endings(&raw, edited).as_bytes(), encoded);
                    for (edited, expected) in [
                        ("一\n三\n", format!("一{a}三{c}")),
                        ("two\n三\n", format!("two{b}三{c}")),
                        ("一\ntwo\n", format!("一{a}two{b}")),
                        ("first\n一\ntwo\n三\n", format!("first{a}一{a}two{b}三{c}")),
                        ("一\nnew\ntwo\n三\n", format!("一{a}new{a}two{b}三{c}")),
                        ("一\ntwo\n三\nend\n", format!("一{a}two{b}三{c}end{c}")),
                    ] {
                        let lines = map.as_ref().map(|m| m.aligned(&text, edited));
                        let bytes = encode_with_lines(edited, format, lines.as_ref()).unwrap();
                        assert_eq!(bytes, expected.as_bytes(), "{raw:?} -> {edited:?}");
                        assert_eq!(restore_line_endings(&raw, edited), expected);
                    }
                }
            }
        }
    }
}
