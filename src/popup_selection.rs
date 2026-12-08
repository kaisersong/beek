use gpui::SharedString;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// Byte offsets refer to the displayed body, including its line breaks.
#[derive(Default)]
pub(super) struct BodySelection {
    pub text: SharedString,
    anchor: usize,
    head: usize,
    dragging: bool,
}

impl BodySelection {
    pub fn display(&mut self, text: String) {
        if self.text.as_ref() == text {
            return;
        }
        // Streaming may append to a selection. A rewritten body (for example,
        // moving a completed pronunciation into the header) has different offsets.
        if !text.starts_with(self.text.as_ref()) {
            self.anchor = 0;
            self.head = 0;
            self.dragging = false;
        }
        self.text = text.into();
    }

    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub fn selected(&self) -> Option<&str> {
        self.text.get(self.range()).filter(|s| !s.is_empty())
    }

    pub fn begin(&mut self, index: usize, clicks: usize) {
        let index = self.text.floor_char_boundary(index.min(self.text.len()));
        self.anchor = index;
        self.head = index;
        self.dragging = clicks == 1;
        if clicks >= 3 {
            self.anchor = self.text[..index].rfind('\n').map_or(0, |n| n + 1);
            self.head = self.text[index..]
                .find('\n')
                .map_or(self.text.len(), |n| index + n);
        } else if clicks == 2 {
            if let Some((start, word)) = self
                .text
                .split_word_bound_indices()
                .find(|(start, word)| *start <= index && index < start + word.len())
            {
                self.anchor = start;
                self.head = start + word.len();
            }
        }
    }

    pub fn extend(&mut self, index: usize) -> bool {
        let index = self.text.floor_char_boundary(index.min(self.text.len()));
        if !self.dragging || self.head == index {
            return false;
        }
        self.head = index;
        true
    }

    pub fn finish(&mut self) {
        self.dragging = false;
    }

    pub fn all(&mut self) {
        self.anchor = 0;
        self.head = self.text.len();
        self.dragging = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backwards_multiline_selection_survives_appends_and_resets_on_rewrite() {
        let mut s = BodySelection::default();
        s.display("甲乙\nBeeK🙂".into());
        s.begin(s.text.len(), 1);
        s.extend("甲".len());
        s.finish();
        assert_eq!(s.selected(), Some("乙\nBeeK🙂"));
        s.display("甲乙\nBeeK🙂。".into());
        assert_eq!(s.selected(), Some("乙\nBeeK🙂"));
        s.display("改写后的正文".into());
        assert_eq!(s.selected(), None);
    }
}
