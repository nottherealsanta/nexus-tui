//! Selection and text layout for the read-only file source view.
//!
//! The view draws the source with a right-aligned number column and a `│`
//! gutter, soft-wrapped at the panel width. A selection is kept as byte offsets
//! into the file content, so copying returns the source exactly (with no line
//! numbers, gutter or wrapping padding), and scrolling does not move it.

use ratatui::buffer::Buffer;
use unicode_segmentation::UnicodeSegmentation;

use crate::text;
use crate::theme::Theme;

/// One wrapped row of one source line, as byte offsets into the whole content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub line: usize,
    /// The line's first wrapped row (the one that shows its number).
    pub first: bool,
    pub start: usize,
    pub end: usize,
}

/// The visible rows of a file source view at a scroll position.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    pub rows: Vec<Row>,
    /// Every source line's byte range, excluding the line terminator.
    lines: Vec<std::ops::Range<usize>>,
}

impl Layout {
    pub fn new(content: &str, scroll: usize, room: usize, page: usize) -> Self {
        let lines = line_ranges(content);
        let mut rows = Vec::new();
        for (line, range) in lines.iter().enumerate().skip(scroll) {
            if rows.len() >= page {
                break;
            }
            for (row, wrapped) in crate::paint::wrap_ranges(&content[range.clone()], room)
                .into_iter()
                .enumerate()
            {
                if rows.len() >= page {
                    break;
                }
                rows.push(Row {
                    line,
                    first: row == 0,
                    start: range.start + wrapped.start,
                    end: range.start + wrapped.end,
                });
            }
        }
        Self { rows, lines }
    }

    pub fn line(&self, line: usize) -> std::ops::Range<usize> {
        self.lines.get(line).cloned().unwrap_or_default()
    }

    /// The source offset under `x` on visible row `row`.
    ///
    /// A click left of the text and a click past its end clamp to the row's
    /// bounds. A click inside a wide character snaps to its start.
    pub fn offset_at(&self, content: &str, row: usize, x: u16, text_x: u16) -> usize {
        let Some(row) = self.rows.get(row) else {
            return content.len();
        };
        if x <= text_x {
            return row.start;
        }
        let mut used = text_x;
        for (at, grapheme) in content[row.start..row.end].grapheme_indices(true) {
            let width = text::width(grapheme).max(1) as u16;
            if x < used.saturating_add(width) {
                return row.start + at;
            }
            used = used.saturating_add(width);
        }
        row.end
    }

    /// The cell where `offset` begins on `row`.
    fn x_at(&self, content: &str, row: &Row, offset: usize, text_x: u16) -> u16 {
        let end = offset.clamp(row.start, row.end);
        text_x.saturating_add(text::width(&content[row.start..end]) as u16)
    }
}

/// A dragged selection in the read-only file source. Offsets are bytes into the
/// file content and always land on character boundaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileSelection {
    pub anchor: usize,
    pub cursor: usize,
    /// A left-button drag is still in progress.
    pub dragging: bool,
}

impl FileSelection {
    pub fn new(at: usize) -> Self {
        Self {
            anchor: at,
            cursor: at,
            dragging: true,
        }
    }

    pub fn range(&self) -> std::ops::Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    pub fn dragged(&self) -> bool {
        self.anchor != self.cursor
    }

    /// The selected source text, clamped to a file that changed underneath.
    pub fn text<'a>(&self, content: &'a str) -> &'a str {
        let mut range = self.range();
        range.start = range.start.min(content.len());
        range.end = range.end.min(content.len());
        while range.start < range.end && !content.is_char_boundary(range.start) {
            range.start += 1;
        }
        while range.end > range.start && !content.is_char_boundary(range.end) {
            range.end -= 1;
        }
        &content[range]
    }

    /// Mark the selected cells on the text rows, never the numbers or gutter.
    pub fn highlight(
        &self,
        buf: &mut Buffer,
        content: &str,
        layout: &Layout,
        text_x: u16,
        top: u16,
        theme: &Theme,
    ) {
        let range = self.range();
        for (row_index, row) in layout.rows.iter().enumerate() {
            let start = row.start.max(range.start);
            let end = row.end.min(range.end);
            if start >= end {
                continue;
            }
            let y = top.saturating_add(row_index as u16);
            let left = layout.x_at(content, row, start, text_x);
            let right = layout.x_at(content, row, end, text_x);
            for x in left..right {
                let style = crate::selection::highlight_style(&buf[(x, y)], theme);
                buf[(x, y)].set_style(style);
            }
        }
    }
}

/// A file's source lines as byte ranges, matching `str::lines()` (no trailing
/// empty line after a final newline; a trailing `\r` stays out of the range).
pub fn line_ranges(content: &str) -> Vec<std::ops::Range<usize>> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (at, byte) in content.bytes().enumerate() {
        if byte == b'\n' {
            let mut end = at;
            if end > start && content.as_bytes()[end - 1] == b'\r' {
                end -= 1;
            }
            lines.push(start..end);
            start = at + 1;
        }
    }
    if start < content.len() {
        lines.push(start..content.len());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_ranges_match_lines_for_terminators() {
        assert_eq!(line_ranges(""), Vec::<std::ops::Range<usize>>::new());
        assert_eq!(line_ranges("a\nb\n"), vec![0..1, 2..3]);
        assert_eq!(line_ranges("a\r\nb"), vec![0..1, 3..4]);
        assert_eq!(line_ranges("\n"), vec![0..0]);
    }

    #[test]
    fn selection_text_is_the_source_without_the_gutter() {
        let content = "  one\n\twide 日本\nlast";
        let selection = FileSelection {
            anchor: 0,
            cursor: content.len(),
            dragging: false,
        };
        assert_eq!(selection.text(content), content);
        let selection = FileSelection {
            anchor: 2,
            cursor: content.find("wide").unwrap(),
            dragging: false,
        };
        assert_eq!(selection.text(content), "one\n\t");
    }

    #[test]
    fn layout_wraps_and_maps_a_scrolled_row_to_surviving_offsets() {
        let content = "zero\none two three\nlast";
        let layout = Layout::new(content, 1, 4, 10);
        assert_eq!(layout.rows[0].line, 1);
        assert_eq!(&content[layout.rows[0].start..layout.rows[0].end], "one ");
        assert_eq!(&content[layout.rows[1].start..layout.rows[1].end], "two ");
    }
}
