//! A paste into a terminal, and when it asks first. Ported by hand from opencode-rune
//! `features/terminal-surface/src/paste.rs` (Rune `08c30955`, MIT), using libghostty-vt's own
//! paste safety check and encoder.
//!
//! | The paste | The program asked for bracketed paste | It didn't |
//! | --- | --- | --- |
//! | one line | sent | sent |
//! | one line and a line break | sent (the program sees a paste, runs nothing) | sent without the break, so it waits for Enter |
//! | several lines, or control characters | sent | asks first, showing what runs; then sent without the last break |
//! | the paste-end sequence (`ESC [201~`) | asks first: it would end the paste early | asks first |

use nexus_vt::VtCore;

const SHOWN_LINES: usize = 8;
const SHOWN_CHARS: usize = 120;

/// What a paste does: goes to the program as this text, or waits for the user.
#[derive(Debug, PartialEq, Eq)]
pub enum Paste {
    Send(String),
    Ask,
}

/// What pasting `text` does in a program that has (`bracketed`) or hasn't asked for bracketed paste.
pub fn judge(text: &str, bracketed: bool) -> Paste {
    if text.contains("\x1b[201~") {
        return Paste::Ask;
    }
    if bracketed {
        return Paste::Send(text.to_owned());
    }
    let body = without_last_break(text);
    let control = body.chars().any(|c| c.is_control() && c != '\t');
    if !VtCore::is_paste_safe(body) || control {
        Paste::Ask
    } else {
        Paste::Send(body.to_owned())
    }
}

/// `text` without one line break at its end.
pub fn without_last_break(text: &str) -> &str {
    text.strip_suffix("\r\n")
        .or_else(|| text.strip_suffix(['\n', '\r']))
        .unwrap_or(text)
}

/// The paste's lines as the question shows them: control characters as their pictures (`␛`, `␃`).
pub fn shown(text: &str) -> (Vec<String>, usize) {
    let lines: Vec<&str> = without_last_break(text)
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let picture = |c: char| match c {
        '\t' => ' ',
        c if (c as u32) < 0x20 => char::from_u32(0x2400 + c as u32).unwrap_or('?'),
        '\u{7f}' => '\u{2421}',
        c => c,
    };
    let shown = lines.iter().take(SHOWN_LINES).map(|l| {
        let mut s: String = l.chars().map(picture).take(SHOWN_CHARS).collect();
        if l.chars().count() > SHOWN_CHARS {
            s.push('…');
        }
        s
    });
    (shown.collect(), lines.len())
}

/// The body of the confirmation dialog for `text`.
pub fn question(text: &str) -> String {
    let (lines, count) = shown(text);
    let mut body = format!(
        "{count} lines would be sent without bracketed paste, so the shell runs each line as it arrives."
    );
    body.push_str("\n\n");
    body.push_str(&lines.join("\n"));
    if count > SHOWN_LINES {
        body.push_str(&format!("\n… {} more lines", count - SHOWN_LINES));
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_lines_send_even_with_a_final_break_but_multiline_asks() {
        assert_eq!(judge("ls", false), Paste::Send("ls".into()));
        assert_eq!(judge("ls\n", false), Paste::Send("ls".into()));
        assert_eq!(judge("echo one\necho two", false), Paste::Ask);
        assert_eq!(judge("echo one\necho two\n", false), Paste::Ask);
        assert_eq!(judge("ls\n", true), Paste::Send("ls\n".into()));
        assert_eq!(
            judge("echo one\necho two\n", true),
            Paste::Send("echo one\necho two\n".into())
        );
    }

    #[test]
    fn control_characters_and_the_paste_end_sequence_always_ask() {
        assert_eq!(judge("a\u{1b}b", false), Paste::Ask);
        assert_eq!(judge("safe\x1b[201~rm -rf /", true), Paste::Ask);
        assert_eq!(judge("safe\x1b[201~rm -rf /", false), Paste::Ask);
        // A tab is ordinary terminal input, not a control character the question guards.
        assert_eq!(judge("a\tb", false), Paste::Send("a\tb".into()));
    }

    #[test]
    fn the_question_shows_a_bounded_picture_of_the_paste() {
        let (lines, count) = shown("one\ntwo\nthree\n");
        assert_eq!(count, 3);
        assert_eq!(lines, ["one", "two", "three"]);
        let body = question(&"x\n".repeat(12));
        assert!(body.contains("12 lines"));
        assert!(body.contains("… 4 more lines"), "{body}");
    }
}
