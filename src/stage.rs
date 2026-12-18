//! Manager header indicator and notification dropdown, painted over the finished frame.

use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use serde_json::Value;

use crate::app::App;
use crate::indicator::blend;
use crate::layout::HitMap;
use crate::manager::{RowKind, RowView, PLACEHOLDER};
use crate::markdown::{self, wrap_spans};
use crate::paint;
use crate::text::{truncate, width};
use crate::theme::{Theme, Tier};
use crate::ui::Target;

const RAISED: &str = "surface.raised";
const PANEL: &str = "surface.panel";
const PRIMARY: &str = "text.primary";
const SECONDARY: &str = "text.secondary";
const MUTED: &str = "text.muted";

/// The scrim under a focused card is far lighter than a normal modal's.
pub const SCRIM_PERCENT: u8 = 25;
/// An open Manager dropdown dims everything outside it, so the panel owns the screen.
pub const DROPDOWN_SCRIM_PERCENT: u8 = 40;
/// How much of the raised surface shows over what is underneath.
pub const PANEL_OPACITY: f32 = 0.8;

type Line = Vec<Span<'static>>;

struct Look<'a> {
    t: &'a Theme,
}

impl Look<'_> {
    fn st(&self, fg: &str) -> Style {
        self.t.style(fg, RAISED)
    }
    fn bold(&self, fg: &str) -> Style {
        self.st(fg).add_modifier(Modifier::BOLD)
    }
    fn ell(&self) -> &str {
        self.t.structure("ellipsis")
    }
    fn sep(&self) -> String {
        format!(" {} ", self.t.structure("separator"))
    }
    fn blended(&self) -> bool {
        self.t.opts.tier == Tier::TrueColor
    }
}

fn put(buf: &mut Buffer, x: u16, y: u16, text: &str, style: Style, max: u16) -> u16 {
    if max == 0 || y >= buf.area.bottom() || x >= buf.area.right() {
        return x;
    }
    buf.set_stringn(x, y, text, max as usize, style).0
}

/// Draw `line` at `x`, `y` within `max` cells.
fn put_line(buf: &mut Buffer, x: u16, y: u16, line: &Line, max: u16) {
    let mut at = x;
    let end = x.saturating_add(max);
    for span in line {
        if at >= end {
            break;
        }
        at = put(buf, at, y, &span.content, span.style, end - at);
    }
}

fn line_width(line: &Line) -> usize {
    line.iter().map(|s| width(&s.content)).sum()
}

fn plain(text: &str, style: Style) -> Line {
    vec![Span::styled(text.to_owned(), style)]
}

/// Wrap `text` to `w` cells in one style.
fn wrapped(text: &str, w: usize, style: Style) -> Vec<Line> {
    text.lines()
        .flat_map(|line| wrap_spans(&[Span::styled(line.to_owned(), style)], w.max(1)))
        .collect()
}

/// Paint the stage over a finished frame. Cheap when there is nothing to show.
pub fn draw(
    app: &App,
    buf: &mut Buffer,
    area: Rect,
    composer: Rect,
    header: Rect,
    hits: &mut HitMap,
) {
    let m = &app.ui.manager;
    m.cursor.set(None);
    if !m.live() {
        return;
    }
    let now = Instant::now();
    let t = &app.theme;
    let look = Look { t };

    if let Some(consent) = m.consent.as_ref() {
        paint::scrim_by(t, buf, area, SCRIM_PERCENT);
        hits.add(area, Target::Swallow);
        let card = crate::manager::CardState {
            id: String::new(),
            value: serde_json::json!({
                "type": "consent",
                "title": "Before the Manager starts",
                "notice": consent.notice,
                "provider": consent.provider,
            }),
            focused: true,
            shown: now,
            collapsed: false,
            scroll: 0,
        };
        let (_, bottom, bounds) = if composer.height > 0 && composer.width > 0 {
            (composer.x + composer.width / 2, composer.y, composer)
        } else {
            (
                area.x + area.width / 2,
                area.bottom().saturating_sub(1),
                area,
            )
        };
        draw_card(
            app, &look, buf, area, bounds, bottom, &card, 1.0, hits, false,
        );
        return;
    }
    // The header owns audio; the dropdown owns text, cards and debug navigation.
    let strip = Rect::new(header.x, header.y, header.width, 1).intersection(area);
    let enabled = app.manager_setting_value("manager.enabled").as_deref() == Some("on");
    if strip.width > 0 && enabled {
        if m.call.is_some() || m.starting {
            draw_manager_dots(app, buf, strip);
            hits.add(strip, Target::ManagerIndicator);
        } else if m.dropdown_open || m.indicator.visible() {
            hits.add(strip, Target::ManagerIndicator);
        }
    }
    if m.dropdown_open {
        // Everything outside the panel recedes; the header indicator stays clickable.
        // The indicator is never dimmed: its cells keep their colours through the scrim.
        let keep: Vec<_> = (strip.x..strip.right())
            .flat_map(|x| (strip.y..strip.bottom()).map(move |y| (x, y)))
            .map(|(x, y)| ((x, y), buf[(x, y)].clone()))
            .collect();
        paint::scrim_by(t, buf, area, DROPDOWN_SCRIM_PERCENT);
        for ((x, y), cell) in keep {
            buf[(x, y)] = cell;
        }
    }
    // A hovered indicator that can stop the live voice says so, over the scrim.
    if strip.width > 0 && enabled && m.live_call && hovered(app, strip) {
        draw_stop_label(buf, strip, t);
    }
    if m.dropdown_open {
        draw_dropdown(app, &look, buf, area, header, hits);
    }
    if m.menu_open {
        draw_manager_menu(app, &look, buf, area, header, hits);
    }
}

fn hovered(app: &App, strip: Rect) -> bool {
    app.mouse.is_some_and(|(x, y)| {
        x >= strip.x && x < strip.right() && y >= strip.y && y < strip.bottom()
    })
}

