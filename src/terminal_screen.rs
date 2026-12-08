//! Bounded local VT state and rendering for a Core terminal stream.
use std::sync::Arc;

use base64::{engine::general_purpose::STANDARD, Engine};
use nexus_vt::{
    CellFlags, GhosttyKey, KeyAction, KeyInput, MouseBtn, MouseInput, MouseKind, Rgb, ScrollOp,
    TerminalSnapshot, TerminalTheme, UnderlineKind, VtCore,
};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
};
use serde_json::Value;

use crate::theme::{Mode, Theme};

pub const GAP_NOTICE: &str = "Terminal history was discarded; screen may be incomplete.";
const SCROLLBACK: usize = 10_000;
// The cell size the encoder uses for mouse coordinates; position reports are in cells.
const CELL_W: u32 = 8;
const CELL_H: u32 = 18;

pub struct TerminalScreen {
    vt: VtCore,
    snap: Arc<TerminalSnapshot>,
    term_theme: TerminalTheme,
    selection: Option<Rgb>,
    scrollbar: Option<Rgb>,
    accent: Option<Rgb>,
    hover: Option<(u16, u16, u16)>,
    pub seq: Option<u64>,
    pub gap: bool,
}

impl TerminalScreen {
    pub fn new(rows: u16, cols: u16) -> Self {
        let theme = Theme::new(crate::theme::Options::default());
        Self::with_theme(rows, cols, &theme)
    }

    pub fn with_theme(rows: u16, cols: u16, theme: &Theme) -> Self {
        let term_theme = terminal_theme(theme);
        let mut vt = VtCore::new(cols.max(1), rows.max(1), SCROLLBACK, term_theme.clone())
            .expect("nexus-vt terminal");
        let snap = vt.snapshot();
        Self {
            vt,
            snap,
            term_theme,
            selection: selection_rgb(theme),
            scrollbar: raw_rgb_opt(theme, "interactive.scrollbar"),
            accent: raw_rgb_opt(theme, "interactive.accent"),
            hover: None,
            seq: None,
            gap: false,
        }
    }

    /// Keep the emulator's palette in step with the TUI theme.
    pub fn sync_theme(&mut self, theme: &Theme) {
        let term_theme = terminal_theme(theme);
        let selection = selection_rgb(theme);
        let scrollbar = raw_rgb_opt(theme, "interactive.scrollbar");
        let accent = raw_rgb_opt(theme, "interactive.accent");
        if term_theme == self.term_theme
            && selection == self.selection
            && scrollbar == self.scrollbar
            && accent == self.accent
        {
            return;
        }
        self.term_theme = term_theme.clone();
        self.selection = selection;
        self.scrollbar = scrollbar;
        self.accent = accent;
        self.vt.set_theme(term_theme);
        self.snap = self.vt.snapshot();
    }

    pub fn snapshot(&self) -> &TerminalSnapshot {
        &self.snap
    }

    /// Start finding `needle`, selecting its newest match and scrolling it into view.
    pub fn find(&mut self, needle: Option<&str>) {
        self.vt.find(needle);
        self.snap = self.vt.snapshot();
    }

    /// Move to the next older (`older`) or newer match.
    pub fn find_step(&mut self, older: bool) {
        self.vt.find_step(older);
        self.snap = self.vt.snapshot();
    }

    pub fn hyperlink_at(&self, col: u16, row: u16) -> Option<String> {
        self.vt.hyperlink_at(col, row)
    }

    /// The link run under the pointer, underlined while it is there.
    pub fn set_hover(&mut self, span: Option<(u16, u16, u16)>) {
        self.hover = span;
    }

