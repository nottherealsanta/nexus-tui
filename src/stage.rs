//! Manager header indicator and card modal, painted over the finished frame.

use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use serde_json::Value;

use crate::app::App;
use crate::layout::HitMap;
use crate::manager::{CardState, RowKind, RowView};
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
/// The card modal dims everything outside it.
pub const CARD_SCRIM_PERCENT: u8 = 55;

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
    let enabled = app.manager_setting_value("manager.enabled").as_deref() == Some("on");
    let hover_word = if enabled && hovered(app, header) {
        m.hover_label()
    } else {
        None
    };
    let hover_progress = (m.hover_t / crate::manager::HOVER_SECS).clamp(0.0, 1.0);
    if !m.live() {
        if let Some(word) = hover_word {
            draw_hover_label(
                buf,
                header,
                &app.theme,
                word,
                hover_progress,
                app.theme.opts.reduced_motion,
            );
        }
        return;
    }
    let now = Instant::now();
    let t = &app.theme;
    let look = Look { t };

    if let Some(consent) = m.consent.as_ref() {
        paint::scrim_by(t, buf, area, SCRIM_PERCENT);
        hits.add(area, Target::Swallow);
        let card = CardState {
            id: String::new(),
            value: serde_json::json!({
                "type": "consent",
                "title": "Before the Manager starts",
                "notice": consent.notice,
                "provider": consent.provider,
            }),
            focused: true,
            shown: now,
            scroll: 0,
            choice: 0,
            max_scroll: std::cell::Cell::new(0),
        };
        let _ = composer;
        draw_modal(app, &look, buf, area, &card, None, hits, true);
        return;
    }
    // The header owns audio; the card modal sits above the scrim.
    let strip = Rect::new(header.x, header.y, header.width, 1).intersection(area);
    if strip.width > 0 && enabled {
        if m.call.is_some() || m.starting {
            draw_manager_dots(app, buf, strip);
            hits.add(strip, Target::ManagerIndicator);
        } else if m.indicator.visible() {
            hits.add(strip, Target::ManagerIndicator);
        }
    }
    if let Some(card) = m.card.as_ref() {
        // Everything outside the modal recedes; the header indicator stays above it.
        // The indicator is never dimmed: its cells keep their colours through the scrim.
        let keep: Vec<_> = (strip.x..strip.right())
            .flat_map(|x| (strip.y..strip.bottom()).map(move |y| (x, y)))
            .map(|(x, y)| ((x, y), buf[(x, y)].clone()))
            .collect();
        paint::scrim_by(t, buf, area, CARD_SCRIM_PERCENT);
        for ((x, y), cell) in keep {
            buf[(x, y)] = cell;
        }
        draw_modal(
            app,
            &look,
            buf,
            area,
            card,
            m.card_notice.as_deref(),
            hits,
            false,
        );
        // The header control stays above the scrim and clickable.
        if strip.width > 0 && enabled && (m.call.is_some() || m.starting) {
            hits.add(strip, Target::ManagerIndicator);
        }
    }
    // The hover word (Start or Stop) sits over the scrim, on the header control.
    if strip.width > 0 && enabled {
        if let Some(word) = hover_word {
            draw_hover_label(
                buf,
                strip,
                t,
                word,
                hover_progress,
                t.opts.reduced_motion,
            );
        }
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

fn fill(look: &Look, buf: &mut Buffer, r: Rect) {
    let base = look.st(PRIMARY);
    for y in r.y..r.bottom() {
        for x in r.x..r.right() {
            let cell = &mut buf[(x, y)];
            cell.reset();
            cell.set_style(base);
        }
    }
}

// ---- the card ---------------------------------------------------------------------------------

/// A pickable row: its first line, how many lines, its number, and the cells it spans.
/// A pickable row: its first line, how many lines, its number, and the cells it spans.
struct RowHit {
    line: usize,
    count: usize,
    n: usize,
    x: usize,
    w: usize,
}

/// A clickable choices option on its first line.
struct ChoiceHit {
    line: usize,
    index: usize,
    x: usize,
    w: usize,
}

struct Built {
    lines: Vec<Line>,
    rows: Vec<RowHit>,
    choices: Vec<ChoiceHit>,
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
        "markdown" => "Markdown".to_owned(),
        "diff" => "Diff".to_owned(),
        "choices" => "Choices".to_owned(),
        "approval" => "Approval".to_owned(),
        "question" => "Question".to_owned(),
        "diagram" => "Diagram".to_owned(),
        "excerpt" => "Excerpt".to_owned(),
        "note" => "Note".to_owned(),
        other => {
            let kind = card["kind"]
                .as_str()
                .filter(|k| !k.is_empty())
                .unwrap_or(other);
            if kind.is_empty() {
                "Card".to_owned()
            } else {
                kind.to_owned()
            }
        }
    }
}

