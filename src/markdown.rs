//! Markdown to styled rows (DESIGN_PLAN.md D08): bold headings (H1 underlined),
//! inline code on the panel colour, fences as a panel block with a header row
//! and inset code (no rule, no rail), quotes behind a `│`, hanging-indent
//! lists and aligned tables. HTML is literal; URLs stay visible.
use crate::theme::Theme;
use crate::{mermaid, mermaid_text};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use std::{
    cell::RefCell,
    collections::{hash_map::DefaultHasher, HashMap, HashSet},
    hash::{Hash, Hasher},
    rc::Rc,
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Theme mapping for the old Nexus Markdown renderer.
pub struct Palette {
    text: Color,
    quiet: Color,
    muted: Color,
    accent: Color,
    border: Color,
    border_strong: Color,
    blue: Color,
    success: Color,
    warning: Color,
    panel: Color,
    ascii: bool,
    mono: bool,
    /// Whether the terminal can draw the shared PNG with an image protocol.
    /// Without one, diagrams use text art or their source, never half blocks.
    images: bool,
    /// Colours for the shared PNG raster, taken from the raw theme tokens so
    /// the image is the same in every terminal colour tier.
    diagram: nexus_mermaid::svg::Theme,
    path_links: Option<PathLinks>,
}
/// Whether Core found an inline-code path candidate in the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    File,
    Dir,
    Missing,
}

type PathKey = (String, Option<String>, String);

/// App-lifetime results of `POST /api/project/{id}/files/exists`, plus the
/// batches queued while rendering. Unknown paths stay plain code until known.
#[derive(Default)]
pub struct PathLinkCache {
    entries: HashMap<PathKey, PathKind>,
    pending: HashSet<PathKey>,
    queued: Vec<PathKey>,
    revision: u64,
}

impl PathLinkCache {
    pub fn set(&mut self, project: &str, session: Option<&str>, path: &str, kind: PathKind) {
        let key = (
            project.to_owned(),
            session.map(str::to_owned),
            path.to_owned(),
        );
        self.pending.remove(&key);
        self.entries.insert(key, kind);
        self.revision = self.revision.wrapping_add(1);
    }

    /// Record a successful batch reply; unknown keys in the reply are missing.
    pub fn finish(
        &mut self,
        project: &str,
        session: Option<&str>,
        requested: &[String],
        result: Option<&HashMap<String, PathKind>>,
    ) {
        for path in requested {
            let kind = result
                .and_then(|map| map.get(path).copied())
                .unwrap_or(PathKind::Missing);
            let key = (project.to_owned(), session.map(str::to_owned), path.clone());
            self.pending.remove(&key);
            self.entries.insert(key, kind);
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn take_requests(&mut self) -> Vec<(String, Option<String>, Vec<String>)> {
        let queued = std::mem::take(&mut self.queued);
        let mut groups: Vec<(String, Option<String>, Vec<String>)> = Vec::new();
        for (project, session, path) in queued {
            if let Some((_, _, paths)) = groups
                .iter_mut()
                .find(|(p, s, _)| *p == project && *s == session)
            {
                paths.push(path);
            } else {
                groups.push((project, session, vec![path]));
            }
        }
        groups
    }

    fn exists_link(&mut self, project: Option<&str>, session: Option<&str>, path: &str) -> bool {
        let Some(project) = project else {
            return false;
        };
        let key = (
            project.to_owned(),
            session.map(str::to_owned),
            path.to_owned(),
        );
        match self.entries.get(&key) {
            Some(PathKind::File | PathKind::Dir) => true,
            Some(PathKind::Missing) => false,
            None => {
                if self.pending.insert(key.clone()) {
                    self.queued.push(key);
                }
                false
            }
        }
    }
}

/// The path-existence cache and workspace scope a [`Palette`] consults.
#[derive(Clone)]
pub struct PathLinks {
    pub cache: Rc<RefCell<PathLinkCache>>,
    pub project: Option<String>,
    pub session: Option<String>,
}

impl Palette {
    pub fn from_theme(theme: &Theme) -> Self {
        let color = |name| theme.color(name).unwrap_or(Color::Reset);
        let raw = |name| theme.raw(name).unwrap_or_default().to_owned();
        let diagram = |name| theme.raw_diagram(name).unwrap_or_default().to_owned();
        Self {
            text: color("text.primary"),
            quiet: color("text.muted"),
            muted: color("text.secondary"),
            accent: color("interactive.accent"),
            border: color("border.default"),
            border_strong: color("border.strong"),
            blue: color("status.info"),
            success: color("status.success"),
            warning: color("status.warning"),
            panel: color("surface.panel"),
            ascii: theme.opts.ascii,
            mono: theme.mono(),
            images: true,
            diagram: nexus_mermaid::svg::Theme {
                background: diagram("background"),
                foreground: diagram("foreground"),
                muted: diagram("muted"),
                line: diagram("line"),
                border: diagram("border"),
                surface: diagram("surface"),
                surface_alt: diagram("surface_alt"),
                accent: diagram("accent"),
                critical: diagram("critical"),
                font: "Monaspace Argon".into(),
                stroke: "2".into(),
                radius: "0".into(),
                title_weight: "700".into(),
                series: [
                    "agent.amber",
                    "agent.blue",
                    "agent.violet",
                    "agent.green",
                    "agent.teal",
                    "agent.rose",
                    "agent.sky",
                    "agent.gold",
                ]
                .map(raw),
            },
            path_links: None,
        }
    }

    pub fn with_images(mut self, images: bool) -> Self {
        self.images = images;
        self
    }

    pub fn with_path_links(
        mut self,
        cache: Rc<RefCell<PathLinkCache>>,
        project: Option<String>,
        session: Option<String>,
    ) -> Self {
        self.path_links = Some(PathLinks {
            cache,
            project,
            session,
        });
        self
    }

    fn path_link_exists(&self, path: &str) -> bool {
        let Some(links) = &self.path_links else {
            return false;
        };
        links.cache.borrow_mut().exists_link(
            links.project.as_deref(),
            links.session.as_deref(),
            path,
        )
    }

    /// Every input (colour or glyph choice) that changes rendered Markdown.
    pub fn fingerprint(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.text.hash(&mut h);
        self.quiet.hash(&mut h);
        self.muted.hash(&mut h);
        self.accent.hash(&mut h);
        self.border.hash(&mut h);
        self.border_strong.hash(&mut h);
        self.blue.hash(&mut h);
        self.success.hash(&mut h);
        self.warning.hash(&mut h);
        self.panel.hash(&mut h);
        self.ascii.hash(&mut h);
        self.mono.hash(&mut h);
        self.images.hash(&mut h);
        if let Some(links) = &self.path_links {
            links.cache.borrow().revision().hash(&mut h);
            links.project.hash(&mut h);
            links.session.hash(&mut h);
        }
        let d = &self.diagram;
        for value in [
            &d.background,
            &d.foreground,
            &d.muted,
            &d.line,
            &d.border,
            &d.surface,
            &d.surface_alt,
            &d.accent,
            &d.critical,
            &d.font,
            &d.stroke,
            &d.radius,
            &d.title_weight,
        ] {
            value.hash(&mut h);
        }
        for value in &d.series {
            value.hash(&mut h);
        }
        h.finish()
    }
}

// Display controls rather than passing terminal escape sequences through. The
// transcript keeps the original message separately for copying and caching.
fn terminal_safe(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_control() && ch != '\n' && ch != '\t' {
                format!("\\u{{{:04x}}}", ch as u32)
            } else {
                ch.to_string()
            }
        })
        .collect()
}

/// The link destination for an inline code span, or `None` when it is code
/// rather than a path or URL.
pub fn code_span_link(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.starts_with('-') {
        return None;
    }
    if text.chars().any(|ch| {
        ch.is_whitespace()
            || matches!(
                ch,
                '(' | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '<'
                    | '>'
                    | '"'
                    | '\''
                    | '='
                    | '*'
                    | '|'
                    | ';'
                    | ','
                    | '`'
                    | '$'
            )
    }) {
        return None;
    }
    if text.starts_with("http://") || text.starts_with("https://") {
        return Some(text.to_owned());
    }
    let (path, _) = split_line_column(text);
    if path.contains('/') || has_path_extension(path) {
        Some(text.to_owned())
    } else {
        None
    }
}

