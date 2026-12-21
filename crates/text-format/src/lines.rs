//! Keep the original separator for each line, independently of the character
//! encoding. Uniform files require no per-line storage.
use super::LineEnding;
use std::{borrow::Cow, sync::Arc};

/// One entry per separator, only for sources that used more than one kind.
/// Recovery snapshots can share the immutable map with the foreground editor.
#[derive(Clone, Debug)]
pub struct MixedLines(Arc<Vec<LineEnding>>);

impl LineEnding {
    fn separator(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
            Self::Cr => "\r",
        }
    }
}

pub(super) fn inspect(text: &str) -> (LineEnding, Option<MixedLines>) {
    let cr = text.matches('\r').count();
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
    let lf = text.matches('\n').count();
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
    (default, Some(MixedLines(Arc::new(breaks))))
}

impl MixedLines {
    /// Match the unchanged lines on both sides of an edit. After inserting
    /// or removing lines, old separators belong to the unchanged tail, not
    /// to the rows that happen to be at their former indices. Work only at
    /// serialization time, and share the map for simple text replacements.
    /// `before` may be raw or normalized. `after` must use LF.
    pub fn aligned(&self, before: &str, after: &str) -> Self {
        let count = after.matches('\n').count();
        let old = self.0.as_slice();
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
        // The final unterminated fragment has no separator to carry over.
        fn lines(s: &str) -> impl DoubleEndedIterator<Item = &str> {
            s[..s.rfind('\n').map_or(0, |i| i + 1)].split_inclusive('\n')
        }
        let prefix = lines(before)
            .zip(lines(after))
            .take_while(|(a, b)| a == b)
            .count();
        // In a run of identical lines, keep the prefix and don't reuse
        // one separator for both ends.
        let suffix = lines(before)
            .rev()
            .zip(lines(after).rev())
            .take(count.min(old.len()).saturating_sub(prefix))
            .take_while(|(a, b)| a == b)
            .count();
        let keep = count.min(old.len()) - suffix;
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
        Self(Arc::new(breaks))
    }

    /// A shortened file may no longer need a per-line map.
    pub fn uniform(&self, fallback: LineEnding) -> Option<LineEnding> {
        let style = self.0.first().copied().unwrap_or(fallback);
        self.0.iter().all(|b| *b == style).then_some(style)
    }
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
    let Some(MixedLines(breaks)) = mixed else {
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
