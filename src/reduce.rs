//! Event reduction: the client model and how snapshots and events change it.
//!
//! Pure and synchronous. The model is a cache of what Core says; it never
//! invents state. Rules (Step 11 contracts):
//!
//! * A snapshot replaces everything and sets the watermark. Events at or below
//!   `last_id` are duplicates and are dropped (dedup by durable id).
//! * Ids may jump: a filtered stream, or unrelated events, skip numbers. A gap is
//!   never a reason to resync. `seq` is never used for ordering or dedup.
//! * An event from another log generation, or any event before the first
//!   snapshot, cannot be applied: the reducer asks for a resync.
//! * The selected session's history is its messages and turn summaries
//!   (`SelectedView::turns`); the event log is not loaded. Live events of the
//!   running turn are kept as scratch until its `turn.summary` replaces them.
//!   Deltas are folded into `Model::streaming`, never kept.
//! * Views of recently viewed sessions stay in `Model::cached` and keep taking
//!   their sessions' events, so switching back shows them at once; selecting
//!   one still reloads its history, which merges into what is held.

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::api::{
    parse_cursor, Approval, Event, LedgerRow, Message, Project, Question, Session, Snapshot,
    TurnPage, TurnSummary, UsageLedger,
};

/// Why the reducer cannot continue from the current state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResyncReason {
    NoSnapshot,
    GenerationChanged {
        have: String,
        got: String,
    },
    /// Stream control: `bus.overflow`.
    Overflow,
    /// The server rejected the cursor (`cursor_generation`, `history_unavailable`, ...).
    Cursor(String),
}

impl std::fmt::Display for ResyncReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSnapshot => write!(f, "no snapshot yet"),
            Self::GenerationChanged { have, got } => {
                write!(f, "event log changed ({have} -> {got})")
            }
            Self::Overflow => write!(f, "event stream overflowed"),
            Self::Cursor(code) => write!(f, "cursor rejected ({code})"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    /// The event changed the model (or was recorded in the selected view).
    Applied,
    /// Already applied (id at or below the watermark/last applied id).
    Duplicate,
    NeedsResync(ResyncReason),
}

/// Text being streamed for a session's running step; cleared when the message
/// it becomes is added, at a new step, or when the session goes idle.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Streaming {
    pub text: String,
    pub reasoning: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SelectedView {
    pub session_id: String,
    pub loaded: bool,
    pub messages: Vec<Message>,
    pub messages_more: bool,
    /// Live events of this session since its newest turn summary, in id
    /// order: the running turn's scratch, cleared when a `turn.summary`
    /// arrives. Deltas and raw wire traffic are not kept (`Model::streaming`
    /// folds the text); a `wire_request` keeps only its body's model.
    pub scratch: Vec<Event>,
    /// `GET /api/session/{id}/snapshot`: the frozen starting context. `None`
    /// until loaded (or when Core has no snapshot for the session yet).
    pub starting: Option<Value>,
    /// Turn summaries, oldest to newest.
    pub turns: Vec<TurnSummary>,
    /// Older turns exist whose summaries were not loaded.
    pub turns_more_before: bool,
    /// Messages below this seq have no turn summary; the timeline says so.
    pub floor: Option<i64>,
    /// The session's spend ledger, kept current as summaries arrive.
    pub usage: UsageLedger,
    /// What each loaded turn contributes to `usage`, so a newer summary of the
    /// same turn replaces its share instead of adding to it.
    pub counted: BTreeMap<String, BTreeMap<String, LedgerRow>>,
    /// Why turn summaries are missing; the timeline announces it.
    pub turns_error: Option<String>,
}

impl SelectedView {
    /// Insert or replace one turn summary (ordered by start) and keep the
    /// ledger in step: the turn's old share is replaced by its new one.
    pub fn upsert_turn(&mut self, turn: TurnSummary, now: f64) {
        let share = UsageLedger::of_turn(&turn);
        let old = self.counted.remove(&turn.id).unwrap_or_default();
        self.usage.replace(&old, &share, now);
        self.counted.insert(turn.id.clone(), share);
        self.place(turn);
    }

    fn place(&mut self, turn: TurnSummary) {
        if let Some(at) = self.turns.iter().position(|t| t.id == turn.id) {
            self.turns[at] = turn;
        } else {
            let at = self.turns.partition_point(|t| {
                (t.started, t.id.as_str()) <= (turn.started, turn.id.as_str())
            });
            self.turns.insert(at, turn);
        }
    }

    /// Input tokens of the newest request that reported usage: what the
    /// context holds now. Live usage of the running turn wins.
    pub fn latest_input(&self) -> Option<u64> {
        self.scratch
            .iter()
            .rev()
            .find(|e| e.kind == "usage")
            .and_then(|e| e.data["input_tokens"].as_u64())
            .or_else(|| {
                self.turns
                    .iter()
                    .rev()
                    .flat_map(|t| t.requests.iter().rev())
                    .find_map(|r| r.usage.map(|u| u.input))
            })
    }

    /// The newest live request speed for the running turn; a new request
    /// starts without one until its first value.
    pub fn live_speed(&self) -> Option<f64> {
        for e in self.scratch.iter().rev() {
            match e.kind.as_str() {
                "request_speed" => {
                    return e.data["tokens_per_sec"]
                        .as_f64()
                        .filter(|t| t.is_finite() && *t >= 0.0);
                }
                "step_start" | "wire_request" | "retry_scheduled" | "turn_end"
                | "session.status" | "turn.recovered" => return None,
                _ => {}
            }
        }
        None
    }

    /// The model of the newest request: the running request's (live), else
    /// the newest recorded one. A `provider/model` ref or a bare model id.
    pub fn latest_request_model(&self) -> Option<String> {
        self.scratch
            .iter()
            .rev()
            .find(|e| e.kind == "wire_request")
            .and_then(|e| e.data["body"]["model"].as_str())
            .map(str::to_owned)
            .or_else(|| {
                self.turns
                    .iter()
                    .rev()
                    .flat_map(|t| t.requests.iter().rev())
                    .find_map(|r| r.model.clone())
            })
    }
}

/// Live events the timeline reads for the running turn. Deltas, raw wire
/// traffic and `part_done` are folded or not needed; they are never kept.
fn keep_in_scratch(kind: &str) -> bool {
    !matches!(
        kind,
        "text_delta"
            | "reasoning_delta"
            | "tool_call_started"
            | "tool_args_delta"
            | "wire_event"
            | "wire_response"
            | "part_done"
            | "turn.summary"
    )
}

/// A scratch copy: a `wire_request` keeps only its model, not its body.
fn scratch_copy(event: &Event) -> Event {
    let mut e = event.clone();
    if e.kind == "wire_request" {
        let model = e.data["body"]["model"].clone();
        e.data = serde_json::json!({"body": {"model": model}});
    }
    e
}