/// Notification-style popover, anchored below the first row, over the scrim.
fn draw_dropdown(
    app: &App,
    look: &Look,
    buf: &mut Buffer,
    area: Rect,
    header: Rect,
    hits: &mut HitMap,
) {
    let m = &app.ui.manager;
    let w = 68.min(area.width.saturating_sub(2));
    let max_h = 24.min(area.height.saturating_sub(2));
    if w < 12 || max_h < 11 {
        return;
    }
    let mut lines = wrapped(
        &app.manager_dropdown_text(),
        (w - 4) as usize,
        look.st(PRIMARY),
    );
    let mut rows = Vec::new();
    if let Some(card) = m.card.as_ref() {
        lines.push(Vec::new());
        lines.extend(wrapped(
            &default_title(&card.value),
            (w - 4) as usize,
            look.bold(PRIMARY),
        ));
        let offset = lines.len();
        let built = build(app, look, &card.value, (w - 4) as usize);
        lines.extend(built.lines);
        rows = built.rows;
        for row in &mut rows {
            row.line += offset;
        }
    }
    let h = (lines.len() as u16 + 9).clamp(11, max_h);
    let r = Rect::new(
        header
            .right()
            .min(area.right())
            .saturating_sub(w)
            .max(area.x),
        header.bottom(),
        w,
        h,
    )
    .intersection(area);
    buf.set_style(r, look.st(PRIMARY));
    for y in r.y..r.bottom() {
        put(
            buf,
            r.x,
            y,
            &" ".repeat(r.width as usize),
            look.st(PRIMARY),
            r.width,
        );
    }
    hits.add(r, Target::Swallow);
    put(buf, r.x + 2, r.y + 1, "Manager", look.bold(PRIMARY), w - 4);
    let inner = Rect::new(r.x + 2, r.y + 2, w - 4, h - 9);
    let max = lines.len().saturating_sub(inner.height as usize);
    m.details_max.set(max);
    let scroll = m.details_scroll.min(max);
    hits.add(inner, Target::ManagerDetails);
    for (i, line) in lines
        .iter()
        .skip(scroll)
        .take(inner.height as usize)
        .enumerate()
    {
        put_line(buf, inner.x, inner.y + i as u16, line, inner.width);
    }
    for row in rows {
        if row.line >= scroll && row.line < scroll + inner.height as usize {
            hits.add(
                Rect::new(
                    inner.x + row.x as u16,
                    inner.y + (row.line - scroll) as u16,
                    row.w.min(inner.width as usize) as u16,
                    row.count.min(1) as u16,
                ),
                Target::ManagerRow(row.n),
            );
        }
    }
    let input = Rect::new(inner.x, r.bottom() - 7, inner.width, 3);
    let input_style = look.t.style(PRIMARY, PANEL);
    for y in input.y..input.bottom() {
        put(
            buf,
            input.x,
            y,
            &" ".repeat(input.width as usize),
            input_style,
            input.width,
        );
    }
    let text = m.field.as_ref().map(|f| f.text()).unwrap_or_default();
    put(
        buf,
        input.x + 1,
        input.y + 1,
        if text.is_empty() { PLACEHOLDER } else { &text },
        look.t
            .style(if text.is_empty() { SECONDARY } else { PRIMARY }, PANEL),
        input.width.saturating_sub(2),
    );
    hits.add(input, Target::ManagerInput);
    if m.dropdown_interactive {
        m.cursor.set(Some((
            input.x + 1 + width(&text).min(input.width.saturating_sub(3) as usize) as u16,
            input.y + 1,
        )));
    }
    let footer = Rect::new(inner.x, r.bottom() - 3, inner.width, 1);
    // Two voice buttons, each named by its action: Connect / Disconnect and Mute / Unmute.
    let voice = Rect::new(footer.x, footer.y, 12.min(footer.width), 1);
    put(
        buf,
        voice.x,
        voice.y,
        if m.voice_connected() {
            "Disconnect"
        } else {
            "Connect"
        },
        look.bold(PRIMARY),
        voice.width,
    );
    hits.add(voice, Target::ManagerVoice);
    let mute = Rect::new(
        voice.right(),
        footer.y,
        8.min(footer.right().saturating_sub(voice.right())),
        1,
    );
    put(
        buf,
        mute.x,
        mute.y,
        if m.mic_muted { "Unmute" } else { "Mute" },
        if m.live_call {
            look.bold(PRIMARY)
        } else {
            look.t.style(SECONDARY, PANEL)
        },
        mute.width,
    );
    if m.live_call {
        hits.add(mute, Target::ManagerMute);
    }
    let button = Rect::new(
        footer.right().saturating_sub(20).max(mute.right()),
        footer.y,
        20.min(footer.width.saturating_sub(voice.width + mute.width)),
        1,
    );
    put(
        buf,
        button.x,
        button.y,
        "Open Manager session",
        look.bold(PRIMARY),
        button.width,
    );
    hits.add(button, Target::ManagerDebugSession);
    // View all sessions sits right under Open Manager session.
    let all = Rect::new(
        footer.right().saturating_sub(17).max(footer.x),
        footer.y + 1,
        17.min(footer.width),
        1,
    );
    put(
        buf,
        all.x,
        all.y,
        "View all sessions",
        look.bold(PRIMARY),
        all.width,
    );
    hits.add(all, Target::ManagerAllSessions);
}

fn fill(look: &Look, buf: &mut Buffer, r: Rect) -> Vec<Color> {
    let base = look.st(PRIMARY);
    let mut under = Vec::with_capacity(usize::from(r.width) * usize::from(r.height));
    for y in r.y..r.bottom() {
        for x in r.x..r.right() {
            let cell = &mut buf[(x, y)];
            under.push(cell.bg);
            cell.reset();
            cell.set_style(base);
        }
    }
    under
}

/// 80% of the raised surface over the colours `fill` remembered, in true colour.
/// Other tiers keep the solid surface.
fn finish(look: &Look, buf: &mut Buffer, r: Rect, under: &[Color], opacity: f32) {
    let Some(raised) = look.t.color(RAISED).filter(|_| look.blended()) else {
        return;
    };
    let mut at = 0;
    for y in r.y..r.bottom() {
        for x in r.x..r.right() {
            let cell = &mut buf[(x, y)];
            if cell.bg == raised {
                cell.bg = blend(under[at], raised, opacity);
            }
            at += 1;
        }
    }
}

// ---- the card ---------------------------------------------------------------------------------

/// A pickable row: its first line, how many lines, its number, and the cells it spans.
struct RowHit {
    line: usize,
    count: usize,
    n: usize,
    x: usize,
    w: usize,
}

struct Built {
    lines: Vec<Line>,
    rows: Vec<RowHit>,
}

fn glyph(app: &App, look: &Look, kind: RowKind) -> Span<'static> {
    let t = look.t;
    let (g, tok) = match kind {
        RowKind::Needs => t.attention("waiting"),
        RowKind::Failed => t.attention("error"),
        RowKind::Running => {
            let (g, _, tok) = t.status("running");
            (g, tok)
        }
        RowKind::Done => {
            let (g, _, tok) = t.status("done");
            (g, tok)
        }
        RowKind::Idle => (if t.opts.ascii { "." } else { "\u{b7}" }, MUTED),
    };
    let _ = app;
    Span::styled(g.to_owned(), look.st(tok))
}

