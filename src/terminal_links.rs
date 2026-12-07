//! What Ctrl-click on terminal output opens: the cell's OSC 8 hyperlink, else a web address in the
//! line under the pointer, joined across soft wraps. Ported by hand from opencode-rune
//! `features/terminal-surface/src/{links,osc8}.rs` (Rune `08c30955`, MIT) for Nexus's URL scope.

use nexus_vt::{CellFlags, TerminalSnapshot};

/// The first web address in `text` (the `o` shortcut on a selection).
pub fn url_in(text: &str) -> Option<String> {
    text.split_whitespace().find_map(url)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Url(String),
}

/// The line under (`col`, `row`): its text, joined across soft wraps, and for each char the
/// viewport cell it starts in; `at` is the char under the pointer.
struct Line {
    chars: Vec<char>,
    cells: Vec<(u16, u16)>,
    at: usize,
}

fn line_at(snap: &TerminalSnapshot, col: u16, row: u16) -> Option<Line> {
    let rows = &snap.screen_rows;
    let r = usize::from(row);
    rows.get(r)?;
    let mut first = r;
    while first > 0 && rows[first - 1].wrapped {
        first -= 1;
    }
    let mut last = r;
    while rows[last].wrapped && last + 1 < rows.len() {
        last += 1;
    }
    let (mut chars, mut cells, mut at) = (Vec::new(), Vec::new(), None);
    for (ri, row_data) in rows.iter().enumerate().take(last + 1).skip(first) {
        for (ci, cell) in row_data.cells.iter().enumerate() {
            let here = (ci as u16, ri as u16);
            if cell.flags.contains(CellFlags::WIDE_SPACER_TAIL) {
                if here == (col, row) {
                    at = Some(chars.len().saturating_sub(1));
                }
                continue;
            }
            if here == (col, row) {
                at = Some(chars.len());
            }
            let text: &str = &cell.grapheme;
            let mut it = text.chars();
            chars.push(it.next().unwrap_or(' '));
            cells.push(here);
            // Combining marks ride on their cell.
            for extra in it {
                chars.push(extra);
                cells.push(here);
            }
        }
    }
    Some(Line {
        chars,
        cells,
        at: at?,
    })
}

/// The plain web address under (`col`, `row`), balanced brackets kept and trailing punctuation
/// dropped.
pub fn at(snap: &TerminalSnapshot, col: u16, row: u16) -> Option<Target> {
    let line = line_at(snap, col, row)?;
    let (start, end) = token(&line.chars, line.at)?;
    let word: String = line.chars[start..end].iter().collect();
    url(&word).map(Target::Url)
}

fn linked(snap: &TerminalSnapshot, col: u16, row: u16) -> bool {
    snap.screen_rows
        .get(usize::from(row))
        .and_then(|r| r.cells.get(usize::from(col)))
        .is_some_and(|c| c.flags.contains(CellFlags::HYPERLINK))
}

/// Whether (`col`, `row`) sits on an OSC 8 hyperlink or a plain web URL.
pub fn is_url_at(snap: &TerminalSnapshot, col: u16, row: u16) -> bool {
    linked(snap, col, row) || matches!(at(snap, col, row), Some(Target::Url(_)))
}

/// The cells of the link under (`col`, `row`), a run per row (row, first column, the column past
/// its last): the cell's OSC 8 run, else the address [`at`] reads there. Empty off a link.
pub fn span(snap: &TerminalSnapshot, col: u16, row: u16) -> Vec<(u16, u16, u16)> {
    let Some(cells) = snap.screen_rows.get(usize::from(row)).map(|r| &r.cells) else {
        return Vec::new();
    };
    let linked = |i: usize| {
        cells
            .get(i)
            .is_some_and(|c| c.flags.contains(CellFlags::HYPERLINK))
    };
    if linked(usize::from(col)) {
        let (mut a, mut b) = (usize::from(col), usize::from(col) + 1);
        while a > 0 && linked(a - 1) {
            a -= 1;
        }
        while linked(b) {
            b += 1;
        }
        return vec![(row, a as u16, b as u16)];
    }
    let Some(line) = line_at(snap, col, row) else {
        return Vec::new();
    };
    let Some((start, end)) = token(&line.chars, line.at) else {
        return Vec::new();
    };
    let word: String = line.chars[start..end].iter().collect();
    let Some(u) = url(&word) else {
        return Vec::new();
    };
    let from = word[..word.find(&u).unwrap_or(0)].chars().count();
    let len = u.chars().count();
    let mut runs: Vec<(u16, u16, u16)> = Vec::new();
    for &(c, r) in &line.cells[start + from..(start + from + len).min(line.cells.len())] {
        let width = snap
            .screen_rows
            .get(usize::from(r))
            .and_then(|row| row.cells.get(usize::from(c)))
            .map_or(1, |cell| u16::from(cell.width.max(1)));
        match runs.last_mut() {
            Some(run) if run.0 == r && c < run.2 + 1 => run.2 = run.2.max(c + width),
            _ => runs.push((r, c, c + width)),
        }
    }
    runs
}