/// Views kept besides the selected one.
pub const VIEW_CACHE: usize = 8;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Model {
    pub generation: Option<String>,
    /// Highest durable event id applied (the snapshot head after a resync).
    pub last_id: i64,
    pub disk: crate::status::Disk,
    pub projects: BTreeMap<String, Project>,
    pub sessions: BTreeMap<String, Session>,
    /// session id -> running turn id.
    pub running: BTreeMap<String, String>,
    pub approvals: BTreeMap<String, Approval>,
    pub questions: BTreeMap<String, Question>,
    pub streaming: BTreeMap<String, Streaming>,
    pub partials: BTreeMap<String, crate::partial::Partial>,
    pub selected: Option<SelectedView>,
    /// Views of recently viewed sessions, most recent first, at most
    /// `VIEW_CACHE`. Events reach them as they reach the selected view.
    pub cached: Vec<SelectedView>,
    /// Sessions other than the selected one that a visible tab shows (plan
    /// 45): their views are kept, never evicted, and their history is
    /// loaded and reloaded after a resync.
    pub pinned: Vec<String>,
    /// Set when the selected session was deleted by an event; the UI should
    /// say so and move on. Cleared by `select`.
    pub selected_deleted: Option<String>,
}

impl Model {
    pub fn new() -> Self {
        Self::default()
    }

    /// The cursor to resume from: `<generation>:<last applied id>`.
    pub fn cursor(&self) -> Option<String> {
        self.generation
            .as_ref()
            .map(|g| crate::api::format_cursor(g, self.last_id))
    }

    /// Show `session_id`: its cached view if one is held, else an empty one.
    /// The view left behind is cached.
    pub fn select(&mut self, session_id: Option<&str>) {
        self.selected_deleted = None;
        if self.selected.as_ref().map(|v| v.session_id.as_str()) == session_id {
            return;
        }
        if let Some(old) = self.selected.take() {
            self.cached.retain(|v| v.session_id != old.session_id);
            self.cached.insert(0, old);
            self.trim_cache();
        }
        self.selected =
            session_id.map(
                |id| match self.cached.iter().position(|v| v.session_id == id) {
                    Some(at) => self.cached.remove(at),
                    None => SelectedView {
                        session_id: id.to_owned(),
                        ..Default::default()
                    },
                },
            );
    }

    /// Keep at most `VIEW_CACHE` unpinned cached views (oldest go first).
    fn trim_cache(&mut self) {
        let pinned = &self.pinned;
        let mut kept = 0;
        self.cached.retain(|v| {
            if pinned.contains(&v.session_id) {
                return true;
            }
            kept += 1;
            kept <= VIEW_CACHE
        });
    }

    /// Hold views for these sessions (besides the selected one) so their
    /// timelines can show live. Returns the ids newly pinned.
    pub fn pin(&mut self, ids: &[String]) -> Vec<String> {
        let mut fresh = Vec::new();
        for id in ids {
            if !self.sessions.contains_key(id)
                || self.selected.as_ref().is_some_and(|v| &v.session_id == id)
            {
                continue;
            }
            if !self.cached.iter().any(|v| &v.session_id == id) {
                self.cached.push(SelectedView {
                    session_id: id.clone(),
                    ..Default::default()
                });
            }
            if !self.pinned.contains(id) {
                fresh.push(id.clone());
            }
        }
        self.pinned = ids.to_vec();
        self.trim_cache();
        fresh
    }

    /// Make `session_id` the selected view for a moment, so code that reads
    /// "the viewed session" can read another. `None` when it already is, or
    /// has no view; otherwise hand the token to `swap_out`.
    pub fn swap_in(&mut self, session_id: &str) -> Option<(usize, Option<SelectedView>)> {
        if self
            .selected
            .as_ref()
            .is_some_and(|v| v.session_id == session_id)
        {
            return None;
        }
        let at = self
            .cached
            .iter()
            .position(|v| v.session_id == session_id)?;
        let view = self.cached.remove(at);
        Some((at, self.selected.replace(view)))
    }

    pub fn swap_out(&mut self, token: (usize, Option<SelectedView>)) {
        let (at, old) = token;
        if let Some(view) = std::mem::replace(&mut self.selected, old) {
            self.cached.insert(at.min(self.cached.len()), view);
        }
    }

    /// The selected or a cached view of `session_id`.
    pub fn view_mut(&mut self, session_id: &str) -> Option<&mut SelectedView> {
        if self
            .selected
            .as_ref()
            .is_some_and(|v| v.session_id == session_id)
        {
            return self.selected.as_mut();
        }
        self.cached.iter_mut().find(|v| v.session_id == session_id)
    }

    /// Sessions, most recently updated first.
    pub fn sessions_recent(&self) -> Vec<&Session> {
        let mut v: Vec<&Session> = self.sessions.values().collect();
        v.sort_by(|a, b| {
            b.updated
                .total_cmp(&a.updated)
                .then_with(|| a.id.cmp(&b.id))
        });
        v
    }

    /// Replace all state with a consistent snapshot; events after
    /// `watermark.head` follow.
    pub fn apply_snapshot(&mut self, s: Snapshot) {
        let wanted = self.selected.as_ref().map(|v| v.session_id.clone());
        let cached = std::mem::take(&mut self.cached);
        let pinned = std::mem::take(&mut self.pinned);
        *self = Model {
            generation: Some(s.watermark.generation.clone()),
            last_id: s.watermark.head,
            // Disk space comes from `/api/info`, which the handshake read before this.
            disk: std::mem::take(&mut self.disk),
            projects: s.projects.into_iter().map(|p| (p.id.clone(), p)).collect(),
            ..Default::default()
        };
        for turn in s.running {
            self.running.insert(turn.session_id.clone(), turn.id);
        }
        for mut session in s.sessions {
            if session.status.is_none() {
                let busy = self.running.contains_key(&session.id);
                session.status = Some(if busy { "busy" } else { "idle" }.into());
            }
            session.normalize_handoff();
            self.sessions.insert(session.id.clone(), session);
        }
        self.pinned = pinned
            .into_iter()
            .filter(|id| self.sessions.contains_key(id))
            .collect();
        // Pending waits come only from the snapshot: stale ones are discarded.
        self.approvals = s.approvals.into_iter().map(|a| (a.id.clone(), a)).collect();
        self.questions = s.questions.into_iter().map(|q| (q.id.clone(), q)).collect();
        // Cached views may have missed events; selecting one reloads its
        // history. Their live scratch has gaps, so it goes, as the selected
        // view's does.
        self.cached = cached
            .into_iter()
            .filter(|v| self.sessions.contains_key(&v.session_id))
            .map(|mut v| {
                v.scratch.clear();
                v
            })
            .collect();
        // The frozen starting context does not change: keep it across the rebuild.
        let kept = self
            .selected
            .as_ref()
            .and_then(|v| v.starting.clone().map(|st| (v.session_id.clone(), st)));
        // Older pages already read stay cached: the snapshot only carries the newest messages.
        let cached = self
            .selected
            .as_ref()
            .map(|v| (v.session_id.clone(), v.messages.clone(), v.messages_more));
        self.selected = match (s.selected, wanted) {
            (Some(sel), _) => Some(SelectedView {
                session_id: sel.session_id,
                messages: sel.messages,
                messages_more: sel.messages_more,
                ..Default::default()
            }),
            (None, Some(id)) if self.sessions.contains_key(&id) => Some(SelectedView {
                session_id: id,
                ..Default::default()
            }),
            _ => None,
        };
        if let (Some(view), Some((id, old, old_more))) = (self.selected.as_mut(), cached) {
            if view.session_id == id {
                if let Some(floor) = view.messages.first().map(|m| m.seq) {
                    let mut older: Vec<Message> =
                        old.into_iter().filter(|m| m.seq < floor).collect();
                    if !older.is_empty() {
                        older.append(&mut view.messages);
                        view.messages = older;
                        view.messages_more = old_more;
                    }
                }
            }
        }
        if let (Some(view), Some((id, starting))) = (self.selected.as_mut(), kept) {
            if view.session_id == id {
                view.starting = Some(starting);
            }
        }
    }

