//! Keep the current document's paragraphs between edits. egui evicts its
//! cached paragraphs after an idle pass when we reuse a complete galley.
//! The editor can then keep fast redraws without reshaping all the other
//! paragraphs on the first keystroke after a pause.

use egui::epaint::text::TextDirection;
use egui::text::{Galley, LayoutJob};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Paragraphs {
    measure: Option<Arc<Galley>>,
    rows: Vec<Arc<Galley>>,
}

impl Paragraphs {
    /// The gutter glyph has the same lifetime as egui's per-viewport font
    /// cache. A change of font atlas, DPI or viewport invalidates every glyph.
    pub fn check_fonts(&mut self, measure: &Arc<Galley>) -> bool {
        if self
            .measure
            .as_ref()
            .is_some_and(|prev| Arc::ptr_eq(prev, measure))
        {
            return true;
        }
        self.measure = Some(Arc::clone(measure));
        self.rows.clear();
        false
    }

    pub fn layout(&mut self, ui: &egui::Ui, mut job: LayoutJob) -> Arc<Galley> {
        if !job.text.contains('\n') {
            self.rows.clear();
            return ui.fonts_mut(|fonts| fonts.layout_job(job));
        }
        // These jobs come from code_job and markdown_job. Match egui's
        // rounding so a fractional window width still hits the same cache.
        job.wrap.max_width = job.wrap.max_width.round();
        let count = job.text.split_terminator('\n').count();
        let previous = std::mem::replace(&mut self.rows, Vec::with_capacity(count));
        let mut start = 0;
        let mut section = 0;
        let mut rtl = false;
        ui.fonts_mut(|fonts| {
            for (i, raw) in job.text.split_inclusive('\n').enumerate() {
                // Galley::concat restores the newline between paragraphs.
                // A final trailing newline belongs to the last paragraph.
                let next = start + raw.len();
                let end = next - usize::from(next < job.text.len());
                let text = &job.text[start..end];
                let mut paragraph = LayoutJob {
                    text: text.to_owned(),
                    wrap: job.wrap.clone(),
                    ..Default::default()
                };
                // Directionless lines (numbers, punctuation, blank lines)
                // inherit the preceding strong paragraph direction.
                if rtl || !text.is_ascii() {
                    match unicode_bidi::get_base_direction(text) {
                        unicode_bidi::Direction::Rtl => rtl = true,
                        unicode_bidi::Direction::Ltr => rtl = false,
                        unicode_bidi::Direction::Mixed if rtl => {
                            paragraph.direction = TextDirection::RightToLeft
                        }
                        _ => {}
                    }
                }
                while section < job.sections.len()
                    && job.sections[section].byte_range.end.0 <= start
                {
                    section += 1;
                }
                for span in job.sections[section..]
                    .iter()
                    .take_while(|s| s.byte_range.start.0 <= end)
                {
                    let mut part = span.clone();
                    part.byte_range = span.byte_range.start.0.saturating_sub(start).into()
                        ..(span.byte_range.end.0.min(end) - start).into();
                    if span.byte_range.start.0 < start {
                        part.leading_space = 0.0;
                    }
                    paragraph.sections.push(part);
                }
                // Look from both ends so inserting or removing a line does
                // not invalidate all the paragraphs below the edit.
                let cached = previous.get(i).filter(|g| *g.job == paragraph).or_else(|| {
                    previous
                        .len()
                        .checked_sub(count - i)
                        .and_then(|j| previous.get(j))
                        .filter(|g| *g.job == paragraph)
                });
                self.rows.push(
                    cached
                        .cloned()
                        .unwrap_or_else(|| fonts.layout_job(paragraph)),
                );
                start = next;
            }
        });
        Arc::new(Galley::concat(
            Arc::new(job),
            &self.rows,
            ui.pixels_per_point(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{self, Palette, Reveal, Style};
    use egui::{Color32, FontFamily, text::CCursor};

    fn compare(ui: &egui::Ui, cache: &mut Paragraphs, job: LayoutJob) {
        let expected = ui.fonts_mut(|f| f.layout_job(job.clone()));
        let actual = cache.layout(ui, job);
        assert_eq!(actual.job, expected.job);
        assert_eq!(actual.rect, expected.rect);
        assert_eq!(actual.rows.len(), expected.rows.len());
        for (row, other) in actual.rows.iter().zip(&expected.rows) {
            assert_eq!(row.rect(), other.rect());
            assert_eq!(row.ends_with_newline, other.ends_with_newline);
            assert_eq!(row.rtl_paragraph, other.rtl_paragraph);
            assert_eq!(row.text(), other.text());
        }
        for at in 0..=expected.job.text.chars().count() {
            for prefer_next_row in [true, false] {
                let cursor = CCursor {
                    prefer_next_row,
                    ..CCursor::new(at)
                };
                assert_eq!(
                    actual.pos_from_cursor(cursor),
                    expected.pos_from_cursor(cursor)
                );
            }
        }
    }

    #[test]
    fn cached_layout_matches_egui_for_wrapping_styles_and_bidirectional_text() {
        for scale in [1.0, 1.25, 2.0] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(scale);
            ctx.run_ui(Default::default(), |ui| {
                let mut cache = Paragraphs::default();
                for text in [
                    "",
                    "\n",
                    "\n\n",
                    "a\n\nb\n",
                    "a\n\nb",
                    "a\r\nb\r\n",
                    "# Heading\n\n- [ ] formatted **bold text**\n\n    区分中英文\n",
                    "English\nאבג\n\n12... \nمرحبا بالعالم\nhello e\u{301} 🙂\n",
                    "אבג\n123\n\n\nРусский\n中文\n",
                    "one\ntwo\nthree",
                    "one\ninsert\ntwo\nthree",
                    "one\nthree",
                ] {
                    for width in [58.25, 197.75, f32::INFINITY] {
                        let style = Style {
                            palette: Palette::new(false, Color32::BLACK),
                            size: 14.0,
                            mono: FontFamily::Monospace,
                            bold: FontFamily::Proportional,
                            proportional: FontFamily::Proportional,
                            wrap_width: width,
                        };
                        compare(ui, &mut cache, layout::code_job(text, &[], &style));
                        let parsed = crate::markdown::parse(text);
                        compare(
                            ui,
                            &mut cache,
                            layout::markdown_job(text, &parsed, Reveal::None, &style),
                        );
                    }
                }
            })
            .drop_without_applying_deltas();
        }
    }
}