fn clipped_line(look: &Look) -> Line {
    plain(&format!("{} cut", look.ell()), look.st(MUTED))
}

/// A markdown body as lines of `w` cells. Rows that would be images are left out.
fn markdown_lines(look: &Look, text: &str, w: usize, tint: Option<&str>) -> Vec<Line> {
    let palette = markdown::Palette::from_theme(look.t).with_images(false);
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

fn build(app: &App, look: &Look, card: &Value, w: usize, selected: usize) -> Built {
    let mut lines: Vec<Line> = Vec::new();
    let mut rows: Vec<RowHit> = Vec::new();
    let mut choices: Vec<ChoiceHit> = Vec::new();
    let t = look.t;
    let ell = look.ell().to_owned();
    match card["type"].as_str().unwrap_or("") {
        "markdown" => {
            let text = card["markdown"].as_str().unwrap_or("");
            lines.extend(markdown_lines(look, text, w, None));
            if card["clipped"].as_bool() == Some(true) {
                lines.push(clipped_line(look));
            }
        }
        "diff" => {
            let handle = card["handle"].as_str().unwrap_or("");
            let path = card["path"].as_str().unwrap_or("");
            if !handle.is_empty() || !path.is_empty() {
                let mut head: Line = Vec::new();
                if !handle.is_empty() {
                    head.push(Span::styled(handle.to_owned(), look.bold(SECONDARY)));
                }
                if !path.is_empty() {
                    if !head.is_empty() {
                        head.push(Span::styled("  ".to_owned(), look.st(MUTED)));
                    }
                    head.push(Span::styled(path.to_owned(), look.st(MUTED)));
                }
                lines.push(head);
                lines.push(Vec::new());
            }
            let body = card["diff"].as_str().unwrap_or("");
            for raw in body.lines() {
                if raw.is_empty() {
                    lines.push(Vec::new());
                    continue;
                }
                let style = if raw.starts_with("+++") || raw.starts_with("---") {
                    look.bold(MUTED)
                } else if raw.starts_with("@@") {
                    look.st(SECONDARY)
                } else if raw.starts_with('+') {
                    look.t.style("diff.add", "diff.add_bg")
                } else if raw.starts_with('-') {
                    look.t.style("diff.del", "diff.del_bg")
                } else if raw.starts_with('\\') {
                    look.st(MUTED)
                } else {
                    look.st(PRIMARY)
                };
                let band = raw.starts_with('+') || raw.starts_with('-');
                for mut line in
                    wrap_spans(&[Span::styled(raw.to_owned(), style)], w.max(1))
                {
                    if band {
                        let have = line_width(&line);
                        if have < w {
                            line.push(Span::styled(" ".repeat(w - have), style));
                        }
                    }
                    lines.push(line);
                }
            }
            if card["clipped"].as_bool() == Some(true) {
                lines.push(clipped_line(look));
            }
        }
        "choices" => {
            let prompt = card["prompt"].as_str().unwrap_or("");
            if !prompt.is_empty() {
                lines.extend(wrapped(prompt, w, look.st(PRIMARY)));
                lines.push(Vec::new());
            }
            let options = card["options"].as_array().cloned().unwrap_or_default();
            for (i, option) in options.iter().enumerate() {
                let text = option.as_str().unwrap_or("");
                let active = i == selected;
                let style = if active {
                    look.bold(PRIMARY)
                } else {
                    look.st(SECONDARY)
                };
                let marker = if active { "> " } else { "  " };
                let prefix = format!("{marker}{}. ", i + 1);
                let prefix_w = width(&prefix);
                let first = lines.len();
                for (j, part) in wrap_spans(
                    &[Span::styled(text.to_owned(), style)],
                    w.saturating_sub(prefix_w).max(1),
                )
                .into_iter()
                .enumerate()
                {
                    let mut line: Line = if j == 0 {
                        vec![Span::styled(
                            prefix.clone(),
                            if active {
                                look.bold(SECONDARY)
                            } else {
                                look.st(MUTED)
                            },
                        )]
                    } else {
                        vec![Span::raw(" ".repeat(prefix_w))]
                    };
                    line.extend(part);
                    lines.push(line);
                }
                choices.push(ChoiceHit {
                    line: first,
                    index: i,
                    x: 0,
                    w,
                });
            }
        }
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
    Built {
        lines,
        rows,
        choices,
    }
}

/// The quiet key line at the foot of the card modal.
fn hints(
    look: &Look,
    kind: &str,
    options: usize,
    max_n: usize,
    consent: bool,
) -> Option<Line> {
    let mut parts: Vec<(String, &str)> = Vec::new();
    if consent {
        parts.push(("enter".to_owned(), "accept"));
        parts.push(("esc".to_owned(), "cancel"));
        return Some(join_hints(look, parts));
    }
    if kind == "choices" && options > 0 {
        let keys = if options == 1 {
            "1".to_owned()
        } else {
            format!("1-{}", options.min(6))
        };
        parts.push((keys, "choose"));
        parts.push(("\u{2191}\u{2193} enter".to_owned(), ""));
    } else if max_n > 0 {
        let keys = if max_n == 1 {
            "1".to_owned()
        } else {
            format!("1-{}", max_n.min(9))
        };
        parts.push((keys, "open"));
        parts.push(("space".to_owned(), "talk"));
    } else {
        parts.push(("\u{2191}\u{2193}".to_owned(), "scroll"));
        parts.push(("space".to_owned(), "talk"));
    }
    parts.push(("esc".to_owned(), "dismiss"));
    Some(join_hints(look, parts))
}

fn join_hints(look: &Look, parts: Vec<(String, &str)>) -> Line {
    let mut line: Line = Vec::new();
    for (i, (key, label)) in parts.into_iter().enumerate() {
        if i > 0 {
            line.push(Span::styled(look.sep(), look.st(MUTED)));
        }
        line.push(Span::styled(key, look.bold(PRIMARY)));
        if !label.is_empty() {
            line.push(Span::styled(format!(" {label}"), look.st(MUTED)));
        }
    }
    line
}

/// The card modal: centred, opaque, with a scrollable body and a scrim behind it.
#[allow(clippy::too_many_arguments)]
fn draw_modal(
    app: &App,
    look: &Look,
    buf: &mut Buffer,
    area: Rect,
    card: &CardState,
    notice: Option<&str>,
    hits: &mut HitMap,
    consent: bool,
) {
    let value = &card.value;
    let ty = value["type"].as_str().unwrap_or("");
    let preferred: u16 = match ty {
        "board" => 96,
        "diagram" => 92,
        "sessions" | "excerpt" | "approval" => 88,
        "diff" => 88,
        "markdown" => 84,
        _ => 72,
    };
    let avail_w = area.width.saturating_sub(4);
    let panel_w = preferred.min(avail_w).max(24.min(area.width));
    let inner_w = panel_w.saturating_sub(6).max(1);
    let built = build(app, look, value, inner_w as usize, card.choice);
    let options = value["options"].as_array().map_or(0, Vec::len);
    let max_n = built.rows.iter().map(|r| r.n).max().unwrap_or(0);
    let hint = hints(look, ty, options, max_n, consent);
    // Padding: 1 row top and bottom, 3 cells left and right. A title, a gap, the body, a gap, the hints.
    let chrome: u16 = 4 + if hint.is_some() { 2 } else { 0 };
    let max_h = (area.height * 8 / 10).max(chrome + 1).min(area.height);
    let max_body = max_h.saturating_sub(chrome).max(1) as usize;
    let total = built.lines.len();
    let body_h = total.min(max_body);
    let max_scroll = total.saturating_sub(body_h);
    card.max_scroll.set(max_scroll);
    let scroll = card.scroll.min(max_scroll);
    let height = (body_h as u16 + chrome).min(area.height);
    let x = area.x + area.width.saturating_sub(panel_w) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    let r = Rect::new(x, y, panel_w, height).intersection(area);
    if r.height < 3 || r.width < 12 {
        return;
    }
    if !consent {
        hits.add(area, Target::ManagerScrim);
    }
    fill(look, buf, r);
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
    let mut title = default_title(value);
    if let Some(note) = notice.filter(|n| !n.is_empty()) {
        title = format!("{title} - {note}");
    }
    put(
        buf,
        ix,
        r.y + 1,
        &truncate(&title, iw as usize, look.ell()),
        look.bold(PRIMARY),
        iw,
    );
    let body_top = r.y + 3;
    for (i, line) in built.lines.iter().skip(scroll).take(body_h).enumerate() {
        put_line(buf, ix, body_top + i as u16, line, iw);
    }
    if let Some(hint) = &hint {
        put_line(buf, ix, r.bottom().saturating_sub(2), hint, iw);
    }
    // The modal is a surface: clicks stop here; rows and choices inside it act.
    hits.add(r, Target::ManagerCard);
    for hit in &built.rows {
        if hit.line < scroll || hit.line >= scroll + body_h {
            continue;
        }
        let at_line = hit.line - scroll;
        let visible = (body_h - at_line).min(hit.count);
        if visible == 0 {
            continue;
        }
        let cx = hit.x.min(iw as usize) as u16;
        let cw = (hit.w as u16).min(iw.saturating_sub(cx));
        if cw == 0 {
            continue;
        }
        hits.add(
            Rect::new(ix + cx, body_top + at_line as u16, cw, visible as u16),
            Target::ManagerRow(hit.n),
        );
    }
    for hit in &built.choices {
        if hit.line < scroll || hit.line >= scroll + body_h {
            continue;
        }
        let cx = hit.x.min(iw as usize) as u16;
        let cw = (hit.w as u16).min(iw.saturating_sub(cx));
        if cw == 0 {
            continue;
        }
        hits.add(
            Rect::new(ix + cx, body_top + (hit.line - scroll) as u16, cw, 1),
            Target::ManagerChoice(hit.index),
        );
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

/// An empty cell under active waves: no grey idle grid shows through.
fn empty_wave_cell(ascii: bool, style: Style) -> DotCell {
    DotCell {
        symbol: if ascii { ' ' } else { '\u{2800}' },
        style,
    }
}

/// Wake-armed dots: the theme's blue darkened into a quiet navy, brightened by the blink.
fn wake_style(theme: &Theme, strength: f32) -> Style {
    let base = theme.style("agent.blue", SIDEBAR_BG);
    if theme.opts.tier == Tier::TrueColor {
        if let Some(blue) = rgb(theme, "agent.blue") {
            let navy = [blue[0] * 0.55, blue[1] * 0.55, blue[2] * 0.55];
            let lift = 0.62 + 0.38 * strength.clamp(0.0, 1.0);
            return base.fg(color_of([
                navy[0] * lift,
                navy[1] * lift,
                navy[2] * lift,
            ]));
        }
    }
    base.add_modifier(Modifier::DIM)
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

/// Fade to zero over the outer few dot columns (about 2.5 cells) on each side.
fn edge_fade(x: f32, cols: f32) -> f32 {
    let d = x.min(cols - x);
    let k = ((d - 0.5) / 5.0).clamp(0.0, 1.0);
    k * k * (3.0 - 2.0 * k)
}

/// Deterministic hash for the wake scatter (no rand crate needed).
fn dot_hash(mut x: u32) -> u32 {
    x = x.wrapping_add(0x9e37_79b9);
    x = (x ^ (x >> 16)).wrapping_mul(0x85eb_ca6b);
    x = (x ^ (x >> 13)).wrapping_mul(0xc2b2_ae35);
    x ^ (x >> 16)
}

fn dot_rand(x: u32) -> f32 {
    (dot_hash(x) >> 8) as f32 / 16_777_216.0
}

#[derive(Clone, Copy)]
struct WorkingFrame {
    t: f32,
    handoff: f32,
}

/// A Braille cell's sub-rows taper: outer rows ~20% darker, the next ~8%.
fn row_weight(row: usize) -> f32 {
    if row == 0 || row == 3 {
        0.80
    } else {
        0.92
    }
}

/// The working field: sharp travelling green crests over breathing near-off
/// troughs, with a bright comet sweeping across. During the handoff
/// (`handoff` 0..1) energy sweeps in from the edges and turns green.
fn working_cells(
    theme: &Theme,
    t: f32,
    width: u16,
    ascii: bool,
    fade: f32,
    handoff: f32,
) -> Vec<DotCell> {
    // Troughs are near-off green dots, never the grey idle grid.
    let unlit = dot_style(theme, "agent.green", (0.18 * fade).clamp(0.0, 0.18));
    let cols = f32::from(width) * 2.0;
    let cx = cols / 2.0;
    let truecolor = theme.opts.tier == Tier::TrueColor;
    let green = rgb(theme, "agent.green");
    let blue = rgb(theme, "agent.blue");
    let bg = rgb(theme, SIDEBAR_BG);
    let breathe = 0.72 + 0.28 * (t * 1.15).sin();
    let sweep_pos = ((t * 0.27).rem_euclid(1.0)) * (cols + 12.0) - 6.0;
    let mut out = Vec::with_capacity(usize::from(width));
    for index in 0..usize::from(width) {
        let mut bits = 0u8;
        let mut best_energy = 0.0_f32;
        let mut best_turn = 1.0_f32;
        for col in 0..2 {
            for (row, row_bits) in DOT_BITS.iter().enumerate() {
                let x = (index * 2 + col) as f32 + 0.5;
                let y = row as f32 + 0.5;
                let yn = (y - 2.0) / 2.0;
                let edge = edge_fade(x, cols);
                if edge <= 0.0 {
                    continue;
                }
                let w1 = (x * 0.31 - t * 2.25 + yn * 2.6).sin();
                let w2 = (x * 0.18 + t * 1.35 + yn * 3.1 + 1.4).sin();
                let crest = (0.5 + 0.5 * w1).powf(2.4) * 0.85
                    + (0.5 + 0.5 * w2).powf(2.8) * 0.35;
                let comet = (-((x - sweep_pos) / 3.4).powi(2)).exp() * 0.95;
                let energy = ((crest.min(1.0) + comet).min(1.0) * breathe).clamp(0.0, 1.0);
                let d_edge = (x.min(cols - x) / cx).clamp(0.0, 1.0);
                let vis = if handoff >= 1.0 {
                    1.0
                } else {
                    ((handoff * 1.25 - d_edge) / 0.22).clamp(0.0, 1.0)
                };
                let turn = ((handoff * 1.3 - d_edge) / 0.3).clamp(0.0, 1.0);
                let intensity = energy * edge * row_weight(row) * vis;
                if intensity > 0.14 {
                    bits |= row_bits[col];
                    if intensity > best_energy {
                        best_energy = intensity;
                        best_turn = turn;
                    }
                }
            }
        }
        let cell = if bits == 0 {
            DotCell {
                symbol: if ascii { '.' } else { '\u{28ff}' },
                style: unlit,
            }
        } else {
            let alpha = ((0.16 + 0.84 * best_energy).min(1.0) * fade).clamp(0.0, 1.0);
            let style = if truecolor {
                if let (Some(g), Some(b), Some(bg)) = (green, blue, bg) {
                    let base = mix_rgb(b, g, best_turn);
                    theme
                        .style("agent.green", SIDEBAR_BG)
                        .fg(color_of(mix_rgb(bg, base, alpha)))
                } else {
                    dot_style(theme, "agent.green", alpha)
                }
            } else {
                dot_style(theme, "agent.green", alpha)
            };
            DotCell {
                symbol: if ascii {
                    '*'
                } else {
                    char::from_u32(0x2800 + u32::from(bits)).unwrap_or(' ')
                },
                style,
            }
        };
        out.push(cell);
    }
    out
}

/// Wake word armed (no call): sparse deterministic blinking of very dark blue
/// dots, each fading in and out over 0.6-1.2 s. Reduced motion: static scatter.
fn wake_cells(theme: &Theme, t: f32, width: u16, ascii: bool, reduced: bool) -> Vec<DotCell> {
    let unlit = dot_style(theme, "text.muted", 0.20);
    let cols = f32::from(width) * 2.0;
    let mut out = Vec::with_capacity(usize::from(width));
    for index in 0..usize::from(width) {
        let mut bits = 0u8;
        let mut best = 0.0_f32;
        for col in 0..2 {
            for (row, row_bits) in DOT_BITS.iter().enumerate() {
                let seed = (index * 2 + col) as u32 | ((row as u32) << 16);
                let x = (index * 2 + col) as f32 + 0.5;
                let edge = edge_fade(x, cols);
                if edge <= 0.02 {
                    continue;
                }
                let (active, strength) = if reduced {
                    (dot_rand(seed ^ 0x51ed_270b) < 0.04, 0.70)
                } else if dot_rand(seed ^ 0x51ed_270b) >= 0.045 {
                    (false, 0.0)
                } else {
                    let period = 0.6 + 0.6 * dot_rand(seed ^ 0x9e37_79b9);
                    let phase = dot_rand(seed ^ 0x85eb_ca6b);
                    let p = (t / period + phase).rem_euclid(1.0);
                    let env = (std::f32::consts::PI * p).sin().max(0.0);
                    let env = env * env;
                    if env > 0.06 {
                        (true, env)
                    } else {
                        (false, 0.0)
                    }
                };
                if active {
                    let lit = strength * edge;
                    if lit > 0.02 {
                        bits |= row_bits[col];
                        best = best.max(lit);
                    }
                }
            }
        }
        let cell = if bits == 0 {
            DotCell {
                symbol: if ascii { '.' } else { '\u{28ff}' },
                style: unlit,
            }
        } else {
            DotCell {
                symbol: if ascii {
                    '*'
                } else {
                    char::from_u32(0x2800 + u32::from(bits)).unwrap_or(' ')
                },
                style: wake_style(theme, best),
            }
        };
        out.push(cell);
    }
    out
}

/// Edge fade for a whole Braille cell, symmetric about the grid centre.
fn cell_edge_fade(index: usize, width: u16) -> f32 {
    let cols = f32::from(width) * 2.0;
    let x = index as f32 * 2.0 + 1.0;
    let d = x.min(cols - x);
    let k = ((d - 1.0) / 5.0).clamp(0.0, 1.0);
    k * k * (3.0 - 2.0 * k)
}

/// The header waveform: the user's blue lane and the Manager's violet lane drawn
/// together over the working field when one is there. Per dot the z-order is
/// green (bottom), violet (AI), blue (user) on top; one Braille cell carries one
/// colour, so a cell with wave dots takes the topmost lane present.
#[allow(clippy::too_many_arguments)]
fn speaking_cells(
    theme: &Theme,
    user: f32,
    mgr: f32,
    t: f32,
    width: u16,
    ascii: bool,
    fade: f32,
    working: Option<WorkingFrame>,
) -> Vec<DotCell> {
    let unlit = dot_style(theme, "text.muted", 0.20);
    let base = working.map(|w| working_cells(theme, w.t, width, ascii, 0.30 * fade, w.handoff));
    let mut out = Vec::with_capacity(usize::from(width));
    for index in 0..usize::from(width) {
        let edge = cell_edge_fade(index, width);
        let (ub, uo) = lane_bits(t, user, index, width, true);
        let (mb, mo) = lane_bits(t, mgr, index, width, false);
        let mut bits = if edge > 0.01 { ub | mb } else { 0 };
        if bits == 0 {
            if let Some(cell) = base.as_ref().map(|cells| cells[index]) {
                out.push(cell);
            } else {
                out.push(empty_wave_cell(ascii, unlit));
            }
            continue;
        }
        let blue_top = ub != 0;
        let mix = if blue_top { 0.0 } else { 1.0 };
        let alpha = if ub != 0 && mb != 0 {
            1.0
        } else if blue_top {
            if uo { 0.68 } else { 1.0 }
        } else if mo {
            0.68
        } else {
            1.0
        };
        let alpha = (alpha * edge * fade).clamp(0.0, 1.0);
        if alpha <= 0.02 {
            bits = 0;
        }
        let cell = if bits == 0 {
            if let Some(cell) = base.as_ref().map(|cells| cells[index]) {
                cell
            } else {
                empty_wave_cell(ascii, unlit)
            }
        } else {
            DotCell {
                symbol: if ascii {
                    '*'
                } else {
                    char::from_u32(0x2800 + u32::from(bits)).unwrap_or(' ')
                },
                style: wave_style(theme, mix, alpha),
            }
        };
        out.push(cell);
    }
    out
}

/// The barge-in Interrupt transition: a blue burst ripples outward from the centre
/// to both edges over the live waveform, so the Manager's voice stays visible
/// beside the user's.
#[allow(clippy::too_many_arguments)]
fn interrupt_cells(
    theme: &Theme,
    user: f32,
    mgr: f32,
    wave_t: f32,
    t: f32,
    width: u16,
    ascii: bool,
    working: Option<WorkingFrame>,
) -> Vec<DotCell> {
    let progress = (t / crate::manager::HEADER_INTERRUPT.as_secs_f32()).clamp(0.0, 1.0);
    let violet = speaking_cells(theme, user, mgr, wave_t, width, ascii, 1.0, working);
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
        let edge = cell_edge_fade(index, width);
        let alpha = ((0.20 + 0.80 * ring * fade).clamp(0.18, 1.0) * edge).clamp(0.0, 1.0);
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

#[allow(clippy::too_many_arguments)]
fn mode_cells(
    theme: &Theme,
    mode: crate::manager::HeaderMode,
    t: f32,
    width: u16,
    ascii: bool,
    user: f32,
    mgr: f32,
    wave_t: f32,
    reduced: bool,
    working: Option<WorkingFrame>,
) -> Vec<DotCell> {
    use crate::manager::HeaderMode as M;
    match mode {
        M::IdleOff => full_cells(width, dot_style(theme, "text.muted", 0.20), ascii),
        M::IdleOn => wake_cells(theme, t, width, ascii, reduced),
        M::Starting => starting_cells(theme, t, width, ascii),
        M::Listening => full_cells(
            width,
            dot_style(theme, "border.strong", quiet_alpha(t)),
            ascii,
        ),
        M::UserSpeaking | M::ManagerSpeaking => {
            speaking_cells(theme, user, mgr, wave_t, width, ascii, 1.0, working)
        }
        M::Thinking => working
            .map(|w| working_cells(theme, w.t, width, ascii, 1.0, w.handoff))
            .unwrap_or_else(|| full_cells(width, dot_style(theme, "text.muted", 0.20), ascii)),
        M::Interrupt => interrupt_cells(theme, user, mgr, wave_t, t, width, ascii, working),
        M::Ending => full_cells(width, dot_style(theme, "text.muted", 0.20), ascii),
    }
}

#[allow(clippy::too_many_arguments)]
fn ending_cells(
    theme: &Theme,
    from: crate::manager::HeaderMode,
    t: f32,
    width: u16,
    ascii: bool,
    user: f32,
    mgr: f32,
    wave_t: f32,
    reduced: bool,
    working: Option<WorkingFrame>,
) -> Vec<DotCell> {
    use crate::manager::HeaderMode as M;
    let progress = (t / 0.4).clamp(0.0, 1.0);
    let fade = 1.0 - progress;
    match from {
        M::UserSpeaking | M::ManagerSpeaking => {
            speaking_cells(theme, user, mgr, wave_t, width, ascii, fade, working)
        }
        M::Thinking => {
            if let Some(w) = working {
                working_cells(theme, w.t, width, ascii, fade, w.handoff)
            } else {
                full_cells(width, dot_style(theme, "text.muted", 0.20 * fade), ascii)
            }
        }
        _ => {
            let cells = mode_cells(
                theme, from, 0.55, width, ascii, user, mgr, wave_t, reduced, working,
            );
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
    let user = m.wave_user.clamp(0.0, 1.0);
    let mgr = m.wave_mgr.clamp(0.0, 1.0);
    let wave_t = if theme.opts.reduced_motion || m.pin.is_some() || m.header_pin.is_some() {
        2.4
    } else {
        m.indicator.t
    };
    let reduced = theme.opts.reduced_motion && m.header_time_pin.is_none();
    let working_on = m.working
        || m.phase == crate::manager::CallPhase::Thinking
        || matches!(m.header_mode, crate::manager::HeaderMode::Thinking)
        || matches!(m.header_prev, crate::manager::HeaderMode::Thinking)
        || (m.header_mode == crate::manager::HeaderMode::Ending
            && matches!(m.ending_from, crate::manager::HeaderMode::Thinking));
    let pinned = m.header_pin.is_some() || m.header_time_pin.is_some();
    let working_t = if reduced {
        1.7
    } else if pinned {
        m.header_t
    } else {
        m.working_t
    };
    let handoff = if reduced || pinned || m.working_t >= crate::manager::WORKING_HANDOFF_SECS {
        1.0
    } else {
        (m.working_t / crate::manager::WORKING_HANDOFF_SECS).clamp(0.0, 1.0)
    };
    let working = working_on.then_some(WorkingFrame {
        t: working_t,
        handoff,
    });
    let current = if m.header_mode == crate::manager::HeaderMode::Ending {
        ending_cells(
            theme,
            m.ending_from,
            m.header_t,
            rect.width,
            ascii,
            user,
            mgr,
            wave_t,
            reduced,
            working,
        )
    } else {
        mode_cells(
            theme,
            m.header_mode,
            m.header_t,
            rect.width,
            ascii,
            user,
            mgr,
            wave_t,
            reduced,
            working,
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
                user,
                mgr,
                wave_t,
                reduced,
                working,
            )
        } else {
            mode_cells(
                theme,
                m.header_prev,
                m.header_prev_t,
                rect.width,
                ascii,
                user,
                mgr,
                wave_t,
                reduced,
                working,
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

/// One lane's braille cell: two dot columns of a symmetric waveform about the
/// horizontal centre line, from the eased live level and a travelling multi-sine
/// envelope. The user's lane travels the other way. A silent lane lights nothing.
fn lane_bits(t: f32, level: f32, index: usize, width: u16, user: bool) -> (u8, bool) {
    let level = level.clamp(0.0, 1.0);
    if level <= 0.01 {
        return (0, false);
    }
    let cols = f32::from(width) * 2.0;
    let mid = cols / 2.0;
    let mut bits = 0u8;
    let mut outer = false;
    for col in 0..2 {
        let dx = (index * 2 + col) as f32 + 0.5;
        let centre = (1.0 - 0.30 * ((dx - mid) / mid).abs().min(1.0)).max(0.0);
        let (x, offset) = if user { (cols - dx, 1.7) } else { (dx, 0.0) };
        let envelope = 0.55
            + 0.27 * (x * 0.42 - t * 3.1 + offset).sin()
            + 0.18 * (x * 1.07 + t * 2.3 + 1.1 - offset).sin();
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

/// The Manager control's small right-click menu: Wake word on/off, Mute/Unmute
/// during a call, Reopen last card when one exists, Open Manager session and
/// View all sessions.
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
    let muted = if app.ui.manager.mic_muted {
        "Unmute"
    } else {
        "Mute"
    };
    let items: Vec<(ManagerMenuItem, &str, Option<&str>)> = app
        .manager_menu_items()
        .into_iter()
        .map(|item| match item {
            ManagerMenuItem::WakeWord => (item, "Wake word", Some(wake)),
            ManagerMenuItem::Mute => (item, muted, None),
            ManagerMenuItem::ReopenCard => (item, "Reopen last card", None),
            ManagerMenuItem::OpenSession => (item, "Open Manager session", None),
            ManagerMenuItem::AllSessions => (item, "View all sessions", None),
        })
        .collect();
    let body: usize = items
        .iter()
        .map(|(_, label, state)| width(label) + state.map_or(0, |s| width(s) + 2))
        .max()
        .unwrap_or(0);
    let w = (body + 4).min(usize::from(area.width)) as u16;
    let h = (items.len() + 2).min(usize::from(area.height)) as u16;
    if w < 8 || h < 3 {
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
/// The hover word ("Start" with no call, "Stop" during a call), as centred text
/// over a raised pill with a short left-to-right reveal/shimmer.
fn draw_hover_label(
    buf: &mut Buffer,
    strip: Rect,
    theme: &Theme,
    word: &str,
    progress: f32,
    reduced: bool,
) {
    let wlen = word.chars().count() as u16;
    let width = (wlen + 2).min(strip.width);
    if width <= wlen {
        return;
    }
    let x = strip.x + (strip.width - width) / 2;
    let base = theme.style(PRIMARY, RAISED);
    for xx in x..x + width {
        let cell = &mut buf[(xx, strip.y)];
        cell.set_symbol(" ");
        cell.set_style(base);
        cell.modifier = Modifier::empty();
    }
    let shimmer = if reduced {
        None
    } else {
        let p = progress.clamp(0.0, 1.0);
        Some(p * (wlen as f32 + 1.5) - 0.5)
    };
    let highlight = theme.style("text.highlight", RAISED).add_modifier(Modifier::BOLD);
    for (i, ch) in word.chars().enumerate() {
        let style = if shimmer.is_some_and(|pos| (i as f32 - pos).abs() < 0.9) {
            highlight
        } else {
            base
        };
        put(buf, x + 1 + i as u16, strip.y, &ch.to_string(), style, 1);
    }
}