    /// Fold a session's fully loaded history into the selected view.
    ///
    /// The snapshot carries only the newest bounded messages; history replaces
    /// them with every stored message. Messages and diagnostics already applied
    /// from the live stream are kept, and duplicates are dropped by id.
    /// Older messages (`turn.load_older`) go before the loaded ones; duplicates are dropped by id.
    pub fn prepend_messages(&mut self, session: &str, older: Vec<Message>, more: bool) {
        let Some(view) = self.view_mut(session) else {
            return;
        };
        let mut merged: Vec<Message> = older
            .into_iter()
            .filter(|m| !view.messages.iter().any(|x| x.id == m.id))
            .collect();
        merged.append(&mut view.messages);
        merged.sort_by_key(|m| m.seq);
        view.messages = merged;
        view.messages_more = more;
    }

    /// An older page (`turn.load_older`): its messages go before the loaded ones and the turn
    /// summaries covering them join the held ones in the same step, so the timeline never shows
    /// older messages without their details. A turn already held (one straddling the boundary, or
    /// closed live since) is kept as it is; Core's ledger already counts every turn.
    pub fn prepend_history(&mut self, session: &str, page: crate::api::OlderPage) {
        self.seed_partials(session, &page.turns, &page.messages);
        self.prepend_messages(session, page.messages, page.more);
        let Some(view) = self.view_mut(session) else {
            return;
        };
        for t in page.turns {
            if view.turns.iter().any(|x| x.id == t.id) {
                continue;
            }
            view.counted.insert(t.id.clone(), UsageLedger::of_turn(&t));
            view.place(t);
        }
        view.turns_more_before = page.turns_more_before;
        if page.floor.is_some() {
            view.floor = page.floor;
        }
    }

    pub fn apply_history(&mut self, mut h: crate::api::History) {
        self.seed_partials(&h.session_id, &h.turns, &h.messages);
        if self.view_mut(&h.session_id).is_none() {
            return;
        }
        if let (Some(mut full), Some(row)) =
            (h.session.take(), self.sessions.get_mut(&h.session_id))
        {
            full.normalize_handoff();
            // Reopening or reconnecting rebuilds the compaction entries from the session JSON.
            row.handoff = full.handoff;
            row.stopped_handoffs = full.stopped_handoffs;
            row.handing_off = full.handing_off;
            // Snapshot rows omit `skills` and `mcp`, and carry the session's own `effort` where the full row
            // carries the effort the next turn runs with (the agent file's or `agents.efforts`): NSH shows the
            // full row, so the TUI takes these from it too (plan 06: `low`, not `default`).
            for key in ["skills", "mcp", "effort", "effort_source"] {
                if let Some(value) = full.extra.get(key) {
                    row.extra.insert(key.to_owned(), value.clone());
                }
            }
        }
        let Some(view) = self.view_mut(&h.session_id) else {
            return;
        };
        view.loaded = true;
        // Messages held but not fetched are kept, ordered by seq: ones applied
        // live after the fetch, and older pages a cached view already read.
        let floor = h.messages.first().map(|m| m.seq);
        let older_held = view
            .messages
            .iter()
            .any(|m| floor.is_some_and(|f| m.seq < f));
        let mut messages = h.messages;
        for m in &view.messages {
            if !messages.iter().any(|x| x.id == m.id) {
                let at = messages.partition_point(|x| x.seq <= m.seq);
                messages.insert(at, m.clone());
            }
        }
        view.messages = messages;
        if !older_held {
            view.messages_more = h.messages_more;
        }
        // A failed snapshot read keeps what was loaded before.
        if h.starting.is_some() {
            view.starting = h.starting;
        }
        let held = std::mem::take(&mut view.turns);
        let oldest = h.turns.first().map(|t| (t.started, t.id.clone()));
        view.usage = h.usage;
        view.counted = h
            .turns
            .iter()
            .map(|t| (t.id.clone(), UsageLedger::of_turn(t)))
            .collect();
        view.turns = h.turns;
        for t in held {
            let now = t.finished.unwrap_or(t.started);
            match view.turns.iter().position(|x| x.id == t.id) {
                // Closed live after the fetch read it running: the held one is newer.
                Some(at) if view.turns[at].status == "running" && t.status != "running" => {
                    view.upsert_turn(t, now);
                }
                Some(_) => {}
                // Older than every fetched page: Core's ledger already counts it.
                None if oldest.as_ref().is_some_and(|(started, id)| {
                    (t.started, t.id.as_str()) < (*started, id.as_str())
                }) =>
                {
                    view.counted.insert(t.id.clone(), UsageLedger::of_turn(&t));
                    view.place(t);
                }
                // Arrived live after the fetch: newer, so it is added.
                None => view.upsert_turn(t, now),
            }
        }
        if !older_held {
            view.turns_more_before = h.more_before;
        }
        view.floor = h.floor;
        view.turns_error = h.turns_error;
    }

    /// Summaries re-read after a reconnect (`/turn?after=`): they replace the
    /// ones held, and the page's ledger is current for all of them.
    pub fn apply_turns(&mut self, session: &str, page: TurnPage) {
        self.seed_partials(session, &page.turns, &[]);
        let Some(view) = self.view_mut(session) else {
            return;
        };
        view.usage = page.usage;
        if let Some(floor) = page.floor {
            view.floor = Some(floor.seq);
        }
        let closed = page.turns.last().is_some_and(|t| t.status != "running");
        for t in page.turns {
            view.counted.insert(t.id.clone(), UsageLedger::of_turn(&t));
            view.place(t);
        }
        if closed {
            view.scratch.clear();
        }
    }

