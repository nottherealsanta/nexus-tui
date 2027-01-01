//! The session timeline: every model-visible item in order, plus the execution
//! diagnostics Core keeps beside it.
//!
//! The builder is pure and shared by drawing and by keyboard/mouse interaction:
//! it produces both the styled lines and a list of `Block`s (the foldable,
//! selectable units). Folding changes how much is drawn, never what exists.
//! Nothing here talks to Core or to the terminal beyond `Theme`.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::rc::Rc;

use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use serde_json::Value;

use crate::app::App;
use crate::text::{self, truncate, width};
use crate::theme::Theme;

const CANVAS: &str = "surface.canvas";
const PRIMARY: &str = "text.primary";
const SECONDARY: &str = "text.secondary";
const MUTED: &str = "text.muted";
const FAINT: &str = "text.faint";
const ACCENT: &str = "interactive.accent";
/// Assistant prose starts 3 cells in, aligned with the user text after the
/// fold marker and its space (DESIGN_PLAN.md D04).
const ASSISTANT_INDENT: usize = 3;
/// Groups, members, child cards and notices share one icon column and label edge.
const ACTIVITY_INDENT: usize = 3;

#[derive(Clone)]
pub struct TLine {
    pub spans: Vec<Span<'static>>,
    pub bg: Option<Style>,
    /// A full-width band row (the user message, DESIGN_PLAN.md D04): the
    /// background spans the whole page width and the rail `▌` is drawn at its
    /// left edge in this style.
    pub rail: Option<Style>,
    /// The line belongs to the focused block: the `▌` focus bar is drawn in
    /// the gutter (there is no selection fill).
    pub focus: bool,
    /// Section heading identity, independent of its displayed text.
    pub context_section: Option<String>,
    /// Switch index and marker/name cell offsets within this line.
    pub context_items: Vec<(usize, usize, usize, usize)>,
    /// The whole line is a collapsed paste's marker: clicking it opens the text.
    pub paste: Option<Rc<PasteText>>,
    pub chips: Vec<(usize, usize, Rc<PasteText>)>,
    /// Cells the whole row (band, rail and spans) is drawn in from the page's
    /// left edge: a fork's expanded inherited messages sit inside their block.
    pub indent: u16,
    pub links: Vec<(usize, usize, String)>,
}

/// A collapsed text paste in a user message: the marker shown and the full text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteText {
    pub marker: String,
    pub text: String,
    pub label: Option<String>,
}

type PasteRowItem = (String, Option<(usize, Rc<PasteText>)>);
type PasteRows = Vec<Vec<PasteRowItem>>;

/// Lay out a user message's plain text and inline chips: the text word-wraps
/// like any other message, while each chip stays whole on one row.
struct PasteFlow {
    rows: PasteRows,
    used: usize,
    pending: String,
    width: usize,
}

impl PasteFlow {
    fn new(width: usize) -> Self {
        Self {
            rows: vec![Vec::new()],
            used: 0,
            pending: String::new(),
            width: width.max(1),
        }
    }

    fn append_text(&mut self, text: &str) {
        let row = self.rows.last_mut().expect("at least one row");
        if let Some((line, None)) = row.last_mut() {
            line.push_str(text);
        } else {
            row.push((text.to_owned(), None));
        }
    }

    fn flush_pending(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        self.append_text(&pending);
        self.used += width(&pending);
    }

    /// A forced row break. Trailing spaces stay only when they fit.
    fn newline(&mut self) {
        if !self.pending.is_empty() {
            if self.used + width(&self.pending) <= self.width {
                self.flush_pending();
            } else {
                self.pending.clear();
            }
        }
        self.rows.push(Vec::new());
        self.used = 0;
    }

    fn word(&mut self, word: &str) {
        let word_width = width(word);
        let pending_width = width(&self.pending);
        if self.used > 0 && self.used + pending_width + word_width > self.width {
            self.rows.push(Vec::new());
            self.used = 0;
            self.pending.clear();
        }
        self.flush_pending();
        if word_width <= self.width {
            self.append_text(word);
            self.used += word_width;
            return;
        }
        // A token longer than the row hard-splits, as in `text::wrap`.
        for (i, part) in text::wrap_line(word, self.width).into_iter().enumerate() {
            if i > 0 {
                self.rows.push(Vec::new());
                self.used = 0;
            }
            let part_width = width(&part);
            self.append_text(&part);
            self.used += part_width;
        }
    }

    fn chip(&mut self, text: String, chip: (usize, Rc<PasteText>)) {
        let chip_width = width(&text);
        let pending_width = width(&self.pending);
        if self.used > 0 && self.used + pending_width + chip_width > self.width {
            self.rows.push(Vec::new());
            self.used = 0;
            self.pending.clear();
        }
        self.flush_pending();
        self.rows
            .last_mut()
            .expect("at least one row")
            .push((text, Some(chip)));
        self.used += chip_width;
    }

    fn text(&mut self, text: &str) {
        let mut word = String::new();
        for c in text.chars() {
            match c {
                '\n' => {
                    if !word.is_empty() {
                        self.word(&word);
                        word.clear();
                    }
                    self.newline();
                }
                c if c.is_whitespace() => {
                    if !word.is_empty() {
                        self.word(&word);
                        word.clear();
                    }
                    self.pending.push(c);
                }
                _ => word.push(c),
            }
        }
        if !word.is_empty() {
            self.word(&word);
        }
    }

    fn finish(mut self) -> PasteRows {
        if !self.pending.is_empty() && self.used + width(&self.pending) <= self.width {
            self.flush_pending();
        }
        self.rows
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Context,
    Turn,
    User,
    Assistant,
    Code,
    Table,
    Reasoning,
    Group,
    Tool,
    Notice,
    Footer,
    /// The handoff summary a continued session starts from; Enter shows it whole.
    Handoff,
    Diagnostic,
    Child,
    Older,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub key: String,
    pub kind: BlockKind,
    /// First and one-past-last visible line.
    pub start: usize,
    pub end: usize,
    pub turn: Option<usize>,
    /// Keyboard/pointer selectable.
    pub focusable: bool,
    /// Enter/Space or a click toggles it.
    pub toggle: bool,
    /// When set, this block's default depends on its live state.
    pub default_open: Option<bool>,
    /// Sub agent to open, or message ID to copy for a turn/user block.
    pub target: Option<String>,
    /// A tool whose detail is longer than the head and tail the UI shows.
    pub clipped: bool,
    /// Structured facts for the `Subagent done` modal; `target` stays the exact model text.
    pub subagent: Option<SubagentNotice>,
}

/// A finished subagent's notice, from Core's metadata or an older notice's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentNotice {
    pub session_id: String,
    pub agent: String,
    pub title: String,
    /// `model/effort`, as a child card names it.
    pub model: String,
    /// Formatted duration (`5m 10s`), when known.
    pub duration: String,
    /// `finished`, `failed` or `interrupted`.
    pub state: String,
}

/// One compaction timeline entry built from the session's `handoff` / `stopped_handoffs`.
#[derive(Clone)]
struct CompactItem {
    time: f64,
    key: String,
    text: String,
    stopped: bool,
    /// (button label, click/Enter target, disabled)
    button: Option<(String, String, bool)>,
}

pub struct Timeline {
    pub lines: Vec<Rc<TLine>>,
    pub blocks: Vec<Block>,
    pub turns: usize,
    /// Keys of the activity groups that are live (running or waiting) now.
    pub live_groups: Vec<String>,
    /// Image previews drawn over blank lines reserved in the user band.
    pub previews: Vec<crate::images::Preview>,
    /// The first row of the first user message, when the timeline has one. The
    /// first prompt's view anchors it to the top of the viewport.
    pub first_user_row: Option<usize>,
    /// Each rendered user message's id and its opening row.
    pub user_rows: Vec<(String, usize)>,
    /// The build baked the animation frame into a glyph (a spinner, the group
    /// shimmer or a flash), so only the same frame may reuse these lines.
    pub animated: bool,
    /// The build baked the wall clock into a live duration (a running tool or a
    /// busy child card), so these lines are only current within one second.
    pub clocked: bool,
}

/// A fork's open inherited messages sit this far in, so their bands and rows
/// start under the block's chevron, as a group's members do.
const FORK_INDENT: usize = ACTIVITY_INDENT;

/// Where the timeline is relative to a fork's inherited messages.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ForkRegion {
    Before,
    /// Open: rows from `line` and previews from `preview` are inherited ones;
    /// `bw` is the width to restore.
    Open {
        line: usize,
        preview: usize,
        bw: usize,
    },
    Folded,
    After,
}

/// Frames a finished group's glyph flashes the accent (DESIGN_PLAN.md D06).
pub fn flash_frames() -> usize {
    use crate::theme::{motion_durations, shimmer_motion};
    (motion_durations().flash_ms / shimmer_motion().frame_ms.max(1)) as usize
}

/// Bound on rendered-body cache bytes per app. Long histories (1,000 messages
/// of ~1.2 KB) fit; a much larger history evicts its oldest entries first.
const CACHE_BYTES: usize = 32 * 1024 * 1024;

fn hash_str(text: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(text, &mut h);
    std::hash::Hasher::finish(&h)
}