fn default_title(card: &Value) -> String {
    if let Some(title) = card["title"].as_str().filter(|t| !t.is_empty()) {
        return title.to_owned();
    }
    match card["type"].as_str().unwrap_or("") {
        "board" => card["project"]
            .as_str()
            .map_or("Sessions".to_owned(), |project| {
                format!("Sessions in {project}")
            }),
        "sessions" => "Matching sessions".to_owned(),
        "approval" => "Approval".to_owned(),
        "question" => "Question".to_owned(),
        "diagram" => "Diagram".to_owned(),
        "excerpt" => "Excerpt".to_owned(),
        "note" => "Note".to_owned(),
        other => other.to_owned(),
    }
}

fn clipped_line(look: &Look) -> Line {
    plain(&format!("{} cut", look.ell()), look.st(MUTED))
}

/// A markdown body as lines of `w` cells. Rows that would be images are left out.
fn markdown_lines(look: &Look, text: &str, w: usize, tint: Option<&str>) -> Vec<Line> {
    let palette = markdown::Palette::from_theme(look.t);
    let base = look.st(PRIMARY);
    let mut out: Vec<Line> = Vec::new();
    for row in markdown::lines(text, &palette, w) {
        if row.blank {
            out.push(Vec::new());
            continue;
        }
        if row.image.is_some() {
            continue;
        }
        let prefix_w: usize = row.prefix.iter().map(|s| width(&s.content)).sum();
        for (i, part) in wrap_spans(&row.spans, w.saturating_sub(prefix_w).max(1))
            .into_iter()
            .enumerate()
        {
            let mut line: Line = if i == 0 {
                row.prefix.clone()
            } else {
                vec![Span::raw(" ".repeat(prefix_w))]
            };
            line.extend(part);
            out.push(line);
        }
    }
    // Spans from the renderer carry their own colours; give the rest the card's.
    for line in &mut out {
        for span in line.iter_mut() {
            let mut style = base.patch(span.style);
            if let Some(tint) = tint {
                if span.style.fg.is_none() || span.style.fg == look.t.color(PRIMARY) {
                    style = style.patch(look.st(tint));
                }
            }
            if span.style.bg.is_none() {
                style.bg = base.bg;
            }
            span.style = style;
        }
    }
    out
}