    fn seed_partials(&mut self, sid: &str, turns: &[TurnSummary], messages: &[Message]) {
        for turn in turns.iter().rev().filter(|t| t.status == "running") {
            if self
                .selected
                .iter()
                .chain(self.cached.iter())
                .filter(|v| v.session_id == sid)
                .any(|v| {
                    v.turns
                        .iter()
                        .any(|t| t.id == turn.id && t.status != "running")
                })
            {
                continue; // A terminal summary arrived after this HTTP read.
            }
            for request in turn
                .requests
                .iter()
                .rev()
                .filter(|r| r.message_id.is_none())
            {
                let Some(checkpoint) = &request.partial else {
                    continue;
                };
                let saved = messages
                    .iter()
                    .chain(
                        self.selected
                            .iter()
                            .chain(self.cached.iter())
                            .filter(|v| v.session_id == sid)
                            .flat_map(|v| &v.messages),
                    )
                    .any(|m| {
                        m.role == "assistant" && request.started.is_some_and(|t| m.created >= t)
                    });
                if saved {
                    continue;
                }
                let partial = self.partials.entry(sid.into()).or_default();
                partial.seed(checkpoint);
                let (text, reasoning) = partial.text();
                self.streaming
                    .insert(sid.into(), Streaming { text, reasoning });
                return;
            }
        }
    }

    pub fn apply_event(&mut self, event: &Event) -> Applied {
        let Some(have) = self.generation.clone() else {
            return Applied::NeedsResync(ResyncReason::NoSnapshot);
        };
        if let Some((got, _)) = event.cursor.as_deref().and_then(parse_cursor) {
            if got != have {
                return Applied::NeedsResync(ResyncReason::GenerationChanged {
                    have,
                    got: got.to_owned(),
                });
            }
        }
        if event.id > 0 && event.id <= self.last_id {
            return Applied::Duplicate;
        }
        if event.id > 0 {
            self.last_id = event.id;
        }
        if matches!(
            event.kind.as_str(),
            "text_delta" | "reasoning_delta" | "tool_call_started" | "tool_args_delta"
        ) {
            if let Some(view) = event
                .session_id
                .as_deref()
                .and_then(|sid| self.view_mut(sid))
            {
                if crate::timeline::retry_discarded_latest(&view.scratch).is_some() {
                    view.scratch.retain(|e| {
                        !matches!(
                            e.kind.as_str(),
                            "session.error"
                                | "retry_scheduled"
                                | "retry_started"
                                | "retry_exhausted"
                        )
                    });
                }
            }
        }
        if let (Some(sid), Some(_)) = (event.session_id.as_ref(), event.data["request_id"].as_str())
        {
            if matches!(
                event.kind.as_str(),
                "text_delta"
                    | "reasoning_delta"
                    | "tool_call_started"
                    | "tool_args_delta"
                    | "part_done"
            ) {
                let partial = self.partials.entry(sid.clone()).or_default();
                partial.event(&event.data);
                let (text, reasoning) = partial.text();
                self.streaming
                    .insert(sid.clone(), Streaming { text, reasoning });
                return Applied::Applied;
            }
        }
        self.reduce(event);
        if let Some(view) = event
            .session_id
            .as_deref()
            .filter(|_| keep_in_scratch(&event.kind))
            .and_then(|sid| self.view_mut(sid))
        {
            // A live provider error goes once the turn continues or another message arrives.
            if matches!(event.kind.as_str(), "step_start" | "message.added") {
                view.scratch.retain(|e| {
                    !matches!(
                        e.kind.as_str(),
                        "session.error" | "retry_scheduled" | "retry_started" | "retry_exhausted"
                    )
                });
            }
            view.scratch.push(scratch_copy(event));
        }
        Applied::Applied
    }

