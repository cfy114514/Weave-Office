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
    /// Once lines are removed and saved, later appends should follow the
    /// last remaining separator. Return the new uniform style if applicable.
    pub fn saved(&mut self, text: &str, fallback: LineEnding) -> Option<LineEnding> {
        let count = text.matches('\n').count();
        if count >= self.0.len() {
            return None;
        }
        let breaks = Arc::make_mut(&mut self.0);
        breaks.truncate(count);
        let style = breaks.first().copied().unwrap_or(fallback);
        breaks.iter().all(|b| *b == style).then_some(style)
    }
}

/// Reconstruct the line separators of an edited copy of a raw source.
/// Additional lines use the last separator in the source.
pub fn restore_line_endings<'a>(raw: &str, edited: &'a str) -> Cow<'a, str> {
    if !raw.contains('\r') {
        return Cow::Borrowed(edited);
    }
    let (ending, mixed) = inspect(raw);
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
                }
            }
        }
    }
}