/// Every theme token that can change a rendered timeline body. The mode/tier
/// are already resolved into these colours; `ascii` changes glyphs.
pub fn theme_fingerprint(theme: &Theme) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for token in [
        "text.primary",
        "text.secondary",
        "text.muted",
        "text.faint",
        "interactive.accent",
        "interactive.focus",
        "border.default",
        "border.strong",
        "status.info",
        "status.success",
        "status.warning",
        "status.error",
        "status.interrupted",
        "surface.canvas",
        "surface.panel",
        "surface.raised",
        "diff.add",
        "diff.del",
        "diff.add_bg",
        "diff.del_bg",
    ] {
        theme.color(token).hash(&mut h);
    }
    theme.opts.ascii.hash(&mut h);
    std::hash::Hasher::finish(&h)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct DetailKey {
    name: u64,
    args: u64,
    args_len: usize,
    output: u64,
    output_len: usize,
    error: u64,
    error_len: usize,
    diff: u64,
    media: u64,
    is_error: bool,
    raw: bool,
    /// Content width the rows were wrapped to.
    width: usize,
    /// Theme/glyph fingerprint.
    theme: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct MarkdownKey {
    text: u64,
    text_len: usize,
    full: u64,
    full_len: usize,
    width: usize,
    palette: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct WrapKey {
    text: u64,
    text_len: usize,
    width: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct DocumentKey {
    text: u64,
    text_len: usize,
    width: usize,
    palette: u64,
}

#[derive(Clone)]
struct CachedFence {
    /// Relative to the first line of the cached body.
    start: usize,
    end: usize,
    index: usize,
    source: String,
    kind: BlockKind,
}

#[derive(Clone)]
struct CachedMarkdown {
    lines: Vec<Rc<TLine>>,
    fences: Vec<CachedFence>,
    bytes: usize,
}

impl CachedMarkdown {
    fn capture(lines: &[Rc<TLine>], blocks: &[Block], base: usize) -> Self {
        let mut bytes = std::mem::size_of_val(lines);
        for line in lines {
            bytes += std::mem::size_of_val(line.spans.as_slice());
            bytes += line
                .spans
                .iter()
                .map(|span| span.content.len())
                .sum::<usize>();
        }
        let fences: Vec<CachedFence> = blocks
            .iter()
            .filter(|block| matches!(block.kind, BlockKind::Code | BlockKind::Table))
            .filter_map(|block| {
                let (_, index) = block.key.rsplit_once(':')?;
                Some(CachedFence {
                    start: block.start.checked_sub(base)?,
                    end: block.end.checked_sub(base)?,
                    index: index.parse().ok()?,
                    source: block.target.clone().unwrap_or_default(),
                    kind: block.kind,
                })
            })
            .collect();
        bytes += fences
            .iter()
            .map(|fence| fence.source.len() + std::mem::size_of::<CachedFence>())
            .sum::<usize>();
        Self {
            lines: lines.to_vec(),
            fences,
            bytes,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum CacheKey {
    Markdown(MarkdownKey),
    Wrap(WrapKey),
    Detail(DetailKey),
    Document(DocumentKey),
}

enum CacheEntry {
    Markdown(CachedMarkdown),
    Wrap(Vec<String>),
    Detail(ToolDetail),
    Document(std::rc::Rc<Document>),
}

/// A rendered Markdown document: its rows, and the diagrams painted over the
/// blank rows reserved for them.
#[derive(Default)]
pub struct Document {
    pub lines: Vec<ratatui::text::Line<'static>>,
    pub images: Vec<crate::images::Preview>,
}

impl CacheEntry {
    fn bytes(&self) -> usize {
        match self {
            Self::Markdown(entry) => entry.bytes,
            Self::Wrap(rows) => rows
                .iter()
                .map(|row| row.len() + std::mem::size_of::<String>())
                .sum(),
            Self::Detail(detail) => {
                std::mem::size_of::<ToolDetail>()
                    + detail
                        .rows
                        .iter()
                        .map(|row| {
                            std::mem::size_of_val(row.as_slice())
                                + row.iter().map(|span| span.content.len()).sum::<usize>()
                        })
                        .sum::<usize>()
            }
            Self::Document(document) => {
                let lines = &document.lines;
                document
                    .images
                    .iter()
                    .map(|image| image.data_url.len())
                    .sum::<usize>()
                    + std::mem::size_of_val(lines.as_slice())
                    + lines
                        .iter()
                        .map(|line| {
                            std::mem::size_of_val(line.spans.as_slice())
                                + line
                                    .spans
                                    .iter()
                                    .map(|span| span.content.len())
                                    .sum::<usize>()
                        })
                        .sum::<usize>()
            }
        }
    }
}

/// Rendered bodies and wrapped plain text, keyed by their complete inputs.
///
/// A cache is held by one `App` (not a thread-local) so memory is bounded per
/// session, views that leave the app can be dropped with it, and tests cannot
/// share stale entries. Entries are FIFO-evicted once the byte cap is reached.
pub struct LayoutCache {
    entries: HashMap<CacheKey, CacheEntry>,
    order: std::collections::VecDeque<CacheKey>,
    bytes: usize,
    limit: usize,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl Default for LayoutCache {
    fn default() -> Self {
        Self::with_limit(CACHE_BYTES)
    }
}

impl LayoutCache {
    pub fn with_limit(limit: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: std::collections::VecDeque::new(),
            bytes: 0,
            limit,
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// `(hits, misses, evictions)` since the app started.
    pub fn stats(&self) -> (u64, u64, u64) {
        (self.hits, self.misses, self.evictions)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.bytes = 0;
    }

    fn markdown(&mut self, key: MarkdownKey) -> Option<CachedMarkdown> {
        match self.entries.get(&CacheKey::Markdown(key)) {
            Some(CacheEntry::Markdown(entry)) => {
                self.hits += 1;
                Some(entry.clone())
            }
            _ => {
                self.misses += 1;
                None
            }
        }
    }

    fn put_markdown(&mut self, key: MarkdownKey, entry: CachedMarkdown) {
        self.insert(CacheKey::Markdown(key), CacheEntry::Markdown(entry));
    }

    fn wrapped(&mut self, key: WrapKey) -> Option<Vec<String>> {
        match self.entries.get(&CacheKey::Wrap(key)) {
            Some(CacheEntry::Wrap(rows)) => {
                self.hits += 1;
                Some(rows.clone())
            }
            _ => {
                self.misses += 1;
                None
            }
        }
    }

    fn put_wrapped(&mut self, key: WrapKey, rows: &[String]) {
        self.insert(CacheKey::Wrap(key), CacheEntry::Wrap(rows.to_vec()));
    }

    fn detail(&mut self, key: DetailKey) -> Option<ToolDetail> {
        match self.entries.get(&CacheKey::Detail(key)) {
            Some(CacheEntry::Detail(detail)) => {
                self.hits += 1;
                Some(detail.clone())
            }
            _ => {
                self.misses += 1;
                None
            }
        }
    }

    fn put_detail(&mut self, key: DetailKey, detail: ToolDetail) {
        self.insert(CacheKey::Detail(key), CacheEntry::Detail(detail));
    }

    /// A whole Markdown document (the file view's preview), rendered to the
    /// same rows the timeline uses. One entry per open file and width.
    pub fn document(
        &mut self,
        text: &str,
        width: usize,
        palette: &crate::markdown::Palette,
    ) -> std::rc::Rc<Document> {
        let width = width.max(1);
        let key = DocumentKey {
            text: hash_str(text),
            text_len: text.len(),
            width,
            palette: palette.fingerprint(),
        };
        if let Some(CacheEntry::Document(lines)) = self.entries.get(&CacheKey::Document(key)) {
            self.hits += 1;
            return lines.clone();
        }
        self.misses += 1;
        let mut lines = Vec::new();
        let mut images = Vec::new();
        for row in crate::markdown::lines(text, palette, width) {
            if row.blank {
                lines.push(ratatui::text::Line::default());
                continue;
            }
            if let Some((data_url, columns, rows)) = row.image {
                let column: usize = row
                    .prefix
                    .iter()
                    .map(|span| crate::text::width(&span.content))
                    .sum();
                images.push(crate::images::Preview {
                    start: lines.len(),
                    column,
                    width: columns.min(width.saturating_sub(column)),
                    rows,
                    key: format!("document:{}", row.fence.unwrap_or(lines.len())),
                    name: "mermaid diagram".into(),
                    data_url,
                    artifact: None,
                });
                for _ in 0..rows {
                    lines.push(ratatui::text::Line::default());
                }
                continue;
            }
            let prefix_width: usize = row
                .prefix
                .iter()
                .map(|span| crate::text::width(&span.content))
                .sum();
            let body_width = width.saturating_sub(prefix_width).max(1);
            for (index, part) in crate::markdown::wrap_spans(&row.spans, body_width)
                .into_iter()
                .enumerate()
            {
                let mut spans = if index == 0 {
                    row.prefix.clone()
                } else {
                    vec![ratatui::text::Span::raw(" ".repeat(prefix_width))]
                };
                spans.extend(part);
                let mut line = ratatui::text::Line::from(spans);
                if let Some(background) = row.bg {
                    line = line.style(ratatui::style::Style::default().bg(background));
                }
                lines.push(line);
            }
        }
        let document = std::rc::Rc::new(Document { lines, images });
        self.insert(
            CacheKey::Document(key),
            CacheEntry::Document(document.clone()),
        );
        document
    }

    fn insert(&mut self, key: CacheKey, entry: CacheEntry) {
        let bytes = entry.bytes();
        if let Some(old) = self.entries.remove(&key) {
            self.bytes = self.bytes.saturating_sub(old.bytes());
        } else {
            self.order.push_back(key);
        }
        self.bytes += bytes;
        self.entries.insert(key, entry);
        while self.bytes > self.limit && self.entries.len() > 1 {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if let Some(entry) = self.entries.remove(&old) {
                self.bytes = self.bytes.saturating_sub(entry.bytes());
                self.evictions += 1;
            }
        }
    }
}

/// Turn facts gathered from messages, the stored turns' summaries and the
/// running turn's live events (usage, steps, model, end reason).
#[derive(Debug, Clone, Default)]
struct TurnMeta {
    start_msg: usize,
    start_time: f64,
    end_time: f64,
    finished_time: Option<f64>,
    input: u64,
    cached: u64,
    output: u64,
    reasoning: u64,
    steps: u64,
    tools: u64,
    models: Vec<String>,
    stop: Option<String>,
    running: bool,
    /// A later user message exists, so this turn cannot still be running.
    followed: bool,
    error: Option<(String, String)>,
    end_event: bool,
    /// The newest stored turn's status, when the turn has summaries and no
    /// live events after them.
    status: Option<String>,
    /// The newest stored summary's checks.
    checks: Option<crate::status::Checks>,
    /// Requests ran whose usage Core does not know (never shown as zero).
    unknown_usage: bool,
    effort: Option<String>,
    /// Time-weighted output speed: sum of output tokens and sum of
    /// output_tokens / output_tps over requests that report both.
    speed_tokens: u64,
    speed_seconds: f64,
    /// The conversation ends with an assistant message.
    ends_on_assistant: bool,
    /// Live events of the running turn fall in this turn.
    live: bool,
}

impl TurnMeta {
    fn duration(&self) -> f64 {
        (self.end_time - self.start_time).max(0.0)
    }
    fn has_usage(&self) -> bool {
        self.input + self.cached + self.output + self.reasoning > 0
    }
    fn speed_tps(&self) -> Option<f64> {
        (self.speed_tokens > 0 && self.speed_seconds > 0.0)
            .then(|| self.speed_tokens as f64 / self.speed_seconds)
    }
}

#[derive(Clone, Hash)]
struct MediaInfo {
    name: String,
    mime: String,
    artifact: String,
}

struct Done {
    output: String,
    is_error: bool,
    /// Images the tool returned (K8).
    media: Vec<MediaInfo>,
    /// Claude's own subagent for this call (external worker), as read-only nested rows; empty for every other tool.
    side: Vec<String>,
    /// The exact unified diff Core computed for a line-range edit (user-only).
    diff: Option<String>,
}

/// The rows of a Claude subagent nested in its calling tool's card. NSH `sidechainLines` writes the same words.
fn sidechain_lines(side: &Value) -> Vec<String> {
    let Some(entries) = side["entries"].as_array() else {
        return Vec::new();
    };
    let clip = |text: &str, limit: usize| {
        let line = text.lines().next().unwrap_or("").trim();
        if line.chars().count() > limit {
            format!("{}…", line.chars().take(limit - 1).collect::<String>())
        } else {
            line.to_owned()
        }
    };
    let mut head = vec!["Claude subagent".to_owned()];
    for key in ["agent_type", "description"] {
        if let Some(text) = side[key].as_str().filter(|t| !t.is_empty()) {
            head.push(clip(text, 60));
        }
    }
    if side["finished"].as_bool() != Some(true) {
        head.push("not finished when the turn ended".into());
    }
    let mut out = vec![format!("╭ {}", head.join(" · "))];
    for entry in entries {
        let text = |name: &str| entry[name].as_str().unwrap_or("");
        out.push(match entry["kind"].as_str() {
            Some("prompt") => format!("│ prompt: {}", clip(text("text"), 110)),
            Some("text") => format!("│ {}", clip(text("text"), 120)),
            Some("tool") => format!("│ {} {}", text("name"), clip(text("input"), 100)),
            Some("result") => format!(
                "│ → {}{}",
                if entry["error"].as_bool() == Some(true) {
                    "error: "
                } else {
                    ""
                },
                clip(text("output"), 110)
            ),
            _ => continue,
        });
    }
    if side["clipped"].as_bool() == Some(true) {
        out.push("│ … later entries were not recorded".into());
    }
    out.push("╰ read-only; Nexus did not run these tools".into());
    out
}

enum Activity<'a> {
    Thought(&'a crate::api::Message, usize, &'a Value),
    /// Reasoning still streaming, owned by the model until its message arrives.
    StreamingThought(&'a str),
    Tool {
        id: String,
        name: String,
        args: String,
    },
}

/// A tool call's timing and outcome: from the turn summary's `tools`, or the
/// running turn's live `tool_start` / `tool_end`.
#[derive(Default)]
struct ToolTrace {
    start: Option<f64>,
    end: Option<f64>,
    failed: bool,
    /// The failed output a live `tool_end` carried (a summary has none; the
    /// result message has it).
    error: Option<String>,
}

pub fn build(app: &App, t: &Theme, frame: usize, width: usize) -> Timeline {
    build_at(app, t, frame, width, crate::app::now_secs())
}

/// `build` with the wall clock (`now`) a busy child card counts up to, supplied by the caller
/// so tests can step the clock and a once-a-second rebuild only changes the live cards.
pub fn build_at(app: &App, t: &Theme, frame: usize, width: usize, now: f64) -> Timeline {
    let mut b = Builder {
        app,
        t,
        frame,
        now,
        bw: width.saturating_sub(2).max(8),
        fingerprint: theme_fingerprint(t),
        out: Vec::new(),
        blocks: Vec::new(),
        previews: Vec::new(),
        first_user_row: None,
        user_rows: Vec::new(),
        turn: None,
        denied: HashSet::new(),
        live_groups: Vec::new(),
        followups: HashMap::new(),
        animated: std::cell::Cell::new(false),
        clocked: std::cell::Cell::new(false),
    };
    b.run();
    if let Some(rows) = app
        .viewed_id()
        .and_then(|id| app.ui.pending_messages.get(id))
    {
        for row in rows {
            let bg = t.role_style("user_text");
            let muted = b.st(MUTED, "surface.panel");
            let mut lines = vec![String::new()];
            lines.extend(row.images.iter().map(|image| format!("[{}]", image.name)));
            lines.extend(text::wrap(&row.text, b.bw.saturating_sub(3).max(1)));
            lines.push("sending…".to_owned());
            lines.push(String::new());
            for line in lines {
                b.out.push(Rc::new(TLine {
                    spans: vec![Span::styled(format!("   {line}"), muted)],
                    bg: Some(bg),
                    rail: Some(muted),
                    focus: false,
                    context_section: None,
                    context_items: Vec::new(),
                    paste: None,
                    chips: Vec::new(),
                    indent: 0,
                    links: Vec::new(),
                }));
            }
        }
    }
    Timeline {
        lines: b.out,
        blocks: b.blocks,
        turns: b.turn.map_or(0, |n| n + 1),
        live_groups: b.live_groups,
        previews: b.previews,
        first_user_row: b.first_user_row,
        user_rows: b.user_rows,
        animated: b.animated.get(),
        clocked: b.clocked.get(),
    }
}

struct Builder<'a> {
    app: &'a App,
    t: &'a Theme,
    frame: usize,
    /// The wall clock a busy child card counts up to.
    now: f64,
    /// Content width (one cell of breathing room on each side).
    bw: usize,
    /// Resolved theme colours and glyph mode for cache keys.
    fingerprint: u64,
    out: Vec<Rc<TLine>>,
    blocks: Vec<Block>,
    previews: Vec<crate::images::Preview>,
    /// Set once, at the first row of the first user message.
    first_user_row: Option<usize>,
    /// Every rendered user message's id and opening row.
    user_rows: Vec<(String, usize)>,
    turn: Option<usize>,
    denied: HashSet<String>,
    live_groups: Vec<String>,
    /// Child session id -> the last `message_session` call that re-rendered its card.
    followups: HashMap<String, String>,
    /// Set when a frame-dependent glyph was emitted; see [`Timeline::animated`].
    animated: std::cell::Cell<bool>,
    /// Set when a duration read the wall clock; see [`Timeline::clocked`].
    clocked: std::cell::Cell<bool>,
}

fn json_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn arg_json(args: &str) -> Option<Value> {
    serde_json::from_str(args).ok()
}

/// A finished background bash job, in the current prefix or the one stored by older sessions.
fn is_background_done(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with("→ Background Shell Done:") || t.starts_with("[Notification: background bash")
}

/// Core's old notice text for a finished child: `Sub agent ses_… (agent build) finished.`
/// The structured metadata is preferred; this keeps sessions stored before it readable.
fn parse_subagent_notice(text: &str) -> Option<(String, String, String)> {
    let body = text.strip_prefix("[Notification: sub agent finished]")?;
    let line = body.lines().map(str::trim).find(|l| !l.is_empty())?;
    let rest = line.strip_prefix("Sub agent ")?;
    let (session_id, rest) = rest.split_once(" (")?;
    let (label, outcome) = rest.split_once(") ")?;
    let state = if outcome.starts_with("finished") {
        "finished"
    } else if outcome.starts_with("failed") {
        "failed"
    } else if outcome.starts_with("was interrupted by the user") {
        "interrupted"
    } else {
        return None;
    };
    let agent = label.strip_prefix("agent ").unwrap_or(label);
    Some((session_id.to_owned(), agent.to_owned(), state.to_owned()))
}

/// A finished subagent's notice facts: Core metadata when present, else the
/// older text plus the child session the clients already know.
pub(crate) fn subagent_notice(
    m: &crate::api::Message,
    sessions: &std::collections::BTreeMap<String, crate::api::Session>,
) -> Option<SubagentNotice> {
    let meta = m.notices.iter().find(|n| n.kind == "subagent");
    let (session_id, agent, state) = match meta {
        Some(n) => (n.session_id.clone(), n.agent.clone(), n.state.clone()),
        None => parse_subagent_notice(&parts_text(m))?,
    };
    let child = sessions.get(&session_id);
    let title = meta
        .map(|n| n.title.clone())
        .filter(|t| !t.is_empty())
        .or_else(|| child.map(|s| s.title.clone()))
        .unwrap_or_default();
    let model = meta
        .and_then(|n| n.model.clone())
        .filter(|m| !m.is_empty())
        .or_else(|| child.and_then(|s| s.model.clone()))
        .unwrap_or_default();
    let effort = meta.and_then(|n| n.effort.clone()).or_else(|| {
        child
            .and_then(|s| s.extra.get("effort").and_then(Value::as_str))
            .map(str::to_owned)
    });
    let effort = effort.filter(|e| !e.is_empty() && e != "default" && e != "none");
    let model = match effort {
        Some(effort) if !model.is_empty() => format!("{model}/{effort}"),
        _ => model,
    };
    let duration = meta
        .and_then(|n| n.duration)
        .or_else(|| child.map(|s| (s.updated - s.created).max(0.0)))
        .map(fmt_duration)
        .unwrap_or_default();
    Some(SubagentNotice {
        session_id,
        agent,
        title,
        model,
        duration,
        state,
    })
}

/// Strip one-line Markdown emphasis markers (`**bold**`, `*italic*`, `~~gone~~`,
/// `__bold__`, `_italic_`) from a thought preview. Underscores inside words stay.
pub(crate) fn plain_preview(text: &str) -> String {
    let mut out = text.to_owned();
    for marker in ["**", "__", "~~", "*", "_"] {
        out = strip_pair(&out, marker, marker == "_");
    }
    out
}

fn strip_pair(text: &str, marker: &str, word_boundary: bool) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find(marker) {
        out.push_str(&rest[..start]);
        let after = &rest[start + marker.len()..];
        let boundary_ok = !word_boundary
            || !rest[..start]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric);
        let Some(end) = after.find(marker).filter(|end| *end > 0) else {
            out.push_str(marker);
            rest = after;
            continue;
        };
        let inner = &after[..end];
        let close_ok = !word_boundary
            || !after[end + marker.len()..]
                .chars()
                .next()
                .is_some_and(char::is_alphanumeric);
        if boundary_ok && close_ok {
            out.push_str(inner);
            rest = &after[end + marker.len()..];
        } else {
            out.push_str(marker);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// The fixed header's worktree line for a session started with the worktree switch (plan 48):
/// the text and whether it warns (a turn ended and the agent did not move).
pub(crate) fn worktree_status(session: &crate::api::Session) -> Option<(String, bool)> {
    let request = session.extra.get("worktree_request")?;
    let branch = |key: &str| {
        request[key]
            .as_str()
            .filter(|b| !b.is_empty())
            .map(str::to_owned)
    };
    match request["state"].as_str()? {
        "entered" => Some((
            format!(
                "\u{2325} {} \u{00b7} worktree entered",
                branch("entered_branch").unwrap_or_else(|| "detached".into())
            ),
            false,
        )),
        "not_entered" => Some((
            "\u{2325} new worktree requested \u{00b7} not entered".to_owned(),
            true,
        )),
        _ => Some(("\u{2325} new worktree requested".to_owned(), false)),
    }
}

pub(crate) fn is_notice(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with("→ Background Shell Done:")
        || t.starts_with("[Nexus notice:")
        || t.starts_with("[Nexus recovery:")
        || t.starts_with("[Notification:")
}

fn is_diagnostic(e: &crate::api::Event) -> bool {
    is_manager_reply(e) || is_interrupt(e)
}

/// Ten braille cells whose dots travel on three slow waves while a handoff summary is written.
fn compacting_wave(t: f32) -> String {
    const WAVES: [(f32, f32, f32, f32, f32, f32); 3] = [
        (1.05, 0.95, 0.55, 1.0, 0.0, 1.0),
        (2.35, 0.80, 0.43, -0.8, 1.9, 1.0),
        (1.70, 0.55, 0.80, 1.3, 3.7, 0.5),
    ];
    const BITS: [[u8; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];
    let time = t * 2.6;
    (0..10)
        .map(|index| {
            let mut bits = 0u8;
            for (row, dots) in BITS.iter().enumerate() {
                for (col, bit) in dots.iter().enumerate() {
                    let dx = (index * 2 + col) as f32;
                    for (centre, a, freq, drift, phase, reach) in WAVES {
                        let y = centre + a * 0.78 * (dx * freq - time * drift + phase).sin();
                        if (y - row as f32).abs() < 0.42 * reach {
                            bits |= bit;
                            break;
                        }
                    }
                }
            }
            char::from_u32(0x2800 + u32::from(bits)).unwrap_or(' ')
        })
        .collect()
}

/// The user stopping a turn: a timeline row, not a status-strip outcome.
fn is_interrupt(e: &crate::api::Event) -> bool {
    e.kind == "session.error" && e.data["kind"].as_str() == Some("interrupted")
}

/// An approval or a question the Manager answered on the user's words.
fn is_manager_reply(e: &crate::api::Event) -> bool {
    matches!(e.kind.as_str(), "permission.replied" | "question.replied")
        && e.data["origin"].as_str() == Some("manager")
}

/// The clock-time setting (`ui.time_format`: `24h`, `12h`, `system`), shared by every clock the
/// TUI draws. 0 = 24h (default), 1 = 12h, 2 = system.
static TIME_FORMAT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Apply a `ui.time_format` value from Core's config; unknown values keep 24h.
pub(crate) fn set_time_format(value: &str) {
    let mode = match value {
        "12h" => 1,
        "system" => 2,
        _ => 0,
    };
    TIME_FORMAT.store(mode, std::sync::atomic::Ordering::Relaxed);
}

/// The OS clock preference, read once: macOS `AppleICUForce12HourTime`; 24h when unknown.
fn system_uses_24h() -> bool {
    static SYSTEM: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SYSTEM.get_or_init(|| {
        let forced = |key: &str| {
            std::process::Command::new("defaults")
                .args(["read", "-g", key])
                .stderr(std::process::Stdio::null())
                .output()
                .ok()
                .is_some_and(|o| {
                    o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "1"
                })
        };
        !(cfg!(target_os = "macos") && forced("AppleICUForce12HourTime"))
    })
}

fn use_24h() -> bool {
    match TIME_FORMAT.load(std::sync::atomic::Ordering::Relaxed) {
        1 => false,
        2 => system_uses_24h(),
        _ => true,
    }
}

/// `18:03` (24h) or `6:03 PM` (12h) for a local hour and minute.
pub(crate) fn format_clock(hour24: i32, minute: i32, h24: bool) -> String {
    if h24 {
        return format!("{hour24:02}:{minute:02}");
    }
    let hour = hour24.rem_euclid(12);
    format!(
        "{}:{minute:02} {}",
        if hour == 0 { 12 } else { hour },
        if hour24 < 12 { "AM" } else { "PM" }
    )
}

/// Format a stored timestamp in the terminal's local timezone.
#[cfg(unix)]
pub(crate) fn local_clock(timestamp: f64) -> Option<String> {
    if !timestamp.is_finite() || timestamp < 0.0 || timestamp > libc::time_t::MAX as f64 {
        return None;
    }
    let value = timestamp as libc::time_t;
    let mut out = std::mem::MaybeUninit::<libc::tm>::uninit();
    // localtime_r writes `out` on success and does not use shared static storage.
    if unsafe { libc::localtime_r(&value, out.as_mut_ptr()) }.is_null() {
        return None;
    }
    let time = unsafe { out.assume_init() };
    Some(format_clock(time.tm_hour, time.tm_min, use_24h()))
}
#[cfg(not(unix))]
pub(crate) fn local_clock(_timestamp: f64) -> Option<String> {
    None
}

/// A stored timestamp's local date: `Oct 2`, with the year when not this year.
#[cfg(unix)]
pub(crate) fn local_date(timestamp: f64) -> Option<String> {
    local_date_at(timestamp, crate::app::now_secs())
}

/// The local date, with its year only when that is not the year of `now`.
#[cfg(unix)]
pub(crate) fn local_date_at(timestamp: f64, now: f64) -> Option<String> {
    fn tm(t: f64) -> Option<libc::tm> {
        if !t.is_finite() || t < 0.0 || t > libc::time_t::MAX as f64 {
            return None;
        }
        let value = t as libc::time_t;
        let mut out = std::mem::MaybeUninit::<libc::tm>::uninit();
        // localtime_r writes `out` on success and does not use shared static storage.
        if unsafe { libc::localtime_r(&value, out.as_mut_ptr()) }.is_null() {
            return None;
        }
        Some(unsafe { out.assume_init() })
    }
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let date = tm(timestamp)?;
    let month = MONTHS.get(usize::try_from(date.tm_mon).ok()?)?;
    let this_year = tm(now).map(|now| now.tm_year);
    Some(if this_year == Some(date.tm_year) {
        format!("{month} {}", date.tm_mday)
    } else {
        format!("{month} {} {}", date.tm_mday, 1900 + date.tm_year)
    })
}
#[cfg(not(unix))]
pub(crate) fn local_date(_timestamp: f64) -> Option<String> {
    None
}
#[cfg(not(unix))]
pub(crate) fn local_date_at(_timestamp: f64, _now: f64) -> Option<String> {
    None
}

fn fmt_count(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1000 {
        let k = n as f64 / 1000.0;
        if k >= 100.0 {
            format!("{k:.0}K")
        } else {
            format!("{k:.1}K")
        }
    } else {
        n.to_string()
    }
}

/// Lines of a tool's detail shown from each end before the middle is folded.
const DETAIL_HEAD: usize = 100;
const DETAIL_TAIL: usize = 100;
/// The same, when every tool is open (high detail).
const HIGH_HEAD: usize = 30;
const HIGH_TAIL: usize = 20;

/// Output rows kept at the end of a tool's detail (the rest folds behind
/// `↑ N earlier lines`), and command rows kept at its start.
const OUTPUT_TAIL: usize = 8;
const COMMAND_ROWS: usize = 2;

/// A tool's detail rows. `head` leading rows (the command) are never cut;
/// `tail_cap` output keeps its last `OUTPUT_TAIL` rows, anything else (a diff,
/// the raw view) keeps a head and a tail.
#[derive(Clone)]
struct ToolDetail {
    rows: Vec<Vec<Span<'static>>>,
    head: usize,
    tail_cap: bool,
}

/// A tool output line with its tabs expanded to 8-cell stops: a terminal cell has no tab, so a raw `\t`
/// (the gutter of `read`'s `{number:>6}\t{line}`) draws zero cells and jams the number against the text.
/// NSH shows the same stops (browser `tab-size` 8).
fn expand_tabs(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut col = 0;
    for c in line.chars() {
        if c == '\t' {
            let fill = 8 - col % 8;
            out.extend(std::iter::repeat_n(' ', fill));
            col += fill;
        } else {
            out.push(c);
            col += crate::text::cw(c);
        }
    }
    out
}

/// The lines of a `read` result that belong to the file: not the `[version abcdef]` line that heads it.
fn read_file_lines(output: &str) -> usize {
    let n = output.lines().count();
    let versioned = output
        .lines()
        .next()
        .is_some_and(|l| l.starts_with("[version ") && l.ends_with(']'));
    n - usize::from(versioned)
}

fn plain_rows(rows: Vec<(String, Style)>) -> Vec<Vec<Span<'static>>> {
    rows.into_iter()
        .map(|(text, style)| vec![Span::styled(text, style)])
        .collect()
}

/// Tokens estimated from a character count (about four characters each).
fn estimate(chars: usize) -> u64 {
    (chars as u64).div_ceil(4)
}

/// A child card's run start: the latest prompt turn (Core's `run_started_at`), falling back to
/// the latest user message or session creation on older Core.
pub(crate) fn child_run_start(c: &crate::api::Session) -> f64 {
    c.run_started_at
        .unwrap_or_else(|| c.created.max(c.last_user_message_at.unwrap_or(0.0)))
}

/// `0.4s`, `4.2s`, `12s`, `1m 05s`, `1h 02m` (DESIGN_PLAN.md D05); never `<1 s`.
pub(crate) fn fmt_duration(secs: f64) -> String {
    let s = if secs.is_finite() { secs.max(0.0) } else { 0.0 };
    if s < 9.95 {
        format!("{s:.1}s")
    } else if s < 59.5 {
        format!("{s:.0}s")
    } else if s < 3599.5 {
        let t = s.round() as u64;
        format!("{}m {:02}s", t / 60, t % 60)
    } else {
        let t = s.round() as u64;
        format!("{}h {:02}m", t / 3600, (t % 3600) / 60)
    }
}

/// The right block of a user band: tags (`steer`, `queued`, `via voice`,
/// `from parent`) before `#n`, then the local time.
fn band_meta<T: AsRef<str>>(tags: &[T], n: usize, clock: Option<&str>, sep: &str) -> String {
    let mut parts: Vec<String> = tags.iter().map(|t| t.as_ref().to_owned()).collect();
    parts.push(format!("#{}", n + 1));
    parts.extend(clock.map(str::to_owned));
    parts.join(sep)
}

/// A real user prompt opens a turn. Notices and delivered steers belong to the running one.
pub(crate) fn is_turn_start(m: &crate::api::Message) -> bool {
    m.role == "user"
        && !matches!(m.delivery.as_deref(), Some("steer" | "handoff"))
        && !is_notice(&parts_text(m))
}

/// `[Handoff from session ses_x]` and the summary after it.
pub(crate) fn handoff_parts(text: &str) -> (String, String) {
    match text
        .strip_prefix("[Handoff from session ")
        .and_then(|r| r.split_once(']'))
    {
        Some((from, rest)) => (
            from.chars().take(12).collect::<String>(),
            rest.trim_start().to_owned(),
        ),
        None => ("an earlier session".to_owned(), text.to_owned()),
    }
}

/// The newest session in the handoff chain starting at `id`, and how many continuations it is from `id`.
pub(crate) fn continuation_head<'a>(
    sessions: &'a std::collections::BTreeMap<String, crate::api::Session>,
    id: &str,
) -> Option<(&'a crate::api::Session, usize)> {
    let mut head = sessions.get(id)?;
    let mut count = 0;
    for _ in 0..64 {
        let Some(next) = head
            .continued_to
            .as_deref()
            .and_then(|next| sessions.get(next))
        else {
            break;
        };
        head = next;
        count += 1;
    }
    Some((head, count))
}

/// Who sent a message that the user did not type, as a `via <Origin>` tag. `manager` and `automation`
/// are Core's named origins; `browser` is an extension point-and-comment; an unknown origin keeps its
/// own word with the first letter capitalised.
pub fn origin_tag(origin: Option<&str>) -> Option<String> {
    let origin = origin?.trim();
    if origin.is_empty() || origin == "handoff_tail" {
        return None;
    }
    let mut chars = origin.chars();
    let first = chars.next()?;
    let rest = chars.as_str();
    Some(format!(
        "via {}{rest}",
        first.to_uppercase().collect::<String>()
    ))
}

/// Delivery labels distinguish steering from the start of a queued turn.
fn user_tags(message: &crate::api::Message) -> Vec<String> {
    let mut tags = match message.delivery.as_deref() {
        Some("steer") => vec!["steer".to_owned()],
        Some("queued") => vec!["queued".to_owned()],
        _ => vec![],
    };
    // A message the Manager sent on the user's words, an automation's opening message, or a
    // browser extension point-and-comment says so.
    if let Some(tag) = origin_tag(message.origin.as_deref()) {
        tags.push(tag);
    }
    tags
}

/// How a turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Running,
    Done,
    Error,
    Interrupted,
    StepLimit,
}

/// The tool result a declined approval leaves in the conversation.
const DECLINED: &str = "the user declined this tool call";

/// Index range of the messages a stored turn added: seqs after its
/// `start_seq`, up to the next turn's.
fn turn_messages(view: &crate::reduce::SelectedView, n: usize) -> std::ops::Range<usize> {
    let t = &view.turns[n];
    let next = view.turns.get(n + 1).map(|x| x.start_seq);
    let lo = view.messages.partition_point(|m| m.seq <= t.start_seq);
    // Without a later summary (the next turn is still running), the next
    // prompt bounds it: its messages are not this turn's.
    let hi = next.map_or_else(
        || {
            let from = lo + usize::from(view.messages.get(lo).is_some_and(is_turn_start));
            (from..view.messages.len())
                .find(|&i| is_turn_start(&view.messages[i]))
                .unwrap_or(view.messages.len())
        },
        |s| view.messages.partition_point(|m| m.seq <= s),
    );
    lo..hi.max(lo)
}

/// Rows the stored turns' summaries describe, as the live event each stands
/// for: a retry (`retry_scheduled`, `retry_started`), retries running out
/// (`retry_exhausted`) and the turn's error (`session.error`). Each is placed
/// before the message of its request, or after the turn's last message.
/// `(message index, before it, block key, event)`.
fn summary_rows(
    view: &crate::reduce::SelectedView,
) -> Vec<(usize, bool, String, crate::api::Event)> {
    let row = |kind: &str, data: Value| crate::api::Event {
        id: 0,
        cursor: None,
        seq: None,
        time: 0.0,
        kind: kind.to_owned(),
        session_id: Some(view.session_id.clone()),
        data,
    };
    let mut out = Vec::new();
    for (n, t) in view.turns.iter().enumerate().rev().take(1) {
        let range = turn_messages(view, n);
        // After the turn's last message, or after the message before it.
        let Some(last) = range.end.checked_sub(1) else {
            continue;
        };
        for r in &t.requests {
            let anchor = r
                .message_id
                .as_deref()
                .and_then(|id| view.messages[range.clone()].iter().position(|m| m.id == id))
                .map(|i| (range.start + i, true))
                .unwrap_or((last, false));
            // A retry that worked is history (the inspector keeps it), not a status;
            // so is a failure the turn got past (a fallback model answered).
            if r.status != "failed" || t.status == "completed" {
                continue;
            }
            let mut attempts: Vec<&crate::api::AttemptSummary> = r.attempts.iter().collect();
            attempts.sort_by_key(|a| a.n);
            for (k, pair) in attempts.windows(2).enumerate() {
                let (prev, next) = (pair[0], pair[1]);
                out.push((
                    anchor.0,
                    anchor.1,
                    format!("diag:{}:{k}:scheduled", r.id),
                    row(
                        "retry_scheduled",
                        serde_json::json!({"attempt": next.n, "max_attempts": attempts.len(), "delay": next.delay,
                                           "reason": prev.error}),
                    ),
                ));
            }
            if r.status == "failed" && attempts.len() > 1 {
                out.push((
                    anchor.0,
                    anchor.1,
                    format!("diag:{}:exhausted", r.id),
                    row(
                        "retry_exhausted",
                        serde_json::json!({"attempts": attempts.len(),
                                           "reason": attempts.last().and_then(|a| a.error.clone())}),
                    ),
                ));
            }
        }
        if let Some(err) = t
            .error
            .as_ref()
            .filter(|_| matches!(t.status.as_str(), "failed" | "interrupted"))
        {
            out.push((
                last,
                false,
                format!("diag:{}:error", t.id),
                row("session.error", err.clone()),
            ));
        }
        if t.recovery.as_deref() == Some("done") {
            out.push((
                last,
                false,
                format!("diag:{}:recovery", t.id),
                row("turn.recovered", serde_json::json!({"outcome": t.status})),
            ));
        }
    }
    out
}

/// While a retry runs, the discarded-response notice still shows: the latest retry event is a
/// discarded `retry_scheduled`, or the `retry_started` directly after one.
pub fn retry_discarded_latest(scratch: &[crate::api::Event]) -> Option<&crate::api::Event> {
    let discarded = |e: &crate::api::Event| {
        e.kind == "retry_scheduled" && e.data["discarded"] == true
    };
    let retry: Vec<&crate::api::Event> = scratch
        .iter()
        .filter(|e| e.kind.starts_with("retry_"))
        .collect();
    let last = *retry.last()?;
    if discarded(last) {
        Some(last)
    } else if last.kind == "retry_started" {
        retry
            .len()
            .checked_sub(2)
            .and_then(|i| retry.get(i))
            .filter(|prev| discarded(prev))
            .copied()
    } else {
        None
    }
}

pub fn session_outcome(
    view: &crate::reduce::SelectedView,
    running: bool,
) -> Option<(String, &'static str)> {
    let rows = summary_rows(view);
    let scratch: Vec<_> = view
        .scratch
        .iter()
        .filter(|e| {
            matches!(
                e.kind.as_str(),
                "session.error"
                    | "retry_scheduled"
                    | "retry_started"
                    | "retry_exhausted"
                    | "turn.recovered"
            ) || (matches!(e.kind.as_str(), "permission.replied" | "question.replied")
                && e.data["outcome"] == "cancelled"
                && !is_manager_reply(e))
        })
        .collect();
    let e = if running {
        retry_discarded_latest(&view.scratch)?
    } else {
        scratch
            .last()
            .copied()
            .or_else(|| rows.last().map(|r| &r.3))?
    };
    let count = if scratch.is_empty() {
        rows.len()
    } else {
        scratch.len()
    };
    let d = &e.data;
    let (text, tone) = match e.kind.as_str() {
        "session.error" => {
            let kind = d["kind"].as_str().unwrap_or("error");
            let message = d["message"]
                .as_str()
                .unwrap_or("")
                .lines()
                .next()
                .unwrap_or("");
            let text = if kind == "interrupted" {
                // Said in the timeline; the strip keeps only its actions.
                String::new()
            } else if message.is_empty() {
                kind.into()
            } else if kind == "disk_full" || message.to_lowercase().contains(&kind.to_lowercase()) {
                let mut chars = message.chars();
                format!("{}{}", chars.next().unwrap().to_uppercase(), chars.as_str())
            } else {
                format!("{kind}: {message}")
            };
            (
                text,
                if kind == "interrupted" {
                    "warning"
                } else {
                    "error"
                },
            )
        }
        "retry_exhausted" => ("provider retries exhausted".into(), "error"),
        "retry_scheduled" if d["phase"] == "waiting_network" => (
            format!(
                "Waiting for network{}",
                d["delay"]
                    .as_f64()
                    .map(|delay| format!(" · retrying in {}", fmt_duration(delay)))
                    .unwrap_or_default()
            ),
            "warning",
        ),
        "retry_scheduled" => (
            {
                let retry = format!(
                    "provider retry {}/{}{}",
                    d["attempt"],
                    d["max_attempts"],
                    d["delay"]
                        .as_f64()
                        .map(|delay| format!(" in {}", fmt_duration(delay)))
                        .unwrap_or_default()
                );
                if d["discarded"] == true {
                    format!("The response broke off. It was discarded and the request is being sent again. · {retry}")
                } else {
                    retry
                }
            },
            "warning",
        ),
        "retry_started" => (
            format!("provider retry started (attempt {})", d["attempt"]),
            "warning",
        ),
        "permission.replied" => ("approval cancelled: interrupted".into(), "warning"),
        "question.replied" => ("question cancelled: interrupted".into(), "warning"),
        "turn.recovered" => (
            format!(
                "turn {}: recovered after a daemon restart",
                d["outcome"].as_str().unwrap_or("interrupted")
            ),
            "warning",
        ),
        _ => return None,
    };
    let detail = d["status"]
        .as_i64()
        .map(|s| format!("HTTP {s}"))
        .or_else(|| d["reason"].as_str().map(str::to_owned))
        .filter(|detail| !text.contains(detail))
        .map(|detail| format!(" · {detail}"))
        .unwrap_or_default();
    let count = if count > 1 {
        format!(" (+{})", count - 1)
    } else {
        String::new()
    };
    Some((format!("{text}{detail}{count}"), tone))
}

/// Where the row saying older turns have no details goes: before the first
/// turn (a user prompt) whose messages are at or above the floor, or after
/// the last message when none is. `None` when every loaded message is covered.
fn floor_at(view: &crate::reduce::SelectedView) -> Option<usize> {
    let mut floor = view.floor;
    if view.turns_more_before {
        // Older summaries were not loaded: the oldest loaded turn bounds them.
        let oldest = view.turns.first().map(|t| t.start_seq + 1);
        floor = floor.max(oldest);
    }
    let floor = floor?;
    let first = view.messages.partition_point(|m| m.seq < floor);
    if first == 0 {
        return None;
    }
    let start = (first..view.messages.len()).find(|&i| is_turn_start(&view.messages[i]));
    match start {
        Some(i) => Some(i),
        None => Some(view.messages.len()),
    }
}

impl Builder<'_> {
    fn st(&self, fg: &str, bg: &str) -> Style {
        self.t.style(fg, bg)
    }
    fn ell(&self) -> &str {
        self.t.structure("ellipsis")
    }
    fn sep(&self) -> String {
        format!(" {} ", self.t.structure("separator"))
    }
    fn is_open(&self, key: &str, default: bool) -> bool {
        self.app
            .ui
            .timeline_open
            .get(key)
            .copied()
            .unwrap_or(default)
    }
    fn selected(&self) -> bool {
        self.app.ui.focus == crate::ui::Focus::Timeline
            && self.app.ui.timeline_sel == Some(self.blocks.len())
    }

    fn line(&mut self, spans: Vec<Span<'static>>) {
        self.out.push(Rc::new(TLine {
            spans,
            bg: None,
            rail: None,
            focus: false,
            context_section: None,
            context_items: Vec::new(),
            paste: None,
            chips: Vec::new(),
            indent: 0,
            links: Vec::new(),
        }));
    }
    fn blank(&mut self) {
        self.line(Vec::new());
    }

    /// Open a block at the current line; `f` appends its lines.
    fn block(
        &mut self,
        key: impl Into<String>,
        kind: BlockKind,
        turn: Option<usize>,
        toggle: bool,
        f: impl FnOnce(&mut Self),
    ) {
        let key = key.into();
        let start = self.out.len();
        let selected = self.selected();
        f(self);
        if self.out.len() == start {
            return;
        }
        let end = self.out.len();
        if selected {
            // No fill (the user's call, 2026-10-28): the focus bar in the
            // gutter on every row, and the header row in bold.
            for (k, line) in self.out[start..end].iter_mut().enumerate() {
                let l = Rc::make_mut(line);
                l.focus = true;
                if k == 0 && l.rail.is_none() {
                    for sp in &mut l.spans {
                        sp.style = sp.style.add_modifier(Modifier::BOLD);
                    }
                }
            }
        }
        self.blocks.push(Block {
            key,
            kind,
            start,
            end,
            turn,
            focusable: true,
            toggle,
            default_open: None,
            target: None,
            clipped: false,
            subagent: None,
        });
        self.blank();
    }

    fn meta(&self) -> Style {
        self.st(MUTED, CANVAS)
    }
    fn primary(&self) -> Style {
        self.st(PRIMARY, CANVAS)
    }
    fn secondary(&self) -> Style {
        self.st(SECONDARY, CANVAS)
    }

    fn status_style(&self, token: &str) -> Style {
        self.st(token, CANVAS)
    }

    /// One line with a left part and a right-aligned meta block.
    fn row(&mut self, left: Vec<Span<'static>>, right: Vec<Span<'static>>) {
        let lw: usize = left.iter().map(|s| width(s.content.as_ref())).sum();
        let rw: usize = right.iter().map(|s| width(s.content.as_ref())).sum();
        let mut spans = left;
        if rw > 0 {
            if lw + rw < self.bw {
                spans.push(Span::raw(" ".repeat(self.bw - lw - rw)));
                spans.extend(right);
            } else {
                // The title truncates first; status stays whole.
                let room = self.bw.saturating_sub(rw + 1);
                let mut cut = Vec::new();
                let mut used = 0usize;
                for s in spans {
                    let text = s.content.to_string();
                    let w = width(&text);
                    if used + w <= room {
                        used += w;
                        cut.push(s);
                    } else {
                        let take = room.saturating_sub(used).saturating_sub(1);
                        cut.push(Span::styled(truncate(&text, take, self.ell()), s.style));
                        break;
                    }
                }
                spans = cut;
                spans.push(Span::raw(" "));
                spans.extend(right);
            }
        }
        self.line(spans);
    }

    fn run(&mut self) {
        let Some(view) = self
            .app
            .state
            .model
            .selected
            .as_ref()
            .filter(|v| self.app.viewed_id() == Some(v.session_id.as_str()))
        else {
            return;
        };
        self.blank();
        let busy = self.app.is_busy(&view.session_id);

        // Tool results, by call id.
        let mut results: HashMap<String, Done> = HashMap::new();
        for m in &view.messages {
            for p in &m.parts {
                if p["type"] == "tool_result" {
                    results.insert(
                        json_str(&p["call_id"]),
                        Done {
                            output: json_str(&p["output"]),
                            is_error: p["is_error"].as_bool().unwrap_or(false),
                            side: sidechain_lines(&p["raw"]["sidechain"]),
                            diff: p["diff"]
                                .as_str()
                                .filter(|d| !d.is_empty())
                                .map(str::to_owned),
                            media: p["media"]
                                .as_array()
                                .map(|list| {
                                    list.iter()
                                        .map(|m| MediaInfo {
                                            name: json_str(&m["name"]),
                                            mime: json_str(&m["mime"]),
                                            artifact: json_str(&m["artifact"]),
                                        })
                                        .collect()
                                })
                                .unwrap_or_default(),
                        },
                    );
                }
            }
        }
        // Tool timing and outcome: the turn summaries, then the running turn's
        // live events.
        let mut traces: HashMap<String, ToolTrace> = HashMap::new();
        for tool in view.turns.iter().flat_map(|t| t.tools.iter()) {
            traces.insert(
                tool.call_id.clone(),
                ToolTrace {
                    start: tool.started,
                    end: tool.finished,
                    failed: tool.is_error,
                    error: None,
                },
            );
        }
        for e in &view.scratch {
            if e.kind == "tool_start" {
                let id = json_str(&e.data["call"]["id"]);
                traces.entry(id).or_default().start = Some(e.time);
            } else if e.kind == "tool_end" {
                let id = json_str(&e.data["call"]["id"]);
                let t = traces.entry(id).or_default();
                t.end = Some(e.time);
                if e.data["result"]["is_error"].as_bool().unwrap_or(false) {
                    t.failed = true;
                    t.error = Some(json_str(&e.data["result"]["output"]));
                }
            }
        }
        let waiting: HashMap<String, String> = self
            .app
            .state
            .model
            .approvals
            .values()
            .map(|a| (a.call_id.clone(), a.tool.clone()))
            .chain(
                self.app
                    .state
                    .model
                    .questions
                    .values()
                    .map(|q| (q.call_id.clone(), "ask".into())),
            )
            .collect();

        // Approval replies refer to approval IDs, not call IDs. Join the live
        // lifecycle records so a denial is not presented as a tool failure; a
        // stored turn's denial is the result the model received.
        let approval_calls: HashMap<&str, &str> = view
            .scratch
            .iter()
            .filter(|event| event.kind == "permission.asked")
            .filter_map(|event| Some((event.data["id"].as_str()?, event.data["call_id"].as_str()?)))
            .collect();
        self.denied = view
            .scratch
            .iter()
            .filter(|event| {
                event.kind == "permission.replied"
                    && event.data["outcome"].as_str() == Some("denied")
            })
            .filter_map(|event| approval_calls.get(event.data["id"].as_str()?).copied())
            .map(str::to_owned)
            .chain(
                results
                    .iter()
                    .filter(|(_, d)| d.is_error && d.output == DECLINED)
                    .map(|(id, _)| id.clone()),
            )
            .collect();

        // Where each live message was announced, so live diagnostics
        // interleave with it.
        let mut added_at: HashMap<&str, i64> = HashMap::new();
        for e in &view.scratch {
            if e.kind == "message.added" {
                if let Some(id) = e.data["id"].as_str() {
                    added_at.insert(id, e.id);
                }
            }
        }

        let turns = self.turn_meta(view, busy);
        self.context_section(view);
        if view.messages_more {
            self.block("older-messages", BlockKind::Older, None, false, |b| {
                b.line(vec![Span::styled(
                    format!(
                        "{} older messages are not loaded · enter loads more",
                        b.ell()
                    ),
                    b.meta(),
                )]);
            });
        }
        if let Some(err) = &view.turns_error {
            self.block("turns-error", BlockKind::Older, None, false, |b| {
                b.line(vec![Span::styled(
                    format!("{} {err} (messages are complete)", b.ell()),
                    b.meta(),
                )]);
            });
        }

        enum Item<'a> {
            /// Message index in `view.messages` and the message itself.
            Msg(usize, &'a crate::api::Message),
            Ev(&'a crate::api::Event),
            /// A handoff/stopped compaction timeline entry, placed by its started time.
            Compaction(CompactItem),
            /// Messages above this point have no turn summary.
            Floor,
        }
        // Order: (announcing event id, slot, rank). Message i holds slot
        // 2i+1; rows placed before it take 2i and rows after it 2i+1 with a
        // higher rank. Live events follow by id.
        let key_of = |i: usize| {
            view.messages
                .get(i)
                .and_then(|m| added_at.get(m.id.as_str()).copied())
                .unwrap_or(0)
        };
        let mut items: Vec<(i64, usize, usize, Item)> = Vec::new();
        for (i, m) in view.messages.iter().enumerate() {
            items.push((key_of(i), 2 * i + 1, 0, Item::Msg(i, m)));
        }
        if let Some(at) = floor_at(view) {
            items.push((key_of(at), 2 * at, 0, Item::Floor));
        }
        // The newest stored turn the user interrupted: a row after its last
        // message, as the live `session.error` was. It goes once the model
        // continues (a newer turn exists); the live event stands in for it.
        let live_interrupt = view.scratch.iter().any(is_interrupt);
        let stored_interrupts: Vec<(usize, crate::api::Event)> = view
            .turns
            .iter()
            .enumerate()
            .filter(|(n, t)| {
                n + 1 == view.turns.len()
                    && !live_interrupt
                    && matches!(t.status.as_str(), "failed" | "interrupted")
                    && t.error.as_ref().is_some_and(|e| {
                        matches!(e["kind"].as_str(), Some("interrupted" | "disk_full"))
                    })
            })
            .filter_map(|(n, t)| {
                let last = turn_messages(view, n).end.checked_sub(1)?;
                let event = crate::api::Event {
                    id: -1 - n as i64,
                    cursor: None,
                    seq: None,
                    time: 0.0,
                    kind: "session.error".to_owned(),
                    session_id: Some(view.session_id.clone()),
                    data: t.error.clone()?,
                };
                Some((last, event))
            })
            .collect();
        for (last, e) in &stored_interrupts {
            items.push((key_of(*last), 2 * last + 1, 1, Item::Ev(e)));
        }
        let tail = 2 * view.messages.len() + 2;
        for (i, e) in view.scratch.iter().enumerate() {
            if !is_manager_reply(e)
                && matches!(
                    e.kind.as_str(),
                    "message.added"
                        | "step_start"
                        | "session.status"
                        | "session.updated"
                        | "session.created"
                        | "session.archived"
                        | "session.unarchived"
                        | "project.updated"
                        | "project.created"
                        | "permission.asked"
                        | "permission.replied"
                        | "question.asked"
                        | "question.replied"
                        | "usage"
                        | "turn_end"
                        | "tool_start"
                        | "tool_end"
                        | "wire_request"
                        | "done"
                )
            {
                continue;
            }
            items.push((e.id, tail + i, 0, Item::Ev(e)));
        }
        items.sort_by_key(|(k, slot, rank, _)| (*k, *slot, *rank));
        // Compaction entries sit where their started time falls among the timeline rows.
        let mut compacts: Vec<CompactItem> = Vec::new();
        if let Some(ses) = self.app.state.model.sessions.get(&view.session_id) {
            if ses.handing_off && ses.handoff.is_none() {
                compacts.push(CompactItem {
                    time: 0.0,
                    key: format!("compacting:{}", view.session_id),
                    text: format!("Compacting{}a new session opens soon", self.sep()),
                    stopped: false,
                    button: None,
                });
            }
            if let Some(h) = &ses.handoff {
                let user = h.reason == "user" && !h.id.is_empty();
                let target = format!("handoff-stop:{}\n{}", view.session_id, h.id);
                let (text, button) = if user {
                    if h.stopping() {
                        (
                            "Stopping…".to_owned(),
                            Some(("Stop".to_owned(), target, true)),
                        )
                    } else {
                        (
                            format!("Compacting{}a new session opens soon", self.sep()),
                            Some(("Stop".to_owned(), target, false)),
                        )
                    }
                } else {
                    (
                        format!("Compacting{}a new session opens soon", self.sep()),
                        None,
                    )
                };
                compacts.push(CompactItem {
                    time: h.started_at,
                    key: format!("compacting:{}", view.session_id),
                    text,
                    stopped: false,
                    button,
                });
            }
            for h in &ses.stopped_handoffs {
                compacts.push(CompactItem {
                    time: h.started_at,
                    key: format!("stopped-handoff:{}:{}", view.session_id, h.id),
                    text: "Compaction stopped".to_owned(),
                    stopped: true,
                    button: Some((
                        "Remove".to_owned(),
                        format!("handoff-remove:{}\n{}", view.session_id, h.id),
                        false,
                    )),
                });
            }
        }
        compacts.sort_by(|a, b| {
            let ta = if a.time > 0.0 { a.time } else { f64::INFINITY };
            let tb = if b.time > 0.0 { b.time } else { f64::INFINITY };
            ta.total_cmp(&tb)
        });
        let item_time = |item: &Item| match item {
            Item::Msg(_, m) => Some(m.created),
            Item::Ev(e) if e.time > 0.0 => Some(e.time),
            _ => None,
        };
        let mut merged: Vec<(i64, usize, usize, Item)> =
            Vec::with_capacity(items.len() + compacts.len());
        let mut compact_at = 0usize;
        for item in items {
            let t = item_time(&item.3);
            while compact_at < compacts.len()
                && compacts[compact_at].time > 0.0
                && t.is_some_and(|t| compacts[compact_at].time < t)
            {
                merged.push((0, 0, 0, Item::Compaction(compacts[compact_at].clone())));
                compact_at += 1;
            }
            merged.push(item);
        }
        while compact_at < compacts.len() {
            merged.push((0, 0, 0, Item::Compaction(compacts[compact_at].clone())));
            compact_at += 1;
        }
        let items = merged;

        let mut turn_open = false;
        let mut turn_no = 0usize;
        let mut folded = false;
        for (_, _, _, item) in &items {
            if let Item::Msg(_, m) = item {
                for p in &m.parts {
                    if p["type"] == "tool_call" && p["name"] == "message_session" {
                        if let Some(child) = arg_json(&json_str(&p["arguments"]))
                            .and_then(|a| a["session"].as_str().map(str::to_owned))
                        {
                            self.followups.insert(child, json_str(&p["id"]));
                        }
                    }
                }
            }
        }
        let mut activity = Vec::new();
        let mut background_notices = Vec::new();
        // A fork's first `inherited` messages were copied from its parent: one
        // folded `Forked from` group at the top; open, they render as usual
        // inside it (PLAN 10, F4).
        let fork = self
            .app
            .state
            .model
            .sessions
            .get(&view.session_id)
            .and_then(|s| s.fork.clone())
            .filter(|f| f.inherited > 0);
        let inherited_n = fork.as_ref().map_or(0, |f| f.inherited);
        // By position when the whole list is loaded, else by sequence (a
        // session's messages are numbered from 1).
        let inherited = |item: &Item| match item {
            Item::Msg(i, m) if inherited_n > 0 => {
                if view.messages_more {
                    m.seq >= 1 && (m.seq as usize) <= inherited_n
                } else {
                    *i < inherited_n
                }
            }
            _ => false,
        };
        let mut region = ForkRegion::Before;
        for (_, _, _, item) in &items {
            let copied = inherited(item);
            if copied && region == ForkRegion::Before {
                self.activity_group(&mut activity, &results, &traces, &waiting, busy, false);
                self.background_notices(&mut background_notices);
                region = match &fork {
                    Some(f) if self.fork_header(&view.session_id, f) => {
                        let open = ForkRegion::Open {
                            line: self.out.len(),
                            preview: self.previews.len(),
                            bw: self.bw,
                        };
                        self.bw = self.bw.saturating_sub(FORK_INDENT).max(8);
                        open
                    }
                    _ => ForkRegion::Folded,
                };
            }
            if !copied && region != ForkRegion::Before && region != ForkRegion::After {
                if let ForkRegion::Open { line, preview, bw } = region {
                    self.activity_group(&mut activity, &results, &traces, &waiting, busy, false);
                    self.background_notices(&mut background_notices);
                    if turn_open && !folded {
                        self.turn_footer(turn_no, &turns);
                        self.blank();
                    }
                    self.end_fork(line, preview, bw);
                }
                turn_open = false;
                folded = false;
                self.turn = None;
                region = ForkRegion::After;
            }
            if copied && region == ForkRegion::Folded {
                continue;
            }
            let background = match item {
                Item::Msg(_, m) if m.role == "user" => is_background_done(&parts_text(m)),
                _ => false,
            };
            if !background && !matches!(item, Item::Ev(e) if !is_diagnostic(e)) {
                self.background_notices(&mut background_notices);
            }
            match item {
                Item::Msg(index, m) => {
                    if m.origin.as_deref() == Some("handoff_tail") {
                        if let Some(n) = m.notices.iter().find(|n| {
                            n.kind == "handoff_tail" && n.omitted.is_empty() && !n.from.is_empty()
                        }) {
                            let label = if n.partial {
                                self.app.manifest.ui_text(
                                    "handoff.tail.steps",
                                    &[
                                        ("from", &n.from),
                                        ("steps", &n.steps.unwrap_or(0).to_string()),
                                    ],
                                )
                            } else {
                                self.app.manifest.ui_text(
                                    "handoff.tail",
                                    &[
                                        ("from", &n.from),
                                        ("turns", &n.turns.unwrap_or(0).to_string()),
                                    ],
                                )
                            };
                            self.carried_divider(format!("carried:{}", m.id), label);
                        }
                    }
                    if m.role == "user" {
                        self.activity_group(
                            &mut activity,
                            &results,
                            &traces,
                            &waiting,
                            busy,
                            false,
                        );
                        let (text, pastes) = user_text(m);
                        if m.delivery.as_deref() == Some("handoff") {
                            self.handoff_block(m, &text);
                            continue;
                        }
                        if is_notice(&text) {
                            if !folded {
                                if background {
                                    background_notices.push((m.id.clone(), text));
                                } else {
                                    self.notice(m, &text);
                                }
                            }
                            continue;
                        }
                        if m.delivery.as_deref() == Some("steer") && turn_open {
                            if !folded {
                                self.turn_block(turn_no, m, &text, &pastes, &turns, false);
                            }
                            continue;
                        }
                        if turn_open && !folded {
                            self.turn_footer(turn_no, &turns);
                            self.blank();
                        }
                        turn_no = turns
                            .iter()
                            .position(|t| t.start_msg == *index)
                            .unwrap_or(turn_no);
                        self.turn = Some(turn_no);
                        turn_open = true;
                        let start = turns.get(turn_no).map_or(0, |t| t.start_msg);
                        let end = turns
                            .get(turn_no + 1)
                            .map_or(view.messages.len(), |t| t.start_msg);
                        let turn_waiting = view.messages[start..end]
                            .iter()
                            .flat_map(|message| message.parts.iter())
                            .any(|part| {
                                part["type"] == "tool_call"
                                    && part["id"]
                                        .as_str()
                                        .is_some_and(|id| waiting.contains_key(id))
                            });
                        folded = !turn_waiting
                            && !self.is_open(&format!("turn:{}:{turn_no}", view.session_id), true);
                        self.turn_block(turn_no, m, &text, &pastes, &turns, folded);
                        continue;
                    }
                    // A handoff session's first replies follow the summary with no prompt: no turn is open, but they show.
                    if folded {
                        continue;
                    }
                    for (pi, p) in m.parts.iter().enumerate() {
                        match p["type"].as_str().unwrap_or("") {
                            "text" => {
                                let text = json_str(&p["text"]);
                                if !text.trim().is_empty() {
                                    self.activity_group(
                                        &mut activity,
                                        &results,
                                        &traces,
                                        &waiting,
                                        busy,
                                        false,
                                    );
                                    self.assistant_block(&format!("{}-{pi}", m.id), &text);
                                }
                            }
                            "reasoning" => {
                                activity.push(Activity::Thought(m, pi, p));
                            }
                            "tool_call" => {
                                let call_id = json_str(&p["id"]);
                                let name = json_str(&p["name"]);
                                // A `fork` is a minor task run like a tool
                                // call: a tool row (below), not a child card.
                                if name == "session" || name == "message_session" {
                                    self.activity_group(
                                        &mut activity,
                                        &results,
                                        &traces,
                                        &waiting,
                                        busy,
                                        false,
                                    );
                                    let args = json_str(&p["arguments"]);
                                    self.child_card(
                                        &call_id,
                                        &args,
                                        &results,
                                        name == "message_session",
                                    );
                                } else {
                                    activity.push(Activity::Tool {
                                        id: call_id,
                                        name,
                                        args: json_str(&p["arguments"]),
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Item::Ev(e) => {
                    if !folded && is_diagnostic(e) {
                        self.activity_group(
                            &mut activity,
                            &results,
                            &traces,
                            &waiting,
                            busy,
                            false,
                        );
                    }
                    if !folded && is_diagnostic(e) {
                        self.diagnostic(&format!("diag:{}", e.id), e);
                    }
                }
                Item::Compaction(c) => {
                    self.activity_group(&mut activity, &results, &traces, &waiting, busy, false);
                    if turn_open && !folded {
                        self.turn_footer(turn_no, &turns);
                        self.blank();
                    }
                    turn_open = false;
                    folded = false;
                    self.turn = None;
                    self.compacting_row(c);
                }
                Item::Floor => {
                    self.activity_group(&mut activity, &results, &traces, &waiting, busy, false);
                    if turn_open && !folded {
                        self.turn_footer(turn_no, &turns);
                        self.blank();
                    }
                    turn_open = false;
                    folded = false;
                    self.turn = None;
                    self.block("turn-floor", BlockKind::Older, None, false, |b| {
                        b.line(vec![Span::styled(
                            format!(
                                "{} the turns above have no recorded details (tokens, models, timings): pruned, or older than turn records",
                                b.ell()
                            ),
                            b.meta(),
                        )]);
                    });
                }
            }
        }
        self.background_notices(&mut background_notices);
        if let ForkRegion::Open { line, preview, bw } = region {
            // Only inherited messages so far: the open block ends here.
            self.activity_group(&mut activity, &results, &traces, &waiting, busy, false);
            if turn_open && !folded {
                self.turn_footer(turn_no, &turns);
                self.blank();
            }
            self.end_fork(line, preview, bw);
            turn_open = false;
            self.turn = None;
        }
        // Reasoning that is still streaming belongs to the live activity group:
        // it is the newest member until its message arrives (D06/D07).
        let streaming = self.app.state.model.streaming.get(&view.session_id);
        if let Some(reasoning) = streaming
            .map(|s| s.reasoning.as_str())
            .filter(|text| !text.trim().is_empty())
        {
            activity.push(Activity::StreamingThought(reasoning));
        }
        self.activity_group(&mut activity, &results, &traces, &waiting, busy, true);
        if turn_open && !folded {
            self.turn_footer(turn_no, &turns);
        }

        // Live stream of the current step.
        if let Some(s) = self.app.state.model.streaming.get(&view.session_id) {
            if !s.text.is_empty() {
                let block_start = self.blocks.len();
                self.block(
                    "streaming-text",
                    BlockKind::Assistant,
                    self.turn,
                    false,
                    |b| {
                        let start = b.out.len();
                        let full = b.bw;
                        b.bw = full.saturating_sub(ASSISTANT_INDENT).max(1);
                        b.streaming_markdown(&s.text, "streaming-text");
                        b.bw = full;
                        for line in &mut b.out[start..] {
                            let line = Rc::make_mut(line);
                            if !line.spans.is_empty() {
                                line.spans
                                    .insert(0, Span::raw(" ".repeat(ASSISTANT_INDENT)));
                                for (start, end, _) in &mut line.links {
                                    *start += ASSISTANT_INDENT;
                                    *end += ASSISTANT_INDENT;
                                }
                            }
                        }
                    },
                );
                // The Markdown body pushed its code blocks first; keep the
                // message before them, as `assistant_block` does.
                if self.blocks.len() > block_start {
                    let live = self.blocks.pop().unwrap();
                    self.blocks.insert(block_start, live);
                }
            }
        }
        self.pending_row(view);
        // Trim trailing blanks.
        while self.out.last().is_some_and(|l| l.spans.is_empty()) {
            self.out.pop();
        }
        if busy && !self.out.is_empty() {
            for _ in 0..3 {
                self.blank();
            }
        }
    }

    /// The optimistic working row of a turn Core has not shown yet (plan 37): `/continue` and sends.
    /// Its phase comes from real events: Core not connected or no 202, then busy with no output
    /// (the model), or the network wait plan 34 announces.
    fn pending_row(&mut self, view: &crate::reduce::SelectedView) {
        let Some(p) = self.app.ui.pending_turns.get(&view.session_id) else {
            return;
        };
        if self
            .app
            .state
            .model
            .streaming
            .get(&view.session_id)
            .is_some_and(|s| !s.text.is_empty() || !s.reasoning.is_empty())
        {
            return;
        }
        let waiting = view
            .scratch
            .iter()
            .rev()
            .find(|e| {
                matches!(
                    e.kind.as_str(),
                    "retry_scheduled" | "retry_started" | "step_start"
                )
            })
            .filter(|e| e.kind == "retry_scheduled" && e.data["phase"] == "waiting_network");
        let elapsed = self
            .app
            .clock
            .saturating_duration_since(p.started)
            .as_secs();
        self.clocked.set(true);
        if !self.t.opts.reduced_motion {
            self.animated.set(true);
        }
        let text = if let Some(e) = waiting {
            format!(
                "Waiting for network · retrying in {}",
                fmt_duration(e.data["delay"].as_f64().unwrap_or(0.0))
            )
        } else if p.queued {
            format!("Waiting for Core{}not connected", self.sep())
        } else if p.busy_seen {
            format!("Waiting for the model{}{elapsed}s", self.sep())
        } else {
            format!("Waiting for Core{}{elapsed}s", self.sep())
        };
        let spin = self.t.spinner(self.frame).to_owned();
        let style = self.st(PRIMARY, CANVAS);
        let secondary = self.secondary();
        self.block("pending-turn", BlockKind::Group, self.turn, false, |b| {
            b.line(vec![
                Span::raw(" ".repeat(ACTIVITY_INDENT)),
                Span::styled(format!("{spin} "), style),
                Span::styled(text, secondary),
            ]);
        });
    }

    /// A compaction entry from the session JSON: Compacting, Stopping…, or Compaction stopped, with its control.
    fn compacting_row(&mut self, c: &CompactItem) {
        let style = self.st(PRIMARY, CANVAS);
        let secondary = self.secondary();
        let mark = if c.stopped {
            Span::styled(format!("{}  ", self.t.status("done").0), self.meta())
        } else {
            let moving = !self.t.opts.reduced_motion;
            self.clocked.set(true);
            if moving {
                self.animated.set(true);
            }
            let secs = if moving {
                self.frame as f32 * crate::theme::shimmer_motion().frame_ms as f32 / 1000.0
            } else {
                0.0
            };
            let wave: String = if self.t.opts.ascii {
                self.t.spinner(self.frame).to_owned()
            } else {
                compacting_wave(secs)
            };
            Span::styled(format!("{wave}  "), style)
        };
        let mut spans = vec![
            Span::raw(" ".repeat(ACTIVITY_INDENT)),
            mark,
            Span::styled(c.text.clone(), secondary),
        ];
        if let Some((label, _, disabled)) = &c.button {
            spans.push(Span::raw("  "));
            spans.push(Span::styled(
                label.clone(),
                if *disabled {
                    self.meta()
                } else {
                    self.primary()
                },
            ));
        }
        self.block(c.key.clone(), BlockKind::Group, None, false, |b| {
            b.line(spans);
        });
        if let Some((_, target, _)) = &c.button {
            if let Some(block) = self.blocks.last_mut() {
                block.target = Some(target.clone());
            }
        }
    }

    /// The folded row standing for a fork's inherited messages:
    /// `▸ Forked from ‹parent title› · N messages`. Returns whether it is open.
    fn fork_header(&mut self, session_id: &str, fork: &crate::api::ForkInfo) -> bool {
        let key = format!("fork:{session_id}");
        let open = self.is_open(&key, false);
        let parent = self
            .app
            .state
            .model
            .sessions
            .get(&fork.parent_id)
            .map(|s| s.title.clone())
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| fork.parent_id.clone());
        let n = fork.inherited;
        let label = format!(
            "Forked from {parent}{}{n} message{}",
            self.sep(),
            if n == 1 { "" } else { "s" }
        );
        self.block(key, BlockKind::Group, None, true, |b| {
            let marker = Span::styled(
                format!("{}{} ", " ".repeat(ACTIVITY_INDENT), b.t.fold(open)),
                b.meta(),
            );
            let label = Span::styled(label, b.meta());
            b.row(vec![marker, label], Vec::new());
        });
        if let Some(block) = self.blocks.last_mut() {
            block.default_open = Some(false);
        }
        open
    }

    /// Close an open fork block: everything drawn since `line` sits
    /// `FORK_INDENT` cells in, and the full width returns.
    fn end_fork(&mut self, line: usize, preview: usize, bw: usize) {
        for l in &mut self.out[line..] {
            Rc::make_mut(l).indent += FORK_INDENT as u16;
        }
        for p in &mut self.previews[preview..] {
            p.column += FORK_INDENT;
        }
        self.bw = bw;
    }

    // -- context ---------------------------------------------------------------

    fn context_section(&mut self, view: &crate::reduce::SelectedView) {
        use crate::paint::{CtxBody, CtxSection};
        let Some(s) = &view.starting else { return };
        let key = format!("context:{}", view.session_id);
        // An external worker child's starting context is what Nexus knows about the CLI run, never a complete prompt
        // (same sections and wording as NSH `zmxSections`).
        let worker = self
            .app
            .state
            .model
            .sessions
            .get(&view.session_id)
            .and_then(|session| session.extra.get("worker"))
            .filter(|w| w.is_object())
            .cloned();
        if let Some(worker) = worker {
            self.zmx_context_section(key, &worker);
            return;
        }
        let sys = s["system_prompt"].as_str().unwrap_or("");
        let schemas = &s["tool_definitions"];
        let file = &s["instruction_file"];
        let agent = &s["agent"];
        // Estimates are characters / 4 and say so; the provider's own count
        // arrives with the first request (see the turn footer).
        let sys_tokens = estimate(sys.chars().count());
        let tool_tokens = if schemas.as_object().is_some_and(|m| !m.is_empty()) {
            estimate(schemas.to_string().chars().count())
        } else {
            0
        };
        let file_tokens = file["bytes"].as_u64().map(|b| estimate(b as usize));
        // The instruction file is part of the system prompt, so the total
        // counts the prompt and the tool schemas only.
        let total = sys_tokens + tool_tokens;
        let window = self.context_window();
        let sep = self.sep();
        let agent_name = agent["name"].as_str().unwrap_or("?");
        let file_path = file["path"].as_str().unwrap_or("");
        let file_title = std::path::Path::new(file_path).file_name().map_or_else(
            || "AGENTS.md".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        let file_status = match file["status"].as_str() {
            Some("loaded") => "loaded".to_owned(),
            Some("missing") => "not found".to_owned(),
            Some(other) => other.replace('_', " "),
            None => "not read".to_owned(),
        };
        let mut sections = vec![CtxSection {
            title: "System prompt".into(),
            tokens: Some(sys_tokens),
            meta: format!(
                "{agent_name}{sep}{} line{}",
                sys.lines().count(),
                if sys.lines().count() == 1 { "" } else { "s" }
            ),
            body: CtxBody::None,
        }];
        // Status and the one-line fact first, so a narrow page clips the path.
        let mut meta = file_status;
        if file["bytes"].as_u64().is_some_and(|b| b > 0) {
            meta.push_str(&format!("{sep}in the system prompt"));
        }
        if !file_path.is_empty() {
            meta.push_str(&format!("{sep}{file_path}"));
        }
        sections.push(CtxSection {
            title: file_title,
            tokens: file_tokens,
            meta,
            body: CtxBody::None,
        });
        sections.push(CtxSection {
            title: "Tools".into(),
            tokens: (tool_tokens > 0).then_some(tool_tokens),
            meta: String::new(),
            body: CtxBody::Inventory(self.app.context_header_tools()),
        });
        for title in ["Skills", "MCP"] {
            let names: &[&str] = if title == "Skills" {
                &["skill"]
            } else {
                &["mcp_tool_search", "mcp_call"]
            };
            let listed: Vec<_> = names.iter().filter_map(|n| schemas.get(*n)).collect();
            sections.push(CtxSection {
                title: title.into(),
                tokens: (!listed.is_empty()).then(|| {
                    estimate(
                        listed
                            .iter()
                            .map(|d| {
                                d["description"].to_string().chars().count()
                                    + d["parameters"].to_string().chars().count()
                            })
                            .sum(),
                    )
                }),
                meta: self.app.context_inventory_meta(title),
                body: CtxBody::Inventory(self.app.context_items_for(title)),
            });
        }
        if s["workspace"]["active"].as_bool().unwrap_or(false) {
            sections.push(CtxSection {
                title: "Workspace tools".into(),
                tokens: None,
                meta: "active".into(),
                body: CtxBody::None,
            });
        }
        let reconstructed = s["origin"].as_str() == Some("reconstructed");
        let worktree = self.app.viewed().and_then(worktree_status);
        self.paint_context(key, sections, total, window, reconstructed, true, worktree);
    }

    /// The external worker child's context header: Nexus never claims a complete context for a CLI-owned loop.
    fn zmx_context_section(&mut self, key: String, worker: &serde_json::Value) {
        use crate::paint::{CtxBody, CtxSection};
        let text = |name: &str| worker[name].as_str().unwrap_or("");
        let label = if text("label").is_empty() {
            "External worker"
        } else {
            text("label")
        };
        let sep = self.sep();
        let facts = [
            (!text("model").is_empty()).then(|| format!("model {}", text("model"))),
            (!text("permission_mode").is_empty())
                .then(|| format!("permission {}", text("permission_mode"))),
            (!text("directory").is_empty()).then(|| format!("cwd {}", text("directory"))),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(&sep);
        let not_applied = worker["not_applied"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let section = |title: &str, meta: String| CtxSection {
            title: title.into(),
            tokens: None,
            meta,
            body: CtxBody::None,
        };
        let denied = worker["denied_actions"].as_array().map_or(0, Vec::len);
        let denied_title = if worker["transport"].as_str() == Some("acp-v1") {
            "Denied through Nexus"
        } else {
            "Denied by the CLI"
        };
        let mut attention = Vec::new();
        // ACP attention can follow a Nexus denial. Claude and legacy CLI prompts are never answered by Nexus.
        if text("status") == "needs_attention" {
            let error = text("error");
            let detail = if error.is_empty() {
                "Run the CLI interactively to continue."
            } else {
                error
            };
            // The detail is the section's full text, wrapped under its title; a
            // one-line meta clipped it on the standard timeline width.
            attention.push(CtxSection {
                title: "Needs attention".into(),
                tokens: None,
                meta: String::new(),
                body: CtxBody::Note(detail.into()),
            });
        }
        if denied > 0 {
            attention.push(section(
                denied_title,
                format!("{denied} action{}", if denied == 1 { "" } else { "s" }),
            ));
        }
        let mut sections = vec![section(label, "context incomplete".into())];
        sections.extend(attention);
        sections.extend([
            section(
                "Run",
                if facts.is_empty() {
                    "not started".into()
                } else {
                    facts
                },
            ),
            section("Settings", "CLI inherited".into()),
            section("Not applied", not_applied),
        ]);
        self.paint_context(key, sections, 0, None, false, true, None);
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_context(
        &mut self,
        key: String,
        sections: Vec<crate::paint::CtxSection>,
        total: u64,
        window: Option<u64>,
        reconstructed: bool,
        estimated: bool,
        worktree: Option<(String, bool)>,
    ) {
        use crate::paint::{CtxLayout, CtxRole};
        let sep = self.sep();
        let warn = self.st("status.warning", CANVAS);
        self.block(key.clone(), BlockKind::Context, None, false, |b| {
            if reconstructed {
                b.row(vec![Span::styled("reconstructed", warn)], Vec::new());
            }
            let layout = CtxLayout {
                width: b.bw.min(100).saturating_sub(2),
                sep: &sep,
                ell: b.ell(),
                ascii: b.t.opts.ascii,
                estimated,
                preview: false,
                window,
                columns: true,
            };
            let rows = crate::paint::context_rows(&sections, total, &layout);
            // The header stays above the conversation for the whole session. Once the
            // session has started it is fixed, so it sits on the timeline's own
            // background with nothing to switch (plan 48); the draft is the panel box.
            let pad = b.st(MUTED, CANVAS);
            for row in rows {
                let section = row.iter().find_map(|(text, role)| {
                    (*role == CtxRole::Title).then(|| text.trim().to_owned())
                });
                let mut context_items = Vec::new();
                let mut x = 2;
                let mut marker_x = x;
                for (text, role) in &row {
                    match role {
                        CtxRole::ToggleOn(index)
                        | CtxRole::ToggleOff(index)
                        | CtxRole::ToggleLocked(index) => {
                            context_items.push((*index, marker_x, x, x + width(text)));
                        }
                        _ => marker_x = x,
                    }
                    x += width(text);
                }
                let mut spans = vec![Span::raw("  ".to_owned())];
                for (text, role) in row {
                    let style = match role {
                        CtxRole::Mark | CtxRole::Meta | CtxRole::Preview | CtxRole::Detail => {
                            b.st(MUTED, CANVAS)
                        }
                        CtxRole::Title | CtxRole::TotalLabel => b.st(SECONDARY, CANVAS),
                        CtxRole::Tokens => b.st(SECONDARY, CANVAS),
                        CtxRole::ToggleOn(_) => b.st(SECONDARY, CANVAS),
                        CtxRole::ToggleOff(_) => {
                            b.st(MUTED, CANVAS).add_modifier(Modifier::CROSSED_OUT)
                        }
                        CtxRole::ToggleLocked(_) => b.st(MUTED, CANVAS),
                        CtxRole::TotalFigure => b.st(SECONDARY, CANVAS),
                    };
                    spans.push(Span::styled(text, style));
                }
                b.line(if spans.len() == 1 { Vec::new() } else { spans });
                Rc::make_mut(b.out.last_mut().unwrap()).bg = Some(pad);
                Rc::make_mut(b.out.last_mut().unwrap()).context_section = section;
                Rc::make_mut(b.out.last_mut().unwrap()).context_items = context_items;
            }
            if let Some((text, warning)) = worktree {
                b.line(Vec::new());
                Rc::make_mut(b.out.last_mut().unwrap()).bg = Some(pad);
                let style = if warning { warn } else { b.st(MUTED, CANVAS) };
                b.line(vec![Span::raw("  ".to_owned()), Span::styled(text, style)]);
                Rc::make_mut(b.out.last_mut().unwrap()).bg = Some(pad);
            }
        });
    }

    /// The viewed session's context window from the catalog, when it reports one.
    fn context_window(&self) -> Option<u64> {
        let model = self.app.effective_model(self.app.viewed());
        self.app
            .state
            .models
            .iter()
            .find(|m| m["ref"].as_str() == Some(model.as_str()))
            .and_then(|m| m["context"].as_u64())
            .filter(|&n| n > 0)
    }

    // -- turns -----------------------------------------------------------------

    fn turn_meta(&self, view: &crate::reduce::SelectedView, busy: bool) -> Vec<TurnMeta> {
        let mut starts: Vec<(usize, &crate::api::Message)> = Vec::new();
        for (i, m) in view.messages.iter().enumerate() {
            if is_turn_start(m) {
                starts.push((i, m));
            }
        }
        let mut out = Vec::new();
        for (n, (i, m)) in starts.iter().enumerate() {
            let end_msg = starts.get(n + 1).map_or(view.messages.len(), |x| x.0);
            let window: Vec<&crate::api::Message> = view.messages[*i..end_msg].iter().collect();
            let mut meta = TurnMeta {
                start_msg: *i,
                start_time: m.created,
                end_time: window.last().map_or(m.created, |x| x.created),
                running: busy && n + 1 == starts.len(),
                followed: n + 1 < starts.len(),
                ..Default::default()
            };
            if let Some(last) = window.last() {
                meta.end_time = last.created;
            }
            meta.ends_on_assistant = window.last().is_some_and(|m| m.role == "assistant");
            // Stored turns whose first message falls in this window (a
            // continuation or a notice turn joins the prompt's).
            let lo = m.seq;
            let hi = starts.get(n + 1).map_or(i64::MAX, |x| x.1.seq);
            let stored: Vec<&crate::api::TurnSummary> = view
                .turns
                .iter()
                .filter(|t| t.start_seq + 1 >= lo && t.start_seq + 1 < hi)
                .collect();
            let mut known = 0usize;
            for t in &stored {
                meta.steps += t.steps;
                if let Some(f) = t.finished {
                    meta.end_time = meta.end_time.max(f);
                    meta.finished_time = Some(meta.finished_time.map_or(f, |old| old.max(f)));
                }
                for r in &t.requests {
                    match &r.usage {
                        Some(u) => {
                            known += 1;
                            meta.input += u.input;
                            meta.cached += u.cached;
                            meta.output += u.output;
                            meta.reasoning += u.reasoning;
                        }
                        // A request that failed before any response has none
                        // to report; a completed one should have.
                        None if r.status == "completed" => meta.unknown_usage = true,
                        None => {}
                    }
                    if let Some(model) = r.model.as_deref().filter(|m| !m.is_empty()) {
                        if !meta.models.iter().any(|x| x == model) {
                            meta.models.push(model.to_owned());
                        }
                    }
                    if r.effort.is_some() {
                        meta.effort.clone_from(&r.effort);
                    }
                    if let (Some(tps), Some(u)) =
                        (r.output_tps.filter(|t| t.is_finite() && *t > 0.0), r.usage)
                    {
                        if u.output > 0 {
                            meta.speed_tokens += u.output;
                            meta.speed_seconds += u.output as f64 / tps;
                        }
                    }
                }
            }
            if let Some(last) = stored.last() {
                if known == 0 && last.requests.iter().any(|r| r.usage.is_none()) {
                    meta.unknown_usage = true;
                }
                meta.stop.clone_from(&last.stop);
                meta.end_event = last.ended.is_some();
                meta.error = last
                    .error
                    .as_ref()
                    .filter(|_| matches!(last.status.as_str(), "failed" | "interrupted"))
                    .map(|e| {
                        (
                            e["kind"].as_str().unwrap_or("error").to_owned(),
                            e["message"].as_str().unwrap_or("").to_owned(),
                        )
                    });
                meta.status = Some(last.status.clone());
                meta.checks = stored
                    .iter()
                    .rev()
                    .find_map(|t| crate::status::checks_of(t.checks.as_ref()?));
            }
            // The running turn's live events in the same time window.
            for e in &view.scratch {
                if e.time < meta.start_time {
                    continue;
                }
                if n + 1 < starts.len() && e.time > starts[n + 1].1.created {
                    continue;
                }
                meta.live = true;
                match e.kind.as_str() {
                    "usage" => {
                        meta.input += e.data["input_tokens"].as_u64().unwrap_or(0);
                        meta.cached += e.data["cached_input_tokens"].as_u64().unwrap_or(0);
                        meta.output += e.data["output_tokens"].as_u64().unwrap_or(0);
                        meta.reasoning += e.data["reasoning_tokens"].as_u64().unwrap_or(0);
                        meta.end_time = meta.end_time.max(e.time);
                    }
                    "step_start" => {
                        meta.steps += 1;
                        meta.status = None;
                    }
                    "turn_end" => {
                        meta.finished_time = Some(e.time);
                        meta.stop = e.data["stop"].as_str().map(str::to_owned);
                        meta.end_event = true;
                        meta.status = None;
                        if let Some(s) = e.data["steps"].as_u64() {
                            if s > meta.steps {
                                meta.steps = s;
                            }
                        }
                        meta.end_time = meta.end_time.max(e.time);
                    }
                    "wire_request" => {
                        if let Some(m) = e.data["body"]["model"].as_str() {
                            if !meta.models.iter().any(|x| x.rsplit('/').next() == Some(m)) {
                                meta.models.push(m.to_owned());
                            }
                        }
                    }
                    "session.error" => {
                        meta.error = Some((
                            e.data["kind"].as_str().unwrap_or("error").to_owned(),
                            e.data["message"].as_str().unwrap_or("").to_owned(),
                        ));
                        meta.status = None;
                        meta.end_time = meta.end_time.max(e.time);
                    }
                    _ => {}
                }
            }
            let mut seen = std::collections::HashSet::new();
            for m in &window {
                for p in &m.parts {
                    if p["type"] == "tool_call" {
                        if let Some(id) = p["id"].as_str() {
                            if seen.insert(id.to_owned()) {
                                meta.tools += 1;
                            }
                        }
                    }
                }
            }
            out.push(meta);
        }
        out
    }

    fn turn_block(
        &mut self,
        n: usize,
        message: &crate::api::Message,
        text: &str,
        pastes: &[Rc<PasteText>],
        turns: &[TurnMeta],
        folded: bool,
    ) {
        let key = format!("turn:{}:{n}", self.app.viewed_id().unwrap_or_default());
        let message_key = format!("user:{}", message.id);
        // `self.out.len()` is where `block` opens the user band below.
        self.first_user_row.get_or_insert(self.out.len());
        self.user_rows.push((message.id.clone(), self.out.len()));
        let meta = turns.get(n).cloned().unwrap_or_default();
        let bg = self.t.role_style("user_text");
        let raised = "surface.panel";
        let gutter = self.st(MUTED, raised);
        // Use a neutral rail with enough contrast to separate the user band.
        let rail = if self.selected() {
            self.st("interactive.focus", raised)
        } else {
            self.st("text.secondary", raised)
        };
        let big = text.len() > 4096 || text.lines().count() > 40;
        let full = self.is_open(&message_key, !big);
        let body = if folded {
            if text.trim().is_empty() && !pastes.is_empty() {
                pastes
                    .iter()
                    .map(|paste| paste.marker.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            } else {
                first_line(text)
            }
        } else if big && !full {
            text.lines().take(6).collect::<Vec<_>>().join("\n")
        } else {
            text.to_owned()
        };
        let sep = self.sep();
        let tags = user_tags(message);
        let clock = local_clock(message.created);
        let metadata = if folded {
            // `#2 · 3 tools · 4.2s · ✓`: the turn summary sits in the right block.
            let mut parts: Vec<String> = tags.iter().map(|t| (*t).to_owned()).collect();
            parts.push(format!("#{}", n + 1));
            if meta.tools > 0 {
                parts.push(format!(
                    "{} tool{}",
                    meta.tools,
                    if meta.tools == 1 { "" } else { "s" }
                ));
            }
            if meta.duration() >= 0.05 {
                parts.push(fmt_duration(meta.duration()));
            }
            let status: String = self
                .turn_status(&meta)
                .iter()
                .map(|s| s.content.as_ref())
                .collect();
            parts.extend(status.split(' ').next().map(str::to_owned));
            parts.join(&sep)
        } else {
            band_meta(&tags, n, clock.as_deref(), &sep)
        };
        let mut toggle_row = None;
        let mut chip_rows = Vec::new();
        let labelled = message
            .parts
            .iter()
            .any(|p| p["type"] == "text" && p["collapsed"] == true);
        self.block(key, BlockKind::Turn, Some(n), true, |b| {
            let pad = || TLine {
                spans: vec![Span::styled(" ", bg)],
                bg: Some(bg),
                rail: Some(rail),
                focus: false,
                context_section: None,
                context_items: Vec::new(),
                paste: None,
                chips: Vec::new(),
                indent: 0,
                links: Vec::new(),
            };
            b.out.push(Rc::new(pad()));
            let available = b.bw.saturating_sub(3);
            let mut deferred_images = Vec::new();
            let mut deferred_previews = Vec::new();
            if !folded {
                let image_start = b.out.len();
                let preview_start = b.previews.len();
                let images: Vec<_> = message
                    .parts
                    .iter()
                    .enumerate()
                    .filter(|(_, part)| part["type"] == "image")
                    .filter_map(|(index, image)| {
                        // A stored image (API 1.7) is a reference; its bytes are
                        // fetched when the thumbnail is drawn.
                        if image["artifact"].is_string() {
                            return Some((index, image));
                        }
                        let data_url = image["data_url"].as_str().unwrap_or_default();
                        crate::images::preview_size(data_url, available.saturating_sub(2))?;
                        Some((index, image))
                    })
                    .collect();
                let (width, rows) = crate::images::square_size(
                    available.saturating_sub(2),
                    crate::images::COMPOSER_THUMB_ROWS,
                );
                let cell = width + 2;
                let per_row = ((available + 1) / (cell + 1)).max(1);
                for group in images.chunks(per_row) {
                    let line = |spans| TLine {
                        spans,
                        bg: Some(bg),
                        rail: Some(rail),
                        focus: false,
                        context_section: None,
                        context_items: Vec::new(),
                        paste: None,
                        chips: Vec::new(),
                        indent: 0,
                        links: Vec::new(),
                    };
                    let prefix = || {
                        vec![
                            Span::styled(" ", bg),
                            Span::styled(" ", gutter),
                            Span::styled(" ", bg),
                        ]
                    };
                    let mut labels = prefix();
                    for (_, image) in group {
                        let name = image["name"].as_str().unwrap_or("image");
                        let label = truncate(name, cell, b.ell());
                        labels.push(Span::styled(
                            format!("{label:<cell$} "),
                            b.st(MUTED, raised),
                        ));
                    }
                    b.out.push(Rc::new(line(labels)));
                    let border = b.st(MUTED, raised);
                    let mut top = prefix();
                    for _ in group {
                        top.push(Span::styled(format!("┌{}┐ ", "─".repeat(width)), border));
                    }
                    b.out.push(Rc::new(line(top)));
                    let start = b.out.len();
                    for _ in 0..rows {
                        let mut spans = prefix();
                        for _ in group {
                            spans.push(Span::styled(format!("│{}│ ", " ".repeat(width)), border));
                        }
                        b.out.push(Rc::new(TLine {
                            spans,
                            bg: Some(bg),
                            rail: Some(rail),
                            focus: false,
                            context_section: None,
                            context_items: Vec::new(),
                            paste: None,
                            chips: Vec::new(),
                            indent: 0,
                            links: Vec::new(),
                        }));
                    }
                    let mut bottom = prefix();
                    for _ in group {
                        bottom.push(Span::styled(format!("└{}┘ ", "─".repeat(width)), border));
                    }
                    b.out.push(Rc::new(line(bottom)));
                    for (column, (index, image)) in group.iter().enumerate() {
                        b.previews.push(crate::images::Preview {
                            start,
                            column: column * (cell + 1) + 1,
                            width,
                            rows,
                            key: format!("{}:{index}", message.id),
                            name: image["name"].as_str().unwrap_or("image").to_owned(),
                            data_url: image["data_url"].as_str().unwrap_or_default().to_owned(),
                            artifact: image["artifact"].as_str().map(str::to_owned),
                        });
                    }
                }
                if message
                    .parts
                    .iter()
                    .any(|part| part["collapsed"] == true && part["label"].is_string())
                {
                    deferred_images = b.out.split_off(image_start);
                    deferred_previews = b.previews.split_off(preview_start);
                    for preview in &mut deferred_previews {
                        preview.start -= image_start;
                    }
                }
                for paste in pastes {
                    b.out.push(Rc::new(TLine {
                        spans: vec![
                            Span::styled(" ", bg),
                            Span::styled(" ", gutter),
                            Span::styled(" ", bg),
                            Span::styled(paste.marker.clone(), b.st(ACCENT, raised)),
                        ],
                        bg: Some(bg),
                        rail: Some(rail),
                        focus: false,
                        context_section: None,
                        context_items: Vec::new(),
                        paste: Some(Rc::clone(paste)),
                        chips: Vec::new(),
                        indent: 0,
                        links: Vec::new(),
                    }));
                }
            }
            let meta_width = width(&metadata);
            let body_width = available.saturating_sub(meta_width + 2).max(1);
            let mut rows: PasteRows = vec![Vec::new()];
            if labelled && !folded {
                let mut flow = PasteFlow::new(body_width);
                for (index, part) in message.parts.iter().enumerate() {
                    if part["type"] != "text" {
                        continue;
                    }
                    if part["collapsed"] == true {
                        let label = part["label"].as_str();
                        let marker = match label {
                            Some(label) => format!("[{label}]"),
                            None => paste_marker(part["text"].as_str().unwrap_or_default()),
                        };
                        let visible = truncate(&marker, body_width, b.ell());
                        let chip = (
                            index,
                            Rc::new(PasteText {
                                marker,
                                text: part["text"].as_str().unwrap_or_default().to_owned(),
                                label: label.map(str::to_owned),
                            }),
                        );
                        flow.chip(visible, chip);
                    } else {
                        flow.text(part["text"].as_str().unwrap_or_default());
                    }
                }
                rows = flow.finish();
            } else {
                let plain = if folded {
                    vec![truncate(&body, body_width, b.ell())]
                } else {
                    b.wrap_text(&body, body_width)
                };
                rows = plain.into_iter().map(|s| vec![(s, None)]).collect();
            }
            if big && !full && !folded {
                rows.truncate(6);
            }
            if rows.is_empty() {
                rows.push(Vec::new());
            }
            for (i, row) in rows.iter().enumerate() {
                // The band carries no fold marker; the text keeps its 2-cell inset.
                let mut spans = vec![Span::styled(" ", bg), Span::styled(" ", gutter)];
                spans.push(Span::styled(" ", bg));
                let mut column = 3;
                let mut row_chips = Vec::new();
                for (text, chip) in row {
                    let start = column;
                    column += width(text);
                    if let Some((index, chip)) = chip {
                        let selected = b.app.ui.timeline_sel_key.as_deref()
                            == Some(format!("chip:{}:{index}", message.id).as_str());
                        let style = if selected {
                            b.st("interactive.focus", "surface.panel")
                                .add_modifier(Modifier::BOLD)
                        } else if chip.label.is_none() {
                            // A collapsed paste is plain accent text, not a chip.
                            b.st(ACCENT, raised)
                        } else {
                            b.st(PRIMARY, "surface.panel")
                        };
                        spans.push(Span::styled(text.clone(), style));
                        row_chips.push((start, column, Rc::clone(chip)));
                        chip_rows.push((*index, b.out.len(), Rc::clone(chip)));
                    } else {
                        spans.push(Span::styled(text.clone(), bg));
                    }
                }
                if i == 0 && meta_width + 3 < b.bw {
                    let padding = b.bw.saturating_sub(column + meta_width).max(1);
                    spans.push(Span::styled(" ".repeat(padding), bg));
                    spans.push(Span::styled(metadata.clone(), b.st(MUTED, raised)));
                }
                b.out.push(Rc::new(TLine {
                    spans,
                    bg: Some(bg),
                    rail: Some(rail),
                    focus: false,
                    context_section: None,
                    context_items: Vec::new(),
                    paste: None,
                    chips: row_chips,
                    indent: 0,
                    links: Vec::new(),
                }));
            }
            for mut preview in deferred_previews {
                preview.start += b.out.len();
                b.previews.push(preview);
            }
            b.out.extend(deferred_images);
            if big && !folded {
                let label = if full {
                    "collapse message"
                } else {
                    "show full message (sent whole)"
                };
                toggle_row = Some(b.out.len());
                b.out.push(Rc::new(TLine {
                    spans: vec![
                        Span::styled("   ", bg),
                        Span::styled(format!("{} {label}", b.t.fold(full)), b.st(MUTED, raised)),
                    ],
                    bg: Some(bg),
                    rail: Some(rail),
                    focus: false,
                    context_section: None,
                    context_items: Vec::new(),
                    paste: None,
                    chips: Vec::new(),
                    indent: 0,
                    links: Vec::new(),
                }));
            }
            b.out.push(Rc::new(pad()));
        });
        if let Some(block) = self.blocks.last_mut() {
            block.target = Some(message.id.clone());
        }
        for (index, row, chip) in chip_rows {
            self.blocks.push(Block {
                key: format!("chip:{}:{index}", message.id),
                kind: BlockKind::User,
                start: row,
                end: row + 1,
                turn: Some(n),
                focusable: true,
                toggle: false,
                default_open: None,
                target: Some(chip.text.clone()),
                clipped: false,
                subagent: None,
            });
        }
        if let Some(row) = toggle_row {
            // The control sits in the band's last row but stays its own block:
            // a click or Enter on it expands the message instead of folding
            // the whole turn like the rest of the band.
            let selected = self.selected();
            if selected {
                let focus = self.st("interactive.focus", raised);
                let line = Rc::make_mut(&mut self.out[row]);
                line.focus = true;
                line.rail = Some(focus);
                for span in &mut line.spans {
                    span.style = span.style.add_modifier(Modifier::BOLD);
                }
            }
            self.blocks.push(Block {
                key: message_key,
                kind: BlockKind::User,
                start: row,
                end: row + 1,
                turn: Some(n),
                focusable: true,
                toggle: true,
                default_open: Some(false),
                target: Some(message.id.clone()),
                clipped: false,
                subagent: None,
            });
        }
    }

    fn turn_end(&self, meta: &TurnMeta) -> End {
        if meta.running {
            return End::Running;
        }
        match meta.status.as_deref() {
            Some("completed") if meta.stop.as_deref() == Some("max_steps") => {
                return End::StepLimit
            }
            Some("completed") => return End::Done,
            Some("failed") if meta.error.as_ref().is_none_or(|(k, _)| k != "interrupted") => {
                return End::Error
            }
            // Interrupted, or still `running` in an idle session (a crash
            // that recovery has not closed yet).
            Some(_) => return End::Interrupted,
            None => {}
        }
        if let Some((kind, _)) = &meta.error {
            if kind != "interrupted" {
                return End::Error;
            }
        }
        match meta.stop.as_deref() {
            Some("max_steps") => End::StepLimit,
            Some(_) if meta.error.is_none() => End::Done,
            _ if meta.end_event || meta.followed => End::Done,
            // No record of how it ended (older than turn records): a reply
            // ends it.
            _ if meta.status.is_none() && !meta.live && meta.ends_on_assistant => End::Done,
            _ => End::Interrupted,
        }
    }

    /// The end status of a turn as glyph and word. Only the folded user band
    /// uses it (as the glyph); the footer never says how the turn ended (D05).
    fn turn_status(&self, meta: &TurnMeta) -> Vec<Span<'static>> {
        let status = |name: &str| {
            let (g, l, tok) = self.t.status(name);
            vec![Span::styled(format!("{g} {l}"), self.status_style(tok))]
        };
        match self.turn_end(meta) {
            End::Running => {
                if !self.t.opts.reduced_motion {
                    self.animated.set(true);
                }
                vec![
                    Span::styled(
                        format!("{} ", self.t.spinner(self.frame)),
                        self.st(PRIMARY, CANVAS),
                    ),
                    Span::styled("running".to_string(), self.primary()),
                ]
            }
            End::Error => status("error"),
            End::StepLimit => {
                let (g, _, tok) = self.t.status("interrupted");
                vec![Span::styled(
                    format!("{g} step limit"),
                    self.status_style(tok),
                )]
            }
            End::Done => status("done"),
            End::Interrupted => status("interrupted"),
        }
    }

    /// A finished turn's compact summary; further details open on selection.
    fn turn_footer(&mut self, n: usize, turns: &[TurnMeta]) {
        let Some(meta) = turns.get(n) else { return };
        let end = self.turn_end(meta);
        if end == End::Running {
            return;
        }
        let session = self.app.viewed();
        let value = self.meta();
        let faint = self.st(FAINT, CANVAS);
        let mut bits: Vec<Vec<Span<'static>>> = Vec::new();
        if !meta.models.is_empty() {
            // A catalog name, else the bare model id (a ref's last part).
            let name = |used: &String| {
                crate::stats::catalog_entry(&self.app.state.models, used)
                    .and_then(|m| m["name"].as_str())
                    .filter(|n| !n.is_empty())
                    .map_or_else(
                        || used.rsplit('/').next().unwrap_or(used).to_owned(),
                        str::to_owned,
                    )
            };
            let arrow = format!(" {} ", self.t.structure("arrow"));
            bits.push(vec![Span::styled(
                meta.models
                    .iter()
                    .map(name)
                    .collect::<Vec<_>>()
                    .join(&arrow),
                value,
            )]);
        } else if let Some(m) = session.and_then(|s| s.model.clone()) {
            if m != "default" && !m.is_empty() {
                // The same catalog name, else the bare model id, as the footer shows for a recorded model (NSH's
                // `modelName`; plan 06: an external worker child showed `provider/model` here).
                let short = crate::stats::catalog_entry(&self.app.state.models, &m)
                    .and_then(|e| e["name"].as_str())
                    .filter(|n| !n.is_empty())
                    .map_or_else(
                        || m.rsplit('/').next().unwrap_or(&m).to_owned(),
                        str::to_owned,
                    );
                bits.push(vec![Span::styled(short, value)]);
            }
        }
        let effort = meta.effort.clone().or_else(|| {
            session.and_then(|s| {
                s.extra
                    .get("effort")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
        });
        if meta.tools > 0 {
            bits.push(vec![Span::styled(
                format!(
                    "{} tool{}",
                    meta.tools,
                    if meta.tools == 1 { "" } else { "s" }
                ),
                value,
            )]);
        }
        if meta.has_usage() {
            let count = |n: u64, unit: &'static str| {
                vec![Span::styled(fmt_count(n), value), Span::styled(unit, faint)]
            };
            // Empty fields stay out, as in Rune's footer: a finished turn says what it used.
            if meta.input > 0 {
                bits.push(count(meta.input, "i"));
            }
            if meta.output > 0 {
                bits.push(count(meta.output, "o"));
            }
            if meta.reasoning > 0 {
                bits.push(count(meta.reasoning, "r"));
            }
            if meta.input > 0 && meta.cached > 0 {
                bits.push(vec![Span::styled(
                    format!("{:.0}%c", 100.0 * meta.cached as f64 / meta.input as f64),
                    value,
                )]);
            }
        }
        if meta.unknown_usage && !meta.has_usage() {
            // No usage at all is said, never shown as zero.
            bits.push(vec![Span::styled("usage unknown".to_owned(), value)]);
        }
        if meta.duration() >= 0.05 {
            let duration = fmt_duration(meta.duration());
            bits.push(vec![Span::styled(
                if meta.finished_time.is_some() {
                    duration
                } else {
                    format!("~{duration}")
                },
                value,
            )]);
        }
        if let Some(finished) = meta.finished_time {
            if let Some(time) = local_clock(finished) {
                bits.push(vec![Span::styled(time, value)]);
            }
        }
        let mut details = vec!["Turn details".to_owned()];
        if let Some(effort) = effort.filter(|e| !e.is_empty() && e != "none" && e != "default") {
            details.push(format!("Effort: {effort}"));
        }
        if meta.has_usage() {
            details.push(format!("Reasoning: {} tokens", fmt_count(meta.reasoning)));
            if meta.input > 0 {
                details.push(format!(
                    "Cached input: {} tokens ({:.0}%)",
                    fmt_count(meta.cached),
                    100.0 * meta.cached as f64 / meta.input as f64
                ));
            }
        }
        if let Some(tps) = meta.speed_tps() {
            details.push(format!("Speed: {} tok/s", tps.round() as u64));
        }
        if meta.unknown_usage {
            details.push(
                if meta.has_usage() {
                    "Some usage unknown"
                } else {
                    "Usage unknown"
                }
                .to_owned(),
            );
        }
        let sep = self.sep();
        let sep_w = width(&sep);

        if let Some(checks) = &meta.checks {
            details.extend(crate::status::detail_lines(checks, local_clock));
            // Shortened before anything else gives way; if not even the shortest form fits
            // beside the rest, it takes a row of its own.
            let taken: usize = bits
                .iter()
                .map(|bit| bit.iter().map(|s| width(s.content.as_ref())).sum::<usize>() + sep_w)
                .sum();
            let forms = crate::status::footer_forms(checks);
            let fits = |room: usize| {
                forms.iter().find(|parts| {
                    parts.iter().map(|p| width(&p.0)).sum::<usize>()
                        + sep_w * parts.len().saturating_sub(1)
                        <= room
                })
            };
            let form = fits(self.bw.saturating_sub(taken))
                .or_else(|| fits(self.bw))
                .or(forms.last());
            if let Some(parts) = form {
                let mut bit = Vec::new();
                for (i, (words, mark)) in parts.iter().enumerate() {
                    if i > 0 {
                        bit.push(Span::styled(sep.clone(), faint));
                    }
                    let style = match mark {
                        crate::status::Mark::Failed => self.st("status.error", CANVAS),
                        crate::status::Mark::Plain => value,
                        crate::status::Mark::Muted => faint,
                    };
                    bit.push(Span::styled(words.clone(), style));
                }
                bits.push(bit);
            }
        }

        // Break the segments from the left onto extra right-aligned rows.
        let mut rows: Vec<Vec<Span<'static>>> = vec![Vec::new()];
        let mut used = 0usize;
        for bit in bits {
            let w: usize = bit.iter().map(|s| width(s.content.as_ref())).sum();
            let row = rows.last_mut().expect("a row");
            if row.is_empty() {
                used = w;
                row.extend(bit);
            } else if used + sep_w + w <= self.bw {
                row.push(Span::styled(sep.clone(), value));
                used += sep_w + w;
                row.extend(bit);
            } else {
                rows.push(bit);
                used = w;
            }
        }
        let start = self.out.len();
        if self.bw < 18
            || rows.first().is_some_and(|spans| {
                spans
                    .iter()
                    .map(|s| width(s.content.as_ref()))
                    .sum::<usize>()
                    + 16
                    > self.bw
            })
        {
            self.line(vec![Span::raw(" ".repeat(self.bw))]);
            if self.bw < 18 {
                self.line(vec![Span::raw(" ".repeat(self.bw))]);
            }
        }
        for mut spans in rows {
            let used: usize = spans.iter().map(|s| width(s.content.as_ref())).sum();
            spans.insert(0, Span::raw(" ".repeat(self.bw.saturating_sub(used))));
            self.line(spans);
        }
        self.blocks.push(Block {
            key: format!("turn-footer-{n}"),
            kind: BlockKind::Footer,
            start,
            end: self.out.len(),
            turn: Some(n),
            focusable: true,
            toggle: false,
            default_open: None,
            target: Some(details.join("\n")),
            clipped: false,
            subagent: None,
        });
    }

    // -- items -----------------------------------------------------------------

    /// One muted row that opens its full text in a modal (Enter or a click).
    /// A single item shows its own icon where a group's fold glyph would be.
    fn notice_row(&mut self, key: String, label: &str, full: String, icon: Option<&'static str>) {
        self.block(key, BlockKind::Notice, self.turn, false, |b| {
            let marker = match icon {
                Some(icon) => format!("{}{} ", " ".repeat(ACTIVITY_INDENT), icon),
                None => format!("{}{} ", " ".repeat(ACTIVITY_INDENT), b.t.fold(false)),
            };
            let label = truncate(label, b.bw.saturating_sub(width(&marker)), b.ell());
            b.line(vec![
                Span::styled(marker, b.meta()),
                Span::styled(label, b.meta()),
            ]);
        });
        if let Some(block) = self.blocks.last_mut() {
            block.target = Some(full);
        }
    }

    /// `<icon> Agent · title`, with the outcome in the error
    /// colour. Enter opens the modal; its footer opens the child session.
    fn subagent_notice_row(&mut self, m: &crate::api::Message, info: &SubagentNotice, text: &str) {
        let key = format!("notice:{}", m.id);
        self.block(key, BlockKind::Notice, self.turn, false, |b| {
            let icon = b.t.dots_full().to_owned();
            let marker = format!("{}{} ", " ".repeat(ACTIVITY_INDENT), icon);
            let outcome = match info.state.as_str() {
                "failed" => Some("failed"),
                "interrupted" => Some("interrupted"),
                _ => None,
            };
            let sep = b.sep();
            let tail = outcome.map(|o| format!("{sep}{o}")).unwrap_or_default();
            let used = width(&marker) + width(&tail);
            let mut detail = crate::text::capitalize(&info.agent);
            if !info.title.is_empty() {
                detail.push_str(&format!("{sep}{}", info.title));
            }
            let detail = truncate(&detail, b.bw.saturating_sub(used), b.ell());
            let mut spans = vec![
                Span::styled(" ".repeat(ACTIVITY_INDENT), b.meta()),
                Span::styled(icon, b.t.agent_style(&info.agent)),
                Span::styled(" ", b.meta()),
                Span::styled(detail, b.meta()),
            ];
            if let Some(o) = outcome {
                spans.push(Span::styled(
                    format!("{sep}{o}"),
                    b.st("status.error", CANVAS),
                ));
            }
            b.line(spans);
        });
        if let Some(block) = self.blocks.last_mut() {
            block.target = Some(text.to_owned());
            block.subagent = Some(info.clone());
        }
    }

    fn background_notices(&mut self, notices: &mut Vec<(String, String)>) {
        if notices.is_empty() {
            return;
        }
        let key = format!("notice:{}", notices[0].0);
        let single = notices.len() == 1;
        let label = "Background Shell Done";
        let full = notices
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        let icon = single.then(|| crate::paint::verb_glyph("bash", self.t.opts.ascii));
        self.notice_row(key, label, full, icon);
        notices.clear();
    }

    fn carried_divider(&mut self, key: String, label: String) {
        self.block(key, BlockKind::Notice, self.turn, false, |b| {
            let room = b.bw.saturating_sub(width(&label) + 4);
            let left = room / 2;
            let right = room.saturating_sub(left);
            let rule = b.t.structure("rule");
            b.line(vec![
                Span::styled(rule.repeat(left), b.st("border.default", CANVAS)),
                Span::styled(format!(" {label} "), b.meta()),
                Span::styled(rule.repeat(right), b.st("border.default", CANVAS)),
            ]);
        });
    }

    /// The first rows of a handoff summary in a user-message band, with the rest behind Enter.
    fn handoff_block(&mut self, m: &crate::api::Message, text: &str) {
        let (from_id, summary) = handoff_parts(text);
        let omitted = m
            .notices
            .iter()
            .find(|n| n.kind == "handoff_tail" && n.omitted == "oversized")
            .map(|n| {
                self.app.manifest.ui_text(
                    "handoff.omitted",
                    &[
                        ("tokens", &n.tokens.unwrap_or(0).to_string()),
                        ("limit", &n.limit.unwrap_or(0).to_string()),
                    ],
                )
            });
        let from = self
            .app
            .viewed()
            .and_then(|s| s.continued_from.as_ref())
            .and_then(|id| self.app.state.model.sessions.get(id))
            .map_or(from_id, |s| format!("“{}”", s.title));
        let raised = "surface.panel";
        let bg = self.t.role_style("user_text");
        let gutter = self.st(MUTED, raised);
        let rail = if self.selected() {
            self.st("interactive.focus", raised)
        } else {
            self.st(MUTED, raised)
        };
        let sep = self.sep();
        let meta = [
            "handoff".to_owned(),
            local_clock(m.created).unwrap_or_default(),
        ]
        .iter()
        .filter(|p| !p.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(&sep);
        let lines: Vec<&str> = summary
            .lines()
            .map(|l| l.trim_start_matches('#').trim())
            .filter(|l| !l.is_empty())
            .collect();
        self.block(
            format!("handoff:{}", m.id),
            BlockKind::Handoff,
            None,
            false,
            |b| {
                let (muted, fold, ell, bw) = (
                    b.st(MUTED, raised),
                    b.t.fold(false).to_owned(),
                    b.ell().to_owned(),
                    b.bw,
                );
                let mut push = |spans: Vec<Span<'static>>| {
                    b.out.push(Rc::new(TLine {
                        spans,
                        bg: Some(bg),
                        rail: Some(rail),
                        focus: false,
                        context_section: None,
                        context_items: Vec::new(),
                        paste: None,
                        chips: Vec::new(),
                        indent: 0,
                        links: Vec::new(),
                    }));
                };
                let width_in = bw.saturating_sub(3);
                let head = format!("Continued from {}", from);
                let head = truncate(
                    &head,
                    width_in.saturating_sub(width(&meta) + 2).max(1),
                    &ell,
                );
                let padding = width_in.saturating_sub(width(&head) + width(&meta)).max(1);
                push(vec![Span::styled(" ", bg)]);
                push(vec![
                    Span::styled(" ", bg),
                    Span::styled(fold.clone(), gutter),
                    Span::styled(format!(" {head}"), bg.add_modifier(Modifier::BOLD)),
                    Span::styled(" ".repeat(padding), bg),
                    Span::styled(meta.clone(), muted),
                ]);
                let rows: Vec<String> = lines
                    .iter()
                    .flat_map(|l| text::wrap(l, width_in.saturating_sub(2).max(1)))
                    .collect();
                let shown = if rows.len() > 3 { 2 } else { rows.len() };
                for row in rows.iter().take(shown) {
                    push(vec![Span::styled("   ", bg), Span::styled(row.clone(), bg)]);
                }
                let hint = if rows.len() > 3 {
                    format!(
                        "… {} more lines · enter show all · /origin opens the original",
                        rows.len() - shown
                    )
                } else {
                    "/origin opens the original".to_owned()
                };
                push(vec![
                    Span::styled("   ", bg),
                    Span::styled(
                        truncate(&hint, width_in.saturating_sub(2).max(1), &ell),
                        muted,
                    ),
                ]);
                push(vec![Span::styled(" ", bg)]);
                if let Some(note) = omitted.clone() {
                    b.line(vec![Span::styled(format!("   {note}"), b.meta())]);
                }
            },
        );
        if let Some(block) = self.blocks.last_mut() {
            block.target = Some(m.id.clone());
        }
    }

    fn notice(&mut self, m: &crate::api::Message, text: &str) {
        let head = first_line(text);
        let head = head.trim().trim_start_matches('[').trim_end_matches(']');
        if let Some(info) = subagent_notice(m, &self.app.state.model.sessions) {
            self.subagent_notice_row(m, &info, text);
            return;
        }
        let label = format!("context · {head} · show details");
        self.notice_row(format!("notice:{}", m.id), &label, text.to_owned(), None);
    }

    fn assistant_block(&mut self, key: &str, text: &str) {
        let k = format!("assistant:{key}");
        let open = self.is_open(&k, true);
        let body = if open {
            text.to_owned()
        } else {
            let head: Vec<&str> = text.lines().take(4).collect();
            let n = text.lines().count().saturating_sub(4);
            format!("{}\n{} {n} more lines", head.join("\n"), self.ell())
        };
        let block_start = self.blocks.len();
        self.block(k.clone(), BlockKind::Assistant, self.turn, true, |b| {
            let start = b.out.len();
            let width = b.bw;
            b.bw = width.saturating_sub(ASSISTANT_INDENT).max(1);
            b.markdown(&body, &k, text);
            if !open {
                b.line(vec![Span::styled(
                    format!("  show all ({} lines)", text.lines().count()),
                    b.meta(),
                )]);
            }
            b.bw = width;
            for line in &mut b.out[start..] {
                let line = Rc::make_mut(line);
                if !line.spans.is_empty() {
                    line.spans
                        .insert(0, Span::raw(" ".repeat(ASSISTANT_INDENT)));
                    for (start, end, _) in &mut line.links {
                        *start += ASSISTANT_INDENT;
                        *end += ASSISTANT_INDENT;
                    }
                }
            }
        });
        if self.blocks.len() > block_start {
            let mut assistant = self.blocks.pop().unwrap();
            assistant.target = Some(text.to_owned());
            self.blocks.insert(block_start, assistant);
        }
    }

    fn activity_group(
        &mut self,
        activity: &mut Vec<Activity<'_>>,
        results: &HashMap<String, Done>,
        traces: &HashMap<String, ToolTrace>,
        waiting: &HashMap<String, String>,
        busy: bool,
        trailing: bool,
    ) {
        if activity.is_empty() {
            return;
        }
        // A run of thoughts alone is not a group: each is its own row (D07).
        let has_tool = activity.iter().any(|a| matches!(a, Activity::Tool { .. }));
        if !has_tool {
            let last = activity.len() - 1;
            for (index, item) in activity.iter().enumerate() {
                match item {
                    Activity::Thought(m, i, p) => self.reasoning_block(m, *i, p),
                    Activity::StreamingThought(text) => self.streaming_reasoning_block(text),
                    Activity::Tool { .. } => unreachable!(),
                }
                if index < last {
                    self.out.pop();
                }
            }
            activity.clear();
            return;
        }
        let first = match &activity[0] {
            Activity::Thought(m, i, _) => format!("reason:{}:{i}", m.id),
            Activity::StreamingThought(_) => "reason:streaming".to_owned(),
            Activity::Tool { id, .. } => format!("tool:{id}"),
        };
        let key = format!("group:{first}");
        let flash = !self.t.opts.reduced_motion
            && self
                .app
                .ui
                .group_flash
                .get(&key)
                .is_some_and(|at| self.frame.wrapping_sub(*at) < flash_frames());
        let has_wait = activity
            .iter()
            .any(|a| matches!(a, Activity::Tool { id, .. } if waiting.contains_key(id)));
        let streaming = activity
            .iter()
            .any(|a| matches!(a, Activity::StreamingThought(_)));
        let running = streaming
            || has_wait
            || (busy && trailing)
            || (busy
                && activity.iter().any(|a| matches!(a, Activity::Tool { id, .. } if !results.contains_key(id) && !traces.get(id).is_some_and(|t| t.end.is_some()))));
        if running {
            self.live_groups.push(key.clone());
        }
        // A finished group folds to its count summary. While it runs, medium
        // detail keeps the newest five members visible (D06); high detail opens
        // every member, and low keeps a single `Working` row.
        let detail = self.app.ui.detail;
        let explicit = self
            .app
            .ui
            .timeline_open
            .get(&key)
            .copied()
            .unwrap_or(false);
        let default_open = has_wait
            || detail == crate::ui::Detail::High
            || (running && detail != crate::ui::Detail::Low);
        let open = has_wait || self.is_open(&key, default_open);
        let clip_live = running && !has_wait && detail != crate::ui::Detail::High && !explicit;
        // Nouns in first-seen order, with their counts.
        let mut order: Vec<&str> = Vec::new();
        let mut counts = std::collections::BTreeMap::<&str, usize>::new();
        let mut denied_count = 0;
        let mut failed_count = 0;
        let mut edit_files = std::collections::BTreeSet::<String>::new();
        let (mut added, mut removed, mut edits) = (0usize, 0usize, false);
        for item in activity.iter() {
            let noun = match item {
                Activity::Thought(_, _, _) => "thought",
                Activity::StreamingThought(_) => "thought",
                Activity::Tool { id, name, args } => {
                    let failure = results.get(id).is_some_and(|d| d.is_error)
                        || traces.get(id).is_some_and(|t| t.failed);
                    if self.denied.contains(id) {
                        denied_count += 1;
                    } else if failure {
                        failed_count += 1;
                    } else if is_edit_tool(name) {
                        if let Some((a, r)) = diff_counts(args, results.get(id)) {
                            added += a;
                            removed += r;
                            edits = true;
                        }
                    }
                    if is_edit_tool(name) {
                        let path = arg_json(args)
                            .and_then(|a| a["path"].as_str().map(str::to_owned))
                            .unwrap_or_else(|| id.clone());
                        edit_files.insert(path);
                    }
                    match name.as_str() {
                        "bash" => "command",
                        "read" => "read",
                        "edit" | "patch" | "write" => "edit",
                        "code" => "cell",
                        "ask" => "question",
                        "web_search" => "search",
                        "web_fetch" | "firecrawl" => "page",
                        "session" => "session",
                        "fork" => "fork",
                        _ => "tool",
                    }
                }
            };
            if !counts.contains_key(noun) {
                order.push(noun);
            }
            *counts.entry(noun).or_default() += 1;
        }
        let summary = if running {
            "Working".to_owned()
        } else {
            order
                .iter()
                .map(|noun| {
                    let count = if *noun == "edit" {
                        edit_files.len().max(1)
                    } else {
                        counts[*noun]
                    };
                    // `3 thoughts, 50 commands, 8 tools, 9 reads`; a `search`
                    // takes `es`.
                    let suffix = if count == 1 {
                        ""
                    } else if *noun == "search" {
                        "es"
                    } else {
                        "s"
                    };
                    format!("{count} {noun}{suffix}")
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        self.block(key, BlockKind::Group, self.turn, !has_wait, |b| {
            if flash {
                b.animated.set(true);
            }
            let marker = Span::styled(
                format!(
                    "{}{} ",
                    " ".repeat(ACTIVITY_INDENT),
                    if b.t.opts.ascii {
                        b.t.fold(open)
                    } else if open {
                        "⏷"
                    } else {
                        "⏵"
                    }
                ),
                if flash {
                    b.st(ACCENT, CANVAS).add_modifier(Modifier::BOLD)
                } else {
                    b.meta()
                },
            );
            // Edit counts stay whole: a narrow row shortens the
            // summary, never the +/- counts.
            let mut tail: Vec<Span<'static>> = Vec::new();
            if edits {
                tail.push(Span::styled(
                    format!("  +{added}"),
                    b.st("diff.add", CANVAS),
                ));
                tail.push(Span::styled(
                    format!(
                        " {}{removed}",
                        if b.t.opts.ascii { "-" } else { "\u{2212}" }
                    ),
                    b.st("diff.del", CANVAS),
                ));
            }
            if denied_count > 0 {
                tail.push(Span::styled(
                    format!("{}{} denied", b.sep(), denied_count),
                    b.meta(),
                ));
            }
            let fixed: usize = [&marker]
                .into_iter()
                .chain(tail.iter())
                .map(|s| width(s.content.as_ref()))
                .sum();
            let room = b.bw.saturating_sub(fixed + 1);
            let shown = if width(&summary) > room && !running {
                truncate(&summary, room.max(8), b.ell())
            } else {
                summary.clone()
            };
            let mut left = vec![marker];
            if running && !b.t.opts.reduced_motion && !b.t.mono() {
                b.animated.set(true);
                left.extend(crate::theme::shimmer(
                    &shown,
                    b.frame,
                    true,
                    b.secondary(),
                    b.st("text.highlight", CANVAS),
                ));
            } else {
                left.push(Span::styled(
                    shown,
                    if running { b.primary() } else { b.meta() },
                ));
            }
            left.extend(tail);
            b.row(left, Vec::new());
        });
        if let Some(block) = self.blocks.last_mut() {
            block.default_open = Some(default_open);
        }
        if open {
            // Keep members contiguous: block() normally adds a separating row.
            self.out.pop();
            let skipped = if clip_live {
                activity.len().saturating_sub(5)
            } else {
                0
            };
            if skipped > 0 {
                self.line(vec![Span::styled(
                    format!(
                        "{}{} {skipped} earlier",
                        " ".repeat(ACTIVITY_INDENT + 2),
                        self.ell()
                    ),
                    self.meta(),
                )]);
            }
            for item in activity.iter().skip(skipped) {
                match item {
                    Activity::Thought(m, i, p) => self.reasoning_block(m, *i, p),
                    Activity::StreamingThought(text) => self.streaming_reasoning_block(text),
                    Activity::Tool { id, name, args } => self.tool_block(
                        &format!("tool:{id}"),
                        self.turn,
                        id,
                        name,
                        args,
                        results,
                        traces,
                        waiting,
                    ),
                }
                self.out.pop();
            }
            self.blank();
        } else if failed_count > 0 {
            let failed: Vec<String> = activity
                .iter()
                .filter_map(|item| match item {
                    Activity::Tool { id, .. }
                        if !self.denied.contains(id)
                            && (results.get(id).is_some_and(|d| d.is_error)
                                || traces.get(id).is_some_and(|t| t.failed)) =>
                    {
                        Some(id.clone())
                    }
                    _ => None,
                })
                .collect();
            self.out.pop();
            for item in activity.iter() {
                if let Activity::Tool { id, name, args } = item {
                    if failed.contains(id) {
                        self.tool_block(
                            &format!("tool:{id}"),
                            self.turn,
                            id,
                            name,
                            args,
                            results,
                            traces,
                            waiting,
                        );
                        self.out.pop();
                    }
                }
            }
            self.blank();
        }
        if !open {
            let media: Vec<(&str, &MediaInfo)> = activity
                .iter()
                .filter_map(|item| match item {
                    Activity::Tool { id, .. } => results
                        .get(id)
                        .map(|done| done.media.iter().map(move |m| (id.as_str(), m))),
                    _ => None,
                })
                .flatten()
                .collect();
            if !media.is_empty() {
                let indent = ACTIVITY_INDENT + 2;
                if self.app.image_viewer.borrow().has_image_protocol() {
                    let (width, rows) = crate::images::square_size(
                        self.bw.saturating_sub(indent),
                        crate::images::COMPOSER_THUMB_ROWS,
                    );
                    for (id, item) in media {
                        let start = self.out.len();
                        let key = format!("tool:{id}:{}", item.artifact);
                        self.previews.push(crate::images::Preview {
                            start,
                            column: indent,
                            width,
                            rows,
                            key,
                            name: item.name.clone(),
                            data_url: String::new(),
                            artifact: Some(item.artifact.clone()),
                        });
                        for _ in 0..rows {
                            self.blank();
                        }
                    }
                } else {
                    for (_, item) in media {
                        self.line(vec![Span::styled(
                            format!("{}▣ {}", " ".repeat(indent), item.name),
                            self.meta(),
                        )]);
                    }
                }
            }
        }
        activity.clear();
    }

    /// `▸ Thought · preview` (D07). Open: the summary in italics
    /// behind a `│` rail. Encrypted: labelled, with no expansion.
    fn reasoning_block(&mut self, m: &crate::api::Message, pi: usize, p: &Value) {
        let key = format!("reason:{}:{pi}", m.id);
        let summary = json_str(&p["summary"]);
        let encrypted = summary.trim().is_empty();
        let open = !encrypted && self.is_open(&key, false);
        let label = self.t.role("reasoning").label.clone();
        let muted = self.meta();
        let italic = muted.add_modifier(Modifier::ITALIC);
        self.block(key, BlockKind::Reasoning, self.turn, !encrypted, |b| {
            let pad = " ".repeat(ACTIVITY_INDENT);
            let prefix = format!("{pad}{} ", if b.t.opts.ascii { "o" } else { "◇" });
            let mut head = vec![
                Span::styled(prefix, muted),
                Span::styled(label.clone(), muted),
            ];
            if !open {
                let preview = if encrypted {
                    "encrypted, replayed to the provider".to_owned()
                } else {
                    plain_preview(&first_line(&summary))
                };
                if !preview.is_empty() {
                    let used: usize = head.iter().map(|s| width(s.content.as_ref())).sum();
                    let sep = b.sep();
                    let room = b.bw.saturating_sub(used + width(&sep));
                    if room > 3 {
                        head.push(Span::styled(sep, muted));
                        head.push(Span::styled(truncate(&preview, room, b.ell()), italic));
                    }
                }
            }
            b.line(head);
            if open {
                let indent = " ".repeat(ACTIVITY_INDENT + 2);
                let room = b.bw.saturating_sub(indent.len() + 2).max(1);
                for row in b.wrap_text(&summary, room) {
                    b.line(vec![
                        Span::raw(format!("{indent}  ")),
                        Span::styled(row, italic),
                    ]);
                }
            }
        });
    }

    /// The thought still arriving: the reasoning row of `reasoning_block`,
    /// open by default so the live text shows.
    fn streaming_reasoning_block(&mut self, text: &str) {
        let key = "reason:streaming".to_owned();
        let open = self.is_open(&key, true);
        let label = "Thinking".to_owned();
        let muted = self.meta();
        let italic = muted.add_modifier(Modifier::ITALIC);
        self.block(key, BlockKind::Reasoning, self.turn, true, |b| {
            let pad = " ".repeat(ACTIVITY_INDENT);
            let prefix = format!("{pad}{} ", if b.t.opts.ascii { "o" } else { "◇" });
            let mut head = vec![Span::styled(prefix, muted), Span::styled(label, muted)];
            if !open {
                let preview = first_line(text);
                if !preview.is_empty() {
                    let used: usize = head.iter().map(|s| width(s.content.as_ref())).sum();
                    let sep = b.sep();
                    let room = b.bw.saturating_sub(used + width(&sep));
                    if room > 3 {
                        head.push(Span::styled(sep, muted));
                        head.push(Span::styled(truncate(&preview, room, b.ell()), italic));
                    }
                }
            }
            b.line(head);
            if open {
                let indent = " ".repeat(ACTIVITY_INDENT + 2);
                let room = b.bw.saturating_sub(indent.len() + 2).max(1);
                let rows = b.wrap_text(text, room);
                let hidden = rows.len().saturating_sub(10);
                if hidden > 0 {
                    b.line(vec![
                        Span::raw(format!("{indent}  ")),
                        Span::styled(format!("{} {hidden} earlier lines", b.ell()), muted),
                    ]);
                }
                for row in rows.into_iter().skip(hidden) {
                    b.line(vec![
                        Span::raw(format!("{indent}  ")),
                        Span::styled(row, italic),
                    ]);
                }
            }
        });
    }

    // One row needs the call, its result, timing and the approval state; the
    // alternative is a temporary struct used nowhere else.
    #[allow(clippy::too_many_arguments)]
    fn tool_block(
        &mut self,
        key: &str,
        turn: Option<usize>,
        call_id: &str,
        name: &str,
        args: &str,
        results: &HashMap<String, Done>,
        traces: &HashMap<String, ToolTrace>,
        waiting: &HashMap<String, String>,
    ) {
        let open = self.is_open(key, self.app.ui.detail == crate::ui::Detail::High);
        let raw = self.is_open(&format!("{key}:raw"), false);
        let done = results.get(call_id);
        let trace = traces.get(call_id);
        let is_waiting = waiting.contains_key(call_id);
        let denied = self.denied.contains(call_id);
        let failed =
            !denied && (done.is_some_and(|d| d.is_error) || trace.is_some_and(|t| t.failed));
        let busy = self.app.viewed_id().is_some_and(|id| self.app.is_busy(id));
        let running = busy && done.is_none() && !trace.is_some_and(|t| t.end.is_some());
        let duration = trace
            .and_then(|t| {
                let start = t.start?;
                let end = match t.end {
                    Some(end) => end,
                    None if busy => {
                        // A running tool's duration reads the clock every frame.
                        self.clocked.set(true);
                        crate::app::now_secs()
                    }
                    None => return None,
                };
                Some((end - start).max(0.0))
            })
            .filter(|seconds| name == "bash" && *seconds >= 1.0);
        let (mut arg, summary) = tool_summary(name, args, done);
        if name == "bash" {
            arg = preview_80(&arg);
        }
        let exit_code = (name == "bash")
            .then(|| done.and_then(|d| bash_exit_code(&d.output)))
            .flatten()
            .filter(|code| *code != 0);
        let mut detail = self.tool_detail(name, args, done, trace, raw);
        // Output keeps its command rows and its last rows; a diff or the raw
        // view keeps a head and a tail. The marker says how much it hides and
        // `o` (or Enter on the open row) brings it back. Clipping here is the
        // UI's, never the model's.
        let all = self.is_open(&format!("{key}:all"), false);
        let up = if self.t.opts.ascii { "^" } else { "\u{2191}" };
        let clipped;
        if detail.tail_cap {
            let out_rows = detail.rows.len() - detail.head;
            clipped = out_rows > OUTPUT_TAIL + 2;
            if clipped && !all {
                let hidden = out_rows - OUTPUT_TAIL;
                let tail = detail.rows.split_off(detail.rows.len() - OUTPUT_TAIL);
                detail.rows.truncate(detail.head);
                detail.rows.push(vec![Span::styled(
                    format!("{up} {hidden} earlier lines · enter show all"),
                    self.meta(),
                )]);
                detail.rows.extend(tail);
            }
        } else {
            // High detail opens every tool, so it keeps each one short.
            let (head, tail_rows) = if self.app.ui.detail == crate::ui::Detail::High {
                (HIGH_HEAD, HIGH_TAIL)
            } else {
                (DETAIL_HEAD, DETAIL_TAIL)
            };
            clipped = detail.rows.len() > head + tail_rows + 20;
            if clipped && !all {
                let hidden = detail.rows.len() - head - tail_rows;
                let tail = detail.rows.split_off(detail.rows.len() - tail_rows);
                detail.rows.truncate(head);
                detail.rows.push(vec![Span::styled(
                    format!("{} {hidden} lines hidden · show all (o)", self.ell()),
                    self.st(ACCENT, CANVAS),
                )]);
                detail.rows.extend(tail);
            }
        }
        if clipped && all {
            let n = detail.rows.len() - detail.head;
            detail.rows.insert(
                detail.head,
                vec![Span::styled(
                    format!("{up} showing all {n} lines · o show less"),
                    self.meta(),
                )],
            );
        }
        let rows = detail.rows;
        // An open fork row ends with a link to the fork's own session: its own
        // block, so Enter or a click on it opens the session (as a child card's does).
        let fork_child = (name == "fork" && open && !rows.is_empty())
            .then(|| {
                self.app.viewed_id().and_then(|parent| {
                    self.app.state.model.sessions.values().find(|s| {
                        s.parent_id.as_deref() == Some(parent)
                            && s.parent_call_id.as_deref() == Some(call_id)
                    })
                })
            })
            .flatten()
            .map(|s| s.id.clone());
        let linked = fork_child.is_some();
        let key = key.to_owned();
        let name = name.to_owned();
        let denied_word = self.t.status("denied").0.to_owned();
        self.block(key.clone(), BlockKind::Tool, turn, true, |b| {
            let strong = b.st("border.strong", CANVAS);
            let ascii = b.t.opts.ascii;
            let box_open = open && !rows.is_empty();
            let title_cased: String;
            let verb = match name.as_str() {
                "bash" => "Shell",
                "read" => "Read",
                "edit" | "patch" => "Edit",
                "write" => "Write",
                "code" => "Code",
                "ask" => "Ask",
                "web_search" => "Search",
                "web_fetch" => "Fetch",
                "firecrawl" => "Firecrawl",
                "fork" => "Fork",
                "browser_exec" => "Browser",
                "browser_screenshot" => "Screenshot",
                "mcp_call" => "MCP call",
                "mcp_tool_search" => "MCP Tool Search",
                _ => {
                    title_cased = name
                        .split('_')
                        .filter(|w| !w.is_empty())
                        .map(crate::text::capitalize)
                        .collect::<Vec<_>>()
                        .join(" ");
                    &title_cased
                }
            };
            // The status glyph replaces the verb glyph for running, error,
            // denied and waiting.
            let (glyph, glyph_style) = if is_waiting {
                (
                    b.t.status("waiting").0.to_owned(),
                    b.st("interactive.accent", CANVAS),
                )
            } else if denied {
                (denied_word.clone(), b.st("status.error", CANVAS))
            } else if failed {
                // A failed call is part of the flow: marked, never red.
                (b.t.status("error").0.to_owned(), b.meta())
            } else if running {
                if !b.t.opts.reduced_motion {
                    b.animated.set(true);
                }
                let kind = if name == "bash" {
                    crate::theme::SpinnerKind::Shell
                } else {
                    crate::theme::SpinnerKind::Default
                };
                (
                    b.t.spinner_kind(b.frame, kind).to_owned(),
                    b.st(PRIMARY, CANVAS),
                )
            } else {
                (crate::paint::verb_glyph(&name, ascii).to_owned(), b.meta())
            };
            let mut left = vec![
                Span::raw(" ".repeat(ACTIVITY_INDENT)),
                Span::styled(format!("{glyph} "), glyph_style),
                Span::styled(verb.to_owned(), b.secondary()),
            ];
            if !arg.is_empty() {
                left.push(Span::styled(format!("  {arg}"), b.secondary()));
            }
            if failed {
                if let Some(line) = done
                    .map(|d| first_line(&d.output))
                    .filter(|l| !l.is_empty())
                {
                    left.push(Span::styled(
                        format!("  {}", preview_80(&line)),
                        b.secondary(),
                    ));
                }
            } else if let Some(parts) = summary.filter(|_| !is_waiting && !denied && name != "bash")
            {
                for (i, (text, _)) in parts.iter().enumerate() {
                    let token = match (name.as_str(), i) {
                        ("edit" | "patch", 0) => "diff.add",
                        ("edit" | "patch", _) => "diff.del",
                        ("write", _) => "diff.add",
                        _ => MUTED,
                    };
                    let text = if ascii {
                        text.replace('\u{2212}', "-")
                    } else {
                        text.clone()
                    };
                    left.push(Span::styled(
                        format!("{}{text}", if i == 0 { "  " } else { "" }),
                        b.st(token, CANVAS),
                    ));
                }
            }
            let mut right = Vec::new();
            if open {
                right.push(Span::styled(
                    "raw",
                    if raw {
                        b.st(ACCENT, CANVAS).add_modifier(Modifier::BOLD)
                    } else {
                        b.meta()
                    },
                ));
            }
            let mut tail = Vec::new();
            if is_waiting {
                tail.push(Span::styled("waiting", b.st("interactive.accent", CANVAS)));
            } else if denied {
                tail.push(Span::styled("denied", b.st("status.error", CANVAS)));
            } else if failed {
                tail.push(Span::styled("failed", b.meta()));
            } else if let Some(duration) = duration {
                tail.push(Span::styled(fmt_duration(duration), b.meta()));
            }
            if let Some(code) = exit_code {
                if !tail.is_empty() {
                    tail.insert(0, Span::styled(b.sep(), b.meta()));
                }
                tail.insert(0, Span::styled(format!("exit {code}"), b.meta()));
            }
            if !right.is_empty() && !tail.is_empty() {
                right.push(Span::raw("  "));
            }
            right.extend(tail);
            b.row(left, right);
            if box_open {
                let vbar = b.t.structure("rail").to_owned();
                let corner = if ascii {
                    "`".to_owned()
                } else {
                    "\u{2570}".to_owned()
                };
                let last = rows.len() - 1;
                for (i, row) in rows.iter().enumerate() {
                    let rail = if i == last && !linked { &corner } else { &vbar };
                    let mut spans = vec![Span::styled(
                        format!("{}{rail} ", " ".repeat(ACTIVITY_INDENT)),
                        strong,
                    )];
                    spans.extend(row.iter().cloned());
                    b.line(spans);
                }
            }
        });
        if clipped {
            if let Some(block) = self.blocks.last_mut() {
                block.clipped = true;
            }
        }
        if let Some(id) = fork_child {
            self.block(format!("{key}:open"), BlockKind::Child, turn, false, |b| {
                let corner = if b.t.opts.ascii { "`" } else { "\u{2570}" };
                let arrow = if b.t.opts.ascii { "->" } else { "\u{2197}" };
                b.line(vec![
                    Span::styled(
                        format!("{}{corner} ", " ".repeat(ACTIVITY_INDENT)),
                        b.st("border.strong", CANVAS),
                    ),
                    Span::styled(format!("open fork {arrow}"), b.st(ACCENT, CANVAS)),
                ]);
            });
            if let Some(last) = self.blocks.last_mut() {
                last.target = Some(id);
            }
        }
    }

    fn tool_detail(
        &self,
        name: &str,
        args: &str,
        done: Option<&Done>,
        trace: Option<&ToolTrace>,
        raw: bool,
    ) -> ToolDetail {
        let output = done.map(|d| d.output.as_str()).unwrap_or("");
        let error = trace.and_then(|t| t.error.as_deref()).unwrap_or("");
        let media = done.map_or(0, |d| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            d.media.hash(&mut h);
            d.side.hash(&mut h);
            std::hash::Hasher::finish(&h)
        });
        let key = DetailKey {
            name: hash_str(name),
            args: hash_str(args),
            args_len: args.len(),
            output: hash_str(output),
            output_len: output.len(),
            error: hash_str(error),
            error_len: error.len(),
            diff: done.map_or(0, |d| hash_str(d.diff.as_deref().unwrap_or(""))),
            media,
            is_error: done.is_some_and(|d| d.is_error),
            raw,
            width: self.bw,
            theme: self.fingerprint,
        };
        if let Some(hit) = self.app.layout.borrow_mut().detail(key) {
            return hit;
        }
        let mut out = Vec::new();
        let mut head = 0;
        let mut tail_cap = false;
        let room = self.bw.saturating_sub(ACTIVITY_INDENT + 2).max(1);
        if raw {
            for line in args.lines() {
                for part in crate::diff::wrap_code(line, room) {
                    out.push((part, self.secondary()));
                }
            }
            if let Some(d) = done {
                for line in d.output.lines() {
                    for part in crate::diff::wrap_code(&expand_tabs(line), room) {
                        out.push((part, self.secondary()));
                    }
                }
            }
            let detail = ToolDetail {
                rows: plain_rows(out),
                head,
                tail_cap,
            };
            self.app.layout.borrow_mut().put_detail(key, detail.clone());
            return detail;
        }
        let a = arg_json(args).unwrap_or(Value::Null);
        match name {
            "edit" | "patch" => {
                let exact = done.and_then(|d| d.diff.as_deref());
                let ranges = crate::diff::Diff::from_lines(&a["lines"]);
                let diff = if let Some(exact) = exact {
                    crate::diff::Diff::from_patch(exact)
                } else if let Some(ranges) = ranges {
                    ranges
                } else if let Some(patch) = a["patch"].as_str() {
                    crate::diff::Diff::from_patch(patch)
                } else {
                    let old = a["old_string"]
                        .as_str()
                        .or_else(|| a["old"].as_str())
                        .unwrap_or("");
                    let new = a["new_string"]
                        .as_str()
                        .or_else(|| a["new"].as_str())
                        .unwrap_or("");
                    crate::diff::Diff::from_replace(old, new)
                };
                let detail = self.diff_detail(&diff);
                self.app.layout.borrow_mut().put_detail(key, detail.clone());
                return detail;
            }
            "write" => {
                let diff = crate::diff::Diff::from_new(a["content"].as_str().unwrap_or(""));
                let detail = self.diff_detail(&diff);
                self.app.layout.borrow_mut().put_detail(key, detail.clone());
                return detail;
            }
            "code" if a["code"].is_string() => {
                if let Some(code) = a["code"].as_str() {
                    for line in code.lines() {
                        for part in crate::diff::wrap_code(&format!("  {line}"), room) {
                            out.push((part, self.primary()));
                        }
                    }
                    if !output.is_empty() || !error.is_empty() {
                        out.push(("Output hidden · raw to view".into(), self.meta()));
                    }
                }
            }
            _ => {
                tail_cap = true;
                // A command shows its first two rows (`$ cmd`, then a
                // continuation) ahead of its output.
                let command = match name {
                    "bash" => a["command"].as_str(),
                    "code" => a["code"].as_str(),
                    "fork" => a["prompt"].as_str(),
                    _ => None,
                };
                if let Some(command) = command {
                    let lines: Vec<&str> = command.lines().collect();
                    for (i, line) in lines.iter().take(COMMAND_ROWS).enumerate() {
                        let more = i + 1 == COMMAND_ROWS && lines.len() > COMMAND_ROWS;
                        let lead = if i == 0 && name == "bash" { "$ " } else { "  " };
                        out.push((
                            format!("{lead}{line}{}", if more { " …" } else { "" }),
                            self.primary(),
                        ));
                    }
                    head = out.len();
                }
                if let Some(d) = done {
                    for line in d.output.lines() {
                        if name == "read" && !d.is_error {
                            if let Some((number, body)) = line.split_once('\t').filter(|(n, _)| {
                                !n.trim().is_empty() && n.trim().bytes().all(|b| b.is_ascii_digit())
                            }) {
                                let lead = format!("{number}  ");
                                let room = self
                                    .bw
                                    .saturating_sub(ACTIVITY_INDENT + 2 + width(&lead))
                                    .max(1);
                                for (i, part) in
                                    crate::diff::wrap_code(body, room).into_iter().enumerate()
                                {
                                    let prefix = if i == 0 {
                                        lead.clone()
                                    } else {
                                        " ".repeat(width(&lead))
                                    };
                                    out.push((format!("{prefix}{part}"), self.secondary()));
                                }
                                continue;
                            }
                        }
                        for part in crate::diff::wrap_code(&expand_tabs(line), room) {
                            out.push((part, self.secondary()));
                        }
                    }
                    for media in &d.media {
                        for part in crate::diff::wrap_code(
                            &format!(
                                "▣ image {} · {} · {}",
                                media.name, media.mime, media.artifact
                            ),
                            room,
                        ) {
                            out.push((part, self.meta()));
                        }
                    }
                    for line in &d.side {
                        for part in crate::diff::wrap_code(line, room) {
                            out.push((part, self.meta()));
                        }
                    }
                } else if let Some(err) = trace.and_then(|t| t.error.clone()) {
                    for part in crate::diff::wrap_code(&err, room) {
                        out.push((part, self.secondary()));
                    }
                } else {
                    out.push(("no output".into(), self.meta()));
                }
            }
        }
        let detail = ToolDetail {
            rows: plain_rows(out),
            head,
            tail_cap,
        };
        self.app.layout.borrow_mut().put_detail(key, detail.clone());
        detail
    }

    /// A diff as detail rows: split at 110 cells and wider, unified below
    /// (D09). The rail and its gap take 4 cells of the block.
    fn diff_detail(&self, diff: &crate::diff::Diff) -> ToolDetail {
        let look = crate::diff::Look::from_theme(self.t);
        ToolDetail {
            rows: diff.render(self.bw.saturating_sub(4).max(8), &look),
            head: 0,
            tail_cap: false,
        }
    }

    fn child_card(
        &mut self,
        call_id: &str,
        args: &str,
        results: &HashMap<String, Done>,
        follow: bool,
    ) {
        let a = arg_json(args).unwrap_or(Value::Null);
        let agent = a["agent"].as_str().unwrap_or("child").to_owned();
        let title = a["title"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| a["prompt"].as_str().map(first_line))
            .unwrap_or_default();
        let base_id = if follow {
            a["session"].as_str().map(str::to_owned)
        } else {
            self.app.viewed_id().and_then(|parent| {
                self.app
                    .state
                    .model
                    .sessions
                    .values()
                    .find(|s| {
                        s.parent_id.as_deref() == Some(parent)
                            && s.parent_call_id.as_deref() == Some(call_id)
                    })
                    .map(|s| s.id.clone())
            })
        };
        let (child, continued) = base_id
            .as_deref()
            .and_then(|id| continuation_head(&self.app.state.model.sessions, id))
            .map_or((None, 0), |(head, count)| (Some(head.clone()), count));
        let agent = child.as_ref().map_or(agent, |c| c.agent.clone());
        // A fork is labelled (and coloured as) `fork`, not the parent's agent
        // it runs as.
        let agent = if child.as_ref().is_some_and(|c| c.fork.is_some()) {
            "fork".to_owned()
        } else {
            agent
        };
        // A card is stale once a later `message_session` call shows the child
        // again lower down: it greys out and stops animating.
        let stale = base_id.as_ref().is_some_and(|id| {
            let latest = self
                .followups
                .get(id)
                .or_else(|| child.as_ref().and_then(|c| self.followups.get(&c.id)))
                .map(String::as_str);
            if follow {
                latest != Some(call_id)
            } else {
                latest.is_some()
            }
        });
        let busy = !stale && child.as_ref().is_some_and(|c| self.app.is_busy(&c.id));
        // A background start returns at once with a start notice, not the outcome:
        // the card follows the child session until it stops.
        let result = results.get(call_id);
        let background = follow
            || a["wait"].as_bool() == Some(false)
            || result.is_some_and(|d| d.output.starts_with("Started sub agent "));
        let done = result.filter(|d| !(background && busy && !d.is_error));
        let waits = child.as_ref().is_some_and(|c| {
            self.app
                .state
                .model
                .approvals
                .values()
                .any(|w| w.session_id == c.id)
                || self
                    .app
                    .state
                    .model
                    .questions
                    .values()
                    .any(|w| w.session_id == c.id)
        });
        let key = format!("child:{call_id}");
        let child_id = child.as_ref().map(|c| c.id.clone());
        let title = if title.is_empty() || follow {
            child.as_ref().map(|c| c.title.clone()).unwrap_or_default()
        } else {
            title
        };
        let sep = self.sep().to_owned();
        let meta = child.as_ref().map_or_else(String::new, |c| {
            let mut bits: Vec<String> = Vec::new();
            if let Some(label) = c.extra.get("worker").and_then(|w| w["label"].as_str()) {
                bits.push(label.to_owned());
            }
            let mut model = c.model.clone().filter(|m| !m.is_empty() && m != "default");
            if let Some(effort) = c.extra.get("effort").and_then(Value::as_str) {
                if !effort.is_empty() && effort != "none" && effort != "default" {
                    model = Some(match model {
                        Some(m) => format!("{m}/{effort}"),
                        None => effort.to_owned(),
                    });
                }
            }
            bits.extend(model);
            // Only the current or most recently finished run shows a duration; an earlier card for
            // a child that was continued stays quiet, and a zero-length run shows no `0.0s`. A run
            // starts at its latest prompt turn (`run_started_at`), so a steer does not restart it;
            // older Core falls back to the latest user message or session creation. A fork's
            // inherited messages predate the session. A busy run counts up to the clock; a finished
            // one stays at its final `updated`.
            let start = child_run_start(c);
            if !stale && start > 0.0 {
                let end = if busy {
                    // A busy child's elapsed time reads the clock every frame.
                    self.clocked.set(true);
                    self.now
                } else {
                    c.updated
                };
                let duration = (end - start).max(0.0);
                if duration >= 0.05 {
                    bits.push(fmt_duration(duration));
                }
            }
            if continued > 0 {
                let count = continued.to_string();
                bits.push(
                    self.app
                        .manifest
                        .ui_text("subagent.continued", &[("count", &count)]),
                );
            }
            bits.join(&sep)
        });
        let primary = self.st(PRIMARY, CANVAS);
        let secondary = self.st(SECONDARY, CANVAS);
        let agent_style = if stale {
            self.meta()
        } else {
            self.t.agent_style(&agent)
        };
        let secondary = if stale { self.meta() } else { secondary };
        let mut head = vec![
            Span::raw(" ".repeat(ACTIVITY_INDENT)),
            Span::raw(" "),
            Span::raw(" "),
            Span::styled(
                crate::text::capitalize(&agent),
                if stale {
                    agent_style
                } else {
                    primary.patch(agent_style)
                },
            ),
        ];
        if !title.is_empty() {
            head.push(Span::styled(
                format!(" {}", truncate(&title, 48, self.ell())),
                secondary,
            ));
        }
        if background && !follow {
            head.push(Span::raw(" "));
            head.push(Span::styled(
                " Background ",
                self.st(SECONDARY, "surface.sidebar"),
            ));
        }
        // The last line: an error, or what the child is waiting on.
        let outcome = if let Some(d) = done {
            let text = if d.is_error {
                let line = d
                    .output
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("");
                let line = line.split_once("failed:").map_or(line, |(_, r)| r).trim();
                truncate(line, 60, self.ell())
            } else {
                String::new()
            };
            // A finished card says nothing on its third row: the full dots do.
            match (d.is_error, text.is_empty()) {
                (false, _) => String::new(),
                (true, true) => "failed".to_owned(),
                (true, false) => format!("failed {text}"),
            }
        } else if waits {
            "waiting for input".into()
        } else {
            String::new()
        };
        let plain = |text: String, style: Style| TLine {
            spans: vec![
                Span::raw(" ".repeat(ACTIVITY_INDENT + 2)),
                Span::styled(text, style),
            ],
            bg: None,
            rail: None,
            focus: false,
            context_section: None,
            context_items: Vec::new(),
            paste: None,
            chips: Vec::new(),
            indent: 0,
            links: Vec::new(),
        };
        self.block(
            key.clone(),
            BlockKind::Child,
            self.turn,
            child_id.is_some(),
            |b| {
                let mut spans = head.clone();
                if busy && !waits && done.is_none() {
                    // The spinner sits in the margin, in the agent's colour.
                    if !b.t.opts.reduced_motion {
                        b.animated.set(true);
                    }
                    spans[1] = Span::styled(
                        b.t.spinner_kind(b.frame, crate::theme::SpinnerKind::Subagent)
                            .to_owned(),
                        agent_style,
                    );
                } else if done.is_some() {
                    // Finished: every dot on, no animation.
                    spans[1] = Span::styled(b.t.dots_full().to_owned(), agent_style);
                }
                b.out.push(Rc::new(TLine {
                    spans,
                    bg: None,
                    rail: None,
                    focus: false,
                    context_section: None,
                    context_items: Vec::new(),
                    paste: None,
                    chips: Vec::new(),
                    indent: 0,
                    links: Vec::new(),
                }));
                if !meta.is_empty() {
                    b.out.push(Rc::new(plain(meta.clone(), secondary)));
                }
                if !outcome.is_empty() {
                    b.out.push(Rc::new(plain(outcome.clone(), secondary)));
                }
            },
        );
        if let Some(id) = child_id {
            if let Some(last) = self
                .blocks
                .last_mut()
                .filter(|b| b.kind == BlockKind::Child)
            {
                last.target = Some(id);
            }
        }
    }

    // -- diagnostics ------------------------------------------------------------

    fn diagnostic(&mut self, key: &str, e: &crate::api::Event) -> bool {
        let d = &e.data;
        let (text, detail, level) = match e.kind.as_str() {
            "session.error" => {
                let kind = d["kind"].as_str().unwrap_or("error");
                let message = d["message"].as_str().unwrap_or("");
                if kind == "interrupted" {
                    // Stopping a turn is the user's choice, not a failure: show
                    // it in the interrupted (warning) colour, not error red.
                    (
                        if message.is_empty() {
                            "Interrupted".to_owned()
                        } else {
                            crate::text::capitalize(message)
                        },
                        None,
                        "warning",
                    )
                } else {
                    (
                        format!("{kind}: {message}"),
                        d["status"].as_i64().map(|s| format!("HTTP {s}")),
                        "error",
                    )
                }
            }
            "retry_scheduled" if d["phase"] == "waiting_network" => (
                format!(
                    "Waiting for network · retrying in {}",
                    fmt_duration(d["delay"].as_f64().unwrap_or(0.0))
                ),
                d["reason"].as_str().map(str::to_owned),
                "warning",
            ),
            "retry_scheduled" => (
                {
                    let retry = match d["max_attempts"].as_u64() {
                        Some(max) => format!(
                            "provider retry {}/{max} in {:.1}s",
                            d["attempt"].as_u64().unwrap_or(0),
                            d["delay"].as_f64().unwrap_or(0.0)
                        ),
                        // A stored attempt does not record the retry budget.
                        None => format!(
                            "provider retry {} in {:.1}s",
                            d["attempt"].as_u64().unwrap_or(0),
                            d["delay"].as_f64().unwrap_or(0.0)
                        ),
                    };
                    if d["discarded"] == true {
                        format!("The response broke off. It was discarded and the request is being sent again. · {retry}")
                    } else {
                        retry
                    }
                },
                d["reason"].as_str().map(str::to_owned),
                "warning",
            ),
            "retry_started" => (
                format!(
                    "provider retry started (attempt {})",
                    d["attempt"].as_u64().unwrap_or(0)
                ),
                None,
                "warning",
            ),
            "retry_exhausted" => (
                format!(
                    "provider retries exhausted after {}",
                    d["attempts"].as_u64().unwrap_or(0)
                ),
                d["reason"].as_str().map(str::to_owned),
                "error",
            ),
            "turn.recovered" => (
                format!(
                    "turn {}: {}",
                    d["outcome"].as_str().unwrap_or("interrupted"),
                    d["reason"].as_str().unwrap_or("daemon restarted")
                ),
                None,
                "warning",
            ),
            "session.directory_changed" => (
                format!(
                    "directory changed · {} → {}",
                    d["from"].as_str().unwrap_or("?"),
                    d["to"].as_str().unwrap_or("?")
                ),
                None,
                "info",
            ),
            // The Manager answered on the user's words: say so, with the words it heard.
            "permission.replied" | "question.replied"
                if d["origin"].as_str() == Some("manager") =>
            {
                let what = match (e.kind.as_str(), d["outcome"].as_str()) {
                    ("permission.replied", Some("allowed")) => "approved",
                    ("permission.replied", _) => "denied",
                    (_, Some("answered")) => "answered",
                    _ => "cancelled",
                };
                (
                    format!("{what} via Manager"),
                    d["heard"]
                        .as_str()
                        .map(|h| format!("heard \u{201c}{h}\u{201d}")),
                    "info",
                )
            }
            "permission.replied" if d["outcome"].as_str() == Some("cancelled") => {
                ("approval cancelled: interrupted".into(), None, "warning")
            }
            "question.replied" if d["outcome"].as_str() == Some("cancelled") => {
                ("question cancelled: interrupted".into(), None, "warning")
            }
            _ => return false,
        };
        // Detail the head already says (`codex: HTTP 429` / `HTTP 429`) is noise.
        let detail = detail.filter(|d| !text.contains(d.as_str()));
        // A run of diagnostics (a retry sequence) reads as one stack: no
        // blank line between them.
        if self
            .blocks
            .last()
            .is_some_and(|b| b.kind == BlockKind::Diagnostic && b.end + 1 == self.out.len())
            && self.out.last().is_some_and(|l| l.spans.is_empty())
        {
            self.out.pop();
        }
        let key = key.to_owned();
        let (_glyph, _label, token) = match level {
            "error" => self.t.status("error"),
            "warning" => self.t.status("interrupted"),
            _ => ("i", "info", "status.info"),
        };
        let glyph = if self.t.opts.ascii { "!" } else { "⚠" };
        // Old Nexus look: one plain line, indented like body text, the glyph
        // in the level's colour; errors read in the error colour, retries stay
        // quiet. The detail follows on the same line.
        let text_style = if level == "error" {
            self.st(token, CANVAS)
        } else {
            self.secondary()
        };
        let glyph_style = self.st(token, CANVAS);
        let meta = self.meta();
        let sep = self.sep();
        self.block(key, BlockKind::Diagnostic, self.turn, false, |b| {
            let mut spans = vec![
                Span::styled(format!("  {glyph} "), glyph_style),
                Span::styled(text.clone(), text_style),
            ];
            if let Some(detail) = &detail {
                spans.push(Span::styled(format!("{sep}{detail}"), meta));
            }
            let parts = crate::markdown::wrap_spans(&spans, b.bw.max(8));
            for (i, mut part) in parts.into_iter().enumerate() {
                if i > 0 {
                    part.insert(0, Span::raw("    "));
                }
                b.line(part);
            }
        });
        let _ = token;
        true
    }

    // -- markdown-lite ----------------------------------------------------------

    fn markdown(&mut self, text: &str, parent_key: &str, full_text: &str) {
        self.markdown_body(text, parent_key, full_text, true);
    }

    /// Markdown for text still arriving. Every delta is a new body, so caching
    /// each frame would only churn the layout cache and evict finished rows.
    fn streaming_markdown(&mut self, text: &str, parent_key: &str) {
        self.markdown_body(text, parent_key, text, false);
    }

    fn markdown_body(&mut self, text: &str, parent_key: &str, full_text: &str, cache: bool) {
        let palette = self
            .app
            .markdown_palette(self.app.image_viewer.borrow().has_image_protocol());
        let key = MarkdownKey {
            text: hash_str(text),
            text_len: text.len(),
            full: hash_str(full_text),
            full_len: full_text.len(),
            width: self.bw,
            palette: self.fingerprint,
        };
        if cache {
            if let Some(hit) = self.app.layout.borrow_mut().markdown(key) {
                let base = self.out.len();
                self.out.extend(hit.lines.iter().cloned());
                for fence in hit.fences {
                    self.blocks.push(Block {
                        key: format!(
                            "{}:{parent_key}:{}",
                            if fence.kind == BlockKind::Table {
                                "table"
                            } else {
                                "code"
                            },
                            fence.index
                        ),
                        kind: fence.kind,
                        start: base + fence.start,
                        end: base + fence.end,
                        turn: self.turn,
                        focusable: true,
                        toggle: false,
                        default_open: None,
                        target: Some(fence.source),
                        clipped: false,
                        subagent: None,
                    });
                }
                return;
            }
        }
        let start = self.out.len();
        let blocks_start = self.blocks.len();
        let sources = crate::markdown::fence_sources(full_text);
        let mut fences: std::collections::BTreeMap<usize, (usize, usize)> =
            std::collections::BTreeMap::new();
        let mut tables: std::collections::BTreeMap<usize, (usize, usize, Rc<str>)> =
            std::collections::BTreeMap::new();
        let mut has_image = false;
        let rows = crate::markdown::lines(text, &palette, self.bw);
        if rows.is_empty() && !text.trim().is_empty() {
            self.legacy_markdown(text);
            return;
        }
        for row in rows {
            let mut row_start = self.out.len();
            if row.blank {
                self.blank();
                continue;
            }
            if let Some((data_url, columns, rows)) = row.image {
                let start = self.out.len();
                for _ in 0..rows {
                    self.blank();
                }
                if let Some(index) = row.fence {
                    let range = fences.entry(index).or_insert((start, self.out.len()));
                    range.1 = self.out.len();
                }
                let prefix_width: usize = row
                    .prefix
                    .iter()
                    .map(|span| crate::text::width(&span.content))
                    .sum();
                let key = row.fence.map_or_else(
                    || format!("mermaid:{parent_key}:{}", self.out.len()),
                    |index| format!("mermaid:{parent_key}:{index}"),
                );
                self.previews.push(crate::images::Preview {
                    start,
                    column: prefix_width,
                    width: columns.min(self.bw),
                    rows,
                    key,
                    name: "mermaid diagram".into(),
                    data_url,
                    artifact: None,
                });
                has_image = true;
                continue;
            }
            let prefix_width: usize = row
                .prefix
                .iter()
                .map(|span| crate::text::width(&span.content))
                .sum();
            if let Some((index, _)) = &row.table {
                let row_width = prefix_width
                    + row
                        .spans
                        .iter()
                        .map(|s| crate::text::width(&s.content))
                        .sum::<usize>();
                if !tables.contains_key(index) && row_width + 6 > self.bw {
                    self.line(vec![]);
                    row_start = self.out.len() - 1;
                }
            }
            let width = self.bw.saturating_sub(prefix_width).max(1);
            let parts = crate::markdown::wrap_linked_spans(&row.spans, &row.links, width);
            for (index, (part, links)) in parts.into_iter().enumerate() {
                let mut spans = if index == 0 {
                    row.prefix.clone()
                } else {
                    vec![Span::raw(" ".repeat(prefix_width))]
                };
                spans.extend(part);
                self.line(spans);
                if let Some(line) = self.out.last_mut() {
                    Rc::make_mut(line).links = links
                        .into_iter()
                        .map(|(start, end, target)| {
                            (prefix_width + start, prefix_width + end, target)
                        })
                        .collect();
                }
                if let Some(background) = row.bg {
                    if let Some(line) = self.out.last_mut() {
                        Rc::make_mut(line).bg = Some(Style::default().bg(background));
                    }
                }
            }
            if let Some(index) = row.fence {
                let range = fences.entry(index).or_insert((row_start, self.out.len()));
                range.1 = self.out.len();
            }
            if let Some((index, source)) = row.table {
                let range = tables
                    .entry(index)
                    .or_insert((row_start, self.out.len(), source));
                range.1 = self.out.len();
            }
        }
        for (index, (start, end)) in fences {
            if let Some(source) = sources.get(index) {
                self.blocks.push(Block {
                    key: format!("code:{parent_key}:{index}"),
                    kind: BlockKind::Code,
                    start,
                    end,
                    turn: self.turn,
                    focusable: true,
                    toggle: false,
                    default_open: None,
                    target: Some(source.clone()),
                    clipped: false,
                    subagent: None,
                });
            }
        }
        for (index, (start, end, source)) in tables {
            self.blocks.push(Block {
                key: format!("table:{parent_key}:{index}"),
                kind: BlockKind::Table,
                start,
                end,
                turn: self.turn,
                focusable: true,
                toggle: false,
                default_open: None,
                target: Some(source.to_string()),
                clipped: false,
                subagent: None,
            });
        }
        self.blocks[blocks_start..].sort_by_key(|block| block.start);
        if cache && !has_image && self.out.len() > start {
            let entry =
                CachedMarkdown::capture(&self.out[start..], &self.blocks[blocks_start..], start);
            self.app.layout.borrow_mut().put_markdown(key, entry);
        }
    }

    /// `text::wrap` with a body cache. Wrapping is the hottest part of a frame
    /// for long messages; the result depends only on the text and width.
    fn wrap_text(&self, text: &str, width: usize) -> Vec<String> {
        let key = WrapKey {
            text: hash_str(text),
            text_len: text.len(),
            width,
        };
        if let Some(hit) = self.app.layout.borrow_mut().wrapped(key) {
            return hit;
        }
        let rows = crate::text::wrap(text, width);
        self.app.layout.borrow_mut().put_wrapped(key, &rows);
        rows
    }

    fn legacy_markdown(&mut self, text: &str) {
        let mut fence: Option<String> = None;
        let mut fence_lines: Vec<String> = Vec::new();
        for raw in text.lines() {
            if let Some(rest) = raw.trim_start().strip_prefix("```") {
                if fence.is_some() {
                    self.fenced(fence.take().unwrap_or_default(), &fence_lines);
                    fence_lines.clear();
                } else {
                    fence = Some(rest.trim().to_owned());
                }
                continue;
            }
            if fence.is_some() {
                fence_lines.push(raw.to_owned());
                continue;
            }
            self.md_line(raw);
        }
        if fence.is_some() {
            for line in fence_lines {
                self.line(vec![Span::styled(line, self.secondary())]);
            }
        }
    }

    fn fenced(&mut self, lang: String, lines: &[String]) {
        let label = if lang.is_empty() {
            "code".to_string()
        } else {
            lang
        };
        self.line(vec![Span::styled(format!("  {label}"), self.meta())]);
        for line in lines.iter().take(200) {
            for row in text::wrap_line(line, self.bw.saturating_sub(2)) {
                self.line(vec![
                    Span::styled(
                        format!("  {} ", self.t.structure("rail")),
                        self.st("border.default", CANVAS),
                    ),
                    Span::styled(row, self.secondary()),
                ]);
            }
        }
        if lines.len() > 200 {
            self.line(vec![Span::styled(
                format!("  {} {} lines hidden", self.ell(), lines.len() - 200),
                self.meta(),
            )]);
        }
    }

    fn md_line(&mut self, raw: &str) {
        if raw.trim().is_empty() {
            self.blank();
            return;
        }
        let t = raw.trim_end();
        if let Some(rest) = t
            .strip_prefix("###### ")
            .or_else(|| t.strip_prefix("##### "))
        {
            self.line(vec![Span::styled(rest.to_owned(), self.primary())]);
        } else if let Some(rest) = t
            .strip_prefix("# ")
            .or_else(|| t.strip_prefix("## "))
            .or_else(|| t.strip_prefix("### "))
            .or_else(|| t.strip_prefix("#### "))
        {
            for row in self.wrap_text(&strip_inline(rest), self.bw) {
                self.line(vec![Span::styled(
                    row,
                    self.primary().add_modifier(Modifier::BOLD),
                )]);
            }
        } else if let Some(rest) = t.strip_prefix("> ") {
            for row in self.wrap_text(&strip_inline(rest), self.bw.saturating_sub(2)) {
                self.line(vec![
                    Span::styled(
                        format!("  {} ", self.t.structure("rail")),
                        self.st("border.default", CANVAS),
                    ),
                    Span::styled(row, self.secondary()),
                ]);
            }
        } else if let Some(rest) = t
            .strip_prefix("- ")
            .or_else(|| t.strip_prefix("* "))
            .or_else(|| t.strip_prefix("+ "))
        {
            self.bullet("·", rest);
        } else if let Some((marker, rest)) = numbered(t) {
            self.bullet(&marker, rest);
        } else if t.starts_with('|') {
            // Tables stay readable as preformatted rows; no alignment guessing.
            for row in self.wrap_text(t, self.bw) {
                self.line(vec![Span::styled(row, self.secondary())]);
            }
        } else if t.starts_with("---") || t.starts_with("***") {
            self.line(vec![Span::styled(
                self.t.structure("rule").repeat(self.bw),
                self.st("border.default", CANVAS),
            )]);
        } else {
            for row in self.wrap_text(&strip_inline(t), self.bw) {
                self.line(vec![Span::styled(row, self.primary())]);
            }
        }
    }

    fn bullet(&mut self, marker: &str, rest: &str) {
        let text = strip_inline(rest);
        let mut first = true;
        for row in self.wrap_text(&text, self.bw.saturating_sub(2)) {
            if first {
                self.line(vec![
                    Span::styled(format!("{marker} "), self.meta()),
                    Span::styled(row, self.primary()),
                ]);
                first = false;
            } else {
                self.line(vec![Span::raw("  "), Span::styled(row, self.primary())]);
            }
        }
    }
}

fn parts_text(m: &crate::api::Message) -> String {
    m.parts
        .iter()
        .enumerate()
        .filter(|(i, p)| {
            let text = p["text"].as_str().unwrap_or("");
            let label = text.len() == 9
                && text.starts_with("[Image ")
                && text.as_bytes()[7].is_ascii_uppercase()
                && text.ends_with(']');
            p["type"] == "text"
                && !(m.role == "user"
                    && label
                    && m.parts
                        .get(i + 1)
                        .is_some_and(|next| next["type"] == "image"))
        })
        .map(|(_, p)| p["text"].as_str().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The markers a client shows for a collapsed paste: characters / 4, at least one.
pub(crate) fn paste_marker(text: &str) -> String {
    format!("[Pasted ~{} tokens]", (text.chars().count() / 4).max(1))
}

/// A user message's visible text and its collapsed pastes, in part order.
fn user_text(m: &crate::api::Message) -> (String, Vec<Rc<PasteText>>) {
    let mut text = Vec::new();
    let pastes = Vec::new();
    for (i, p) in m.parts.iter().enumerate() {
        if p["type"] != "text" {
            continue;
        }
        let part = p["text"].as_str().unwrap_or("");
        let label = part.len() == 9
            && part.starts_with("[Image ")
            && part.as_bytes()[7].is_ascii_uppercase()
            && part.ends_with(']');
        if m.role == "user"
            && label
            && !m
                .parts
                .iter()
                .any(|part| part["collapsed"] == true && part["label"].is_string())
            && m.parts
                .get(i + 1)
                .is_some_and(|next| next["type"] == "image")
        {
            continue;
        }
        if p["collapsed"] == true && p["label"].is_string() {
            text.push(format!("[{}]", p["label"].as_str().unwrap_or("")));
        } else if p["collapsed"] == true {
            text.push(paste_marker(part));
        } else {
            text.push(part.to_owned());
        }
    }
    (text.join(""), pastes)
}

fn first_line(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_owned()
}

fn preview_80(s: &str) -> String {
    let mut chars = s.chars();
    let mut preview: String = chars.by_ref().take(80).collect();
    if chars.next().is_some() {
        preview.push_str("...");
    }
    preview
}

fn numbered(s: &str) -> Option<(String, &str)> {
    let dot = s.find(['.', ')'])?;
    let (n, rest) = s.split_at(dot);
    if n.len() <= 3 && n.chars().all(|c| c.is_ascii_digit()) && rest[1..].starts_with(' ') {
        Some((format!("{n}{}", &rest[..1]), &rest[1..]))
    } else {
        None
    }
}

/// Remove the most common inline Markdown markers; text is what matters in a
/// terminal, the words stay byte-identical otherwise.
fn strip_inline(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '`' => {}
            '*' => {
                // Emphasis and strong markers come in pairs; strip a paired one
                // and keep a lone asterisk (multiplication, globs).
                if chars.clone().any(|x| x == '*') {
                    continue;
                }
                out.push(c);
            }
            '[' => {
                let mut label = String::new();
                let mut depth = 1;
                let mut closed = false;
                for x in chars.by_ref() {
                    match x {
                        '[' => depth += 1,
                        ']' => {
                            depth -= 1;
                            if depth == 0 {
                                closed = true;
                                break;
                            }
                        }
                        _ => {}
                    }
                    if depth > 0 {
                        label.push(x);
                    }
                }
                if closed && chars.peek() == Some(&'(') {
                    // drop the URL
                    let mut d = 0;
                    for x in chars.by_ref() {
                        if x == '(' {
                            d += 1;
                        } else if x == ')' {
                            d -= 1;
                            if d == 0 {
                                break;
                            }
                        }
                    }
                    out.push_str(&label);
                } else {
                    out.push('[');
                    out.push_str(&label);
                    if closed {
                        out.push(']');
                    }
                }
            }
            _ => out.push(c),
        }
    }
    out
}

fn is_edit_tool(name: &str) -> bool {
    matches!(name, "edit" | "patch" | "write")
}

fn diff_counts(args: &str, done: Option<&Done>) -> Option<(usize, usize)> {
    let a = arg_json(args)?;
    if let Some(exact) = done.and_then(|d| d.diff.as_deref()) {
        return Some(crate::diff::Diff::from_patch(exact).counts());
    }
    if let Some(ranges) = a["lines"].as_array() {
        let (mut add, mut del) = (0, 0);
        for r in ranges {
            add += r["text"].as_str().unwrap_or("").lines().count();
            del += (r["end"].as_i64().unwrap_or(0) - r["start"].as_i64().unwrap_or(0) + 1).max(0)
                as usize;
        }
        return Some((add, del));
    }
    if let Some(patch) = a["patch"].as_str() {
        let mut add = 0;
        let mut del = 0;
        for line in patch.lines() {
            if line.starts_with('+') && !line.starts_with("+++") {
                add += 1;
            } else if line.starts_with('-') && !line.starts_with("---") {
                del += 1;
            }
        }
        return Some((add, del));
    }
    if let Some(content) = a["content"].as_str() {
        return Some((content.lines().count(), 0));
    }
    let old = a["old_string"]
        .as_str()
        .or_else(|| a["old"].as_str())
        .unwrap_or("");
    let new = a["new_string"]
        .as_str()
        .or_else(|| a["new"].as_str())
        .unwrap_or("");
    Some((new.lines().count(), old.lines().count()))
}

/// The code from a bash result's `[exit code N]` status line (after an optional cwd line).
fn bash_exit_code(output: &str) -> Option<i32> {
    output.lines().take(2).find_map(|line| {
        line.strip_prefix("[exit code ")?
            .split(']')
            .next()?
            .parse()
            .ok()
    })
}

fn tool_summary(
    name: &str,
    args: &str,
    done: Option<&Done>,
) -> (String, Option<Vec<(String, Style)>>) {
    let a = arg_json(args).unwrap_or(Value::Null);
    let path = a["path"].as_str().unwrap_or("");
    let summary_style = Style::default();
    let summary = match name {
        "edit" | "patch" if done.is_some_and(|d| d.is_error) => {
            Some(vec![("failed".to_string(), summary_style)])
        }
        "edit" | "patch" => diff_counts(args, done).map(|(add, del)| {
            vec![
                (format!("+{add} "), summary_style),
                (format!("−{del}"), summary_style),
            ]
        }),
        "write" => a["content"].as_str().map(|c| {
            let n = c.lines().count();
            vec![(format!("+{n}"), summary_style)]
        }),
        "read" => done.map(|d| {
            let n = read_file_lines(&d.output);
            vec![(line_count(n), summary_style)]
        }),
        "bash" => {
            let cmd = a["command"].as_str().unwrap_or("");
            let _ = cmd;
            done.map(|d| {
                let n = d.output.lines().count();
                vec![(line_count(n), summary_style)]
            })
        }
        "ask" if a["questions"].as_array().is_some_and(|q| !q.is_empty()) => {
            Some(vec![("question".to_string(), summary_style)])
        }
        _ => None,
    };
    let arg = match name {
        "edit" | "write" | "read" => path.to_owned(),
        "patch" => a["patch"].as_str().map(patch_arg).unwrap_or_default(),
        "bash" => a["command"]
            .as_str()
            .map(|c| c.lines().next().unwrap_or("").to_owned())
            .unwrap_or_default(),
        "code" => String::new(),
        "firecrawl" => [a["action"].as_str(), a["url"].as_str()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" "),
        "fork" => a["title"]
            .as_str()
            .filter(|t| !t.trim().is_empty())
            .or_else(|| a["prompt"].as_str())
            .map(|t| preview_80(t.lines().next().unwrap_or("")))
            .unwrap_or_default(),
        "browser_exec" => a["code"]
            .as_str()
            .and_then(|c| c.lines().find(|l| !l.trim().is_empty()))
            .map(|l| preview_80(l.trim()))
            .unwrap_or_default(),
        "browser_screenshot" if a["full"].as_bool() == Some(true) => "full page".to_owned(),
        "browser_screenshot" => String::new(),
        "ask" => a["questions"]
            .as_array()
            .and_then(|q| q.first())
            .and_then(|q| q["question"].as_str())
            .map(str::to_owned)
            .unwrap_or_default(),
        _ => {
            let v = a["pattern"]
                .as_str()
                .or_else(|| a["path"].as_str())
                .or_else(|| a["query"].as_str())
                .or_else(|| a["url"].as_str())
                .or_else(|| a["name"].as_str());
            v.unwrap_or("").to_owned()
        }
    };
    // The diff summary needs the theme; the caller applies colours for these
    // three tools, so a neutral style here is replaced there.
    (arg, summary)
}

/// `1 line` or `{n} lines` for a tool's output summary.
fn line_count(n: usize) -> String {
    if n == 1 {
        "1 line".to_owned()
    } else {
        format!("{n} lines")
    }
}

/// The label for a `patch` argument: the first file the patch touches, plus
/// ` +1 file` or ` +N files` for the other distinct paths. A patch with no
/// file header keeps the old behaviour of showing its first line.
fn patch_arg(patch: &str) -> String {
    let mut paths: Vec<&str> = Vec::new();
    for line in patch.lines() {
        let line = line.trim();
        let rest = ["*** Update File: ", "*** Add File: ", "*** Delete File: "]
            .iter()
            .find_map(|prefix| line.strip_prefix(prefix));
        if let Some(path) = rest.map(str::trim) {
            if !path.is_empty() && !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    let Some(first) = paths.first() else {
        return patch.lines().next().unwrap_or("patch").to_owned();
    };
    match paths.len() - 1 {
        0 => (*first).to_owned(),
        1 => format!("{first} +1 file"),
        n => format!("{first} +{n} files"),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        band_meta, child_run_start, fmt_count, fmt_duration, format_clock, line_count,
        parse_subagent_notice, patch_arg, plain_preview, set_time_format, use_24h,
    };

    #[test]
    fn patch_arg_names_the_file_and_counts_the_others() {
        let one = "*** Begin Patch\n*** Update File: src/a.py\n@@\n-x\n+y\n*** End Patch";
        assert_eq!(patch_arg(one), "src/a.py");

        let two =
            "*** Begin Patch\n*** Add File: a.py\n+x\n*** Update File: b.py\n@@\n*** End Patch";
        assert_eq!(patch_arg(two), "a.py +1 file");

        let three = "*** Begin Patch\n*** Delete File: a.py\n*** Update File: b.py\n*** Add File: c.py\n*** End Patch";
        assert_eq!(patch_arg(three), "a.py +2 files");

        // A repeated path is one file, not two.
        let repeat =
            "*** Begin Patch\n*** Update File: a.py\n@@\n*** Update File: a.py\n@@\n*** End Patch";
        assert_eq!(patch_arg(repeat), "a.py");

        // No file header: the old first-line label.
        assert_eq!(
            patch_arg("*** Begin Patch\n*** End Patch"),
            "*** Begin Patch"
        );
        assert_eq!(patch_arg(""), "patch");
    }

    #[test]
    fn one_line_thought_previews_drop_markdown_emphasis() {
        assert_eq!(
            plain_preview("**Delegating focused tests**"),
            "Delegating focused tests"
        );
        assert_eq!(
            plain_preview("*Check* the _renderer_"),
            "Check the renderer"
        );
        assert_eq!(plain_preview("~~old~~ plan"), "old plan");
        // Intraword underscores are identifiers, not emphasis.
        assert_eq!(
            plain_preview("parse_session_id in loader"),
            "parse_session_id in loader"
        );
        assert_eq!(plain_preview("plain title"), "plain title");
    }

    #[test]
    fn older_subagent_notices_still_parse() {
        let finished =
            "[Notification: sub agent finished]\nSub agent ses_1 (agent build) finished.\n\nDone.";
        assert_eq!(
            parse_subagent_notice(finished),
            Some(("ses_1".into(), "build".into(), "finished".into()))
        );
        let failed = "[Notification: sub agent finished]\nSub agent ses_2 (fork) failed: network.";
        assert_eq!(
            parse_subagent_notice(failed),
            Some(("ses_2".into(), "fork".into(), "failed".into()))
        );
        let stopped = "[Notification: sub agent finished]\nSub agent ses_3 (agent quick) was interrupted by the user. It is idle";
        assert_eq!(
            parse_subagent_notice(stopped).map(|(_, _, state)| state),
            Some("interrupted".into())
        );
        assert_eq!(
            parse_subagent_notice("[Notification: background bash]\nsub agent"),
            None
        );
        assert_eq!(
            parse_subagent_notice("[Notification: sub agent finished]\nother"),
            None
        );
    }

    #[test]
    fn line_counts_say_line_in_the_singular() {
        assert_eq!(line_count(1), "1 line");
        assert_eq!(line_count(0), "0 lines");
        assert_eq!(line_count(2), "2 lines");
    }

    #[test]
    fn counts_use_millions_at_one_million() {
        for (n, want) in [
            (999, "999"),
            (6_700, "6.7K"),
            (999_000, "999K"),
            (1_000_000, "1.0M"),
            (1_354_000, "1.4M"),
        ] {
            assert_eq!(fmt_count(n), want);
        }
    }

    #[test]
    fn durations_are_never_below_a_tenth_and_never_say_less_than_one() {
        for (secs, want) in [
            (0.0, "0.0s"),
            (0.4, "0.4s"),
            (0.96, "1.0s"),
            (4.2, "4.2s"),
            (9.94, "9.9s"),
            (9.96, "10s"),
            (12.0, "12s"),
            (59.4, "59s"),
            (59.6, "1m 00s"),
            (65.0, "1m 05s"),
            (125.4, "2m 05s"),
            (3599.0, "59m 59s"),
            (3720.0, "1h 02m"),
            (36000.0, "10h 00m"),
            (-3.0, "0.0s"),
            (f64::NAN, "0.0s"),
        ] {
            assert_eq!(fmt_duration(secs), want, "{secs}");
        }
        assert!(!fmt_duration(0.01).contains('<'));
    }

    #[test]
    fn child_run_start_prefers_run_started_at_and_falls_back_for_older_core() {
        let steered: crate::api::Session = serde_json::from_value(serde_json::json!({
            "id": "c", "created": 100.0, "updated": 120.0, "last_user_message_at": 120.0, "run_started_at": 110.0
        })).unwrap();
        assert_eq!(child_run_start(&steered), 110.0);
        let legacy: crate::api::Session = serde_json::from_value(serde_json::json!({
            "id": "old", "created": 100.0, "updated": 120.0, "last_user_message_at": 120.0
        }))
        .unwrap();
        assert_eq!(child_run_start(&legacy), 120.0);
        let fresh: crate::api::Session = serde_json::from_value(serde_json::json!({
            "id": "new", "created": 100.0, "updated": 100.0, "run_started_at": null
        }))
        .unwrap();
        assert_eq!(child_run_start(&fresh), 100.0);
    }

    #[test]
    fn tags_go_before_the_turn_number_and_time() {
        let sep = " · ";
        assert_eq!(
            band_meta::<&str>(&[], 1, Some("3:44 PM"), sep),
            "#2 · 3:44 PM"
        );
        assert_eq!(
            band_meta(&["steer"], 2, Some("3:46 PM"), sep),
            "steer · #3 · 3:46 PM"
        );
        assert_eq!(band_meta(&["queued"], 3, None, sep), "queued · #4");
    }

    #[test]
    fn clock_follows_the_time_format() {
        assert_eq!(format_clock(18, 3, true), "18:03");
        assert_eq!(format_clock(0, 5, true), "00:05");
        assert_eq!(format_clock(18, 3, false), "6:03 PM");
        assert_eq!(format_clock(0, 5, false), "12:05 AM");
        assert_eq!(format_clock(12, 0, false), "12:00 PM");
        set_time_format("12h");
        assert!(!use_24h());
        set_time_format("24h");
        assert!(use_24h());
        set_time_format("bogus");
        assert!(use_24h());
    }
}