/// Split a trailing `:line` or `:line:col` suffix from a target string.
pub fn split_line_column(text: &str) -> (&str, Option<usize>) {
    let Some((before_last, last)) = text.rsplit_once(':') else {
        return (text, None);
    };
    if last.is_empty() || !last.bytes().all(|byte| byte.is_ascii_digit()) {
        return (text, None);
    }
    let last = match last.parse::<usize>() {
        Ok(line) => line,
        Err(_) => return (text, None),
    };
    if let Some((before_col, line)) = before_last.rsplit_once(':') {
        if !line.is_empty() && line.bytes().all(|byte| byte.is_ascii_digit()) {
            if let Ok(line) = line.parse::<usize>() {
                return (before_col, Some(line));
            }
        }
    }
    (before_last, Some(last))
}

const KNOWN_EXTENSIONS: &[&str] = &[
    "rs", "py", "ts", "tsx", "js", "jsx", "mjs", "cjs", "json", "jsonl", "toml", "yaml", "yml",
    "md", "mdx", "txt", "html", "htm", "css", "scss", "svg", "png", "jpg", "jpeg", "gif", "webp",
    "mp4", "mov", "webm", "mp3", "wav", "pdf", "sh", "bash", "zsh", "lock", "swift", "kt", "java",
    "go", "c", "h", "cc", "cpp", "hpp", "m", "mm", "rb", "sql", "csv", "xml", "ini", "cfg", "env",
    "log", "ipynb", "vue", "svelte",
];

fn has_path_extension(path: &str) -> bool {
    if let Some(rest) = path.strip_prefix('.') {
        if rest.chars().next().is_some_and(|ch| ch.is_alphabetic()) {
            return true;
        }
    }
    let Some((_, ext)) = path.rsplit_once('.') else {
        return false;
    };
    KNOWN_EXTENSIONS
        .iter()
        .any(|known| ext.eq_ignore_ascii_case(known))
}