fn build(app: &App, look: &Look, card: &Value, w: usize) -> Built {
    let mut lines: Vec<Line> = Vec::new();
    let mut rows: Vec<RowHit> = Vec::new();
    let t = look.t;
    let ell = look.ell().to_owned();
    match card["type"].as_str().unwrap_or("") {
        "board" => {
            let all = app.card_rows(card);
            let columns = [
                ("needs_you", "Needs you"),
                ("running", "Running"),
                ("finished", "Finished"),
            ];
            let buckets: Vec<(&str, Vec<&RowView>, u64)> = columns
                .iter()
                .enumerate()
                .map(|(index, (key, label))| {
                    (
                        *label,
                        all.iter().filter(|r| r.column == index).collect::<Vec<_>>(),
                        card["more"][key].as_u64().unwrap_or(0),
                    )
                })
                .collect();
            if w >= 60 {
                let gap = 2usize;
                let cw = (w - gap * 2) / 3;
                let tallest = buckets
                    .iter()
                    .map(|(_, rows, more)| 1 + rows.len().max(1) * 2 + usize::from(*more > 0))
                    .max()
                    .unwrap_or(1);
                let base = lines.len();
                for _ in 0..tallest {
                    lines.push(Vec::new());
                }
                for (c, (label, bucket, more)) in buckets.iter().enumerate() {
                    let x = c * (cw + gap);
                    let put_at = |lines: &mut Vec<Line>, row: usize, text: String, style: Style| {
                        let line = &mut lines[base + row];
                        let have = line_width(line);
                        if have < x {
                            line.push(Span::raw(" ".repeat(x - have)));
                        }
                        line.push(Span::styled(text, style));
                    };
                    put_at(
                        &mut lines,
                        0,
                        truncate(label, cw, &ell),
                        look.bold(SECONDARY),
                    );
                    if bucket.is_empty() {
                        put_at(&mut lines, 1, "none".to_owned(), look.st(MUTED));
                    }
                    let mut at = 1;
                    for r in bucket {
                        let head = format!("{} {}", r.n, r.handle);
                        let head_style = if r.kind == RowKind::Needs {
                            look.bold(PRIMARY)
                        } else {
                            look.st(PRIMARY)
                        };
                        let g = glyph(app, look, r.kind);
                        let head_w = cw.saturating_sub(2);
                        let line = &mut lines[base + at];
                        let have = line_width(line);
                        if have < x {
                            line.push(Span::raw(" ".repeat(x - have)));
                        }
                        let shown = truncate(&head, head_w, &ell);
                        let pad = head_w.saturating_sub(width(&shown));
                        line.push(Span::styled(shown, head_style));
                        line.push(Span::raw(" ".repeat(pad + 1)));
                        line.push(g);
                        put_at(
                            &mut lines,
                            at + 1,
                            format!("  {}", truncate(&r.title, cw.saturating_sub(2), &ell)),
                            look.st(MUTED),
                        );
                        rows.push(RowHit {
                            line: base + at,
                            count: 2,
                            n: r.n,
                            x,
                            w: cw,
                        });
                        at += 2;
                    }
                    if *more > 0 {
                        put_at(&mut lines, at, format!("+{more} more"), look.st(MUTED));
                    }
                }
            } else {
                for (i, (label, bucket, more)) in buckets.iter().enumerate() {
                    if i > 0 {
                        lines.push(Vec::new());
                    }
                    lines.push(plain(label, look.bold(SECONDARY)));
                    if bucket.is_empty() {
                        lines.push(plain("none", look.st(MUTED)));
                    }
                    for r in bucket {
                        let head = format!("{} {}", r.n, r.handle);
                        let room = w.saturating_sub(width(&head) + 4);
                        let mut line = vec![
                            Span::styled(head, look.st(PRIMARY)),
                            Span::raw("  "),
                            Span::styled(truncate(&r.title, room, &ell), look.st(MUTED)),
                        ];
                        let have = line_width(&line);
                        if have + 2 <= w {
                            line.push(Span::raw(" ".repeat(w - have - 1)));
                            line.push(glyph(app, look, r.kind));
                        }
                        rows.push(RowHit {
                            line: lines.len(),
                            count: 1,
                            n: r.n,
                            x: 0,
                            w,
                        });
                        lines.push(line);
                    }
                    if *more > 0 {
                        lines.push(plain(&format!("+{more} more"), look.st(MUTED)));
                    }
                }
            }
        }
        "sessions" => {
            for r in app.card_rows(card) {
                let first = lines.len();
                let head = format!("{} {}", r.n, r.handle);
                let state = r.state.to_string();
                let mut line = vec![Span::styled(head.clone(), look.bold(PRIMARY))];
                if !r.project.is_empty() {
                    line.push(Span::styled(format!("  {}", r.project), look.st(MUTED)));
                }
                let have = line_width(&line);
                let right = width(&state) + 2;
                if have + right < w {
                    line.push(Span::raw(" ".repeat(w - have - right)));
                    line.push(glyph(app, look, r.kind));
                    line.push(Span::styled(format!(" {state}"), look.st(MUTED)));
                }
                lines.push(line);
                lines.push(plain(&truncate(&r.title, w, &ell), look.st(SECONDARY)));
                if !r.why.is_empty() {
                    lines.push(plain(&truncate(&r.why, w, &ell), look.st(MUTED)));
                }
                rows.push(RowHit {
                    line: first,
                    count: lines.len() - first,
                    n: r.n,
                    x: 0,
                    w,
                });
            }
            let more = card["more"].as_u64().unwrap_or(0);
            if more > 0 {
                lines.push(plain(&format!("+{more} more"), look.st(MUTED)));
            }
        }
        "approval" => {
            let handle = card["handle"].as_str().unwrap_or("");
            lines.push(vec![
                Span::styled(handle.to_owned(), look.bold(PRIMARY)),
                Span::raw(" "),
                Span::styled(
                    t.attention("waiting").0.to_owned(),
                    look.st(t.attention("waiting").1),
                ),
            ]);
            if let Some(summary) = card["summary"].as_str().filter(|s| !s.is_empty()) {
                lines.extend(wrapped(summary, w, look.st(SECONDARY)));
            }
            lines.push(Vec::new());
            let code = t.style(PRIMARY, PANEL);
            let detail = card["detail"].as_str().unwrap_or("");
            let mut body: Vec<Line> = detail
                .lines()
                .flat_map(|l| {
                    wrap_spans(
                        &[Span::styled(l.replace('\t', "  "), code)],
                        w.saturating_sub(2).max(1),
                    )
                })
                .collect();
            let local_cut = body.len() > 10;
            body.truncate(10);
            for line in body {
                let pad = w.saturating_sub(line_width(&line) + 2);
                let mut row: Line = vec![Span::styled(" ".to_owned(), code)];
                row.extend(line);
                row.push(Span::styled(" ".repeat(pad + 1), code));
                lines.push(row);
            }
            if card["clipped"].as_bool() == Some(true) || local_cut {
                lines.push(clipped_line(look));
            }
            lines.push(Vec::new());
            lines.push(plain("Say yes or no.", look.st(MUTED)));
        }
        "question" => {
            let handle = card["handle"].as_str().unwrap_or("");
            lines.push(vec![
                Span::styled(handle.to_owned(), look.bold(PRIMARY)),
                Span::raw(" "),
                Span::styled(
                    t.attention("waiting").0.to_owned(),
                    look.st(t.attention("waiting").1),
                ),
            ]);
            lines.extend(wrapped(
                card["question"].as_str().unwrap_or(""),
                w,
                look.st(PRIMARY),
            ));
            lines.push(Vec::new());
            for option in card["options"].as_array().into_iter().flatten() {
                let text = option.as_str().unwrap_or("");
                for (i, part) in wrapped(text, w.saturating_sub(2), look.st(SECONDARY))
                    .into_iter()
                    .enumerate()
                {
                    let mut line = vec![Span::styled(
                        if i == 0 { "\u{2022} " } else { "  " }.to_owned(),
                        look.st(MUTED),
                    )];
                    line.extend(part);
                    lines.push(line);
                }
            }
            lines.push(Vec::new());
            lines.push(plain("Say your answer.", look.st(MUTED)));
        }
        "diagram" => {
            let source = card["source"].as_str().unwrap_or("");
            let palette = markdown::Palette::from_theme(t);
            match markdown::mermaid_cached(source, &palette, w) {
                Some(art) => {
                    let base = look.st(PRIMARY);
                    for line in art.iter() {
                        lines.push(
                            line.spans
                                .iter()
                                .map(|s| {
                                    let mut style = base.patch(s.style);
                                    style.bg = base.bg;
                                    Span::styled(s.content.to_string(), style)
                                })
                                .collect(),
                        );
                    }
                }
                None => {
                    // The renderer rejected it: the source, in a code block, as the timeline does.
                    let fenced = format!("```\n{source}\n```");
                    lines.extend(markdown_lines(look, &fenced, w, None));
                }
            }
            if card["clipped"].as_bool() == Some(true) {
                lines.push(clipped_line(look));
            }
        }
        "excerpt" => {
            let handle = card["handle"].as_str().unwrap_or("a session");
            lines.push(vec![
                Span::styled("from ", look.st(MUTED)),
                Span::styled(handle.to_owned(), look.bold(SECONDARY)),
            ]);
            let rail = t.structure("rail").to_owned();
            for line in markdown_lines(
                look,
                card["markdown"].as_str().unwrap_or(""),
                w.saturating_sub(2),
                Some(SECONDARY),
            ) {
                let mut row = vec![Span::styled(format!("{rail} "), look.st(MUTED))];
                row.extend(line);
                lines.push(row);
            }
            if card["clipped"].as_bool() == Some(true) {
                lines.push(vec![
                    Span::styled(format!("{rail} "), look.st(MUTED)),
                    Span::styled(format!("{} cut", look.ell()), look.st(MUTED)),
                ]);
            }
        }
        "consent" => {
            lines.extend(wrapped(
                card["notice"].as_str().unwrap_or(""),
                w,
                look.st(PRIMARY),
            ));
        }
        "note" => {
            lines.extend(markdown_lines(
                look,
                card["markdown"].as_str().unwrap_or(""),
                w,
                None,
            ));
            if card["clipped"].as_bool() == Some(true) {
                lines.push(clipped_line(look));
            }
        }
        _ => {}
    }
    // Trailing blank lines make no sense in a panel.
    while lines.last().is_some_and(Vec::is_empty) {
        lines.pop();
    }
    Built { lines, rows }
}

