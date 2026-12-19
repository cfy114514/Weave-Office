//! Literal search shared by Find, Replace All and the folder sidebar.
//! Matches are non-overlapping byte ranges in the *original* UTF-8 text.

use std::collections::VecDeque;
use std::ops::Range;

/// The match list kept for navigation is bounded. Replace All streams past it.
pub(crate) const MATCH_LIMIT: usize = 100_000;

pub(crate) struct Matcher<'a> {
    query: &'a str,
    match_case: bool,
    whole_word: bool,
    needle: Vec<char>,
    prefix: Vec<usize>,
    // Original byte boundaries for the last needle-length lowercase characters.
    // None marks the inside of a multi-character lowercase mapping (e.g. İ).
    starts: VecDeque<Option<usize>>,
}

impl<'a> Matcher<'a> {
    pub(crate) fn new(query: &'a str, match_case: bool, whole_word: bool) -> Self {
        let needle: Vec<_> = if match_case && !whole_word {
            Vec::new() // str::match_indices handles exact literal matches.
        } else if match_case {
            // A rejected word boundary can overlap a later valid match.
            query.chars().collect()
        } else {
            query.chars().flat_map(char::to_lowercase).collect()
        };
        // Knuth-Morris-Pratt: on a mismatch, reuse the longest matching prefix
        // instead of rescanning the same characters at every possible start.
        let mut prefix = vec![0; needle.len()];
        for i in 1..needle.len() {
            prefix[i] = advance(&needle, &prefix, prefix[i - 1], needle[i]);
        }
        Self {
            query,
            match_case,
            whole_word,
            needle,
            prefix,
            starts: VecDeque::new(),
        }
    }

    pub(crate) fn first(&mut self, text: &str) -> Option<Range<usize>> {
        let mut found = None;
        self.visit(text, |range| {
            found = Some(range);
            false
        });
        found
    }

    /// Stop as soon as the consumer returns false, without materializing every hit.
    pub(crate) fn visit(&mut self, text: &str, mut emit: impl FnMut(Range<usize>) -> bool) {
        if self.query.is_empty() {
            return;
        }
        let accept = |range: &Range<usize>| !self.whole_word || word_boundaries(text, range);
        let n = self.needle.len();
        if n == 0 {
            for (at, s) in text.match_indices(self.query) {
                let range = at..at + s.len();
                if !emit(range) {
                    break;
                }
            }
            return;
        }
        let mut matched = 0;
        if text.is_ascii() {
            // On ASCII input character and byte positions agree.
            for (i, byte) in text.bytes().enumerate() {
                let ch = if self.match_case {
                    byte
                } else {
                    byte.to_ascii_lowercase()
                };
                matched = advance(&self.needle, &self.prefix, matched, ch as char);
                if matched == n {
                    let range = i + 1 - n..i + 1;
                    if accept(&range) {
                        if !emit(range) {
                            return;
                        }
                        matched = 0;
                    } else {
                        matched = self.prefix[n - 1];
                    }
                }
            }
            return;
        }

        self.starts.clear();
        let mut consume = |ch, start: Option<usize>, end: Option<usize>| {
            matched = advance(&self.needle, &self.prefix, matched, ch);
            if matched == 0 {
                return true;
            }
            if self.starts.len() == n {
                self.starts.pop_front();
            }
            self.starts.push_back(start);
            if matched == n {
                matched = self.prefix[n - 1];
                if let (Some(&Some(first)), Some(last)) = (self.starts.front(), end) {
                    let range = first..last;
                    if accept(&range) {
                        matched = 0;
                        return emit(range);
                    }
                }
            }
            true
        };
        for (at, original) in text.char_indices() {
            let end = at + original.len_utf8();
            if self.match_case || original.is_ascii() {
                let ch = if self.match_case {
                    original
                } else {
                    original.to_ascii_lowercase()
                };
                if !consume(ch, Some(at), Some(end)) {
                    return;
                }
            } else {
                let mut start = Some(at);
                let mut lower = original.to_lowercase().peekable();
                while let Some(ch) = lower.next() {
                    let end = lower.peek().is_none().then_some(end);
                    if !consume(ch, start.take(), end) {
                        return;
                    }
                }
            }
        }
    }
}

fn advance(needle: &[char], prefix: &[usize], mut matched: usize, ch: char) -> usize {
    while matched != 0 && needle[matched] != ch {
        matched = prefix[matched - 1];
    }
    matched + usize::from(needle[matched] == ch)
}

fn word_boundaries(text: &str, range: &Range<usize>) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    !text[..range.start].chars().next_back().is_some_and(word)
        && !text[range.end..].chars().next().is_some_and(word)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::find_all;

    #[test]
    fn lowered_matches_must_start_and_end_on_original_character_boundaries() {
        let text = "AİiKKẞß中İ";
        for (query, expected) in [
            ("i", vec!["i"]),
            ("i\u{307}", vec!["İ", "İ"]),
            ("\u{307}", vec![]),
            ("k", vec!["K", "K"]),
            ("ß", vec!["ẞ", "ß"]),
            ("中İ", vec!["中İ"]),
        ] {
            let found = find_all(text, query, false, false);
            assert_eq!(
                found.into_iter().map(|r| &text[r]).collect::<Vec<_>>(),
                expected
            );
        }
        assert_eq!(find_all("K", "K", false, false), vec![0..1]);
        assert_eq!(
            find_all("aaaaaa", "aa", false, false),
            vec![0..2, 2..4, 4..6]
        );
        for case in [true, false] {
            assert_eq!(find_all("xfoo foo foo", "foo foo", case, true), vec![5..12]);
        }
    }

    #[test]
    fn a_query_can_be_reused_after_an_early_exit() {
        let mut matcher = Matcher::new("aab", false, false);
        assert_eq!(matcher.first("中aaAaBaaB"), Some(5..8));
        assert_eq!(matcher.first("中b"), None);
        assert_eq!(matcher.first("aaaab"), Some(2..5));
        assert_eq!(matcher.first("AaB中"), Some(0..3));
    }

    #[test]
    fn literal_search_matches_a_simple_unicode_reference() {
        let mut seed = 563u32;
        let mut next = || {
            let alphabet = [
                ' ', 'a', 'a', 'A', '_', '中', 'İ', 'i', '\u{307}', 'K', 'K', 'k',
            ];
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            alphabet[seed as usize % alphabet.len()]
        };
        for _ in 0..120 {
            let text: String = (0..18).map(|_| next()).collect();
            let queries: Vec<String> = [1, 2, 3, 5]
                .map(|n| (0..n).map(|_| next()).collect())
                .into();
            for case in [true, false] {
                let fold = |s: &str| {
                    if case {
                        s.to_owned()
                    } else {
                        s.chars().flat_map(char::to_lowercase).collect()
                    }
                };
                for whole in [true, false] {
                    for query in &queries {
                        let target = fold(query);
                        let mut expected = Vec::new();
                        let mut at = 0;
                        for (start, _) in text.char_indices() {
                            if start < at {
                                continue;
                            }
                            for (offset, c) in text[start..].char_indices() {
                                let range = start..start + offset + c.len_utf8();
                                let s = fold(&text[range.clone()]);
                                if s == target && (!whole || word_boundaries(&text, &range)) {
                                    at = range.end;
                                    expected.push(range);
                                    break;
                                }
                                if !target.starts_with(&s) {
                                    break;
                                }
                            }
                        }
                        assert_eq!(
                            find_all(&text, query, case, whole),
                            expected,
                            "{text:?} / {query:?}"
                        );
                    }
                }
            }
        }
    }
}