/// Word-wrap styled graphemes, adapted from old Nexus `transcript::wrap`.
///
/// Wrapping tracks borrowed grapheme slices and only allocates when a row is
/// turned into styled runs, merging adjacent cells that share a style. The
/// result is visually identical to per-grapheme spans but has far fewer
/// allocations and later clones (timeline caching depends on that).
pub fn wrap_spans(spans: &[Span<'static>], width: usize) -> Vec<Vec<Span<'static>>> {
    wrap_linked_spans(spans, &[], width)
        .into_iter()
        .map(|(spans, _)| spans)
        .collect()
}

/// One wrapped row and the link destinations on it, as `(start, end, url)` columns.
type LinkedRow = (Vec<Span<'static>>, Vec<(usize, usize, String)>);

pub fn wrap_linked_spans(
    spans: &[Span<'static>],
    links: &[(usize, String)],
    width: usize,
) -> Vec<LinkedRow> {
    #[derive(Clone, Copy)]
    struct Cell<'a> {
        text: &'a str,
        style: Style,
        width: usize,
        space: bool,
        link: Option<&'a str>,
    }

    let width = width.max(1);
    let mut rows: Vec<Vec<Cell<'_>>> = Vec::new();
    let mut row: Vec<Cell<'_>> = Vec::new();
    let mut cols = 0;
    let mut break_at = None;
    for (index, span) in spans.iter().enumerate() {
        let link = links
            .iter()
            .find(|(i, _)| *i == index)
            .map(|(_, url)| url.as_str());
        for grapheme in span.content.graphemes(true) {
            let w = grapheme.width();
            let space = grapheme.chars().all(char::is_whitespace);
            let mut dropped = false;
            while cols + w > width && !row.is_empty() {
                if space {
                    rows.push(std::mem::take(&mut row));
                    cols = 0;
                    break_at = None;
                    dropped = true;
                    break;
                }
                if let Some(at) = break_at.filter(|at| *at > 0 && *at < row.len()) {
                    let tail = row.split_off(at);
                    while row.last().is_some_and(|cell| cell.space) {
                        row.pop();
                    }
                    rows.push(std::mem::replace(&mut row, tail));
                    cols = row.iter().map(|cell| cell.width).sum();
                } else {
                    rows.push(std::mem::take(&mut row));
                    cols = 0;
                }
                break_at = None;
            }
            if dropped {
                continue;
            }
            row.push(Cell {
                text: grapheme,
                style: span.style,
                width: w,
                space,
                link,
            });
            cols += w;
            if space {
                break_at = Some(row.len());
            }
        }
    }
    rows.push(row);
    rows.into_iter()
        .map(|cells| {
            let mut runs: Vec<(String, Style)> = Vec::new();
            let mut link_ranges: Vec<(usize, usize, String)> = Vec::new();
            let mut col = 0;
            for cell in cells {
                if let Some(link) = cell.link {
                    if let Some((_, end, _)) = link_ranges
                        .last_mut()
                        .filter(|(_, end, target)| *end == col && target == link)
                    {
                        *end += cell.width;
                    } else {
                        link_ranges.push((col, col + cell.width, link.to_owned()));
                    }
                }
                col += cell.width;
                if let Some((text, _)) = runs.last_mut().filter(|(_, s)| *s == cell.style) {
                    text.push_str(cell.text);
                } else {
                    runs.push((cell.text.to_owned(), cell.style));
                }
            }
            let spans = runs
                .into_iter()
                .map(|(text, style)| Span::styled(text, style))
                .collect();
            (spans, link_ranges)
        })
        .collect()
}

/// One logical row before wrapping: a first-row prefix (wrapped rows hang under
/// its width) and an optional background that fills the whole row.
#[derive(Default)]
pub struct Row {
    pub prefix: Vec<Span<'static>>,
    pub spans: Vec<Span<'static>>,
    pub links: Vec<(usize, String)>,
    pub bg: Option<ratatui::style::Color>,
    pub blank: bool,
    /// Index of the fenced code block this row draws (see [`fence_sources`]).
    pub fence: Option<usize>,
    pub table: Option<(usize, std::rc::Rc<str>)>,
    pub image: Option<(String, usize, usize)>,
}

struct Level {
    ordered: Option<u64>,
}

struct Walker<'a> {
    p: &'a Palette,
    width: usize,
    rows: Vec<Row>,
    cur: Vec<Span<'static>>,
    cur_links: Vec<(usize, String)>,
    marker: Option<String>,
    levels: Vec<Level>,
    quote: usize,
    bold: usize,
    italic: usize,
    strike: usize,
    code_block: Option<String>,
    heading: Option<HeadingLevel>,
    links: Vec<String>,
    /// `cur` length at each open link, to read back its visible text.
    link_starts: Vec<usize>,
    table: Option<Table>,
    item_depth: usize,
    fences: usize,
    tables: usize,
}

#[derive(Default)]
struct Table {
    rows: Vec<Vec<String>>,
    head_rows: usize,
    in_head: bool,
    cell: String,
}

impl<'a> Walker<'a> {
    fn indent(&self) -> usize {
        self.levels.len().saturating_sub(1) * 3 + if self.levels.is_empty() { 0 } else { 3 }
    }
    fn prefix(&mut self) -> (Vec<Span<'static>>, usize) {
        let mut spans = Vec::new();
        let mut hang = 0;
        if self.quote > 0 {
            let style = Style::default().fg(self.p.border_strong);
            let rail = if self.p.ascii { "| " } else { "│ " };
            for _ in 0..self.quote {
                spans.push(Span::styled(rail, style));
                hang += 2;
            }
        }
        let base = self.indent();
        let text_style = Style::default();
        match self.marker.take() {
            Some(marker) => {
                let lead = base.saturating_sub(3);
                spans.push(Span::styled(
                    format!("{}{marker}", " ".repeat(lead)),
                    text_style.fg(self.p.quiet),
                ));
            }
            None => spans.push(Span::styled(" ".repeat(base), text_style)),
        }
        hang += base;
        (spans, hang)
    }
    fn flush(&mut self) {
        if self.cur.is_empty() && self.marker.is_none() {
            return;
        }
        let (prefix, _) = self.prefix();
        let spans = std::mem::take(&mut self.cur);
        let links = std::mem::take(&mut self.cur_links);
        self.rows.push(Row {
            prefix,
            spans,
            links,
            bg: None,
            blank: false,
            image: None,
            fence: None,
            table: None,
        });
    }
    fn blank(&mut self) {
        if self.rows.last().is_some_and(|row| row.blank) || self.rows.is_empty() {
            return;
        }
        self.rows.push(Row {
            blank: true,
            ..Default::default()
        });
    }
    fn style(&self) -> Style {
        let mut style = Style::default();
        if self.quote > 0 {
            style = style.fg(self.p.muted);
        }
        if self.bold > 0 {
            style = style.add_modifier(Modifier::BOLD);
        }
        if self.italic > 0 {
            style = style.add_modifier(Modifier::ITALIC);
        }
        if self.strike > 0 {
            style = style.add_modifier(Modifier::CROSSED_OUT);
        }
        if let Some(level) = self.heading {
            let color = match level {
                HeadingLevel::H1 | HeadingLevel::H2 => self.p.text,
                _ => self.p.muted,
            };
            style = style.fg(color).add_modifier(Modifier::BOLD);
        }
        if !self.links.is_empty() {
            style = style.fg(self.p.text).add_modifier(Modifier::UNDERLINED);
        }
        style
    }
    fn text(&mut self, value: &str, style: Style) {
        if let Some(table) = &mut self.table {
            table.cell.push_str(value);
            return;
        }
        for (i, part) in value.split('\n').enumerate() {
            if i > 0 {
                self.flush();
            }
            if !part.is_empty() {
                if let Some(link) = self.links.last() {
                    self.cur_links.push((self.cur.len(), link.clone()));
                }
                self.cur.push(Span::styled(part.to_string(), style));
            }
        }
    }
    fn fence(&mut self, body: &str, language: &str, closed: bool) {
        let index = self.fences;
        self.fences += 1;
        let untagged = language.is_empty() && is_untagged_mermaid(body);
        if closed && (language == "mermaid" || untagged) && !self.p.ascii {
            // The chart types that read as rows never go through the raster;
            // simple flowcharts use the Unicode box-art renderer;
            // in monochrome the box-art renderer keeps diagrams drawn instead of
            // introducing colour an image would carry.
            if self.mermaid_text(body, index) {
                return;
            }
            if (self.p.mono || !self.p.images || mermaid::is_simple_flowchart(body))
                && self.mermaid_art(body, index)
            {
                return;
            }
            if self.p.images && !self.p.mono && self.mermaid_png(body, index) {
                return;
            }
            // An untagged fence that cannot be drawn stays an ordinary code block.
            if !untagged && self.mermaid_source(body, index) {
                return;
            }
        }
        // As in old Nexus (ratatui-markdown's code block): a rounded header with
        // the language, each code line behind a `│`, a rounded footer, with no
        // background; the code is drawn in the warning colour.
        let panel = Style::default();
        let (top, rail, bottom) = if self.p.ascii {
            ("+-", "| ", "+-")
        } else {
            ("╭─", "│ ", "╰─")
        };
        let header = if language.is_empty() {
            top.to_owned()
        } else {
            format!("{top} {language}")
        };
        self.cur.push(Span::styled(header, panel.fg(self.p.quiet)));
        self.fence_row(index);
        for line in body.replace('\t', "    ").lines() {
            self.cur.push(Span::styled(rail, panel.fg(self.p.quiet)));
            self.cur
                .push(Span::styled(line.to_owned(), panel.fg(self.p.warning)));
            self.fence_row(index);
        }
        self.cur.push(Span::styled(bottom, panel.fg(self.p.quiet)));
        self.fence_row(index);
    }
    /// Push the diagram rows plus a quiet `◇ mermaid` label. `false` means the
    /// source cannot be drawn within the row width and nothing was pushed.
    fn mermaid_art(&mut self, body: &str, index: usize) -> bool {
        let avail = self.width.saturating_sub(self.quote * 2 + self.indent());
        let Some(art) = mermaid_cached(body, self.p, avail) else {
            return false;
        };
        for line in art.iter() {
            let (prefix, _) = self.prefix();
            let spans = line.spans.to_vec();
            self.rows.push(Row {
                prefix,
                spans,
                bg: None,
                blank: false,
                image: None,
                fence: Some(index),
                table: None,
                links: Vec::new(),
            });
        }
        let label = Style::default().fg(self.p.quiet);
        self.cur
            .push(Span::styled("◇ mermaid · copy source", label));
        let (prefix, _) = self.prefix();
        let spans = std::mem::take(&mut self.cur);
        self.rows.push(Row {
            prefix,
            spans,
            bg: None,
            blank: false,
            image: None,
            fence: Some(index),
            table: None,
            links: Vec::new(),
        });
        true
    }
    /// The source behind a quiet `◇ mermaid` label when the diagram cannot be
    /// drawn as text or an image in this terminal.
    fn mermaid_source(&mut self, body: &str, index: usize) -> bool {
        if body.trim().is_empty() {
            return false;
        }
        let label = Style::default().fg(self.p.quiet);
        let source = Style::default().fg(self.p.muted);
        self.cur
            .push(Span::styled("◇ mermaid · copy source", label));
        let (prefix, _) = self.prefix();
        let spans = std::mem::take(&mut self.cur);
        self.rows.push(Row {
            prefix,
            spans,
            bg: None,
            blank: false,
            image: None,
            fence: Some(index),
            table: None,
            links: Vec::new(),
        });
        for line in body.lines() {
            let (prefix, _) = self.prefix();
            let spans = vec![Span::styled(format!("  {line}"), source)];
            self.rows.push(Row {
                prefix,
                spans,
                bg: None,
                blank: false,
                image: None,
                fence: Some(index),
                table: None,
                links: Vec::new(),
            });
        }
        true
    }
    /// Draw the shared PNG and reserve its rows. Both clients show the same
    /// artifact; the terminal's image protocol (or half blocks) only decides
    /// how it is painted.
    fn mermaid_png(&mut self, body: &str, index: usize) -> bool {
        let avail = self.width.saturating_sub(self.quote * 2 + self.indent());
        let Some((data_url, columns, rows)) = diagram_cached(body, self.p, avail) else {
            return false;
        };
        let (prefix, _) = self.prefix();
        self.rows.push(Row {
            prefix,
            image: Some((data_url, columns, rows)),
            fence: Some(index),
            table: None,
            ..Default::default()
        });
        let label = Style::default().fg(self.p.quiet);
        self.cur
            .push(Span::styled("◇ mermaid · copy source", label));
        let (prefix, _) = self.prefix();
        let spans = std::mem::take(&mut self.cur);
        self.rows.push(Row {
            prefix,
            spans,
            bg: None,
            blank: false,
            image: None,
            fence: Some(index),
            table: None,
            links: Vec::new(),
        });
        true
    }
    /// Pie / Gantt / timeline as text rows: a half-block raster of their wide SVG
    /// is unreadable (docs/ratatui-parity.md), so they never go through it.
    fn mermaid_text(&mut self, body: &str, index: usize) -> bool {
        let avail = self.width.saturating_sub(self.quote * 2 + self.indent());
        let Some(rows) = mermaid_text::render(body, avail) else {
            return false;
        };
        let p = self.p;
        let styled = |tone: mermaid_text::Tone| match tone {
            mermaid_text::Tone::Title => Style::default().fg(p.muted).add_modifier(Modifier::BOLD),
            mermaid_text::Tone::Heading => Style::default().fg(p.text).add_modifier(Modifier::BOLD),
            mermaid_text::Tone::Label => Style::default().fg(p.text),
            mermaid_text::Tone::Bar => Style::default().fg(p.accent),
            mermaid_text::Tone::Quiet => Style::default().fg(p.quiet),
        };
        for row in rows {
            let (prefix, _) = self.prefix();
            let spans = row
                .into_iter()
                .map(|(text, tone)| Span::styled(text, styled(tone)))
                .collect();
            self.rows.push(Row {
                prefix,
                spans,
                bg: None,
                blank: false,
                image: None,
                fence: Some(index),
                table: None,
                links: Vec::new(),
            });
        }
        let label = Style::default().fg(self.p.quiet);
        self.cur
            .push(Span::styled("◇ mermaid · copy source", label));
        let (prefix, _) = self.prefix();
        let spans = std::mem::take(&mut self.cur);
        self.rows.push(Row {
            prefix,
            spans,
            bg: None,
            blank: false,
            image: None,
            fence: Some(index),
            table: None,
            links: Vec::new(),
        });
        true
    }
    fn fence_row(&mut self, index: usize) {
        let (mut prefix, _) = self.prefix();
        prefix.push(Span::raw("  "));
        let spans = std::mem::take(&mut self.cur);
        self.rows.push(Row {
            prefix,
            spans,
            bg: None,
            blank: false,
            image: None,
            fence: Some(index),
            table: None,
            links: Vec::new(),
        });
    }
    fn finish_table(&mut self) {
        let Some(table) = self.table.take() else {
            return;
        };
        let index = self.tables;
        self.tables += 1;
        let columns = table.rows.iter().map(Vec::len).max().unwrap_or(0);
        if columns == 0 {
            return;
        }
        let start = self.rows.len();
        let tsv: std::rc::Rc<str> = table
            .rows
            .iter()
            .map(|row| {
                (0..columns)
                    .map(|i| {
                        row.get(i)
                            .map_or("", String::as_str)
                            .replace(['\t', '\r', '\n'], " ")
                    })
                    .collect::<Vec<_>>()
                    .join("\t")
            })
            .collect::<Vec<_>>()
            .join("\n")
            .into();
        // Boxed table fitted to the row width: every cell wraps inside its
        // column, so no row is ever wrapped by the transcript (which would
        // tear the borders apart).
        let avail = self
            .width
            .saturating_sub(self.quote * 2 + self.indent())
            .max(columns * 4 + 1);
        let overhead = columns * 3 + 1;
        let budget = avail.saturating_sub(overhead).max(columns);
        let natural: Vec<usize> = (0..columns)
            .map(|c| {
                table
                    .rows
                    .iter()
                    .map(|row| row.get(c).map_or(0, |cell| cell.width()))
                    .max()
                    .unwrap_or(0)
                    .max(1)
            })
            .collect();
        let widths = fit_columns(&natural, &longest_words(&table.rows, columns), budget);
        let rule = |l: &str, m: &str, r: &str| {
            let body = widths
                .iter()
                .map(|w| "─".repeat(w + 2))
                .collect::<Vec<_>>()
                .join(m);
            Span::styled(format!("{l}{body}{r}"), Style::default().fg(self.p.quiet))
        };
        let border = Style::default().fg(self.p.quiet);
        // A table too wide to keep its hover `copy` beside the top border gets
        // a row of its own above the table for it, so the action never drops.
        let total = widths.iter().sum::<usize>() + overhead;
        if total + 6 > avail {
            self.cur.push(Span::raw(" "));
            self.flush();
        }
        self.cur.push(rule("┌", "┬", "┐"));
        self.flush();
        for (i, cells) in table.rows.iter().enumerate() {
            let head = i < table.head_rows;
            let style = if head {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let wrapped: Vec<Vec<String>> = (0..columns)
                .map(|c| wrap_cell(cells.get(c).map_or("", String::as_str), widths[c]))
                .collect();
            let height = wrapped.iter().map(Vec::len).max().unwrap_or(1);
            for line in 0..height {
                self.cur.push(Span::styled("│", border));
                for c in 0..columns {
                    let text = wrapped[c].get(line).map_or("", String::as_str);
                    let pad = widths[c].saturating_sub(text.width());
                    self.cur
                        .push(Span::styled(format!(" {text}{} ", " ".repeat(pad)), style));
                    self.cur.push(Span::styled("│", border));
                }
                self.flush();
            }
            if i + 1 < table.rows.len() {
                self.cur.push(rule("├", "┼", "┤"));
                self.flush();
            }
        }
        self.cur.push(rule("└", "┴", "┘"));
        self.flush();
        for row in &mut self.rows[start..] {
            row.table = Some((index, tsv.clone()));
        }
        self.blank();
    }
}

fn longest_words(rows: &[Vec<String>], columns: usize) -> Vec<usize> {
    (0..columns)
        .map(|c| {
            rows.iter()
                .filter_map(|row| row.get(c))
                .flat_map(|cell| cell.split_whitespace())
                .map(|word| word.width())
                .max()
                .unwrap_or(1)
                .max(1)
        })
        .collect()
}

/// Column widths summing to at most `budget`: natural widths when they fit,
/// otherwise shrink the widest columns first, never below the longest word
/// (or 3) unless even that cannot fit.
fn fit_columns(natural: &[usize], words: &[usize], budget: usize) -> Vec<usize> {
    let mut widths = natural.to_vec();
    let floor: Vec<usize> = words
        .iter()
        .zip(natural)
        .map(|(w, n)| (*w).clamp(3, 16).min(*n))
        .collect();
    while widths.iter().sum::<usize>() > budget {
        let pick = (0..widths.len())
            .filter(|&c| widths[c] > floor[c])
            .max_by_key(|&c| widths[c]);
        match pick {
            Some(c) => widths[c] -= 1,
            None => break,
        }
    }
    // Last resort: the longest words alone do not fit.
    while widths.iter().sum::<usize>() > budget {
        match (0..widths.len())
            .filter(|&c| widths[c] > 1)
            .max_by_key(|&c| widths[c])
        {
            Some(c) => widths[c] -= 1,
            None => break,
        }
    }
    widths
}

fn wrap_cell(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0;
    for word in text.split_whitespace() {
        let mut word = word.to_string();
        while word.width() > width {
            if cur_w > 0 {
                lines.push(std::mem::take(&mut cur));
                cur_w = 0;
            }
            let mut head = String::new();
            let mut head_w = 0;
            let mut rest = String::new();
            for ch in word.chars() {
                let w = ch.width().unwrap_or(0);
                if rest.is_empty() && head_w + w <= width.max(1) {
                    head.push(ch);
                    head_w += w;
                } else {
                    rest.push(ch);
                }
            }
            if head.is_empty() {
                break;
            }
            lines.push(head);
            word = rest;
        }
        let w = word.width();
        if cur_w > 0 && cur_w + 1 + w > width {
            lines.push(std::mem::take(&mut cur));
            cur_w = 0;
        }
        if cur_w > 0 {
            cur.push(' ');
            cur_w += 1;
        }
        cur.push_str(&word);
        cur_w += w;
    }
    if cur_w > 0 || lines.is_empty() {
        lines.push(cur);
    }
    lines
}

type Art = Rc<Vec<Line<'static>>>;
const ART_CACHE_LIMIT: usize = 64;

thread_local! {
    // (source + palette hash, available width) -> drawn art, or None when the
    // diagram cannot be drawn there. Bounded: cleared when full.
    static ART_CACHE: RefCell<HashMap<(u64, usize), Option<Art>>> = RefCell::new(HashMap::new());
}

/// Lay a mermaid diagram out once per `(source, palette, width)`, so
/// scrolling and re-wrapping do not repeat the layout.
pub(crate) fn mermaid_cached(body: &str, p: &Palette, width: usize) -> Option<Art> {
    let mut hasher = DefaultHasher::new();
    body.hash(&mut hasher);
    [p.text, p.border_strong, p.quiet, p.muted].hash(&mut hasher);
    let key = (hasher.finish(), width);
    if let Some(hit) = ART_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return hit;
    }
    let styles = mermaid::MermaidStyles {
        border: Style::default().fg(p.border_strong),
        node_text: Style::default().fg(p.text),
        edge: Style::default().fg(p.quiet),
        edge_label: Style::default().fg(p.muted),
    };
    let art = mermaid::render(body, &styles, Some(width))
        .filter(|art| {
            art.styled_lines
                .iter()
                .all(|line| line.spans.iter().map(|s| s.content.width()).sum::<usize>() <= width)
        })
        .map(|art| Rc::new(art.styled_lines));
    ART_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.len() >= ART_CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(key, art.clone());
    });
    art
}