/// `1-6 open · space talk · alt+shift+d dismiss`: only the hints that apply, in this order.
fn hints(look: &Look, max_n: usize, focused: bool, consent: bool, dismiss: &str) -> Option<Line> {
    if !focused {
        return None;
    }
    let mut parts: Vec<(String, &str)> = Vec::new();
    if consent {
        parts.push(("enter".to_owned(), "accept"));
        parts.push(("esc".to_owned(), "cancel"));
        return Some(join_hints(look, parts));
    }
    if max_n > 0 {
        let keys = if max_n == 1 {
            "1".to_owned()
        } else {
            format!("1-{}", max_n.min(9))
        };
        parts.push((keys, "open"));
    }
    parts.push(("space".to_owned(), "talk"));
    parts.push((dismiss.to_owned(), "dismiss"));
    Some(join_hints(look, parts))
}

fn join_hints(look: &Look, parts: Vec<(String, &str)>) -> Line {
    let mut line: Line = Vec::new();
    for (i, (key, label)) in parts.into_iter().enumerate() {
        if i > 0 {
            line.push(Span::styled(look.sep(), look.st(MUTED)));
        }
        line.push(Span::styled(key, look.bold(PRIMARY)));
        line.push(Span::styled(format!(" {label}"), look.st(MUTED)));
    }
    line
}

#[allow(clippy::too_many_arguments)]
fn draw_card(
    app: &App,
    look: &Look,
    buf: &mut Buffer,
    area: Rect,
    bounds: Rect,
    top: u16,
    card: &crate::manager::CardState,
    enter: f32,
    hits: &mut HitMap,
    below: bool,
) {
    let value = &card.value;
    let ty = value["type"].as_str().unwrap_or("");
    let preferred: u16 = match ty {
        "board" => 96,
        "diagram" => 92,
        "sessions" | "excerpt" | "approval" => 88,
        _ => 72,
    };
    // Wider than the centre column when it must be: a wrapped card reads worse than an overlapped sidebar.
    let avail_w = area.width.saturating_sub(4);
    let panel_w = preferred.min(avail_w).max(24.min(area.width));
    let inner_w = panel_w.saturating_sub(6) as usize;
    let built = build(app, look, value, inner_w.max(8));
    let dismiss = app
        .manifest
        .command("manager.card_dismiss")
        .and_then(|c| c.tui_key())
        .unwrap_or("alt+shift+d")
        .to_owned();
    let hint = hints(
        look,
        app.card_max_n(),
        card.focused,
        ty == "consent",
        &dismiss,
    );
    // Padding: 1 row top and bottom, 3 cells left and right. A quiet title, a gap, the body, a gap, the hints.
    let chrome = 2 + 2 + if hint.is_some() { 2 } else { 0 };
    let room = if below {
        area.bottom().saturating_sub(top + 1)
    } else {
        top.saturating_sub(area.y + 1)
    }
    .min(area.height * 7 / 10) as usize;
    let max_body = room.saturating_sub(chrome).max(1);
    let mut body = built.lines.clone();
    let cut = body.len() > max_body;
    if cut {
        body.truncate(max_body.saturating_sub(1).max(1));
        body.push(plain(look.ell(), look.st(MUTED)));
    }
    let height = (body.len() + chrome) as u16;
    // Rises a few cells as it fades in.
    let lift = ((1.0 - enter) * 2.0).round() as u16;
    let y = if below {
        top
    } else {
        top.saturating_sub(1)
            .saturating_sub(height)
            .saturating_add(lift)
            .max(area.y)
    };
    let x = (bounds.x + bounds.width / 2)
        .saturating_sub(panel_w / 2)
        .max(area.x);
    let x = x.min(area.right().saturating_sub(panel_w));
    let r = Rect::new(x, y, panel_w, height).intersection(area);
    if r.height < 3 || r.width < 12 {
        return;
    }
    // Remember what is underneath so the surface can be blended over it.
    let under = fill(look, buf, r);
    if look.t.mono() {
        let set = look.t.border_set();
        let st = look.st(MUTED);
        for xx in r.x + 1..r.right().saturating_sub(1) {
            put(buf, xx, r.y, set.horizontal_top, st, 1);
            put(buf, xx, r.bottom() - 1, set.horizontal_bottom, st, 1);
        }
        for yy in r.y + 1..r.bottom().saturating_sub(1) {
            put(buf, r.x, yy, set.vertical_left, st, 1);
            put(buf, r.right() - 1, yy, set.vertical_right, st, 1);
        }
        put(buf, r.x, r.y, set.top_left, st, 1);
        put(buf, r.right() - 1, r.y, set.top_right, st, 1);
        put(buf, r.x, r.bottom() - 1, set.bottom_left, st, 1);
        put(buf, r.right() - 1, r.bottom() - 1, set.bottom_right, st, 1);
    }
    let ix = r.x + 3;
    let iw = r.width.saturating_sub(6);
    let mut row = r.y + 1;
    put(
        buf,
        ix,
        row,
        &truncate(&default_title(value), iw as usize, look.ell()),
        look.st(MUTED),
        iw,
    );
    row += 2;
    let body_top = row;
    for (i, line) in body.iter().enumerate() {
        if row >= r.bottom().saturating_sub(1) {
            break;
        }
        // A code band runs the whole width of the panel body.
        put_line(buf, ix, row, line, iw);
        let _ = i;
        row += 1;
    }
    if let Some(hint) = &hint {
        put_line(buf, ix, r.bottom().saturating_sub(2), hint, iw);
    }
    finish(look, buf, r, &under, PANEL_OPACITY);
    // The card is a surface: clicks stop here. A focused card's rows can be picked.
    if card.focused {
        hits.add(r, Target::Swallow);
        for hit in &built.rows {
            let at = body_top + hit.line as u16;
            if at + hit.count as u16 <= r.bottom().saturating_sub(2) {
                hits.add(
                    Rect::new(
                        ix + hit.x as u16,
                        at,
                        (hit.w as u16).min(iw),
                        hit.count as u16,
                    ),
                    Target::ManagerRow(hit.n),
                );
            }
        }
    } else {
        hits.add(r, Target::ManagerCard);
    }
    // Fade in: the words come up out of the surface.
    if enter < 1.0 && look.blended() {
        for yy in r.y..r.bottom() {
            for xx in r.x..r.right() {
                let cell = &mut buf[(xx, yy)];
                cell.fg = blend(cell.bg, cell.fg, enter);
            }
        }
    }
}