    fn reduce(&mut self, e: &Event) {
        let sid = e.session_id.clone();
        match e.kind.as_str() {
            "project.created" | "project.updated" => {
                if let Some(p) = decode::<Project>(&e.data) {
                    if self
                        .projects
                        .get(&p.id)
                        .is_none_or(|old| p.revision >= old.revision)
                    {
                        self.projects.insert(p.id.clone(), p);
                    }
                }
            }
            "project.reordered" => {
                if let Some(order) = e.data.get("order").and_then(|o| o.as_array()) {
                    for (position, id) in order.iter().filter_map(|v| v.as_str()).enumerate() {
                        if let Some(project) = self.projects.get_mut(id) {
                            project.position = Some(position as i64);
                        }
                    }
                }
            }
            "project.deleted" => {
                if let Some(id) = str_field(&e.data, "id") {
                    self.projects.remove(&id);
                    let orphans: Vec<String> = self
                        .sessions
                        .values()
                        .filter(|s| s.project_id == id)
                        .map(|s| s.id.clone())
                        .collect();
                    for sid in orphans {
                        self.drop_session(&sid);
                    }
                }
            }
            "session.created" | "session.updated" => {
                if e.data["kind"].as_str() == Some("btw") {
                    return;
                }
                if let Some(mut s) = decode::<Session>(&e.data) {
                    let old = self.sessions.get(&s.id);
                    if old.is_some_and(|o| s.revision < o.revision) {
                        return; // a stale copy of a newer session
                    }
                    if s.status.is_none() {
                        s.status = old
                            .and_then(|o| o.status.clone())
                            .or_else(|| Some("idle".into()));
                    }
                    // A metadata update may have been serialized before the latest message.
                    if let Some(at) = old.and_then(|o| o.last_user_message_at) {
                        s.last_user_message_at = Some(at.max(s.last_user_message_at.unwrap_or(at)));
                    }
                    s.normalize_handoff();
                    self.sessions.insert(s.id.clone(), s);
                }
            }
            "session.deleted" => {
                if let Some(id) = str_field(&e.data, "id").or(sid) {
                    self.drop_session(&id);
                }
            }
            "session.archived" | "session.unarchived" => {
                let archived = e.kind == "session.archived";
                if let Some(ids) = e.data.get("sessions").and_then(Value::as_array) {
                    for id in ids.iter().filter_map(Value::as_str) {
                        if let Some(s) = self.sessions.get_mut(id) {
                            s.archived = archived;
                            // The transition bumps revisions; keep them current so the
                            // next If-Match write is not stale.
                            if let Some(rev) = e.data["revisions"][id].as_i64() {
                                s.revision = s.revision.max(rev);
                            }
                        }
                    }
                }
            }
            "session.handoff_started" => {
                if let Some(s) = sid.as_deref().and_then(|sid| self.sessions.get_mut(sid)) {
                    s.handoff = Some(crate::api::Handoff {
                        id: str_field(&e.data, "handoff_id").unwrap_or_default(),
                        reason: str_field(&e.data, "reason").unwrap_or_default(),
                        status: "running".into(),
                        started_at: e
                            .data
                            .get("started_at")
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0),
                    });
                    s.handing_off = true;
                }
            }
            "session.handoff_stopping" => {
                if let Some(s) = sid.as_deref().and_then(|sid| self.sessions.get_mut(sid)) {
                    s.mark_handoff_stopping(
                        &str_field(&e.data, "handoff_id").unwrap_or_default(),
                        true,
                    );
                }
            }
            "session.handoff_stopped" => {
                if let Some(s) = sid.as_deref().and_then(|sid| self.sessions.get_mut(sid)) {
                    s.handoff_stopped(
                        &str_field(&e.data, "handoff_id").unwrap_or_default(),
                        e.data
                            .get("started_at")
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0),
                        e.data
                            .get("stopped_at")
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0),
                    );
                }
            }
            "session.handoff_removed" => {
                if let Some(s) = sid.as_deref().and_then(|sid| self.sessions.get_mut(sid)) {
                    s.handoff_removed(&str_field(&e.data, "handoff_id").unwrap_or_default());
                }
            }
            "session.handoff" | "session.handoff_failed" => {
                if let Some(s) = sid.as_deref().and_then(|sid| self.sessions.get_mut(sid)) {
                    let hid = str_field(&e.data, "handoff_id");
                    s.clear_handoff(hid.as_deref());
                }
            }
            "session.status" => {
                let Some(sid) = sid else { return };
                let status = str_field(&e.data, "status").unwrap_or_default();
                if let Some(s) = self.sessions.get_mut(&sid) {
                    s.status = Some(status.clone());
                }
                if e.data["turn_finished"] == true {
                    self.running.remove(&sid);
                    self.streaming.remove(&sid);
                    self.partials.remove(&sid);
                    if let Some(view) = self.view_mut(&sid) {
                        if crate::timeline::retry_discarded_latest(&view.scratch).is_some() {
                            view.scratch.retain(|e| {
                                !matches!(
                                    e.kind.as_str(),
                                    "session.error"
                                        | "retry_scheduled"
                                        | "retry_started"
                                        | "retry_exhausted"
                                )
                            });
                        }
                    }
                } else if status == "busy" {
                    if let Some(turn) = str_field(&e.data, "turn_id") {
                        self.running.insert(sid, turn);
                    }
                } else {
                    self.running.remove(&sid);
                    self.streaming.remove(&sid);
                    self.partials.remove(&sid);
                }
            }
            "turn.summary" => {
                let Some(turn) = decode::<TurnSummary>(&e.data) else {
                    return;
                };
                if let Some(view) = sid.as_deref().and_then(|sid| self.view_mut(sid)) {
                    view.upsert_turn(turn, e.time);
                    // The summary now holds what the running turn's events said.
                    view.scratch.clear();
                }
            }
            "disk.space" => self.disk.set(&e.data),
            "session.checks" => {
                if let Some(view) = sid.as_deref().and_then(|sid| self.view_mut(sid)) {
                    let id = e.data["turn_id"].as_str();
                    if let Some(turn) = view.turns.iter_mut().find(|t| Some(t.id.as_str()) == id) {
                        turn.checks = Some(e.data["checks"].clone());
                    }
                }
            }
            "turn.recovered" => {
                if let Some(sid) = sid {
                    self.running.remove(&sid);
                    self.streaming.remove(&sid);
                    self.partials.remove(&sid);
                }
            }
            "message.added" => {
                let Some(m) = decode::<Message>(&e.data) else {
                    return;
                };
                let sid = if m.session_id.is_empty() {
                    sid.unwrap_or_default()
                } else {
                    m.session_id.clone()
                };
                if m.role == "assistant" {
                    self.streaming.remove(&sid);
                    self.partials.remove(&sid);
                }
                if m.role == "user" && m.notices.is_empty() {
                    if let (Some(s), Some(at)) =
                        (self.sessions.get_mut(&sid), e.data["created"].as_f64())
                    {
                        s.last_user_message_at = Some(at.max(s.last_user_message_at.unwrap_or(at)));
                    }
                }
                if let Some(view) = self.view_mut(&sid) {
                    if !view.messages.iter().any(|x| x.id == m.id) {
                        let at = view.messages.partition_point(|x| x.seq <= m.seq);
                        view.messages.insert(at, m);
                    }
                }
            }
            "step_start" => {
                if let Some(sid) = sid {
                    self.streaming.remove(&sid);
                    self.partials.remove(&sid);
                }
            }
            "retry_scheduled" => {
                if e.data["discarded"] == true {
                    if let Some(sid) = sid {
                        self.streaming.remove(&sid);
                        self.partials.remove(&sid);
                    }
                }
            }
            "text_delta" | "reasoning_delta" => {
                if let (Some(sid), Some(text)) = (sid, e.data.get("text").and_then(Value::as_str)) {
                    let s = self.streaming.entry(sid).or_default();
                    if e.kind == "text_delta" {
                        &mut s.text
                    } else {
                        &mut s.reasoning
                    }
                    .push_str(text);
                }
            }
            "permission.asked" => {
                if let Some(a) = decode::<Approval>(&e.data) {
                    self.approvals.insert(a.id.clone(), a);
                }
            }
            "permission.replied" => {
                if let Some(id) = str_field(&e.data, "id") {
                    self.approvals.remove(&id);
                }
            }
            "question.asked" => {
                if let Some(q) = decode::<Question>(&e.data) {
                    self.questions.insert(q.id.clone(), q);
                }
            }
            "question.replied" => {
                if let Some(id) = str_field(&e.data, "id") {
                    self.questions.remove(&id);
                }
            }
            _ => {} // wire/tool/diagnostic events only land in the selected view
        }
    }

    fn drop_session(&mut self, id: &str) {
        self.sessions.remove(id);
        self.running.remove(id);
        self.streaming.remove(id);
        self.partials.remove(id);
        self.approvals.retain(|_, a| a.session_id != id);
        self.questions.retain(|_, q| q.session_id != id);
        self.cached.retain(|v| v.session_id != id);
        if self.selected.as_ref().is_some_and(|v| v.session_id == id) {
            self.selected = None;
            self.selected_deleted = Some(id.to_owned());
        }
    }
}