/// The cell size the raster is laid out for. `ratatui-image` fits the image
/// into the reserved cells, so the logical size keeps the same aspect.
const DIAGRAM_CELL_W: u32 = 10;
const DIAGRAM_CELL_H: u32 = 20;
const DIAGRAM_CACHE_LIMIT: usize = 64;
type Diagram = (String, usize, usize);

thread_local! {
    // (source + palette hash, available columns) -> PNG data URL and its cell
    // size, or None when the diagram cannot be drawn there.
    static DIAGRAM_CACHE: RefCell<HashMap<(u64, usize), Option<Diagram>>> =
        RefCell::new(HashMap::new());
}

/// Rasterize a diagram once per `(source, palette, width)`. The PNG is the
/// shared artifact NSH shows too; only the terminal's image protocol differs.
fn diagram_cached(body: &str, p: &Palette, width: usize) -> Option<Diagram> {
    let columns = width.clamp(8, 200);
    let mut hasher = DefaultHasher::new();
    body.hash(&mut hasher);
    p.fingerprint().hash(&mut hasher);
    let key = (hasher.finish(), columns);
    if let Some(hit) = DIAGRAM_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return hit;
    }
    let pixel_width = (columns as u32 * DIAGRAM_CELL_W).clamp(16, 4096);
    // `render_png` compiles and validates the source; a text-only pre-check
    // here would make a label-less diagram fall back in the TUI but draw in
    // NSH. Both clients call the shared raster directly.
    let raster = nexus_mermaid::raster::render_png(
        body,
        &p.diagram,
        &nexus_mermaid::raster::RasterOptions {
            width: pixel_width,
            max_height: (columns as u32 * DIAGRAM_CELL_H * 2).clamp(16, 4096),
            // Terminal cells are commonly 2 device pixels per point on retina
            // displays; the protocol downsamples on a 1x terminal.
            pixel_ratio: 2.0,
            min_scale: 0.5,
        },
    )
    .ok()
    .and_then(|raster| {
        // The raster is transparent; a terminal image protocol turns alpha into
        // black, so lay it over the theme canvas first.
        let png = flatten_png(&raster.png, &p.diagram.background).unwrap_or(raster.png);
        let image = crate::images::Image::from_png("mermaid diagram".into(), &png).ok()?;
        let columns =
            ((raster.css_width / f64::from(DIAGRAM_CELL_W)).ceil() as usize).clamp(1, 200);
        let rows = ((raster.css_height / f64::from(DIAGRAM_CELL_H)).ceil() as usize).clamp(1, 200);
        Some((image.data_url, columns, rows))
    });
    DIAGRAM_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.len() >= DIAGRAM_CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(key, raster.clone());
    });
    raster
}