/// Braille dot bits, [row][column].
const DOT_BITS: [[u8; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];
const SIDEBAR_BG: &str = "surface.sidebar";

fn rgb(theme: &Theme, token: &str) -> Option<[f32; 3]> {
    match theme.color(token)? {
        Color::Rgb(r, g, b) => Some([f32::from(r), f32::from(g), f32::from(b)]),
        _ => None,
    }
}

fn mix_rgb(a: [f32; 3], b: [f32; 3], k: f32) -> [f32; 3] {
    let k = k.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * k,
        a[1] + (b[1] - a[1]) * k,
        a[2] + (b[2] - a[2]) * k,
    ]
}

fn color_of(c: [f32; 3]) -> Color {
    Color::Rgb(
        c[0].round().clamp(0.0, 255.0) as u8,
        c[1].round().clamp(0.0, 255.0) as u8,
        c[2].round().clamp(0.0, 255.0) as u8,
    )
}

/// A dot colour blended toward the header background by `alpha`; falls back to
/// the role token's style on tiers without true colour.
fn dot_style(theme: &Theme, token: &str, alpha: f32) -> Style {
    let base = theme.style(token, SIDEBAR_BG);
    if theme.opts.tier == Tier::TrueColor {
        if let (Some(fg), Some(bg)) = (rgb(theme, token), rgb(theme, SIDEBAR_BG)) {
            return base.fg(color_of(mix_rgb(bg, fg, alpha)));
        }
    }
    if alpha < 0.45 {
        base.add_modifier(Modifier::DIM)
    } else {
        base
    }
}

/// A lit waveform dot: blue for the user, violet for the Manager, cross-faded by `mix`.
fn wave_style(theme: &Theme, mix: f32, alpha: f32) -> Style {
    if theme.opts.tier == Tier::TrueColor {
        if let (Some(user), Some(manager), Some(bg)) = (
            rgb(theme, "agent.blue"),
            rgb(theme, "agent.violet"),
            rgb(theme, SIDEBAR_BG),
        ) {
            let speaker = mix_rgb(user, manager, mix);
            return theme
                .style("agent.blue", SIDEBAR_BG)
                .fg(color_of(mix_rgb(bg, speaker, alpha)));
        }
    }
    let token = if mix < 0.5 {
        "agent.blue"
    } else {
        "agent.violet"
    };
    let base = theme.style(token, SIDEBAR_BG);
    if alpha < 0.8 {
        base.add_modifier(Modifier::DIM)
    } else {
        base
    }
}

#[derive(Clone, Copy)]
struct DotCell {
    symbol: char,
    style: Style,
}

fn full_cells(width: u16, style: Style, ascii: bool) -> Vec<DotCell> {
    let symbol = if ascii { '.' } else { '\u{28ff}' };
    vec![DotCell { symbol, style }; usize::from(width)]
}

fn fade_style(theme: &Theme, style: Style, factor: f32) -> Style {
    let factor = factor.clamp(0.0, 1.0);
    if theme.opts.tier == Tier::TrueColor {
        if let (Some(fg), Some(bg)) = (style.fg.and_then(color_rgb), rgb(theme, SIDEBAR_BG)) {
            return style.fg(color_of(mix_rgb(bg, fg, factor)));
        }
    }
    if factor < 0.5 {
        style.add_modifier(Modifier::DIM)
    } else {
        style
    }
}

fn color_rgb(c: Color) -> Option<[f32; 3]> {
    match c {
        Color::Rgb(r, g, b) => Some([f32::from(r), f32::from(g), f32::from(b)]),
        _ => None,
    }
}

fn blend_styles(theme: &Theme, a: Style, b: Style, mix: f32) -> Style {
    let base = if mix < 0.5 { a } else { b };
    if theme.opts.tier == Tier::TrueColor {
        if let (Some(ca), Some(cb)) = (a.fg.and_then(color_rgb), b.fg.and_then(color_rgb)) {
            return base.fg(color_of(mix_rgb(ca, cb, mix)));
        }
    }
    base
}

fn speaking_cells(
    theme: &Theme,
    level: f32,
    mix: f32,
    t: f32,
    width: u16,
    ascii: bool,
    collapse: f32,
    fade: f32,
) -> Vec<DotCell> {
    let unlit = dot_style(theme, "text.muted", 0.20);
    let mut out = Vec::with_capacity(usize::from(width));
    for index in 0..usize::from(width) {
        let (bits, outer) = waveform_bits_scaled(t, level, index, width, collapse);
        let cell = if ascii {
            if bits != 0 {
                DotCell {
                    symbol: '*',
                    style: wave_style(theme, mix, 1.0 * fade),
                }
            } else {
                DotCell {
                    symbol: '.',
                    style: unlit,
                }
            }
        } else if bits == 0 {
            DotCell {
                symbol: '\u{28ff}',
                style: unlit,
            }
        } else {
            let symbol = char::from_u32(0x2800 + u32::from(bits)).unwrap_or(' ');
            let alpha = if outer { 0.68 } else { 1.0 };
            DotCell {
                symbol,
                style: wave_style(theme, mix, alpha * fade),
            }
        };
        out.push(cell);
    }
    out
}

fn thinking_cells(theme: &Theme, t: f32, width: u16, ascii: bool, fade: f32) -> Vec<DotCell> {
    let unlit = dot_style(theme, "text.muted", 0.20);
    let cols = f32::from(width) * 2.0;
    let segment = 10.0_f32.min(cols * 0.75);
    let half = segment / 2.0;
    let phase = (t / 1.4).rem_euclid(2.0);
    let p = if phase < 1.0 { phase } else { 2.0 - phase };
    let eased = p * p * (3.0 - 2.0 * p);
    let centre = half + eased * (cols - segment).max(0.0);
    let soft = 2.0_f32;
    let mut out = Vec::with_capacity(usize::from(width));
    for index in 0..usize::from(width) {
        let mut bits = 0u8;
        let mut brightness = 0.0_f32;
        for col in 0..2 {
            let dx = (index * 2 + col) as f32 + 0.5;
            let ad = (dx - centre).abs();
            let b = if ad <= half {
                1.0
            } else if ad <= half + soft {
                0.55 * ((half + soft - ad) / soft)
            } else {
                0.0
            };
            if b > 0.04 {
                brightness = brightness.max(b);
                bits |= if col == 0 { 0x02 | 0x04 } else { 0x10 | 0x20 };
            }
        }
        let cell = if bits == 0 {
            DotCell {
                symbol: if ascii { '.' } else { '\u{28ff}' },
                style: unlit,
            }
        } else {
            let alpha = (0.22 + 0.68 * brightness) * fade;
            DotCell {
                symbol: if ascii {
                    '*'
                } else {
                    char::from_u32(0x2800 + u32::from(bits)).unwrap_or(' ')
                },
                style: wave_style(theme, 1.0, alpha),
            }
        };
        out.push(cell);
    }
    out
}

