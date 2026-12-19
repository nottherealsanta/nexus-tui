//! Composer backed by the old Nexus grapheme editor.
use crate::editor::Editor;

pub type DisplayRows = Vec<Vec<(String, bool)>>;

pub const VOICE_TRANSCRIPT_NOTICE: &str = "[ transcribed voice ]";
pub const VOICE_TRANSCRIPT_NOTICE_MIN_SECONDS: f64 = 10.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Composer {
    pub images: Vec<crate::images::Image>,
    editor: Box<Editor>,
    lines: Vec<String>,
}

impl Default for Composer {
    fn default() -> Self {
        Self {
            images: Vec::new(),
            editor: Box::new(Editor::default()),
            lines: vec![String::new()],
        }
    }
}

fn clean(s: &str) -> String {
    s.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .flat_map(|c| {
            match c {
                '\n' => "\n".to_owned(),
                '\t' => "    ".to_owned(),
                c if !c.is_control() => c.to_string(),
                _ => String::new(),
            }
            .chars()
            .collect::<Vec<_>>()
        })
        .collect()
}

/// A marker's range plus one adjacent space, preferring the following one, so removing it leaves
/// no double space.
fn marker_with_space(text: &str, start: usize, end: usize) -> (usize, usize) {
    if text[end..].starts_with(' ') {
        (start, end + 1)
    } else if start > 0 && text[..start].ends_with(' ') {
        (start - 1, end)
    } else {
        (start, end)
    }
}