    pub fn apply(&mut self, frame: &Value) -> Result<(), String> {
        if frame.get("version").and_then(Value::as_u64) != Some(1) {
            return Err("unsupported terminal stream version".into());
        }
        let seq = frame
            .get("seq")
            .and_then(Value::as_u64)
            .ok_or("missing terminal sequence")?;
        let kind = frame
            .get("type")
            .and_then(Value::as_str)
            .ok_or("missing terminal frame type")?;
        if kind == "gap" {
            let rows = dimension(frame, "rows")?;
            let cols = dimension(frame, "cols")?;
            self.vt.reset();
            self.vt.resize(cols, rows, CELL_W, CELL_H);
            self.snap = self.vt.snapshot();
            self.gap = true;
        } else {
            if self.seq.is_some_and(|last| seq <= last) {
                return Ok(());
            }
            if self.seq.is_some_and(|last| seq != last + 1) {
                return Err("terminal sequence gap; reconnect required".into());
            }
            if kind == "output" {
                let data = frame
                    .get("data")
                    .and_then(Value::as_str)
                    .ok_or("missing output data")?;
                self.vt.feed(
                    &STANDARD
                        .decode(data)
                        .map_err(|_| "invalid terminal output")?,
                );
                self.snap = self.vt.snapshot();
            } else if kind == "resize" {
                let rows = dimension(frame, "rows")?;
                let cols = dimension(frame, "cols")?;
                self.vt.resize(cols, rows, CELL_W, CELL_H);
                self.snap = self.vt.snapshot();
            }
        }
        self.seq = Some(seq);
        Ok(())
    }

    /// Replies the emulator owes the program (device status, colour scheme, ...).
    pub fn take_pty_writes(&mut self) -> Vec<u8> {
        self.vt.take_pty_writes()
    }

    pub fn paste(&self, text: &str) -> Vec<u8> {
        self.vt.encode_paste(text)
    }

    pub fn scroll(&mut self, rows: usize) {
        let rows = isize::try_from(rows).unwrap_or(isize::MAX);
        self.vt.scroll(ScrollOp::Delta(-rows));
        self.snap = self.vt.snapshot();
    }

    pub fn scrollback(&self) -> usize {
        let sb = self.snap.scrollbar;
        if sb.at_bottom {
            0
        } else {
            sb.total.saturating_sub(sb.offset + sb.len) as usize
        }
    }

    /// Encode a key using the terminal's current modes (application cursor, kitty keyboard, ...).
    pub fn key_bytes(&mut self, key: crossterm::event::KeyEvent) -> Option<Vec<u8>> {
        let input = key_input(key)?;
        Some(self.vt.encode_key(&input))
    }

    /// Encode a mouse event in cells relative to the screen; `None` when the program is not
    /// tracking the mouse.
    pub fn mouse_bytes(
        &mut self,
        event: crossterm::event::MouseEvent,
        x: u16,
        y: u16,
    ) -> Option<Vec<u8>> {
        if !self.snap.mouse_tracking {
            return None;
        }
        let input = mouse_input(event, x, y);
        Some(self.vt.encode_mouse(input))
    }

    pub fn render(&self, area: Rect, buf: &mut Buffer) {
        let snap = &self.snap;
        let base = Style::default().fg(color(snap.fg)).bg(color(snap.bg));
        buf.set_style(area, base);
        let rows = snap.rows.min(area.height);
        let cols = snap.cols.min(area.width);
        for y in 0..rows {
            let Some(row) = snap.screen_rows.get(y as usize) else {
                continue;
            };
            let mut x = 0u16;
            for cell in &row.cells {
                if x >= cols {
                    break;
                }
                if !cell.flags.contains(CellFlags::WIDE_SPACER_TAIL) {
                    let mut fg = cell.fg;
                    let mut bg = cell.bg.unwrap_or(snap.bg);
                    if cell.selected {
                        if let Some(selected) = self.selection {
                            bg = selected;
                        }
                    }
                    if let Some(hit) = snap.find.as_ref().and_then(|find| {
                        find.hits
                            .iter()
                            .find(|hit| hit.row == y && x >= hit.start && x <= hit.end)
                    }) {
                        if let Some(accent) = self.accent {
                            let amount = if hit.selected { 0.55 } else { 0.32 };
                            bg = blend(bg, accent, amount);
                        }
                    }
                    let mut style = Style::default().fg(color(fg)).bg(color(bg));
                    if cell.flags.contains(CellFlags::BOLD) {
                        style = style.add_modifier(Modifier::BOLD);
                    }
                    if cell.flags.contains(CellFlags::FAINT) {
                        style = style.add_modifier(Modifier::DIM);
                    }
                    if cell.flags.contains(CellFlags::ITALIC) {
                        style = style.add_modifier(Modifier::ITALIC);
                    }
                    if cell.underline != UnderlineKind::None {
                        style = style.add_modifier(Modifier::UNDERLINED);
                    }
                    if cell.flags.contains(CellFlags::STRIKETHROUGH) {
                        style = style.add_modifier(Modifier::CROSSED_OUT);
                    }
                    if cell.flags.contains(CellFlags::INVISIBLE) {
                        fg = bg;
                        style = style.fg(color(fg));
                    }
                    if self
                        .hover
                        .is_some_and(|(row, start, end)| row == y && x >= start && x < end)
                    {
                        style = style.add_modifier(Modifier::UNDERLINED);
                    }
                    let cursor = snap.cursor.visible
                        && snap.cursor.in_viewport
                        && snap.scrollbar.at_bottom
                        && snap.cursor.row == y
                        && snap.cursor.col == x;
                    if cursor {
                        style = style.fg(color(snap.bg)).bg(color(snap.cursor_color));
                    }
                    let symbol = if cell.grapheme.is_empty() {
                        " "
                    } else {
                        cell.grapheme.as_str()
                    };
                    buf[(area.x + x, area.y + y)]
                        .set_symbol(symbol)
                        .set_style(style);
                }
                x = x.saturating_add(1);
            }
        }
        self.render_scrollbar(area, cols, buf);
    }