/// The barge-in Interrupt transition: the violet waveform collapses to the centre
/// row while a blue burst ripples outward from the centre to both edges.
fn interrupt_cells(
    theme: &Theme,
    level: f32,
    wave_t: f32,
    t: f32,
    width: u16,
    ascii: bool,
) -> Vec<DotCell> {
    let progress = (t / crate::manager::HEADER_INTERRUPT.as_secs_f32()).clamp(0.0, 1.0);
    let collapse = (1.0 - progress * 1.25).clamp(0.0, 1.0);
    let violet = speaking_cells(theme, level, 1.0, wave_t, width, ascii, collapse, 1.0);
    let w = f32::from(width);
    let mid = (w - 1.0) / 2.0;
    let max_dist = mid + 0.5;
    let radius = progress * max_dist;
    let ring_fade = (1.0 - 0.65 * progress).clamp(0.0, 1.0);
    let mut out = Vec::with_capacity(usize::from(width));
    for (index, cell) in violet.into_iter().enumerate() {
        let dist = (index as f32 - mid).abs();
        let d = (dist - radius) / 1.15;
        let ring = (-(d * d)).exp() * ring_fade;
        if ring > 0.10 {
            let alpha = (0.25 + 0.75 * ring).clamp(0.0, 1.0);
            out.push(DotCell {
                symbol: if ascii { '*' } else { '\u{28ff}' },
                style: wave_style(theme, 0.0, alpha),
            });
        } else {
            out.push(cell);
        }
    }
    out
}

fn starting_cells(theme: &Theme, t: f32, width: u16, ascii: bool) -> Vec<DotCell> {
    let w = usize::from(width);
    let mid = ((w - 1) as f32) / 2.0;
    let max_dist = mid + 0.6;
    let progress = ((t / 0.9).rem_euclid(1.0)).clamp(0.0, 1.0);
    let radius = progress * max_dist;
    let fade = 1.0 - 0.70 * progress;
    let mut out = Vec::with_capacity(w);
    for index in 0..w {
        let dist = (index as f32 - mid).abs();
        let ring = (-((dist - radius) / 1.0).powi(2)).exp();
        let alpha = (0.20 + 0.80 * ring * fade).clamp(0.18, 1.0);
        out.push(DotCell {
            symbol: if ascii { '.' } else { '\u{28ff}' },
            style: dot_style(theme, "border.strong", alpha),
        });
    }
    out
}

fn quiet_alpha(t: f32) -> f32 {
    0.78 + 0.14 * (t * 1.6).sin()
}

fn mode_cells(
    theme: &Theme,
    mode: crate::manager::HeaderMode,
    t: f32,
    width: u16,
    ascii: bool,
    level: f32,
    mix: f32,
    wave_t: f32,
) -> Vec<DotCell> {
    use crate::manager::HeaderMode as M;
    match mode {
        M::IdleOff => full_cells(width, dot_style(theme, "text.muted", 0.20), ascii),
        M::IdleOn => full_cells(width, dot_style(theme, "text.muted", 0.42), ascii),
        M::Starting => starting_cells(theme, t, width, ascii),
        M::Listening => full_cells(
            width,
            dot_style(theme, "border.strong", quiet_alpha(t)),
            ascii,
        ),
        M::UserSpeaking | M::ManagerSpeaking => {
            speaking_cells(theme, level, mix, wave_t, width, ascii, 1.0, 1.0)
        }
        M::Thinking => thinking_cells(theme, t, width, ascii, 1.0),
        M::Interrupt => interrupt_cells(theme, level, wave_t, t, width, ascii),
        M::Ending => full_cells(width, dot_style(theme, "text.muted", 0.20), ascii),
    }
}

fn ending_cells(
    theme: &Theme,
    from: crate::manager::HeaderMode,
    t: f32,
    width: u16,
    ascii: bool,
    level: f32,
    mix: f32,
    wave_t: f32,
) -> Vec<DotCell> {
    use crate::manager::HeaderMode as M;
    let progress = (t / 0.4).clamp(0.0, 1.0);
    let fade = 1.0 - progress;
    match from {
        M::UserSpeaking | M::ManagerSpeaking => {
            speaking_cells(theme, level, mix, wave_t, width, ascii, fade, fade)
        }
        M::Thinking => thinking_cells(theme, 0.55, width, ascii, fade),
        _ => {
            let cells = mode_cells(theme, from, 0.55, width, ascii, level, mix, wave_t);
            cells
                .into_iter()
                .map(|cell| DotCell {
                    style: fade_style(theme, cell.style, fade),
                    ..cell
                })
                .collect()
        }
    }
}

/// The header Manager control: only dots, in a fixed footprint, in every state.
pub(crate) fn draw_manager_dots(app: &App, buf: &mut Buffer, rect: Rect) {
    if rect.width == 0 || rect.height == 0 {
        return;
    }
    let theme = &app.theme;
    let m = &app.ui.manager;
    let ascii = theme.opts.ascii;
    let level = m.wave_level.clamp(0.0, 1.0);
    let mix = m.wave_mix.clamp(0.0, 1.0);
    let wave_t = if theme.opts.reduced_motion || m.pin.is_some() || m.header_pin.is_some() {
        2.4
    } else {
        m.indicator.t
    };
    let current = if m.header_mode == crate::manager::HeaderMode::Ending {
        ending_cells(
            theme,
            m.ending_from,
            m.header_t,
            rect.width,
            ascii,
            level,
            mix,
            wave_t,
        )
    } else {
        mode_cells(
            theme,
            m.header_mode,
            m.header_t,
            rect.width,
            ascii,
            level,
            mix,
            wave_t,
        )
    };
    let cells = if m.header_mix < 1.0 && m.header_prev != m.header_mode {
        let prev = if m.header_prev == crate::manager::HeaderMode::Ending {
            ending_cells(
                theme,
                m.ending_from,
                m.header_prev_t,
                rect.width,
                ascii,
                level,
                mix,
                wave_t,
            )
        } else {
            mode_cells(
                theme,
                m.header_prev,
                m.header_prev_t,
                rect.width,
                ascii,
                level,
                mix,
                wave_t,
            )
        };
        current
            .into_iter()
            .zip(prev)
            .map(|(cur, old)| DotCell {
                symbol: if m.header_mix >= 0.5 {
                    cur.symbol
                } else {
                    old.symbol
                },
                style: blend_styles(theme, old.style, cur.style, m.header_mix),
            })
            .collect()
    } else {
        current
    };
    let y = rect.y;
    for (index, cell_spec) in cells.into_iter().enumerate() {
        let x = rect.x + index as u16;
        if x >= rect.right() {
            break;
        }
        let cell = &mut buf[(x, y)];
        cell.set_symbol(&cell_spec.symbol.to_string());
        cell.set_style(cell_spec.style);
    }
}