/// `png` composited over the `#rrggbb` `background`, as an opaque PNG.
fn flatten_png(png: &[u8], background: &str) -> Option<Vec<u8>> {
    let hex = background.strip_prefix('#')?;
    let hex = if hex.len() == 3 {
        hex.chars().flat_map(|c| [c, c]).collect::<String>()
    } else {
        hex.to_owned()
    };
    if hex.len() != 6 {
        return None;
    }
    let bg = [
        u8::from_str_radix(&hex[0..2], 16).ok()?,
        u8::from_str_radix(&hex[2..4], 16).ok()?,
        u8::from_str_radix(&hex[4..6], 16).ok()?,
    ];
    let mut image = image::load_from_memory(png).ok()?.to_rgba8();
    for pixel in image.pixels_mut() {
        let alpha = u32::from(pixel[3]);
        for c in 0..3 {
            pixel[c] = ((u32::from(pixel[c]) * alpha + u32::from(bg[c]) * (255 - alpha) + 127)
                / 255) as u8;
        }
        pixel[3] = 255;
    }
    let mut out = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .ok()?;
    Some(out)
}

/// Whether the fenced block spanning `block` (opening through closing line)
/// Whether the body of a fence with no info string reads as a Mermaid diagram.
/// Rune applies the same rule; change both together.
fn is_untagged_mermaid(body: &str) -> bool {
    let mut lines = body
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .skip_while(|line| line.starts_with("%%"));
    let Some(first) = lines.next() else {
        return false;
    };
    let header = first.strip_suffix(';').unwrap_or(first);
    let known = match header.split_once(char::is_whitespace) {
        Some(("flowchart" | "graph", direction)) => {
            matches!(direction.trim_start(), "TB" | "TD" | "BT" | "RL" | "LR")
        }
        _ => matches!(
            header,
            "sequenceDiagram"
                | "classDiagram"
                | "classDiagram-v2"
                | "stateDiagram"
                | "stateDiagram-v2"
                | "erDiagram"
                | "gantt"
                | "mindmap"
                | "timeline"
                | "gitGraph"
                | "journey"
                | "quadrantChart"
        ),
    };
    let pie = header.strip_prefix("pie").is_some_and(|rest| {
        let rest = rest.strip_prefix(" showData").unwrap_or(rest);
        rest.is_empty()
            || rest
                .strip_prefix(" title ")
                .is_some_and(|title| !title.trim().is_empty())
    });
    (known || pie) && lines.next().is_some()
}

/// Whether the fenced block spanning `block` (opening through closing line)
/// ends with a closing fence. pulldown-cmark ends an unclosed fence at the end
/// of the document, so the parser alone cannot tell.
fn fence_is_closed(block: &str) -> bool {
    let strip = |line: &str| -> String {
        line.trim_start_matches(|c: char| c == '>' || c.is_whitespace())
            .trim_end()
            .to_string()
    };
    let lines: Vec<String> = block.trim_end().lines().map(strip).collect();
    let (Some(open), Some(close)) = (lines.first(), lines.last()) else {
        return false;
    };
    if lines.len() < 2 {
        return false;
    }
    let Some(mark) = open.chars().next().filter(|c| *c == '`' || *c == '~') else {
        return false;
    };
    let run = open.chars().take_while(|c| *c == mark).count();
    let closing = close.chars().take_while(|c| *c == mark).count();
    closing >= run.max(3) && closing == close.chars().count()
}