    /// A thin overlay on the right edge while the viewport is above the live screen.
    fn render_scrollbar(&self, area: Rect, cols: u16, buf: &mut Buffer) {
        let sb = self.snap.scrollbar;
        if sb.at_bottom || cols == 0 || area.height == 0 {
            return;
        }
        let Some(scrollbar) = self.scrollbar else {
            return;
        };
        let height = u64::from(area.height);
        let total = sb.total.max(1);
        let view = sb.len.clamp(1, total);
        let thumb = ((view * height).div_ceil(total)).clamp(1, height);
        let max_offset = total.saturating_sub(view);
        let top = if max_offset == 0 {
            0
        } else {
            let scaled = sb.offset.min(max_offset).saturating_mul(height - thumb);
            (scaled + max_offset / 2)
                .checked_div(max_offset)
                .unwrap_or(0)
        };
        let x = area.x + cols - 1;
        for row in top..top + thumb {
            let y = area.y + row as u16;
            buf[(x, y)].set_symbol("│").set_style(
                Style::default()
                    .fg(color(scrollbar))
                    .bg(color(self.snap.bg)),
            );
        }
    }

    pub fn cursor_position(&self, area: Rect) -> Option<(u16, u16)> {
        let snap = &self.snap;
        let cursor = snap.cursor;
        (cursor.visible
            && cursor.in_viewport
            && snap.scrollbar.at_bottom
            && cursor.row < area.height
            && cursor.col < area.width)
            .then_some((area.x + cursor.col, area.y + cursor.row))
    }
}

fn dimension(frame: &Value, key: &str) -> Result<u16, String> {
    frame
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok())
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("invalid {key}"))
}

fn color(value: Rgb) -> Color {
    Color::Rgb(value.r, value.g, value.b)
}

fn blend(base: Rgb, over: Rgb, amount: f32) -> Rgb {
    let mix = |a: u8, b: u8| (f32::from(a) * (1.0 - amount) + f32::from(b) * amount).round() as u8;
    Rgb::new(
        mix(base.r, over.r),
        mix(base.g, over.g),
        mix(base.b, over.b),
    )
}

fn raw_rgb(theme: &Theme, token: &str) -> Rgb {
    raw_rgb_opt(theme, token).unwrap_or(Rgb::new(0, 0, 0))
}