/// One braille cell's two dot columns: a symmetric waveform about the horizontal
/// centre line, from the eased live level and a travelling multi-sine envelope.
fn waveform_bits(t: f32, level: f32, index: usize, width: u16) -> (u8, bool) {
    let cols = f32::from(width) * 2.0;
    let mid = cols / 2.0;
    let level = level.clamp(0.0, 1.0);
    let mut bits = 0u8;
    let mut outer = false;
    for col in 0..2 {
        let dx = (index * 2 + col) as f32 + 0.5;
        let centre = (1.0 - 0.30 * ((dx - mid) / mid).abs().min(1.0)).max(0.0);
        let envelope =
            0.55 + 0.27 * (dx * 0.42 - t * 3.1).sin() + 0.18 * (dx * 1.07 + t * 2.3 + 1.1).sin();
        let amp = (0.10 + 0.90 * level) * envelope.clamp(0.12, 1.0) * centre;
        let reach = amp * 1.65;
        for (row, dots) in DOT_BITS.iter().enumerate() {
            let d = (row as f32 - 1.5).abs();
            if d <= reach {
                bits |= dots[col];
                if d > 1.0 {
                    outer = true;
                }
            }
        }
    }
    (bits, outer)
}

fn waveform_bits_scaled(t: f32, level: f32, index: usize, width: u16, collapse: f32) -> (u8, bool) {
    if collapse >= 1.0 {
        return waveform_bits(t, level, index, width);
    }
    let cols = f32::from(width) * 2.0;
    let mid = cols / 2.0;
    let level = level.clamp(0.0, 1.0);
    let mut bits = 0u8;
    let mut outer = false;
    for col in 0..2 {
        let dx = (index * 2 + col) as f32 + 0.5;
        let centre = (1.0 - 0.30 * ((dx - mid) / mid).abs().min(1.0)).max(0.0);
        let envelope =
            0.55 + 0.27 * (dx * 0.42 - t * 3.1).sin() + 0.18 * (dx * 1.07 + t * 2.3 + 1.1).sin();
        let amp = (0.10 + 0.90 * level) * envelope.clamp(0.12, 1.0) * centre;
        let reach = amp * 1.65 * collapse.clamp(0.0, 1.0);
        for (row, dots) in DOT_BITS.iter().enumerate() {
            let d = (row as f32 - 1.5).abs();
            if d <= reach {
                bits |= dots[col];
                if d > 1.0 {
                    outer = true;
                }
            }
        }
    }
    (bits, outer)
}

/// The Manager control's small right-click menu: Wake word on/off, Open Manager
/// panel and View all sessions.
fn draw_manager_menu(
    app: &App,
    look: &Look,
    buf: &mut Buffer,
    area: Rect,
    anchor: Rect,
    hits: &mut HitMap,
) {
    use crate::ui::ManagerMenuItem;
    let wake = if app.ui.wake { "on" } else { "off" };
    let items: [(ManagerMenuItem, &str, Option<&str>); 3] = [
        (ManagerMenuItem::WakeWord, "Wake word", Some(wake)),
        (ManagerMenuItem::OpenPanel, "Open Manager panel", None),
        (ManagerMenuItem::AllSessions, "View all sessions", None),
    ];
    let body: usize = items
        .iter()
        .map(|(_, label, state)| width(label) + state.map_or(0, |s| width(s) + 2))
        .max()
        .unwrap_or(0);
    let w = (body + 4).min(usize::from(area.width)) as u16;
    let h = 5u16.min(area.height);
    if w < 8 || h < 5 {
        return;
    }
    let x = anchor
        .right()
        .saturating_sub(w)
        .max(area.x)
        .min(area.right().saturating_sub(w));
    let y = anchor.bottom().min(area.bottom().saturating_sub(h));
    let r = Rect::new(x, y, w, h);
    let fill = look.st(PRIMARY);
    for yy in r.y..r.bottom() {
        for xx in r.x..r.right() {
            let cell = &mut buf[(xx, yy)];
            cell.reset();
            cell.set_style(fill);
        }
    }
    hits.add(r, Target::Swallow);
    for (i, (item, label, state)) in items.iter().enumerate() {
        let row = Rect::new(r.x, r.y + 1 + i as u16, r.width, 1);
        let hovered = app.mouse.is_some_and(|(mx, my)| {
            mx >= row.x && mx < row.right() && my >= row.y && my < row.bottom()
        });
        let selected = app.ui.manager.menu_index == i;
        let active = hovered || selected;
        let style = if active {
            look.t.style(PRIMARY, PANEL)
        } else {
            look.st(PRIMARY)
        };
        for xx in row.x..row.right() {
            let cell = &mut buf[(xx, row.y)];
            cell.reset();
            cell.set_style(style);
        }
        put(
            buf,
            row.x + 2,
            row.y,
            label,
            style,
            row.width.saturating_sub(2),
        );
        if let Some(state) = state {
            let sw = width(state) as u16;
            put(
                buf,
                row.right().saturating_sub(sw + 2),
                row.y,
                state,
                look.t
                    .style(SECONDARY, if hovered { PANEL } else { RAISED }),
                sw,
            );
        }
        hits.add(row, Target::ManagerMenuItem(*item));
    }
}

/// The live voice is on: hovering the indicator offers to stop the voice, not the call.
fn draw_stop_label(buf: &mut Buffer, strip: Rect, theme: &Theme) {
    let width = 6.min(strip.width);
    if width < 4 {
        return;
    }
    let x = strip.x + (strip.width - width) / 2;
    let style = theme.style(PRIMARY, RAISED);
    for xx in x..x + width {
        let cell = &mut buf[(xx, strip.y)];
        cell.set_symbol(" ");
        cell.set_style(style);
        cell.modifier = Modifier::empty();
    }
    put(buf, x + 1, strip.y, "Stop", style, width - 1);
}