/// The literal source of each fenced or indented code block, in the order
/// [`lines`] numbers them; Copy buttons recover their text from here.
pub fn fence_sources(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut body: Option<String> = None;
    for event in Parser::new_ext(
        text,
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS,
    ) {
        match event {
            Event::Start(Tag::CodeBlock(_)) => body = Some(String::new()),
            Event::Text(value) => {
                if let Some(body) = &mut body {
                    body.push_str(&value);
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some(body) = body.take() {
                    out.push(body.trim_end_matches('\n').to_string());
                }
            }
            _ => {}
        }
    }
    out
}

pub fn lines(text: &str, p: &Palette, width: usize) -> Vec<Row> {
    let safe_text = terminal_safe(text);
    let mut w = Walker {
        p,
        width,
        rows: Vec::new(),
        cur: Vec::new(),
        cur_links: Vec::new(),
        marker: None,
        levels: Vec::new(),
        quote: 0,
        bold: 0,
        italic: 0,
        strike: 0,
        code_block: None,
        heading: None,
        links: Vec::new(),
        link_starts: Vec::new(),
        table: None,
        item_depth: 0,
        fences: 0,
        tables: 0,
    };
    let mut fence_body = String::new();
    for (event, range) in Parser::new_ext(
        &safe_text,
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS,
    )
    .into_offset_iter()
    {
        match event {
            Event::Start(Tag::Strong) => w.bold += 1,
            Event::End(TagEnd::Strong) => w.bold = w.bold.saturating_sub(1),
            Event::Start(Tag::Emphasis) => w.italic += 1,
            Event::End(TagEnd::Emphasis) => w.italic = w.italic.saturating_sub(1),
            Event::Start(Tag::Strikethrough) => w.strike += 1,
            Event::End(TagEnd::Strikethrough) => w.strike = w.strike.saturating_sub(1),
            Event::Start(Tag::Heading { level, .. }) => w.heading = Some(level),
            Event::End(TagEnd::Heading(level)) => {
                let underline = (level == HeadingLevel::H1).then(|| {
                    let text: usize = w.cur.iter().map(|s| s.content.width()).sum();
                    text.min(w.width.saturating_sub(w.indent() + w.quote * 2))
                        .max(1)
                });
                w.flush();
                w.heading = None;
                if let Some(len) = underline {
                    let rule = if p.ascii { "-" } else { "─" };
                    w.cur
                        .push(Span::styled(rule.repeat(len), Style::default().fg(p.quiet)));
                    w.flush();
                }
                w.blank();
            }
            Event::Start(Tag::BlockQuote(_)) => w.quote += 1,
            Event::End(TagEnd::BlockQuote(_)) => {
                w.flush();
                w.quote = w.quote.saturating_sub(1);
                w.blank();
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                w.flush();
                fence_body.clear();
                w.code_block = Some(match kind {
                    CodeBlockKind::Fenced(language) => {
                        language.split_whitespace().next().unwrap_or("").to_string()
                    }
                    CodeBlockKind::Indented => String::new(),
                });
            }
            Event::End(TagEnd::CodeBlock) => {
                let language = w.code_block.take().unwrap_or_default();
                let body = std::mem::take(&mut fence_body);
                let closed = fence_is_closed(&safe_text[range]);
                w.fence(&body, &language, closed);
                w.blank();
            }
            Event::Start(Tag::List(start)) => {
                w.flush();
                w.levels.push(Level { ordered: start });
            }
            Event::End(TagEnd::List(_)) => {
                w.flush();
                w.levels.pop();
                if w.levels.is_empty() {
                    w.blank();
                }
            }
            Event::Start(Tag::Item) => {
                w.flush();
                w.item_depth += 1;
                let depth = w.levels.len();
                let marker = match w.levels.last_mut() {
                    Some(Level { ordered: Some(n) }) => {
                        let marker = format!("{n}. ");
                        *n += 1;
                        marker
                    }
                    _ => (if depth > 1 { "◦ " } else { "• " }).to_string(),
                };
                w.marker = Some(marker);
            }
            Event::End(TagEnd::Item) => {
                w.flush();
                w.marker = None;
                w.item_depth = w.item_depth.saturating_sub(1);
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                if w.table.is_none() {
                    w.text("[image: ", w.style());
                }
                w.links.push(dest_url.to_string());
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                w.links.push(dest_url.to_string());
                w.link_starts.push(w.cur.len());
            }
            Event::End(TagEnd::Image) => {
                if let Some(url) = w.links.pop() {
                    if w.table.is_none() {
                        w.text(&format!(" ({url})]"), w.style().fg(p.quiet));
                    }
                }
            }
            Event::End(TagEnd::Link) => {
                let start = w.link_starts.pop().unwrap_or(0);
                let shown: String = w
                    .cur
                    .get(start..)
                    .unwrap_or_default()
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect();
                if let Some(url) = w.links.pop() {
                    // The URL stays visible (the reader sees where a link goes),
                    // except for a file path, which is the link text, and for a
                    // link whose text already is the URL.
                    if w.table.is_none() && url.contains("://") && shown != url {
                        let style = w.style().fg(p.quiet);
                        w.text(&format!(" ({url})"), style);
                    }
                }
            }
            Event::End(TagEnd::Paragraph) => {
                w.flush();
                if w.item_depth == 0 {
                    w.blank();
                }
            }
            Event::Start(Tag::Table(_)) => {
                w.flush();
                w.table = Some(Table::default());
            }
            Event::End(TagEnd::Table) => w.finish_table(),
            Event::Start(Tag::TableHead) => {
                if let Some(t) = &mut w.table {
                    t.in_head = true;
                    t.rows.push(Vec::new());
                }
            }
            Event::End(TagEnd::TableHead) => {
                if let Some(t) = &mut w.table {
                    t.in_head = false;
                    t.head_rows = t.rows.len();
                }
            }
            Event::Start(Tag::TableRow) => {
                if let Some(t) = &mut w.table {
                    t.rows.push(Vec::new());
                }
            }
            Event::End(TagEnd::TableCell) => {
                if let Some(t) = &mut w.table {
                    let cell = std::mem::take(&mut t.cell);
                    if let Some(row) = t.rows.last_mut() {
                        row.push(cell);
                    }
                }
            }
            Event::Code(value) => {
                if w.table.is_some() {
                    w.text(&value, Style::default());
                } else {
                    // Primary text on the panel, padded by one space; never accent.
                    let mut style = Style::default().fg(p.text).bg(p.panel);
                    if w.bold > 0 {
                        style = style.add_modifier(Modifier::BOLD);
                    }
                    let link = if w.links.is_empty() {
                        code_span_link(&value).filter(|destination| {
                            if destination.starts_with("http://")
                                || destination.starts_with("https://")
                            {
                                true
                            } else {
                                let (path, _) = split_line_column(destination.trim());
                                p.path_link_exists(path.trim_end_matches('/'))
                            }
                        })
                    } else {
                        None
                    };
                    if let Some(destination) = link {
                        style = style.fg(p.text).add_modifier(Modifier::UNDERLINED);
                        w.cur_links.push((w.cur.len(), destination));
                    }
                    w.text(&format!(" {value} "), style);
                }
            }
            Event::Text(value) if w.code_block.is_some() => fence_body.push_str(&value),
            Event::Text(value) | Event::Html(value) | Event::InlineHtml(value) => {
                let style = w.style();
                w.text(&value, style);
            }
            // A soft break is a space: the paragraph wraps to the column.
            Event::SoftBreak => w.text(" ", Style::default()),
            Event::HardBreak => {
                if w.table.is_some() {
                    w.text(" ", Style::default());
                } else {
                    w.flush();
                }
            }
            Event::Rule => {
                w.flush();
                let rule = "─".repeat(w.width.saturating_sub(8).clamp(3, 60));
                w.cur
                    .push(Span::styled(rule, Style::default().fg(p.border)));
                w.flush();
                w.blank();
            }
            Event::TaskListMarker(done) => {
                let quiet = Style::default().fg(p.quiet);
                if done && !p.ascii {
                    w.cur.push(Span::styled("[", quiet));
                    w.cur
                        .push(Span::styled("✓", Style::default().fg(p.success)));
                    w.cur.push(Span::styled("] ", quiet));
                } else {
                    let mark = if done { "[x] " } else { "[ ] " };
                    w.cur.push(Span::styled(mark, quiet));
                }
            }
            _ => {}
        }
    }
    w.flush();
    while w.rows.last().is_some_and(|row| row.blank) {
        w.rows.pop();
    }
    w.rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Options, Theme};

    #[test]
    fn table_copy_is_plain_tsv_with_empty_cells() {
        let palette = Palette::from_theme(&Theme::new(Options::default()));
        let rows = lines(
            "| **A** | B |\n| --- | --- |\n| [link](https://example.test) | `code` |\n| last |",
            &palette,
            60,
        );
        let tsv = &rows.iter().find_map(|row| row.table.as_ref()).unwrap().1;
        assert_eq!(tsv.as_ref(), "A\tB\nlink\tcode\nlast\t");
    }

    #[test]
    fn mermaid_diagram_keeps_model_visible_source_and_fallback() {
        let palette = Palette::from_theme(&Theme::new(Options::default()));
        let source = "```mermaid\ngraph TD\n  A[Start] --> B[Finish]\n```";
        let rows = lines(source, &palette, 60);
        let text = rows
            .iter()
            .flat_map(|row| row.prefix.iter().chain(&row.spans))
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert!(text.contains("◇ mermaid · copy source"), "{text}");
        assert!(text.contains("Start") && text.contains("Finish"), "{text}");
        assert!(text.contains('┌') && text.contains('▼'), "{text}");
        assert!(rows.iter().all(|row| row.image.is_none()));
        assert!(!text.contains("A[Start] --> B[Finish]"), "{text}");
        assert_eq!(
            fence_sources(source),
            ["graph TD\n  A[Start] --> B[Finish]"]
        );

        let complex = "```mermaid\ngraph TD\n  subgraph G\n    A[Start] --> B[Finish]\n  end\n```";
        let complex_rows = lines(complex, &palette, 60);
        assert!(complex_rows.iter().any(|row| row.image.is_some()));

        let too_wide =
            "```mermaid\ngraph TD\n  A[Alpha] --> B[Beta]\n  A --> C[Gamma]\n  A --> D[Delta]\n```";
        let narrow_rows = lines(too_wide, &palette, 20);
        assert!(narrow_rows.iter().any(|row| row.image.is_some()));

        let mono = Options {
            tier: crate::theme::Tier::Mono,
            ..Options::default()
        };
        let mono_rows = lines(source, &Palette::from_theme(&Theme::new(mono)), 60);
        let mono_text: String = mono_rows
            .iter()
            .flat_map(|row| row.spans.iter())
            .map(|span| span.content.as_ref())
            .collect();
        assert!(mono_text.contains("◇ mermaid · copy source"));
        assert!(mono_rows.iter().all(|row| row.image.is_none()));
        let ascii = Options {
            ascii: true,
            ..Options::default()
        };
        let ascii_rows = lines(source, &Palette::from_theme(&Theme::new(ascii)), 60);
        let ascii_text: String = ascii_rows
            .iter()
            .flat_map(|row| row.spans.iter())
            .map(|span| span.content.as_ref())
            .collect();
        assert!(ascii_text.contains("A[Start] --> B[Finish]"));
        assert!(!ascii_text.contains("source below"));
        let unsupported = lines("```mermaid\nunsupported diagram\n```", &palette, 60);
        let text = unsupported
            .iter()
            .flat_map(|row| row.spans.iter())
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert!(text.contains("unsupported diagram"));
    }

    #[test]
    fn untagged_mermaid_rule_reads_only_known_headers_with_a_body() {
        for header in [
            "flowchart TB",
            "flowchart TD",
            "flowchart BT",
            "graph RL",
            "graph  LR;",
            "sequenceDiagram",
            "classDiagram",
            "classDiagram-v2",
            "stateDiagram",
            "stateDiagram-v2",
            "erDiagram",
            "gantt",
            "mindmap",
            "timeline",
            "gitGraph",
            "journey",
            "quadrantChart",
            "pie",
            "pie showData",
            "pie title Pets",
            "pie showData title Pets",
        ] {
            let body = format!("\n%% note\n  {header}  \n\n  x\n");
            assert!(is_untagged_mermaid(&body), "{header}");
            assert!(!is_untagged_mermaid(header), "{header} alone");
        }
        for prose in [
            "graph of results\nx",
            "graph\nx",
            "flowchart LR extra\nx",
            "Flowchart LR\nx",
            "timeline of events\nx",
            "timeline\n\n",
            "pie chart\nx",
            "pie title\nx",
            "piet\nx",
            "gantt;;\nx",
            "%% graph LR\nx",
        ] {
            assert!(!is_untagged_mermaid(prose), "{prose}");
        }
    }

    #[test]
    fn untagged_mermaid_draws_like_a_tagged_fence_or_stays_code() {
        let palette = Palette::from_theme(&Theme::new(Options::default()));
        let text = |rows: &[Row]| {
            rows.iter()
                .flat_map(|row| row.prefix.iter().chain(&row.spans))
                .map(|span| span.content.as_ref())
                .collect::<String>()
        };
        let body = "flowchart LR\n  A[Start] --> B[Finish]";
        let untagged = format!("```\n{body}\n```");
        let drawn = text(&lines(&untagged, &palette, 60));
        assert_eq!(
            drawn,
            text(&lines(&format!("```mermaid\n{body}\n```"), &palette, 60))
        );
        assert!(drawn.contains("◇ mermaid · copy source"), "{drawn}");
        assert_eq!(fence_sources(&untagged), [body]);
        for source in [
            format!("```text\n{body}\n```"),
            format!("```\n{body}"),
            format!("    {}", body.replace('\n', "\n    ")),
        ] {
            let shown = text(&lines(&source, &palette, 60));
            assert!(!shown.contains("◇ mermaid"), "{shown}");
            assert!(shown.contains("A[Start] --> B[Finish]"), "{shown}");
        }
        // No image protocol and no box-art form: the ordinary code block.
        let plain = Palette::from_theme(&Theme::new(Options::default())).with_images(false);
        let source = "```\nflowchart LR\n  A[Alpha] --> B[Beta] --> C[Gamma]\n```";
        let shown = text(&lines(source, &plain, 6));
        assert!(
            shown.contains("╭─") && shown.contains("│ flowchart LR"),
            "{shown}"
        );
        assert!(!shown.contains("◇ mermaid"), "{shown}");
    }

    #[test]
    fn mermaid_without_an_image_protocol_uses_text_or_source_never_a_raster() {
        let palette = Palette::from_theme(&Theme::new(Options::default())).with_images(false);
        let complex = "```mermaid\ngraph TD\n  subgraph G\n    A[Start] --> B[Finish]\n  end\n```";
        let rows = lines(complex, &palette, 80);
        let text = rows
            .iter()
            .flat_map(|row| row.prefix.iter().chain(&row.spans))
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert!(
            rows.iter().all(|row| row.image.is_none()),
            "no half-block raster"
        );
        assert!(text.contains("Start") && text.contains("Finish"), "{text}");
        assert!(text.contains("◇ mermaid · copy source"), "{text}");
        let mindmap = "```mermaid\nmindmap\n  root((Nexus))\n    Client\n    Core\n```";
        let rows = lines(mindmap, &palette, 80);
        let text = rows
            .iter()
            .flat_map(|row| row.prefix.iter().chain(&row.spans))
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert!(
            rows.iter().all(|row| row.image.is_none()),
            "no half-block raster"
        );
        assert!(text.contains("◇ mermaid · copy source"), "{text}");
        assert!(
            text.contains("mindmap") && text.contains("Client") && text.contains("Core"),
            "{text}"
        );
    }
    #[test]
    fn wrapped_link_segments_keep_their_destinations() {
        let palette = Palette::from_theme(&Theme::new(Options::default()));
        let rows = lines(
            "[wide link label](src/main.rs) and [site](https://example.test)",
            &palette,
            12,
        );
        let segments: Vec<_> = rows
            .iter()
            .flat_map(|row| wrap_linked_spans(&row.spans, &row.links, 8))
            .collect();
        let targets: Vec<_> = segments
            .iter()
            .flat_map(|(_, links)| links.iter().map(|(_, _, target)| target.as_str()))
            .collect();
        assert!(
            targets
                .iter()
                .filter(|target| **target == "src/main.rs")
                .count()
                >= 2
        );
        assert!(targets.contains(&"https://example.test"));
    }

    #[test]
    fn old_renderer_keeps_links_tables_and_fence_source_available() {
        let palette = Palette::from_theme(&Theme::new(Options::default()));
        let source = "# Title\n\n[link](https://example.test)\n\n| A | B |\n|---|---|\n| one | two |\n\n```mermaid\ngraph TD\n```";
        let rows = lines(source, &palette, 60);
        let text = rows
            .iter()
            .flat_map(|row| row.prefix.iter().chain(&row.spans))
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert!(text.contains("Title") && text.contains("https://example.test"));
        assert!(text.contains("one") && text.contains("two"));
        // The fence draws as a diagram with a copy action; its source stays available to Copy.
        assert!(text.contains("◇ mermaid · copy source"), "{text}");
        assert_eq!(fence_sources(source), ["graph TD"]);
    }

    fn row_text(row: &Row) -> String {
        row.prefix
            .iter()
            .chain(&row.spans)
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn table_separates_every_row_and_keeps_the_header_bold() {
        let palette = Palette::from_theme(&Theme::new(Options::default()));
        let rows = lines(
            "| | TUI | NSH |\n|---|---|---|\n| Changed | yes | yes |\n| Tests | pass | pass |",
            &palette,
            80,
        );
        let text: Vec<String> = rows.iter().map(row_text).collect();
        assert_eq!(text.iter().filter(|line| line.starts_with('├')).count(), 2);
        assert!(text.iter().any(|line| line.starts_with('┌')));
        assert!(text.iter().any(|line| line.starts_with('└')));
        let header = rows
            .iter()
            .find(|row| row_text(row).contains("TUI"))
            .unwrap();
        assert!(header
            .spans
            .iter()
            .any(|span| span.content.contains("TUI")
                && span.style.add_modifier.contains(Modifier::BOLD)));
    }

    #[test]
    fn fence_is_a_panel_block_with_a_rounded_frame() {
        let theme = Theme::new(Options::default());
        let palette = Palette::from_theme(&theme);
        let rows = lines("```python\ndef f():\n    return 1\n```", &palette, 40);
        let text: Vec<String> = rows.iter().map(row_text).collect();
        assert_eq!(
            text,
            ["  ╭─ python", "  │ def f():", "  │     return 1", "  ╰─"],
            "header, railed code, footer"
        );
        assert!(rows.iter().all(|r| r.bg.is_none() && r.fence == Some(0)));
        // The frame is muted, the code warning-coloured.
        let muted = theme.color("text.muted");
        assert_eq!(rows[0].spans[0].style.fg, muted);
        assert_eq!(rows[1].spans[1].style.fg, theme.color("status.warning"));
        let bare = lines("```\nx\n```", &palette, 40);
        assert_eq!(row_text(&bare[0]), "  ╭─");
    }

    #[test]
    fn inline_code_is_primary_on_panel_padded_and_never_accent() {
        let theme = Theme::new(Options::default());
        let palette = Palette::from_theme(&theme);
        let rows = lines("use `Loader.load` here", &palette, 60);
        let code = rows[0]
            .spans
            .iter()
            .find(|s| s.content.contains("Loader.load"))
            .unwrap();
        assert_eq!(code.content, " Loader.load ");
        assert_eq!(code.style.fg, theme.color("text.primary"));
        assert_eq!(code.style.bg, theme.color("surface.panel"));
        assert_ne!(code.style.fg, theme.color("interactive.accent"));
    }

    #[test]
    fn code_span_links_follow_the_path_rule() {
        for linked in [
            "homepage/video/logo_crt/",
            "reports/nexus-retro-crt.svg",
            "nexus-rune/src/rows.rs",
            "src/ui.rs:1820",
            "Cargo.toml",
            "README.md",
            ".gitignore",
            "main.py:12",
            "CARGO.TOML",
            "https://example.com/x",
            "origin/main",
            "src/ui.rs:1820:4",
        ] {
            assert_eq!(
                code_span_link(linked).as_deref(),
                Some(linked),
                "expected {linked:?} to link"
            );
        }
        for plain in [
            "",
            "cargo check",
            "7c0e0c4",
            "verb()",
            "\"mcp_call\" => \"MCP call\"",
            "900×1200",
            "v0.7.2",
            "0.10",
            "Tx::mods()",
            "--flag",
            "src/a.rs?x=1",
            "a,b",
            "Loader.load",
            "self.cache",
            "os.path",
            "example.com",
        ] {
            assert_eq!(
                code_span_link(plain),
                None,
                "expected {plain:?} not to link"
            );
        }
    }

    #[test]
    fn code_span_links_are_recorded_and_styled() {
        let theme = Theme::new(Options::default());
        let cache = Rc::new(RefCell::new(PathLinkCache::default()));
        cache
            .borrow_mut()
            .set("p", None, "src/ui.rs", PathKind::File);
        cache
            .borrow_mut()
            .set("p", None, "Cargo.toml", PathKind::File);
        let palette = Palette::from_theme(&theme).with_path_links(cache, Some("p".into()), None);
        let rows = lines(
            "See `src/ui.rs:1820` and `Cargo.toml`, not `cargo check`.",
            &palette,
            80,
        );
        let row = rows.first().unwrap();
        let destinations: Vec<&str> = row
            .links
            .iter()
            .map(|(_, destination)| destination.as_str())
            .collect();
        assert_eq!(
            destinations,
            ["src/ui.rs:1820", "Cargo.toml"],
            "only code-span paths become links"
        );
        let link = row
            .spans
            .iter()
            .find(|span| span.content.contains("src/ui.rs:1820"))
            .unwrap();
        assert_eq!(link.style.fg, theme.color("text.primary"));
        assert_eq!(link.style.bg, theme.color("surface.panel"));
        assert!(link.style.add_modifier.contains(Modifier::UNDERLINED));
        let plain = row
            .spans
            .iter()
            .find(|span| span.content.contains("cargo check"))
            .unwrap();
        assert_eq!(plain.style.fg, theme.color("text.primary"));
    }

    #[test]
    fn code_span_path_links_require_an_existing_path() {
        let theme = Theme::new(Options::default());
        let cache = Rc::new(RefCell::new(PathLinkCache::default()));
        cache
            .borrow_mut()
            .set("p", None, "src/a.rs", PathKind::File);
        cache.borrow_mut().set("p", None, "reports", PathKind::Dir);
        cache.borrow_mut().set("p", None, "/btw", PathKind::Missing);
        let palette =
            Palette::from_theme(&theme).with_path_links(cache.clone(), Some("p".into()), None);
        let rows = lines(
            "`src/a.rs` `reports/` `/btw` `missing/file.rs` `https://example.com/x` `unknown/dir`",
            &palette,
            100,
        );
        let destinations: Vec<&str> = rows
            .iter()
            .flat_map(|row| row.links.iter())
            .map(|(_, destination)| destination.as_str())
            .collect();
        assert_eq!(
            destinations,
            ["src/a.rs", "reports/", "https://example.com/x"],
            "existing file/dir and URLs link; missing and unknown paths do not"
        );
        let url = rows
            .iter()
            .flat_map(|row| row.spans.iter())
            .find(|span| span.content.contains("https://example.com/x"))
            .unwrap();
        assert_eq!(url.style.fg, theme.color("text.primary"));
        assert!(url.style.add_modifier.contains(Modifier::UNDERLINED));
        let missing = rows
            .iter()
            .flat_map(|row| row.spans.iter())
            .find(|span| span.content.contains("/btw"))
            .unwrap();
        assert!(!missing.style.add_modifier.contains(Modifier::UNDERLINED));
        assert_eq!(missing.style.fg, theme.color("text.primary"));
    }

    #[test]
    fn code_span_unknown_paths_are_batched_once_with_suffix_stripped() {
        let theme = Theme::new(Options::default());
        let cache = Rc::new(RefCell::new(PathLinkCache::default()));
        let palette = Palette::from_theme(&theme).with_path_links(
            cache.clone(),
            Some("p".into()),
            Some("s".into()),
        );
        let _ = lines(
            "`src/a.rs:12` `src/a.rs:12:4` `src/b.rs:9` `src/a.rs` `src/a.rs`",
            &palette,
            100,
        );
        let _ = lines("`src/a.rs:1` `src/b.rs`", &palette, 100);
        let requests = cache.borrow_mut().take_requests();
        assert_eq!(
            requests,
            vec![(
                "p".to_owned(),
                Some("s".to_owned()),
                vec!["src/a.rs".to_owned(), "src/b.rs".to_owned(),],
            )],
            "each unique path is queued once with its line suffix stripped"
        );
        assert!(cache.borrow_mut().take_requests().is_empty());
        let _ = lines("`src/a.rs:99`", &palette, 100);
        assert!(
            cache.borrow_mut().take_requests().is_empty(),
            "pending paths are not requested again"
        );
        cache.borrow_mut().finish(
            "p",
            Some("s"),
            &["src/a.rs".to_owned()],
            Some(&HashMap::from([("src/a.rs".to_owned(), PathKind::File)])),
        );
        let rows = lines("`src/a.rs:99`", &palette, 100);
        assert_eq!(rows[0].links.len(), 1);
    }

    #[test]
    fn headings_quotes_lists_and_links_follow_d08() {
        let theme = Theme::new(Options::default());
        let palette = Palette::from_theme(&theme);
        let src = "# Title\n\n### Small\n\n> quoted\n\n- one\n  - two\n\n[site](https://a.test) and [f](src/a.py:42)";
        let rows = lines(src, &palette, 60);
        let text: Vec<String> = rows.iter().map(row_text).collect();
        assert_eq!(text[0], "Title");
        assert_eq!(text[1], "─────", "H1 underline is as wide as the text");
        assert_eq!(rows[0].spans[0].style.fg, theme.color("text.primary"));
        assert!(rows[0].spans[0].style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(rows[1].spans[0].style.fg, theme.color("text.muted"));
        let small = rows.iter().find(|r| row_text(r) == "Small").unwrap();
        assert_eq!(small.spans[0].style.fg, theme.color("text.secondary"));
        let quote = rows
            .iter()
            .find(|r| row_text(r).contains("quoted"))
            .unwrap();
        assert_eq!(quote.prefix[0].content, "│ ");
        assert_eq!(quote.prefix[0].style.fg, theme.color("border.strong"));
        assert!(text.iter().any(|t| t == "• one"));
        assert!(text.iter().any(|t| t.trim_start() == "◦ two"));
        let link = rows.last().unwrap();
        let site = link.spans.iter().find(|s| s.content == "site").unwrap();
        assert_eq!(site.style.fg, theme.color("text.primary"));
        assert!(site.style.add_modifier.contains(Modifier::UNDERLINED));
        let all = row_text(link);
        assert!(all.contains("(https://a.test)"), "{all}");
        assert!(
            !all.contains("(src/a.py:42)"),
            "a file link shows only its text: {all}"
        );
    }
}
