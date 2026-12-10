//! Terminal hygiene: raw mode, alternate screen, mouse, bracketed paste and the
//! kitty keyboard protocol where available; always restored on exit, error,
//! panic and suspend (Ctrl+Z).

use std::io::{self, Stdout, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, BeginSynchronizedUpdate, EndSynchronizedUpdate,
    EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::{cursor, execute};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

pub type Term = Terminal<CrosstermBackend<Stdout>>;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static ENHANCED: AtomicBool = AtomicBool::new(false);
/// The dictation gesture's setting as last applied to the terminal.
static OPTION_KEY: AtomicBool = AtomicBool::new(true);

fn setup() -> io::Result<()> {
    enable_raw_mode()?;
    let mut out = io::stdout();
    execute!(
        out,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste,
        EnableFocusChange
    )?;
    // Lets shift+enter and ctrl+enter be told apart where the terminal can.
    // The event-type and all-keys flags also report bare Option presses and
    // releases (the dictation gesture), but they change how every key is
    // reported, so only ask for them where the terminal speaks the protocol
    // and the gesture is on. Turning the setting off restores exactly the
    // old disambiguation-only mode, so Option composition still works.
    let option_key = OPTION_KEY.load(Ordering::SeqCst);
    let supported = option_key && keyboard_enhancement_supported();
    let flags = enhancement_flags(supported, option_key);
    if execute!(out, PushKeyboardEnhancementFlags(flags)).is_ok() {
        ENHANCED.store(true, Ordering::SeqCst);
    }
    ACTIVE.store(true, Ordering::SeqCst);
    Ok(())
}

/// The flags pushed to the terminal: disambiguation always, and the report
/// flags only when the kitty keyboard protocol was detected and the Option
/// gesture is on.
fn enhancement_flags(supported: bool, option_key: bool) -> KeyboardEnhancementFlags {
    let mut flags = KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES;
    if supported && option_key {
        flags |= KeyboardEnhancementFlags::REPORT_EVENT_TYPES;
        flags |= KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS;
        flags |= KeyboardEnhancementFlags::REPORT_ALL_KEYS_AS_ESCAPE_CODES;
    }
    flags
}

/// Change the dictation gesture setting live: pop the current flags and push
/// the new set on the same terminal-mode stack `leave` pops on exit.
pub fn set_option_key(option_key: bool) {
    OPTION_KEY.store(option_key, Ordering::SeqCst);
    if !ACTIVE.load(Ordering::SeqCst) {
        return;
    }
    let mut out = io::stdout();
    if ENHANCED.swap(false, Ordering::SeqCst) {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    let supported = option_key && keyboard_enhancement_supported();
    let flags = enhancement_flags(supported, option_key);
    if execute!(out, PushKeyboardEnhancementFlags(flags)).is_ok() {
        ENHANCED.store(true, Ordering::SeqCst);
    }
}

/// Ask the terminal whether it supports progressive keyboard enhancement.
/// Terminals known not to are skipped: asking costs up to two seconds while
/// the query goes unanswered. Everything else is probed as kitty recommends.
fn keyboard_enhancement_supported() -> bool {
    let program = std::env::var("TERM_PROGRAM").unwrap_or_default();
    let term = std::env::var("TERM").unwrap_or_default();
    if matches!(term.as_str(), "dumb" | "linux" | "vt100" | "ansi") || program == "Apple_Terminal" {
        return false;
    }
    crossterm::terminal::supports_keyboard_enhancement().unwrap_or(false)
}

/// Enter the TUI screen with the dictation gesture's setting already applied,
/// and install the panic hook that undoes it.
pub fn enter(option_key: bool) -> io::Result<Term> {
    OPTION_KEY.store(option_key, Ordering::SeqCst);
    install_panic_hook();
    setup()?;
    Terminal::new(CrosstermBackend::new(io::stdout()))
}

/// Present a frame atomically in terminals that support synchronized updates.
pub fn synchronized_update<W: Write>(
    out: &mut W,
    draw: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    execute!(out, BeginSynchronizedUpdate)?;
    let result = draw();
    let end = execute!(out, EndSynchronizedUpdate);
    result.and(end)
}

/// Restore the terminal. Idempotent and best effort: it is called from the
/// panic hook, error paths and `Drop`.
pub fn leave() {
    if !ACTIVE.swap(false, Ordering::SeqCst) {
        return;
    }
    let mut out = io::stdout();
    // The drawing modal may have left the mouse reporting pixels.
    let _ = out.write_all(b"\x1b[?1016l");
    if ENHANCED.swap(false, Ordering::SeqCst) {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    let _ = execute!(
        out,
        EndSynchronizedUpdate,
        DisableBracketedPaste,
        DisableFocusChange,
        DisableMouseCapture,
        LeaveAlternateScreen,
        cursor::Show
    );
    let _ = disable_raw_mode();
    let _ = out.flush();
}

fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        leave();
        prev(info);
    }));
}