/// The run of non-space characters around `at`, without the quotes and brackets that wrap it.
fn token(chars: &[char], at: usize) -> Option<(usize, usize)> {
    let stop = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '<' | '>' | '|');
    if stop(*chars.get(at)?) {
        return None;
    }
    let mut start = at;
    while start > 0 && !stop(chars[start - 1]) {
        start -= 1;
    }
    let mut end = at + 1;
    while end < chars.len() && !stop(chars[end]) {
        end += 1;
    }
    while start < end && matches!(chars[start], '(' | '[' | '{') {
        start += 1;
    }
    Some((start, end)).filter(|(s, e)| s < e && *s <= at)
}

fn url(word: &str) -> Option<String> {
    let start = ["https://", "http://", "file://"]
        .iter()
        .filter_map(|p| word.find(p))
        .min()?;
    let mut url = &word[start..];
    // Trailing punctuation ends a sentence, not the address; a closing bracket stays only when
    // the address opened it (`https://en.wikipedia.org/wiki/Rust_(language)`).
    loop {
        let trimmed = url.trim_end_matches(['.', ',', ';', ':', '!', '?']);
        let trimmed = match trimmed.chars().last() {
            Some(c @ (')' | ']' | '}')) => {
                let open = match c {
                    ')' => '(',
                    ']' => '[',
                    _ => '{',
                };
                if trimmed.matches(open).count() < trimmed.matches(c).count() {
                    &trimmed[..trimmed.len() - 1]
                } else {
                    trimmed
                }
            }
            _ => trimmed,
        };
        if trimmed.len() == url.len() {
            break;
        }
        url = trimmed;
    }
    (url.len() > url.find("://")? + 3).then(|| url.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexus_vt::{TerminalTheme, VtCore};

    fn vt(text: &str) -> VtCore {
        let mut vt = VtCore::new(80, 4, 100, TerminalTheme::default()).unwrap();
        vt.feed(text.as_bytes());
        vt
    }

    #[test]
    fn plain_urls_are_found_trimmed_and_highlighted() {
        let mut vt = vt("see https://example.test/a_(b). and http://x.test");
        let snap = vt.snapshot();
        let text = snap.line_text(0);
        let col = text.find("https").unwrap() as u16;
        assert_eq!(
            at(&snap, col, 0),
            Some(Target::Url("https://example.test/a_(b)".into()))
        );
        assert!(is_url_at(&snap, col + 2, 0));
        let span = span(&snap, col + 2, 0);
        assert_eq!(
            span,
            vec![(0, col, col + "https://example.test/a_(b)".len() as u16)]
        );
        let second = text.find("http://").unwrap() as u16;
        assert_eq!(
            at(&snap, second, 0),
            Some(Target::Url("http://x.test".into()))
        );
        assert_eq!(at(&snap, 0, 0), None);
    }

    #[test]
    fn a_selection_finds_its_first_url() {
        assert_eq!(
            url_in("open https://example.test/a_(b). now"),
            Some("https://example.test/a_(b)".into())
        );
        assert_eq!(url_in("no address here"), None);
    }

    #[test]
    fn osc8_hyperlinks_are_flagged_and_their_run_spans_the_label() {
        let mut vt = vt("\x1b]8;;https://example.test/doc\x1b\\docs\x1b]8;;\x1b\\");
        let snap = vt.snapshot();
        assert!(is_url_at(&snap, 1, 0));
        assert_eq!(
            vt.hyperlink_at(1, 0).as_deref(),
            Some("https://example.test/doc")
        );
        assert_eq!(span(&snap, 1, 0), vec![(0, 0, 4)]);
    }
}
