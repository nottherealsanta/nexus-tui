//! Nexus: soft wrapping. A logical line is cut into display segments (ranges of
//! character columns); the editor draws, scrolls and navigates by segment.

use crate::code::{grapheme_width_and_chars_len, Code, RopeGraphemes};

/// Segments of a line as `(start, end)` character columns, breaking after
/// whitespace where a word fits and inside an over-long word otherwise.
/// Every line has at least one segment.
pub(crate) fn segments(code: &Code, line: usize, width: usize) -> Vec<(usize, usize)> {
    let len = code.line_len(line);
    let start = code.line_to_char(line);
    let slice = code.char_slice(start, start + len);
    let width = width.max(1);
    let mut out = Vec::new();
    let mut seg_start = 0;
    let mut x = 0;
    let mut col = 0;
    let mut brk: Option<(usize, usize)> = None;
    for g in RopeGraphemes::new(&slice) {
        let (w, n) = grapheme_width_and_chars_len(g);
        if x + w > width && col > seg_start {
            let (cut, cut_x) = match brk {
                Some((b, bx)) if b > seg_start => (b, bx),
                _ => (col, x),
            };
            out.push((seg_start, cut));
            seg_start = cut;
            x -= cut_x;
            brk = None;
        }
        x += w;
        col += n;
        if g.chars().all(char::is_whitespace) {
            brk = Some((col, x));
        }
    }
    out.push((seg_start, len));
    out
}

/// The segment holding character column `col`; a column on a boundary belongs
/// to the later segment, and the end of the line to the last.
pub(crate) fn segment_of(segs: &[(usize, usize)], col: usize) -> usize {
    segs.iter()
        .rposition(|(start, _)| *start <= col)
        .unwrap_or(0)
}

/// The character column in segment `(start, end)` of `line` at display column
/// `x`. Past the end of a wrapped (not last) segment it stays on that row.
pub(crate) fn col_at(
    code: &Code,
    line: usize,
    (start, end): (usize, usize),
    last: bool,
    x: usize,
) -> usize {
    let base = code.line_to_char(line);
    let slice = code.char_slice(base + start, base + end);
    let mut at = 0;
    let mut col = start;
    let mut prev = 0;
    for g in RopeGraphemes::new(&slice) {
        let (w, n) = grapheme_width_and_chars_len(g);
        if at + w > x {
            return col;
        }
        at += w;
        col += n;
        prev = n;
    }
    if last || prev == 0 {
        end
    } else {
        col - prev
    }
}

/// Display columns from `from` to `to` (character columns of `line`).
pub(crate) fn width_between(code: &Code, line: usize, from: usize, to: usize) -> usize {
    let base = code.line_to_char(line);
    let slice = code.char_slice(base + from, base + to.max(from));
    RopeGraphemes::new(&slice)
        .map(|g| grapheme_width_and_chars_len(g).0)
        .sum()
}