/// Ctrl+Z: give the terminal back, stop the process, and take the terminal
/// again when the shell continues it.
pub fn suspend(term: &mut Term) -> io::Result<()> {
    leave();
    // SAFETY: raising a signal on ourselves; the default SIGTSTP action stops
    // the process until the shell sends SIGCONT, then this call returns.
    unsafe {
        libc::raise(libc::SIGTSTP);
    }
    setup()?;
    term.clear()
}

/// Run `$VISUAL`/`$EDITOR` on one path with the terminal returned to the shell,
/// then take the TUI screen back. A failed launch is not fatal.
pub fn run_external(term: &mut Term, editor: &str, path: &str) -> io::Result<()> {
    let mut words = editor.split_whitespace();
    let program = words.next().unwrap_or("vi");
    let args: Vec<&str> = words.collect();
    leave();
    let _ = std::process::Command::new(program)
        .args(args)
        .arg(path)
        .status();
    setup()?;
    term.clear()
}

/// Ask the terminal for an OS notification (best effort, between frames).
pub fn notify(text: &str) {
    let program = std::env::var("TERM_PROGRAM").unwrap_or_default();
    let term = std::env::var("TERM").unwrap_or_default();
    let mut out = io::stdout();
    let _ = out.write_all(notify_sequence(text, &program, &term).as_bytes());
    let _ = out.flush();
}

/// The notification escape sequence for `text`: OSC 777 (`notify;Nexus;text`)
/// for terminals that prefer it, OSC 9 (`text`) otherwise. Control characters
/// are dropped; `;` would end an OSC 777 field, so it becomes `,` there.
pub fn notify_sequence(text: &str, term_program: &str, term: &str) -> String {
    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
    let hint = format!("{term_program} {term}").to_ascii_lowercase();
    let osc777 = ["foot", "kitty", "ghostty", "wezterm"]
        .iter()
        .any(|name| hint.contains(name));
    if osc777 {
        format!("\x1b]777;notify;Nexus;{}\x07", clean.replace(';', ","))
    } else {
        format!("\x1b]9;{clean}\x07")
    }
}

/// Restores the terminal when dropped, including on early returns.
pub struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        leave();
    }
}

#[cfg(test)]
mod tests {
    use super::{enhancement_flags, notify_sequence, synchronized_update};
    use crossterm::event::KeyboardEnhancementFlags;

    #[test]
    fn synchronized_update_ends_even_on_draw_error() {
        let mut output = Vec::new();
        let result = synchronized_update(&mut output, || Err(std::io::Error::other("draw")));
        assert!(result.is_err());
        assert_eq!(output, b"\x1b[?2026h\x1b[?2026l");
    }

    #[test]
    fn osc9_is_the_default() {
        assert_eq!(
            notify_sequence("Nexus: s needs approval", "", "xterm-256color"),
            "\x1b]9;Nexus: s needs approval\x07"
        );
        assert_eq!(
            notify_sequence("x", "iTerm.app", "xterm-256color"),
            "\x1b]9;x\x07"
        );
    }

    #[test]
    fn osc777_for_terminals_that_prefer_it() {
        assert_eq!(
            notify_sequence("done", "WezTerm", "xterm-256color"),
            "\x1b]777;notify;Nexus;done\x07"
        );
        assert_eq!(
            notify_sequence("done", "", "foot"),
            "\x1b]777;notify;Nexus;done\x07"
        );
        assert_eq!(
            notify_sequence("done", "", "xterm-kitty"),
            "\x1b]777;notify;Nexus;done\x07"
        );
        assert_eq!(
            notify_sequence("done", "ghostty", "xterm-ghostty"),
            "\x1b]777;notify;Nexus;done\x07"
        );
    }

    #[test]
    fn control_characters_cannot_end_the_sequence() {
        assert_eq!(notify_sequence("a\x07b\x1b\nc", "", ""), "\x1b]9;abc\x07");
        assert_eq!(
            notify_sequence("a;b\x07", "foot", ""),
            "\x1b]777;notify;Nexus;a,b\x07"
        );
    }

    #[test]
    fn report_flags_are_pushed_only_where_the_protocol_is_supported_and_the_gesture_is_on() {
        assert_eq!(
            enhancement_flags(false, false),
            KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
        );
        assert_eq!(
            enhancement_flags(true, false),
            KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
        );
        assert_eq!(
            enhancement_flags(false, true),
            KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
        );
        assert_eq!(
            enhancement_flags(true, true),
            KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                | KeyboardEnhancementFlags::REPORT_EVENT_TYPES
                | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
                | KeyboardEnhancementFlags::REPORT_ALL_KEYS_AS_ESCAPE_CODES
        );
    }
}