fn decode<T: DeserializeOwned>(v: &Value) -> Option<T> {
    serde_json::from_value(v.clone()).ok()
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Frame;
    use crate::transport::SseParser;

    const SNAPSHOT: &str = include_str!("../fixtures/real/snapshot.json");
    const TURN: &str = include_str!("../fixtures/documented/turn.sse");
    const LIFECYCLE: &str = include_str!("../fixtures/documented/lifecycle.sse");
    const SESSION: &str = "ses_1a17de160eccc428a38";

    fn frames(sse: &str) -> Vec<Frame> {
        SseParser::new()
            .feed(sse.as_bytes())
            .iter()
            .map(|f| Frame::from_sse(f).unwrap())
            .collect()
    }

    fn events(sse: &str) -> Vec<Event> {
        frames(sse)
            .into_iter()
            .filter_map(|f| {
                if let Frame::Event(e) = f {
                    Some(e)
                } else {
                    None
                }
            })
            .collect()
    }

    #[test]
    fn pinned_views_survive_the_cache_limit_and_a_snapshot_and_swap_in_and_out() {
        let mut m = model();
        let mut other = m.sessions[SESSION].clone();
        other.id = "pinned".into();
        m.sessions.insert("pinned".into(), other);
        assert_eq!(
            m.pin(&["pinned".to_owned(), "unknown".to_owned()]),
            vec!["pinned"]
        );
        assert!(m.cached.iter().any(|v| v.session_id == "pinned"));
        // Selecting many others does not evict it.
        for n in 0..(VIEW_CACHE + 3) {
            let id = format!("s{n}");
            let mut s = m.sessions[SESSION].clone();
            s.id = id.clone();
            m.sessions.insert(id.clone(), s);
            m.select(Some(&id));
        }
        assert!(m.cached.iter().any(|v| v.session_id == "pinned"));
        // A snapshot keeps the pin and its view.
        m.apply_snapshot(serde_json::from_str(SNAPSHOT).unwrap());
        assert_eq!(
            m.pinned,
            Vec::<String>::new(),
            "a session the snapshot lacks is unpinned"
        );
        // Swapping a view in makes it the selected one, and back.
        let mut m = model();
        let mut other = m.sessions[SESSION].clone();
        other.id = "pinned".into();
        m.sessions.insert("pinned".into(), other);
        m.pin(&["pinned".to_owned()]);
        let token = m.swap_in("pinned").expect("a pinned view");
        assert_eq!(m.selected.as_ref().unwrap().session_id, "pinned");
        m.swap_out(token);
        assert_eq!(m.selected.as_ref().unwrap().session_id, SESSION);
        assert!(m.cached.iter().any(|v| v.session_id == "pinned"));
        assert!(
            m.swap_in(SESSION).is_none(),
            "the selected view needs no swap"
        );
    }

    fn model() -> Model {
        let mut m = Model::new();
        m.select(Some(SESSION));
        m.apply_snapshot(serde_json::from_str(SNAPSHOT).unwrap());
        m
    }

    #[test]
    fn snapshot_sets_watermark_and_derives_status() {
        let m = model();
        assert_eq!(m.last_id, 3);
        assert_eq!(m.cursor().unwrap(), "log_c915bfc9b6d826c4:3");
        assert_eq!(m.sessions[SESSION].status.as_deref(), Some("idle"));
        assert_eq!(m.selected.as_ref().unwrap().session_id, SESSION);
    }

    #[test]
    fn events_before_a_snapshot_need_one() {
        let e = &events(TURN)[0];
        assert_eq!(
            Model::new().apply_event(e),
            Applied::NeedsResync(ResyncReason::NoSnapshot)
        );
    }

    #[test]
    fn a_full_turn_reduces_and_tolerates_id_gaps() {
        let mut m = model();
        let evs = events(TURN);
        let mut seen_busy = false;
        for e in &evs {
            assert_eq!(m.apply_event(e), Applied::Applied, "event {}", e.id);
            if e.kind == "session.status" && e.id == 4 {
                seen_busy = true;
                assert_eq!(m.sessions[SESSION].status.as_deref(), Some("busy"));
                assert_eq!(m.running[SESSION], "trn_1");
            }
            if e.id == 9 {
                assert_eq!(m.streaming[SESSION].text, "Hello");
            }
            if e.id == 11 {
                assert_eq!((m.approvals.len(), m.questions.len()), (1, 1));
            }
        }
        assert!(seen_busy);
        assert_eq!(m.last_id, 16);
        assert!(m.running.is_empty() && m.streaming.is_empty());
        assert!(m.approvals.is_empty() && m.questions.is_empty());
        assert_eq!(m.sessions[SESSION].status.as_deref(), Some("idle"));
        let view = m.selected.as_ref().unwrap();
        assert_eq!(
            view.messages
                .iter()
                .map(|m| m.role.as_str())
                .collect::<Vec<_>>(),
            ["user", "assistant"]
        );
        // The running turn's events are scratch; deltas are folded, not kept.
        assert!(view.scratch.iter().any(|e| e.kind == "turn_end"));
        assert!(!view.scratch.iter().any(|e| e.kind == "text_delta"));
    }

    #[test]
    fn replayed_events_are_deduplicated_by_id() {
        let mut m = model();
        let evs = events(TURN);
        for e in &evs {
            m.apply_event(e);
        }
        let before = m.clone();
        for e in &evs {
            assert_eq!(m.apply_event(e), Applied::Duplicate);
        }
        assert_eq!(m, before);
    }

    #[test]
    fn events_at_or_below_the_snapshot_watermark_are_duplicates() {
        let mut m = model();
        let mut e = events(TURN)[0].clone();
        e.id = 3;
        e.cursor = Some("log_c915bfc9b6d826c4:3".into());
        assert_eq!(m.apply_event(&e), Applied::Duplicate);
    }

    #[test]
    fn a_foreign_generation_forces_resync() {
        let mut m = model();
        let mut e = events(TURN)[0].clone();
        e.cursor = Some("log_other:9".into());
        assert_eq!(
            m.apply_event(&e),
            Applied::NeedsResync(ResyncReason::GenerationChanged {
                have: "log_c915bfc9b6d826c4".into(),
                got: "log_other".into()
            })
        );
        assert_eq!(m.last_id, 3);
    }

    #[test]
    fn seq_is_not_used_for_ordering() {
        // A restarted daemon resets seq; ids keep increasing.
        let mut m = model();
        let mut a = events(TURN)[0].clone();
        a.seq = Some(900);
        let mut b = events(TURN)[1].clone();
        b.seq = Some(1);
        assert_eq!(m.apply_event(&a), Applied::Applied);
        assert_eq!(m.apply_event(&b), Applied::Applied);
    }

    #[test]
    fn lifecycle_events_and_tombstones() {
        let mut m = model();
        let evs = events(LIFECYCLE);
        m.apply_event(&evs[0]);
        assert_eq!(m.sessions[SESSION].title, "Renamed");
        assert_eq!(m.sessions[SESSION].revision, 2);
        m.apply_event(&evs[1]);
        assert!(m.sessions[SESSION].archived);
        // Archiving bumps the revision; the event carries it so the next If-Match write is current.
        assert_eq!(m.sessions[SESSION].revision, 3);
        m.apply_event(&evs[2]);
        assert!(m.sessions.is_empty());
        assert!(m.selected.is_none());
        assert_eq!(m.selected_deleted.as_deref(), Some(SESSION));
        m.apply_event(&evs[3]);
        assert!(m.projects.is_empty());
    }

    #[test]
    fn a_stale_session_copy_does_not_overwrite_a_newer_one() {
        let mut m = model();
        let evs = events(LIFECYCLE);
        m.apply_event(&evs[0]); // revision 2
        let mut stale = evs[0].clone();
        stale.id = 30;
        stale.cursor = Some("log_c915bfc9b6d826c4:30".into());
        stale.data["revision"] = 1.into();
        stale.data["title"] = "Old".into();
        m.apply_event(&stale);
        assert_eq!(m.sessions[SESSION].title, "Renamed");
    }

    #[test]
    fn snapshot_discards_stale_waits_and_streaming() {
        let mut m = model();
        for e in events(TURN).iter().take(6) {
            m.apply_event(e);
        }
        assert!(!m.approvals.is_empty());
        m.apply_snapshot(serde_json::from_str(SNAPSHOT).unwrap());
        assert!(m.approvals.is_empty() && m.streaming.is_empty() && m.running.is_empty());
        assert_eq!(m.last_id, 3);
        // The selection survives the resync and is re-filled by the snapshot's selected view.
        assert_eq!(m.selected.as_ref().unwrap().session_id, SESSION);
    }

    #[test]
    fn discarded_retry_clears_streamed_text_reasoning_and_partial_tool_calls() {
        let mut m = model();
        let ev = |id: i64, kind: &str, data: serde_json::Value| Event {
            id,
            cursor: Some(format!("log_c915bfc9b6d826c4:{id}")),
            seq: None,
            time: 0.0,
            kind: kind.into(),
            session_id: Some(SESSION.into()),
            data,
        };
        for e in [
            ev(
                20,
                "text_delta",
                serde_json::json!({"type":"text_delta","request_id":"r1","seq":1,"part_index":0,"text":"partial"}),
            ),
            ev(
                21,
                "reasoning_delta",
                serde_json::json!({"type":"reasoning_delta","request_id":"r1","seq":2,"part_index":1,"text":"thinking"}),
            ),
            ev(
                22,
                "tool_call_started",
                serde_json::json!({"type":"tool_call_started","request_id":"r1","seq":3,"part_index":2,"id":"c1","name":"read"}),
            ),
        ] {
            assert_eq!(m.apply_event(&e), Applied::Applied);
        }
        assert_eq!(m.streaming[SESSION].text, "partial");
        assert_eq!(m.streaming[SESSION].reasoning, "thinking");
        assert!(m.partials.contains_key(SESSION));
        m.apply_event(&ev(
            23,
            "retry_scheduled",
            serde_json::json!({"attempt":2,"max_attempts":3,"delay":1.5,"phase":"retry_response","discarded":true,"reason":"broken"}),
        ));
        assert!(
            !m.streaming.contains_key(SESSION),
            "discarded streamed text and reasoning"
        );
        assert!(
            !m.partials.contains_key(SESSION),
            "discarded partial tool calls"
        );
        let (text, tone) =
            crate::timeline::session_outcome(m.selected.as_ref().unwrap(), false).unwrap();
        assert!(
            text.starts_with(
                "The response broke off. It was discarded and the request is being sent again."
            ),
            "{text}"
        );
        assert!(text.contains("provider retry 2/3 in 1.5s"), "{text}");
        assert_eq!(tone, "warning");
        m.apply_event(&ev(24, "retry_started", serde_json::json!({"attempt":2})));
        m.apply_event(&ev(
            25,
            "text_delta",
            serde_json::json!({"type":"text_delta","request_id":"r2","seq":1,"part_index":0,"text":"fresh"}),
        ));
        assert_eq!(m.streaming[SESSION].text, "fresh");
        assert_eq!(m.streaming[SESSION].reasoning, "");
    }

    #[test]
    fn b4_running_discarded_retry_notice_shows_until_a_new_delta() {
        let mut m = model();
        let ev = |id: i64, kind: &str, data: serde_json::Value| Event {
            id,
            cursor: Some(format!("log_c915bfc9b6d826c4:{id}")),
            seq: None,
            time: 0.0,
            kind: kind.into(),
            session_id: Some(SESSION.into()),
            data,
        };
        m.apply_event(&ev(
            30,
            "retry_scheduled",
            serde_json::json!({"attempt":2,"max_attempts":3,"delay":1.5,"phase":"retry_response","discarded":true,"reason":"broken"}),
        ));
        let (text, tone) =
            crate::timeline::session_outcome(m.selected.as_ref().unwrap(), true).unwrap();
        assert!(
            text.starts_with("The response broke off. It was discarded"),
            "{text}"
        );
        assert_eq!(tone, "warning");
        m.apply_event(&ev(31, "retry_started", serde_json::json!({"attempt":2})));
        let (text, _) =
            crate::timeline::session_outcome(m.selected.as_ref().unwrap(), true).unwrap();
        assert!(
            text.starts_with("The response broke off. It was discarded"),
            "{text}"
        );
        m.apply_event(&ev(
            32,
            "text_delta",
            serde_json::json!({"type":"text_delta","request_id":"r2","seq":1,"part_index":0,"text":"fresh"}),
        ));
        assert_eq!(
            crate::timeline::session_outcome(m.selected.as_ref().unwrap(), true),
            None
        );

        let mut m = model();
        m.apply_event(&ev(
            33,
            "retry_scheduled",
            serde_json::json!({"attempt":2,"max_attempts":3,"delay":1.5,"phase":"retry_response","reason":"overloaded"}),
        ));
        assert_eq!(
            crate::timeline::session_outcome(m.selected.as_ref().unwrap(), true),
            None
        );
        m.apply_event(&ev(34, "retry_started", serde_json::json!({"attempt":2})));
        assert_eq!(
            crate::timeline::session_outcome(m.selected.as_ref().unwrap(), true),
            None
        );
    }

    #[test]
    fn retry_without_discarded_keeps_streamed_state() {
        let mut m = model();
        let ev = |id: i64, kind: &str, data: serde_json::Value| Event {
            id,
            cursor: Some(format!("log_c915bfc9b6d826c4:{id}")),
            seq: None,
            time: 0.0,
            kind: kind.into(),
            session_id: Some(SESSION.into()),
            data,
        };
        for e in [
            ev(
                20,
                "text_delta",
                serde_json::json!({"type":"text_delta","request_id":"r1","seq":1,"part_index":0,"text":"keep"}),
            ),
            ev(
                21,
                "reasoning_delta",
                serde_json::json!({"type":"reasoning_delta","request_id":"r1","seq":2,"part_index":1,"text":"thought"}),
            ),
            ev(
                22,
                "tool_call_started",
                serde_json::json!({"type":"tool_call_started","request_id":"r1","seq":3,"part_index":2,"id":"c1","name":"read"}),
            ),
            ev(
                23,
                "retry_scheduled",
                serde_json::json!({"attempt":2,"max_attempts":3,"delay":1.5,"phase":"retry_response"}),
            ),
        ] {
            assert_eq!(m.apply_event(&e), Applied::Applied);
        }
        assert_eq!(m.streaming[SESSION].text, "keep");
        assert_eq!(m.streaming[SESSION].reasoning, "thought");
        assert!(m.partials.contains_key(SESSION));
    }

    #[test]
    fn running_turns_in_a_snapshot_mark_sessions_busy() {
        let mut snap: Snapshot = serde_json::from_str(SNAPSHOT).unwrap();
        snap.running.push(
            serde_json::from_value(
                serde_json::json!({"id": "trn_9", "session_id": SESSION, "status": "running"}),
            )
            .unwrap(),
        );
        let mut m = Model::new();
        m.apply_snapshot(snap);
        assert_eq!(m.sessions[SESSION].status.as_deref(), Some("busy"));
        assert_eq!(m.running[SESSION], "trn_9");
    }

    fn turn(id: &str, status: &str, started: f64, input: u64) -> TurnSummary {
        serde_json::from_value(serde_json::json!({
            "id": id, "status": status, "started": started,
            "requests": [{"id": format!("req_{id}"), "model": "codex/gpt-5", "usage": {"input": input}}],
        }))
        .unwrap()
    }

    fn message(id: &str, session: &str, seq: i64) -> Message {
        serde_json::from_value(
            serde_json::json!({"id": id, "session_id": session, "seq": seq, "role": "user"}),
        )
        .unwrap()
    }

    fn history(
        session: &str,
        messages: Vec<Message>,
        turns: Vec<TurnSummary>,
    ) -> crate::api::History {
        let mut usage = UsageLedger::default();
        for t in &turns {
            usage.replace(&BTreeMap::new(), &UsageLedger::of_turn(t), 0.0);
        }
        crate::api::History {
            session_id: session.into(),
            messages,
            turns,
            usage,
            ..Default::default()
        }
    }

    fn event(id: i64, kind: &str, session: &str, data: Value) -> Event {
        Event {
            id,
            cursor: Some(format!("log_c915bfc9b6d826c4:{id}")),
            seq: None,
            time: 1.0,
            kind: kind.into(),
            session_id: Some(session.into()),
            data,
        }
    }

    #[test]
    fn a_view_left_behind_is_cached_kept_current_and_restored() {
        let mut m = model();
        m.apply_history(history(SESSION, vec![message("msg_1", SESSION, 1)], vec![]));
        m.select(Some("ses_other"));
        assert_eq!(m.cached.len(), 1);
        assert!(m.selected.as_ref().unwrap().messages.is_empty());
        // Events of the cached session still reach its view.
        let added = event(
            10,
            "message.added",
            SESSION,
            serde_json::json!(
            {"id": "msg_2", "session_id": SESSION, "seq": 2, "role": "assistant"}),
        );
        assert_eq!(m.apply_event(&added), Applied::Applied);
        m.select(Some(SESSION));
        let view = m.selected.as_ref().unwrap();
        assert_eq!(
            view.messages
                .iter()
                .map(|x| x.id.as_str())
                .collect::<Vec<_>>(),
            ["msg_1", "msg_2"]
        );
        assert_eq!(m.cached[0].session_id, "ses_other");
        // Re-selecting the shown session keeps its view.
        m.select(Some(SESSION));
        assert_eq!(m.selected.as_ref().unwrap().messages.len(), 2);
    }

    #[test]
    fn the_cache_is_bounded_and_drops_deleted_sessions() {
        let mut m = model();
        for n in 0..(VIEW_CACHE + 3) {
            m.select(Some(&format!("ses_{n}")));
        }
        assert_eq!(m.cached.len(), VIEW_CACHE);
        m.select(Some(SESSION));
        m.select(None);
        assert_eq!(m.cached[0].session_id, SESSION);
        m.apply_event(&events(LIFECYCLE)[2]); // session.deleted
        assert!(m.cached.iter().all(|v| v.session_id != SESSION));
    }

    #[test]
    fn history_keeps_a_turn_closed_live_over_the_running_copy_it_read() {
        let mut m = model();
        m.apply_history(history(
            SESSION,
            vec![],
            vec![turn("trn_1", "running", 1.0, 10)],
        ));
        // The summary closed live; a slower history fetch still read it running.
        let closed = turn("trn_1", "done", 1.0, 100);
        m.apply_event(&event(
            10,
            "turn.summary",
            SESSION,
            serde_json::json!(
            {"id": "trn_1", "status": "done", "started": 1.0,
             "requests": [{"id": "req_trn_1", "model": "codex/gpt-5", "usage": {"input": 100}}]}),
        ));
        m.apply_history(history(
            SESSION,
            vec![],
            vec![turn("trn_1", "running", 1.0, 10)],
        ));
        let view = m.selected.as_ref().unwrap();
        assert_eq!(view.turns, [closed]);
        assert_eq!(view.usage.total().input, 100);
    }

    #[test]
    fn history_does_not_count_older_held_turns_twice() {
        let mut m = model();
        m.apply_history(history(
            SESSION,
            vec![],
            vec![
                turn("trn_old", "done", 1.0, 5),
                turn("trn_new", "done", 2.0, 7),
            ],
        ));
        // A later fetch covers only the newest page; its ledger counts every turn.
        let mut later = history(SESSION, vec![], vec![turn("trn_new", "done", 2.0, 7)]);
        later.usage = m.selected.as_ref().unwrap().usage.clone();
        m.apply_history(later);
        let view = m.selected.as_ref().unwrap();
        assert_eq!(
            view.turns.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["trn_old", "trn_new"]
        );
        assert_eq!(view.usage.total().input, 12);
    }

    #[test]
    fn history_keeps_older_pages_a_cached_view_already_read() {
        let mut m = model();
        let mut first = history(
            SESSION,
            vec![message("msg_1", SESSION, 1), message("msg_2", SESSION, 2)],
            vec![],
        );
        first.messages_more = false;
        m.apply_history(first);
        let mut newest = history(SESSION, vec![message("msg_2", SESSION, 2)], vec![]);
        newest.messages_more = true;
        m.apply_history(newest);
        let view = m.selected.as_ref().unwrap();
        assert_eq!(view.messages.len(), 2);
        assert!(!view.messages_more);
    }

    #[test]
    fn a_snapshot_keeps_cached_views_of_existing_sessions() {
        let mut m = model();
        m.apply_history(history(SESSION, vec![message("msg_1", SESSION, 1)], vec![]));
        m.selected
            .as_mut()
            .unwrap()
            .scratch
            .push(events(TURN)[0].clone());
        m.select(Some("ses_gone"));
        m.select(None);
        m.apply_snapshot(serde_json::from_str(SNAPSHOT).unwrap());
        assert_eq!(
            m.cached
                .iter()
                .map(|v| v.session_id.as_str())
                .collect::<Vec<_>>(),
            [SESSION]
        );
        // Its live scratch has gaps and is gone; the messages stay.
        assert!(m.cached[0].scratch.is_empty());
        assert_eq!(m.cached[0].messages.len(), 1);
    }

    #[test]
    fn project_delete_removes_its_sessions() {
        let mut m = model();
        let mut e = events(LIFECYCLE)[3].clone();
        e.id = 5;
        e.cursor = None;
        m.apply_event(&e);
        assert!(m.sessions.is_empty());
    }
}