fn raw_rgb_opt(theme: &Theme, token: &str) -> Option<Rgb> {
    let value = theme.raw(token)?.strip_prefix('#')?;
    if value.len() != 6 {
        return None;
    }
    let n = u32::from_str_radix(value, 16).ok()?;
    Some(Rgb::new((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

fn selection_rgb(theme: &Theme) -> Option<Rgb> {
    raw_rgb_opt(theme, "interactive.selection")
}

/// TUI theme tokens → the emulator palette, mirroring `nexus-rune/src/terminal_vt.rs`.
fn terminal_theme(theme: &Theme) -> TerminalTheme {
    let dark = theme.opts.mode == Mode::Dark;
    let colors = [
        "surface.canvas",
        "status.error",
        "status.success",
        "status.warning",
        "status.info",
        "agent.violet",
        "agent.teal",
        "text.secondary",
        "text.muted",
        "status.error",
        "status.success",
        "status.warning",
        "status.info",
        "agent.violet",
        "agent.sky",
        "text.primary",
    ];
    let mut ansi_base = [Rgb::new(0, 0, 0); 16];
    for (slot, token) in ansi_base.iter_mut().zip(colors) {
        *slot = raw_rgb(theme, token);
    }
    TerminalTheme {
        dark,
        fg: raw_rgb(theme, "text.primary"),
        bg: raw_rgb(theme, "surface.canvas"),
        cursor: raw_rgb(theme, "text.primary"),
        selection_alpha: if dark { 0.25 } else { 0.20 },
        ansi_base,
    }
}

fn ghostty_key_for_char(c: char) -> (GhosttyKey, Option<u32>) {
    let lower = c.to_ascii_lowercase();
    let key = match lower {
        'a' => GhosttyKey::A,
        'b' => GhosttyKey::B,
        'c' => GhosttyKey::C,
        'd' => GhosttyKey::D,
        'e' => GhosttyKey::E,
        'f' => GhosttyKey::F,
        'g' => GhosttyKey::G,
        'h' => GhosttyKey::H,
        'i' => GhosttyKey::I,
        'j' => GhosttyKey::J,
        'k' => GhosttyKey::K,
        'l' => GhosttyKey::L,
        'm' => GhosttyKey::M,
        'n' => GhosttyKey::N,
        'o' => GhosttyKey::O,
        'p' => GhosttyKey::P,
        'q' => GhosttyKey::Q,
        'r' => GhosttyKey::R,
        's' => GhosttyKey::S,
        't' => GhosttyKey::T,
        'u' => GhosttyKey::U,
        'v' => GhosttyKey::V,
        'w' => GhosttyKey::W,
        'x' => GhosttyKey::X,
        'y' => GhosttyKey::Y,
        'z' => GhosttyKey::Z,
        '0' | ')' => GhosttyKey::Digit0,
        '1' | '!' => GhosttyKey::Digit1,
        '2' | '@' => GhosttyKey::Digit2,
        '3' | '#' => GhosttyKey::Digit3,
        '4' | '$' => GhosttyKey::Digit4,
        '5' | '%' => GhosttyKey::Digit5,
        '6' | '^' => GhosttyKey::Digit6,
        '7' | '&' => GhosttyKey::Digit7,
        '8' | '*' => GhosttyKey::Digit8,
        '9' | '(' => GhosttyKey::Digit9,
        ' ' => GhosttyKey::Space,
        '`' | '~' => GhosttyKey::Backquote,
        '-' | '_' => GhosttyKey::Minus,
        '=' | '+' => GhosttyKey::Equal,
        '[' | '{' => GhosttyKey::BracketLeft,
        ']' | '}' => GhosttyKey::BracketRight,
        '\\' | '|' => GhosttyKey::Backslash,
        ';' | ':' => GhosttyKey::Semicolon,
        '\'' | '"' => GhosttyKey::Quote,
        ',' | '<' => GhosttyKey::Comma,
        '.' | '>' => GhosttyKey::Period,
        '/' | '?' => GhosttyKey::Slash,
        _ => GhosttyKey::Unidentified,
    };
    let unshifted = match c {
        'A'..='Z' => Some(lower as u32),
        '!' => Some('1' as u32),
        '@' => Some('2' as u32),
        '#' => Some('3' as u32),
        '$' => Some('4' as u32),
        '%' => Some('5' as u32),
        '^' => Some('6' as u32),
        '&' => Some('7' as u32),
        '*' => Some('8' as u32),
        '(' => Some('9' as u32),
        ')' => Some('0' as u32),
        '_' => Some('-' as u32),
        '+' => Some('=' as u32),
        '{' => Some('[' as u32),
        '}' => Some(']' as u32),
        '|' => Some('\\' as u32),
        ':' => Some(';' as u32),
        '"' => Some('\'' as u32),
        '<' => Some(',' as u32),
        '>' => Some('.' as u32),
        '?' => Some('/' as u32),
        '~' => Some('`' as u32),
        _ => Some(c as u32),
    };
    (key, unshifted)
}

fn key_input(ev: crossterm::event::KeyEvent) -> Option<KeyInput> {
    use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};
    let ctrl = ev.modifiers.contains(KeyModifiers::CONTROL);
    let alt = ev.modifiers.contains(KeyModifiers::ALT);
    let shift = ev.modifiers.contains(KeyModifiers::SHIFT);
    let action = match ev.kind {
        KeyEventKind::Press => KeyAction::Press,
        KeyEventKind::Repeat => KeyAction::Repeat,
        KeyEventKind::Release => KeyAction::Release,
    };
    let mut input = KeyInput {
        key: GhosttyKey::Unidentified,
        action,
        shift,
        ctrl,
        alt,
        cmd: false,
        text: None,
        unshifted_codepoint: None,
    };
    match ev.code {
        KeyCode::Char(c) => {
            let (key, unshifted) = ghostty_key_for_char(c);
            input.key = key;
            input.unshifted_codepoint = unshifted;
            if !ctrl && !alt {
                input.text = Some(crate::keys::shifted(c, shift).to_string());
            } else if alt && !ctrl && !c.is_ascii() {
                // Option-composed text (for example "å") passes through as text, not Meta+key.
                input.alt = false;
                input.text = Some(c.to_string());
            }
        }
        KeyCode::Enter => {
            input.key = GhosttyKey::Enter;
            input.unshifted_codepoint = Some('\r' as u32);
        }
        KeyCode::Esc => {
            input.key = GhosttyKey::Escape;
            input.unshifted_codepoint = Some(0x1b);
        }
        KeyCode::Backspace => {
            input.key = GhosttyKey::Backspace;
            input.unshifted_codepoint = Some(0x08);
        }
        KeyCode::Tab => {
            input.key = GhosttyKey::Tab;
            input.unshifted_codepoint = Some('\t' as u32);
        }
        KeyCode::BackTab => {
            input.key = GhosttyKey::Tab;
            input.shift = true;
            input.unshifted_codepoint = Some('\t' as u32);
        }
        KeyCode::Up => input.key = GhosttyKey::ArrowUp,
        KeyCode::Down => input.key = GhosttyKey::ArrowDown,
        KeyCode::Right => input.key = GhosttyKey::ArrowRight,
        KeyCode::Left => input.key = GhosttyKey::ArrowLeft,
        KeyCode::Home => input.key = GhosttyKey::Home,
        KeyCode::End => input.key = GhosttyKey::End,
        KeyCode::Delete => input.key = GhosttyKey::Delete,
        KeyCode::Insert => input.key = GhosttyKey::Insert,
        KeyCode::PageUp => input.key = GhosttyKey::PageUp,
        KeyCode::PageDown => input.key = GhosttyKey::PageDown,
        KeyCode::F(n) => {
            input.key = match n {
                1 => GhosttyKey::F1,
                2 => GhosttyKey::F2,
                3 => GhosttyKey::F3,
                4 => GhosttyKey::F4,
                5 => GhosttyKey::F5,
                6 => GhosttyKey::F6,
                7 => GhosttyKey::F7,
                8 => GhosttyKey::F8,
                9 => GhosttyKey::F9,
                10 => GhosttyKey::F10,
                11 => GhosttyKey::F11,
                12 => GhosttyKey::F12,
                _ => return None,
            };
        }
        _ => return None,
    }
    Some(input)
}

fn mouse_input(event: crossterm::event::MouseEvent, x: u16, y: u16) -> MouseInput {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEventKind};
    let button = |b| match b {
        MouseButton::Left => MouseBtn::Left,
        MouseButton::Middle => MouseBtn::Middle,
        MouseButton::Right => MouseBtn::Right,
    };
    let (kind, button) = match event.kind {
        MouseEventKind::Down(b) => (MouseKind::Press, button(b)),
        MouseEventKind::Up(b) => (MouseKind::Release, button(b)),
        MouseEventKind::Drag(b) => (MouseKind::Move, button(b)),
        MouseEventKind::Moved => (MouseKind::Move, MouseBtn::None),
        MouseEventKind::ScrollUp => (MouseKind::Press, MouseBtn::WheelUp),
        MouseEventKind::ScrollDown => (MouseKind::Press, MouseBtn::WheelDown),
        MouseEventKind::ScrollLeft => (MouseKind::Press, MouseBtn::WheelLeft),
        MouseEventKind::ScrollRight => (MouseKind::Press, MouseBtn::WheelRight),
    };
    MouseInput {
        kind,
        button,
        x_px: f32::from(x) * CELL_W as f32,
        y_px: f32::from(y) * CELL_H as f32,
        shift: event.modifiers.contains(KeyModifiers::SHIFT),
        ctrl: event.modifiers.contains(KeyModifiers::CONTROL),
        alt: event.modifiers.contains(KeyModifiers::ALT),
        cmd: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn output(seq: u64, bytes: &[u8]) -> Value {
        json!({"version":1,"seq":seq,"type":"output","data":STANDARD.encode(bytes)})
    }

    #[test]
    fn cursor_tracks_output_visibility_and_screen_bounds() {
        let mut screen = TerminalScreen::new(4, 20);
        let area = Rect::new(10, 5, 20, 4);
        screen.apply(&output(1, b"hello")).unwrap();
        assert_eq!(screen.cursor_position(area), Some((15, 5)));
        assert_eq!(screen.cursor_position(Rect::new(10, 5, 5, 4)), None);
        screen.apply(&output(2, b"\x1b[?25l")).unwrap();
        assert_eq!(screen.cursor_position(area), None);
        screen.apply(&output(3, b"\x1b[?25h")).unwrap();
        assert_eq!(screen.cursor_position(area), Some((15, 5)));
    }

    #[test]
    fn split_utf8_colors_alternate_and_paste() {
        let mut screen = TerminalScreen::new(4, 20);
        for (seq, bytes) in [b"\x1b[31m".as_slice(), &[0xe7], &[0x95, 0x8c]]
            .into_iter()
            .enumerate()
        {
            screen.apply(&output(seq as u64 + 1, bytes)).unwrap();
        }
        let row = &screen.snapshot().screen_rows[0];
        assert_eq!(row.cells[0].grapheme.as_str(), "界");
        let expected = terminal_theme(&Theme::new(crate::theme::Options::default())).ansi_base[1];
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 4));
        screen.render(buf.area, &mut buf);
        assert_eq!(buf[(0, 0)].fg, color(expected));
        screen.apply(&output(4, b"\x1b[?1049h\x1b[?2004h")).unwrap();
        assert!(screen.snapshot().alt_screen);
        assert_eq!(screen.paste("x"), b"\x1b[200~x\x1b[201~");
    }

    #[test]
    fn scrolling_past_the_screen_height_clamps_without_panicking() {
        let mut screen = TerminalScreen::new(4, 20);
        let mut out = Vec::new();
        for n in 0..40 {
            out.extend_from_slice(format!("line {n}\r\n").as_bytes());
        }
        screen.apply(&output(1, &out)).unwrap();
        screen.scroll(1_000);
        assert!(
            screen.scrollback() > 4,
            "scrolled back past the screen: {}",
            screen.scrollback()
        );
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 4));
        screen.render(buf.area, &mut buf);
        assert!(screen.snapshot().viewport_text().contains("line 0"));
    }

    #[test]
    fn gaps_reset_and_sequences_do_not_silently_skip() {
        let mut screen = TerminalScreen::new(4, 20);
        screen.apply(&output(1, b"old")).unwrap();
        assert!(screen
            .apply(&json!({"version":1,"seq":3,"type":"control"}))
            .is_err());
        screen
            .apply(&json!({"version":1,"seq":9,"type":"gap","rows":4,"cols":20}))
            .unwrap();
        assert!(screen.gap);
        assert!(!screen.snapshot().viewport_text().contains("old"));
        screen.apply(&output(10, b"new")).unwrap();
        assert!(screen.snapshot().viewport_text().contains("new"));
    }

    #[test]
    fn cursor_keys_follow_application_mode() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        let mut screen = TerminalScreen::new(4, 20);
        assert_eq!(screen.key_bytes(up).unwrap(), b"\x1b[A");
        screen.apply(&output(1, b"\x1b[?1h")).unwrap();
        assert_eq!(screen.key_bytes(up).unwrap(), b"\x1bOA");
    }

    #[test]
    fn mouse_reports_requested_modes_and_encoding() {
        use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
        let mut event = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        };
        let mut screen = TerminalScreen::new(5, 20);
        assert_eq!(screen.mouse_bytes(event, 4, 2), None);
        // Press/release tracking with SGR coordinates.
        screen.apply(&output(1, b"\x1b[?1000;1006h")).unwrap();
        assert_eq!(screen.mouse_bytes(event, 4, 2).unwrap(), b"\x1b[<0;5;3M");
        event.kind = MouseEventKind::Up(MouseButton::Left);
        assert_eq!(screen.mouse_bytes(event, 4, 2).unwrap(), b"\x1b[<0;5;3m");
        // No motion tracking in press-only mode.
        event.kind = MouseEventKind::Drag(MouseButton::Left);
        assert!(screen.mouse_bytes(event, 4, 2).unwrap().is_empty());
        screen.apply(&output(2, b"\x1b[?1002h")).unwrap();
        assert_eq!(screen.mouse_bytes(event, 4, 2).unwrap(), b"\x1b[<32;5;3M");
        event.kind = MouseEventKind::ScrollUp;
        assert_eq!(screen.mouse_bytes(event, 4, 2).unwrap(), b"\x1b[<64;5;3M");
    }

    #[test]
    fn every_find_hit_cell_gets_the_hit_background() {
        let mut screen = TerminalScreen::new(10, 40);
        screen
            .apply(&output(1, b"match-one\r\nmatch-two\r\nmatch-three\r\n"))
            .unwrap();
        screen.find(Some("match"));
        let view = screen.snapshot().find.clone().expect("finding");
        assert_eq!(view.hits.len(), 3);
        // Numbering starts at the newest match, which is the bottom-most on screen.
        assert_eq!(view.selected, Some(0));
        let selected = view.hits.iter().find(|hit| hit.selected).expect("selected");
        assert_eq!(
            selected.row,
            view.hits.iter().map(|hit| hit.row).max().unwrap()
        );

        let accent = screen.accent.expect("find accent");
        let base = screen.snapshot().bg;
        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 10));
        screen.render(buf.area, &mut buf);
        for hit in &view.hits {
            let amount = if hit.selected { 0.55 } else { 0.32 };
            let want = color(blend(base, accent, amount));
            for x in hit.start..=hit.end {
                assert_eq!(
                    buf[(x, hit.row)].bg,
                    want,
                    "hit {hit:?} column {x} lost its background"
                );
            }
        }
    }

    #[test]
    fn box_drawing_cells_render_with_all_edges() {
        let mut screen = TerminalScreen::new(6, 20);
        screen
            .apply(&output(
                1,
                "┌───┬───┐\r\n│A│B│\r\n├───┼───┤\r\n│C│D│\r\n└───┴───┘\r\n".as_bytes(),
            ))
            .unwrap();
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 6));
        screen.render(buf.area, &mut buf);
        let row = |y: u16| -> String {
            (0..9)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_owned()
        };
        assert_eq!(row(0), "┌───┬───┐");
        assert_eq!(row(1), "│A│B│");
        assert_eq!(row(2), "├───┼───┤");
        assert_eq!(row(3), "│C│D│");
        assert_eq!(row(4), "└───┴───┘");
    }

    #[test]
    fn find_steps_through_scrollback_and_scrolls_the_match_into_view() {
        let mut screen = TerminalScreen::new(3, 20);
        let all: String = (0..20).map(|i| format!("history line {i}\r\n")).collect();
        screen.apply(&output(1, all.as_bytes())).unwrap();
        screen.find(Some("history line"));
        let first = screen.snapshot().find.clone().expect("finding");
        assert!(first.total >= 10, "matches in scrollback: {first:?}");
        assert!(first.selected.is_some());
        assert!(!first.hits.is_empty());
        assert!(
            screen.snapshot().scrollbar.at_bottom,
            "the newest match is shown first"
        );
        let selected = first.selected;
        for _ in 0..5 {
            screen.find_step(true);
        }
        let older = screen.snapshot().find.clone().expect("finding");
        assert_ne!(
            older.selected, selected,
            "stepping moves the selected match"
        );
        assert!(!older.hits.is_empty());
        assert!(
            !screen.snapshot().scrollbar.at_bottom,
            "an older match scrolls into view"
        );
        assert!(
            older.hits.iter().any(|hit| hit.selected),
            "the selected hit is highlighted"
        );
        for _ in 0..5 {
            screen.find_step(false);
        }
        assert_eq!(
            screen.snapshot().find.as_ref().and_then(|f| f.selected),
            selected
        );
        screen.find(None);
        assert!(screen.snapshot().find.is_none());
    }

    #[test]
    fn pty_writes_for_device_queries_are_drained() {
        let mut screen = TerminalScreen::new(4, 20);
        screen.apply(&output(1, b"\x1b[6n")).unwrap();
        assert_eq!(screen.take_pty_writes(), b"\x1b[1;1R");
        assert!(screen.take_pty_writes().is_empty());
    }
}