impl Composer {
    fn refresh(&mut self) {
        self.reconcile_images();
        self.refresh_lines();
    }
    fn refresh_lines(&mut self) {
        self.lines = self.editor.text.split('\n').map(str::to_owned).collect();
    }
    pub fn reconcile_images(&mut self) {
        let missing: Vec<String> = self
            .images
            .iter()
            .filter(|image| !self.editor.text.contains(&format!("[{}]", image.name)))
            .map(|image| image.name.clone())
            .collect();
        for name in missing.iter().rev() {
            self.forget_image(name);
        }
        self.refresh_lines();
    }
    pub fn new() -> Self {
        Self::default()
    }
    /// Display text may contain a collapsed paste marker.
    pub fn text(&self) -> String {
        self.editor.text.clone()
    }
    /// The actual text sent to Core, with all paste markers expanded.
    pub fn expanded_text(&self) -> String {
        self.editor.expanded()
    }
    /// The collapsed pastes to preview above the input, in marker order.
    pub fn pastes(&self) -> Vec<(&str, &str)> {
        self.editor.paste_entries()
    }
    pub fn is_empty(&self) -> bool {
        self.editor.text.is_empty()
    }
    pub fn has_text(&self) -> bool {
        !self.expanded_text().trim().is_empty()
    }
    pub fn clear(&mut self) {
        self.editor.clear();
        self.refresh();
    }
    /// Ctrl+C: clear the draft and keep what it held in recall history.
    pub fn clear_to_history(&mut self) {
        self.editor.clear_to_history();
        self.refresh();
    }
    pub fn set_text(&mut self, text: &str) {
        self.editor.clear();
        self.editor.insert(&clean(text));
        self.refresh();
    }
    /// Load a draft whose collapsed pastes keep their markers; the full content is sent on expand.
    pub fn set_text_with_pastes(&mut self, text: &str, pastes: &[(&str, &str)]) {
        self.editor.clear();
        self.editor.insert_text_with_pastes(&clean(text), pastes);
        self.refresh();
    }
    pub fn cursor(&self) -> (usize, usize) {
        let before = &self.editor.text[..self.editor.cursor];
        let row = before.bytes().filter(|c| *c == b'\n').count();
        let col = before.rsplit('\n').next().unwrap_or("").chars().count();
        (row, col)
    }
    /// The display text before the cursor (completion looks at its last token).
    pub fn before_cursor(&self) -> &str {
        &self.editor.text[..self.editor.cursor]
    }
    /// Replace the `token` that ends at the cursor with `text`.
    pub fn replace_before_cursor(&mut self, token: &str, text: &str) {
        use unicode_segmentation::UnicodeSegmentation;
        for _ in token.graphemes(true) {
            self.editor.backspace();
        }
        self.editor.insert(&clean(text));
        self.refresh();
    }
    pub fn lines(&self) -> &[String] {
        &self.lines
    }
    pub fn insert_char(&mut self, c: char) {
        if !c.is_control() || c == '\n' {
            self.editor.insert(&c.to_string());
            self.refresh();
        }
    }
    /// Insert `s` at byte offset `at`, padded with a space where it would touch a
    /// word; the cursor stays on the same text (after the insertion when it sat at `at`).
    pub fn insert_at(&mut self, at: usize, s: &str) {
        let text = &self.editor.text;
        let at = at.min(text.len());
        if !text.is_char_boundary(at) {
            return;
        }
        let s = clean(s);
        let s = s.trim();
        let prefix = if text[..at]
            .chars()
            .last()
            .is_some_and(|c| !c.is_whitespace())
        {
            " "
        } else {
            ""
        };
        let suffix = if text[at..]
            .chars()
            .next()
            .is_some_and(|c| !c.is_whitespace())
        {
            " "
        } else {
            ""
        };
        let addition = format!("{prefix}{s}{suffix}");
        self.editor.text.insert_str(at, &addition);
        if self.editor.cursor >= at {
            self.editor.cursor += addition.len();
        }
        self.editor.anchor = None;
        self.refresh();
    }
    /// Keep the provenance visible in the draft and in the exact text sent to Core.
    pub fn insert_transcript(&mut self, at: usize, text: &str, seconds: f64) {
        if text.trim().is_empty() {
            return;
        }
        self.insert_at(at, text);
        if seconds >= VOICE_TRANSCRIPT_NOTICE_MIN_SECONDS
            && !self.editor.text.starts_with(VOICE_TRANSCRIPT_NOTICE)
        {
            let prefix = format!("{VOICE_TRANSCRIPT_NOTICE}\n");
            self.editor.text.insert_str(0, &prefix);
            self.editor.cursor += prefix.len();
            self.refresh();
        }
    }
    /// A copy with `s` inserted at `at` (dictation preview), leaving this draft alone.
    pub fn with_inserted(&self, at: usize, s: &str) -> Composer {
        let mut view = self.clone();
        view.insert_at(at, s);
        view
    }
    pub fn insert_str(&mut self, s: &str) {
        self.editor.insert(&clean(s));
        self.refresh();
    }
    /// Insert an image marker at the caret with a space where it would touch existing text, and
    /// one after it unless whitespace already follows. The trailing space separates the next typed
    /// text and image.
    pub fn insert_image_marker(&mut self, marker: &str) {
        let text = &self.editor.text;
        let (start, end) = self
            .editor
            .selection()
            .unwrap_or((self.editor.cursor, self.editor.cursor));
        let prefix = if text[..start]
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_whitespace())
        {
            " "
        } else {
            ""
        };
        let suffix = if text[end..]
            .chars()
            .next()
            .is_some_and(|c| c.is_whitespace())
        {
            ""
        } else {
            " "
        };
        self.editor.insert(&format!("{prefix}{marker}{suffix}"));
        self.refresh();
    }
    pub fn paste(&mut self, s: &str) {
        self.editor.paste(&clean(s));
        self.refresh();
    }
    /// Remove an attached image: its marker and one adjacent space, then rename the images after
    /// it and rewrite their markers so the draft's letters still match Core's attachment order.
    pub fn remove_image(&mut self, name: &str) {
        let marker = format!("[{name}]");
        if let Some(start) = self.editor.text.find(&marker) {
            let (start, end) = marker_with_space(&self.editor.text, start, start + marker.len());
            self.editor.select_range(start, end);
            self.editor.backspace();
        }
        self.forget_image(name);
        self.refresh();
    }
    fn forget_image(&mut self, name: &str) {
        let Some(at) = self.images.iter().position(|image| image.name == name) else {
            return;
        };
        let old: Vec<String> = self.images.iter().map(|image| image.name.clone()).collect();
        self.images.remove(at);
        for (n, image) in self.images.iter_mut().enumerate().skip(at) {
            let from = format!("[{}]", old[n + 1]);
            let to = format!("Image {}", (b'A' + (n % 26) as u8) as char);
            if let Some(start) = self.editor.text.find(&from) {
                let replacement = format!("[{to}]");
                self.editor
                    .text
                    .replace_range(start..start + from.len(), &replacement);
                if self.editor.cursor > start {
                    self.editor.cursor = (self.editor.cursor as isize + replacement.len() as isize
                        - from.len() as isize)
                        .max(start as isize) as usize;
                }
            }
            image.name = to;
        }
    }
    pub fn newline(&mut self) {
        self.editor.insert("\n");
        self.refresh();
    }
    pub fn backspace(&mut self) {
        if self.editor.selection().is_none() {
            let found = self.images.iter().find_map(|image| {
                let marker = format!("[{}]", image.name);
                self.editor
                    .text
                    .match_indices(&marker)
                    .find_map(|(start, _)| {
                        let end = start + marker.len();
                        let cursor = self.editor.cursor;
                        (cursor > start
                            && (cursor <= end
                                || (cursor == end + 1 && self.editor.text[end..].starts_with(' '))))
                        .then(|| (image.clone(), start, end))
                    })
            });
            if let Some((image, start, end)) = found {
                let (start, end) = marker_with_space(&self.editor.text, start, end);
                self.editor.select_range(start, end);
                self.editor.backspace();
                self.forget_image(&image.name);
                self.refresh();
                return;
            }
        }
        self.editor.backspace();
        self.refresh();
    }
    pub fn delete(&mut self) {
        if self.editor.selection().is_none() {
            let found = self.images.iter().find_map(|image| {
                let marker = format!("[{}]", image.name);
                self.editor
                    .text
                    .match_indices(&marker)
                    .find_map(|(start, _)| {
                        let end = start + marker.len();
                        (self.editor.cursor >= start && self.editor.cursor < end)
                            .then(|| (image.name.clone(), start, end))
                    })
            });
            if let Some((name, start, end)) = found {
                let (start, end) = marker_with_space(&self.editor.text, start, end);
                self.editor.select_range(start, end);
                self.editor.backspace();
                self.forget_image(&name);
                self.refresh();
                return;
            }
        }
        self.editor.delete();
        self.refresh();
    }
    pub fn delete_word_back(&mut self) {
        self.editor.select_move(true);
        self.editor.word(false);
        self.editor.backspace();
        self.refresh();
    }
    pub fn kill_to_line_start(&mut self) {
        self.editor.select_move(true);
        self.editor.home();
        self.editor.backspace();
        self.refresh();
    }
    pub fn word(&mut self, forward: bool) {
        self.editor.word(forward);
    }
    pub fn document_edge(&mut self, end: bool) {
        self.editor.cursor = if end { self.editor.text.len() } else { 0 };
    }
    pub fn left(&mut self) {
        self.editor.left();
    }
    pub fn right(&mut self) {
        self.editor.right();
    }
    pub fn up(&mut self) -> bool {
        let row = self.cursor().0;
        self.editor.vertical(false);
        self.cursor().0 < row
    }
    pub fn down(&mut self) -> bool {
        let row = self.cursor().0;
        self.editor.vertical(true);
        self.cursor().0 > row
    }
    /// Move one wrapped row at this width.
    pub fn vertical_wrapped(&mut self, down: bool, width: usize) {
        self.editor.vertical_wrapped(down, width);
    }
    /// The cursor's wrapped row and the number of wrapped rows at this width.
    pub fn visual_row(&self, width: usize) -> (usize, usize) {
        let (rows, (row, _)) = self.layout(width.max(1));
        (row, rows.len())
    }
    /// Move up one wrapped row; false when already on the first.
    pub fn up_wrapped(&mut self, width: usize) -> bool {
        let before = self.editor.cursor;
        self.editor.vertical_wrapped(false, width.max(1));
        self.editor.cursor != before
    }
    /// Move down one wrapped row; false when already on the last.
    pub fn down_wrapped(&mut self, width: usize) -> bool {
        let before = self.editor.cursor;
        self.editor.vertical_wrapped(true, width.max(1));
        self.editor.cursor != before
    }
    pub fn home(&mut self) {
        self.editor.home();
    }
    pub fn end(&mut self) {
        self.editor.end();
    }
    pub fn select_move(&mut self, selecting: bool) {
        self.editor.select_move(selecting);
    }
    pub fn selection(&self) -> Option<(usize, usize)> {
        self.editor.selection()
    }
    pub fn selected_text(&self) -> Option<String> {
        let (start, end) = self.editor.selection()?;
        let mut selected = self.editor.clone();
        selected.text = selected.text[start..end].to_owned();
        selected.cursor = 0;
        selected.anchor = None;
        Some(selected.expanded())
    }
    pub fn undo(&mut self) {
        self.editor.undo();
        self.refresh();
    }
    pub fn redo(&mut self) {
        self.editor.redo();
        self.refresh();
    }
    pub fn take(&mut self) -> String {
        let text = self.editor.take();
        self.refresh_lines();
        text
    }
    pub fn has_history(&self) -> bool {
        !self.editor.history.is_empty()
    }
    /// Replace the recall list (oldest first) with the project's history from Core.
    pub fn set_history(&mut self, entries: Vec<String>) {
        self.editor.set_history(entries);
    }
    /// The recall list, oldest first.
    pub fn history_entries(&self) -> &[String] {
        &self.editor.history
    }
    pub fn in_history(&self) -> bool {
        self.editor.history_index < self.editor.history.len()
    }
    pub fn history(&mut self, older: bool) {
        self.editor.history(older);
        self.refresh();
    }
    pub fn point_at(&self, width: u16, row: usize, column: u16) -> usize {
        self.editor.cursor_at_visual(width, row, column)
    }
    pub fn select_range(&mut self, start: usize, end: usize) {
        self.editor.select_range(start, end);
    }
    /// Visual rows with selection and paste-marker padding, matching the old editor.
    pub fn display_rows(&self, width: usize) -> (DisplayRows, (usize, usize)) {
        use unicode_segmentation::UnicodeSegmentation;
        let layout = self.editor.visual_layout(width.max(1));
        let selection = self.editor.selection();
        let mut rows = Vec::new();
        for range in &layout.rows {
            let mut row = Vec::new();
            for (offset, grapheme) in self.editor.text[range.clone()].grapheme_indices(true) {
                let at = range.start + offset;
                let selected =
                    selection.is_some_and(|(start, end)| at < end && at + grapheme.len() > start);
                let (before, after) = crate::editor::chip_padding(&layout.chips, at, grapheme);
                if before > 0 {
                    row.push((" ".into(), selected));
                }
                row.push((grapheme.to_owned(), selected));
                if after > 0 {
                    row.push((" ".into(), selected));
                }
            }
            rows.push(row);
        }
        let mut cursor = layout.cursor_position(self.editor.cursor);
        if cursor.1 >= width.max(1) && cursor.0 + 1 == rows.len() {
            rows.push(Vec::new());
            cursor = (rows.len() - 1, 0);
        }
        (rows, cursor)
    }
    pub fn layout(&self, width: usize) -> (Vec<String>, (usize, usize)) {
        let (rows, cursor) = self.display_rows(width);
        (
            rows.into_iter()
                .map(|row| row.into_iter().map(|(text, _)| text).collect())
                .collect(),
            cursor,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trailing_newline_is_immediately_visible() {
        let mut c = Composer::new();
        c.insert_str("hello");
        c.newline();
        assert_eq!(c.layout(40), (vec!["hello".into(), "".into()], (1, 0)));
        c.newline();
        assert_eq!(
            c.layout(40),
            (vec!["hello".into(), "".into(), "".into()], (2, 0))
        );
    }

    #[test]
    fn edits_across_lines() {
        let mut c = Composer::new();
        c.insert_str("hello");
        c.newline();
        c.insert_str("wörld");
        assert_eq!(c.text(), "hello\nwörld");
        c.up();
        c.end();
        c.delete();
        assert_eq!(c.text(), "hellowörld");
        c.backspace();
        assert_eq!(c.text(), "hellwörld");
    }

    #[test]
    fn paste_normalises_newlines_and_controls() {
        let mut c = Composer::new();
        c.insert_str("a\r\nb\rc\td\u{1b}");
        assert_eq!(c.text(), "a\nb\nc    d");
        assert_eq!(c.cursor(), (2, 6));
    }

    #[test]
    fn layout_wraps_wide_characters_and_places_the_cursor() {
        let mut c = Composer::new();
        c.insert_str("日本語ab");
        let (rows, cur) = c.layout(5);
        assert_eq!(rows, ["日本", "語ab"]);
        assert_eq!(cur, (1, 4));
        let mut c = Composer::new();
        c.insert_str("abcd");
        let (rows, cur) = c.layout(4);
        assert_eq!(rows, ["abcd", ""]);
        assert_eq!(cur, (1, 0));
    }

    #[test]
    fn grapheme_movement_and_deletion_match_old_editor() {
        let mut c = Composer::new();
        c.insert_str("a👩‍💻e\u{301}");
        c.left();
        c.backspace();
        assert_eq!(c.text(), "ae\u{301}");
        c.delete();
        assert_eq!(c.text(), "a");
    }

    #[test]
    fn vertical_movement_never_splits_a_grapheme() {
        let mut c = Composer::new();
        c.insert_str("👩‍💻x\na");
        assert!(c.up());
        assert_eq!(c.cursor(), (0, 3));
        c.backspace();
        assert_eq!(c.text(), "x\na");
        c.down();
        c.end();
        c.up();
        assert_eq!(c.cursor(), (0, 1));
    }

    #[test]
    fn paste_markers_remain_unambiguous_after_edit_and_undo() {
        let mut c = Composer::new();
        let tail = " tail".repeat(100);
        let first = format!("aaa\nbbb\nccc{tail}");
        let second = format!("xxx\nyyy\nzzz{tail}");
        c.paste(&first);
        c.paste(&second);
        assert_eq!(c.expanded_text(), format!("{first}{second}"));
        c.backspace();
        assert_eq!(c.expanded_text(), first);
        c.undo();
        assert_eq!(c.expanded_text(), format!("{first}{second}"));
        c.redo();
        c.backspace();
        c.insert_str("[Pasted ~4 tokens]");
        assert_eq!(c.expanded_text(), "[Pasted ~4 tokens]");
    }

    fn image(name: &str) -> crate::images::Image {
        crate::images::Image {
            name: name.to_owned(),
            data_url: String::new(),
        }
    }

    #[test]
    fn image_markers_are_space_separated() {
        let mut c = Composer::new();
        c.insert_image_marker("[Image A]");
        c.images.push(image("Image A"));
        c.insert_image_marker("[Image B]");
        c.images.push(image("Image B"));
        assert_eq!(c.text(), "[Image A] [Image B] ");
    }

    #[test]
    fn image_marker_after_text_gets_a_leading_space() {
        let mut c = Composer::new();
        c.insert_str("hello");
        c.insert_image_marker("[Image A]");
        c.images.push(image("Image A"));
        assert_eq!(c.text(), "hello [Image A] ");
    }

    #[test]
    fn removing_an_image_leaves_no_double_space_and_renames() {
        let mut c = Composer::new();
        c.insert_image_marker("[Image A]");
        c.images.push(image("Image A"));
        c.insert_image_marker("[Image B]");
        c.images.push(image("Image B"));
        c.remove_image("Image A");
        assert_eq!(c.text(), "[Image A] ");
        assert_eq!(c.images, vec![image("Image A")]);
    }

    #[test]
    fn backspace_removes_an_image_marker_and_a_space() {
        let mut c = Composer::new();
        c.insert_image_marker("[Image A]");
        c.images.push(image("Image A"));
        c.insert_image_marker("[Image B]");
        c.images.push(image("Image B"));
        c.select_range(9, 9);
        c.backspace();
        assert_eq!(c.text(), "[Image A] ");
        assert_eq!(c.images, vec![image("Image A")]);
    }

    #[test]
    fn atomic_image_deletion_at_and_inside_markers() {
        for (position, forward) in [(9, false), (10, false), (4, false), (0, true), (4, true)] {
            let mut c = Composer::new();
            c.insert_image_marker("[Image A]");
            c.images.push(image("Image A"));
            c.insert_str("tail");
            c.select_range(position, position);
            if forward {
                c.delete();
            } else {
                c.backspace();
            }
            assert_eq!(c.text(), "tail", "position {position}, forward {forward}");
            assert!(c.images.is_empty());
            assert_eq!(c.cursor(), (0, 0));
        }
    }

    #[test]
    fn selection_deletion_reconciles_and_renames_remaining_image() {
        let mut c = Composer::new();
        c.insert_image_marker("[Image A]");
        c.images.push(image("Image A"));
        c.insert_image_marker("[Image B]");
        c.images.push(image("Image B"));
        c.select_range(0, 9);
        c.delete();
        assert_eq!(c.text(), " [Image A] ");
        assert_eq!(c.images, vec![image("Image A")]);
    }

    #[test]
    fn submit_reconciliation_drops_only_unreferenced_images() {
        let mut c = Composer::new();
        c.insert_str("[Image B] and ordinary text");
        c.images = vec![image("Image A"), image("Image B")];
        c.reconcile_images();
        assert_eq!(c.text(), "[Image A] and ordinary text");
        c.take();
        let submitted = std::mem::take(&mut c.images);
        assert_eq!(submitted, vec![image("Image A")]);
    }

    #[test]
    fn word_delete_and_line_kill() {
        let mut c = Composer::new();
        c.insert_str("one two three");
        c.delete_word_back();
        assert_eq!(c.text(), "one two ");
        c.kill_to_line_start();
        assert!(c.is_empty());
    }
}
