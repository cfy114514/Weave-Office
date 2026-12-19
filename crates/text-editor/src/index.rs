//! Bridge UTF-8 byte offsets used by the editor and character offsets used
//! by egui. Build the index lazily once per edit, including for wrapped text.

use std::cell::OnceCell;

pub(super) struct LineIndex {
    /// (byte, character) at the start of each logical line.
    starts: Vec<(usize, usize)>,
    words: OnceCell<usize>,
}

impl LineIndex {
    pub fn new(text: &str) -> Self {
        let mut starts = vec![(0, 0)];
        let mut chars = 0;
        let mut last = 0;
        for (i, _) in text.match_indices('\n') {
            chars += text[last..=i].chars().count();
            last = i + 1;
            starts.push((last, chars));
        }
        Self {
            starts,
            words: OnceCell::new(),
        }
    }

    pub fn words(&self, text: &str) -> usize {
        *self.words.get_or_init(|| crate::ui::word_count(text))
    }

    pub fn len(&self) -> usize {
        self.starts.len()
    }

    pub fn line_start(&self, text: &str, line: usize) -> usize {
        self.starts.get(line).map_or(text.len(), |&(byte, _)| byte)
    }

    pub fn line_of(&self, at: usize) -> usize {
        self.starts.partition_point(|&(byte, _)| byte <= at) - 1
    }

    pub fn line_column(&self, text: &str, at: usize) -> (usize, usize) {
        let line = self.line_of(at);
        let byte = self.starts[line].0;
        (line + 1, crate::char_of_byte(&text[byte..], at - byte) + 1)
    }

    pub fn char_at(&self, text: &str, at: usize) -> usize {
        let (byte, ch) = self.starts[self.line_of(at)];
        ch + crate::char_of_byte(&text[byte..], at - byte)
    }

    pub fn byte_at(&self, text: &str, index: usize) -> usize {
        let line = self.starts.partition_point(|&(_, ch)| ch <= index) - 1;
        let (byte, ch) = self.starts[line];
        byte + crate::byte_of_char(&text[byte..], index - ch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_sequential_conversions_at_every_offset() {
        for text in ["", "\n\n", "a中\nb文c\n\n🦀\ne\u{301}\n", "abc\n1234"] {
            let lines = LineIndex::new(text);
            for at in 0..=text.len() + 2 {
                assert_eq!(lines.char_at(text, at), crate::char_of_byte(text, at));
                assert_eq!(lines.byte_at(text, at), crate::byte_of_char(text, at));
                assert_eq!(
                    lines.line_column(text, at),
                    crate::edit::line_column(text, text.floor_char_boundary(at))
                );
                assert_eq!(
                    lines.line_start(text, at),
                    crate::edit::offset_of_line(text, at + 1)
                );
            }
        }
    }
}
