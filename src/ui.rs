//! View state of the shell: focus, overlays, dialogs, scroll, alerts and the
//! mouse targets. No rendering and no Core calls here.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use ratatui::layout::Rect;

use crate::composer::Composer;
use crate::recorder_view::{
    CapturePhase, CoreInput, FailureInput, Page, ProvisionalInput, RecentRecording, SegmentInput,
    SegmentStatus, SourceInput, SpoolKind, TranscriptInput, ViewInput,
};

/// Where the keyboard is. Exactly one element has focus; overlays record the
/// focus they replaced (`Restore`) and give it back when they close.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Focus {
    ToggleLeft,
    Sidebar,
    /// The project rail, reached with Left from the session list.
    Rail,
    Timeline,
    Waiting,
    Composer,
    Right,
    ToggleRight,
    /// A toast or banner (dismissible with Esc).
    Alert,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tab {
    Sessions,
    Files,
    Git,
}

impl Tab {
    pub fn id(self) -> &'static str {
        match self {
            Tab::Sessions => "sessions",
            Tab::Files => "files",
            Tab::Git => "git",
        }
    }
    pub fn from_id(id: &str) -> Option<Tab> {
        match id {
            "sessions" => Some(Tab::Sessions),
            "files" => Some(Tab::Files),
            "git" => Some(Tab::Git),
            _ => None,
        }
    }
}

/// How much of the agent's activity the timeline shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Detail {
    /// One line per activity group (`3 thoughts, 50 commands, 8 tools, 9 reads`).
    Low,
    /// Finished groups fold to their summary; a live group shows its newest
    /// members as a tree.
    #[default]
    Medium,
    /// Every tool expanded, long output capped to its ends.
    High,
}

impl Detail {
    pub const ALL: [Detail; 3] = [Detail::Low, Detail::Medium, Detail::High];

    pub fn label(self) -> &'static str {
        match self {
            Detail::Low => "low",
            Detail::Medium => "medium",
            Detail::High => "high",
        }
    }

    pub fn from_label(label: &str) -> Option<Detail> {
        Self::ALL.into_iter().find(|d| d.label() == label)
    }

    /// The level `step` places along low, medium, high (wrapping).
    pub fn step(self, step: isize) -> Detail {
        let now = Self::ALL.iter().position(|d| *d == self).unwrap_or(1) as isize;
        Self::ALL[(now + step).rem_euclid(3) as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Session,
    Settings,
    /// The first-run tour (`onboarding.rs`); it covers the window.
    Onboarding,
}

/// Timeline scroll: following the latest item, or pinned `top` lines from the
/// start of the content (so new content below does not move what you read).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scroll {
    pub follow: bool,
    pub top: usize,
}

impl Default for Scroll {
    fn default() -> Self {
        Self {
            follow: true,
            top: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceKind {
    All,
    Kernels,
    Shells,
    Browser,
    Subagents,
}

/// What an overlay replaced: the focus and the scroll positions it must give back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Restore {
    pub focus: Focus,
    pub scroll: Scroll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteMode {
    Commands,
    ProviderLogin,
    ProviderLogout,
    Sessions,
    Projects,
    Models,
    /// A model for an agent's list in Settings (`AppUi::pool_pick` says which).
    PoolModels,
    /// A model for one agent in the first-run tour (`AppUi::onboarding_pick` says which).
    OnboardingModels,
    /// An agent's per-model effort in Settings or the first-run tour (`AppUi::effort_pick` says which).
    AgentEfforts,
    Agents,
    Efforts,
    Export,
    /// Where `/learn` puts the skills: this project or every project.
    LearnScope,
    Turns,
    /// The messages behind one rail dot (`AppUi::rail_group` holds their block indexes).
    TurnGroup,
    /// Earlier prompts of this project (`ctrl+r`): choosing one fills the composer.
    History,
    /// Actions on the focused sidebar row (the manifest's `row_menu` placement).
    RowMenu,
    /// The focused group's menu behind the strip's glyph (plan 45).
    GroupMenu,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteKind {
    Command(String),
    Provider(String, bool),
    Session(String),
    Project(String),
    Model {
        reference: String,
        favorite: bool,
    },
    PoolModel(String),
    /// A model chosen in the tour; `None` is "use the session's model".
    OnboardingModel(Option<String>),
    /// An agent's effort for one model; `None` is the effective default and clears the override.
    AgentEffort {
        agent: String,
        model: String,
        level: Option<String>,
    },
    Agent(String),
    Effort(String),
    /// (format, scope): `markdown|json`, `session|tree`.
    Export(String, String),
    /// `project` or `global`, for the pending `/learn` source.
    Learn(String),
    /// A timeline block to jump to (turn, notice or diagnostic).
    Block(usize),
    /// A message behind a rail dot: jump to it and leave the live tail.
    RailJump(usize),
    /// An earlier prompt, in full.
    History(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteItem {
    pub kind: PaletteKind,
    pub label: String,
    /// Key hint (commands) or meta (sessions, projects).
    pub hint: String,
    pub category: String,
    /// `Some` when disabled: shown beside the label, never hidden.
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    pub mode: PaletteMode,
    pub query: Composer,
    pub selected: usize,
    pub top: usize,
    pub model_info: bool,
}

/// One tool, skill or server in the context entries modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextEntry {
    pub name: String,
    /// Scope, state, tool count or other short facts shown after the name.
    pub meta: Vec<String>,
    pub description: String,
    /// What opening it shows; `None` until Core has answered.
    pub full: Option<String>,
    pub markdown: bool,
    /// `skill` or `mcp`: where to ask Core for the full text.
    pub fetch: Option<&'static str>,
    /// This entry is a skill, so its SKILL.md can be shown in the file manager.
    pub skill: bool,
}

/// What this client's capture controller is doing, for the recorder UI.
///
/// Built from the driver's snapshot; tokens never reach this struct.
#[derive(Debug, Clone, PartialEq)]
pub struct RecorderOwner {
    pub phase: CapturePhase,
    pub recording_id: Option<String>,
    /// End of the audio delivered by the capture source.
    pub captured_samples: u64,
    /// Captured and spooled but not yet acknowledged by Core.
    pub pending_samples: u64,
    pub spool: SpoolKind,
    /// The durable spool holds audio this client can still upload.
    pub recoverable: bool,
    pub reason: Option<String>,
    /// Smoothed RMS while recording, 0..=1.
    pub level: f64,
    /// The microphone is open (the lease was granted).
    pub capture_open: bool,
}

impl RecorderOwner {
    pub fn active(&self) -> bool {
        matches!(
            self.phase,
            CapturePhase::Starting | CapturePhase::Recording | CapturePhase::Stopping
        )
    }
}

/// The recording title being edited inline on the recordings list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecorderRename {
    pub id: String,
    pub title: String,
}

/// One recorder dialog, drawn inside the recorder modal. Button 0 comes first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecorderDialog {
    /// `app.quit` while this client records. 0 = Stop and exit, 1 = Keep recording.
    Quit { button: usize },
    /// Deleting a recording from the Recent page. 0 = Delete, 1 = Cancel.
    Delete { id: String, button: usize },
}

/// The durable transcript kept for the open recording: the greatest revision
/// per segment, one provisional tail, bounded to the shared 5,000-segment cap.
#[derive(Debug, Clone, Default)]
pub struct RecorderTranscript {
    pub recording_id: Option<String>,
    pub generation: Option<u64>,
    pub segments: BTreeMap<u32, SegmentInput>,
    pub provisional: Option<ProvisionalInput>,
    /// Older durable text was dropped by the cap.
    pub dropped: bool,
}

impl RecorderTranscript {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn replace_page(&mut self, page: &TranscriptInput) {
        if page.recording_id.is_some() {
            self.recording_id = page.recording_id.clone();
        }
        if page.generation.is_some() {
            self.generation = page.generation;
        }
        for segment in &page.segments {
            self.apply(segment);
        }
        // A paged read is authoritative for the live tail after a reconnect.
        self.provisional = page.provisional.clone();
        if page.dropped > 0 {
            self.dropped = true;
        }
    }

    pub fn apply_event(
        &mut self,
        recording_id: Option<&str>,
        generation: Option<u64>,
        segment: &SegmentInput,
    ) {
        if self
            .recording_id
            .as_deref()
            .zip(recording_id)
            .is_some_and(|(current, next)| current != next)
        {
            return;
        }
        if self
            .generation
            .zip(generation)
            .is_some_and(|(current, next)| current != next)
        {
            return;
        }
        self.apply(segment);
    }

    pub fn apply(&mut self, segment: &SegmentInput) {
        if segment.status == SegmentStatus::Provisional {
            if self.provisional.as_ref().is_some_and(|tail| {
                tail.segment_id == segment.segment_id && tail.revision >= segment.revision
            }) || self
                .segments
                .get(&segment.segment_id)
                .is_some_and(|durable| durable.revision >= segment.revision)
                || self
                    .segments
                    .keys()
                    .next_back()
                    .is_some_and(|last| segment.segment_id < *last)
            {
                return;
            }
            self.provisional = Some(ProvisionalInput {
                segment_id: segment.segment_id,
                revision: segment.revision,
                start: segment.start,
                text: segment.text.clone().unwrap_or_default(),
            });
            return;
        }
        if self
            .segments
            .get(&segment.segment_id)
            .is_some_and(|current| current.revision >= segment.revision)
        {
            return;
        }
        self.segments.insert(segment.segment_id, segment.clone());
        if self
            .provisional
            .as_ref()
            .is_some_and(|tail| tail.segment_id <= segment.segment_id)
        {
            self.provisional = None;
        }
        while self.segments.len() > crate::recorder_view::MAX_TRANSCRIPT_SEGMENTS {
            let Some(oldest) = self.segments.keys().next().copied() else {
                break;
            };
            self.segments.remove(&oldest);
            self.dropped = true;
        }
    }

    pub fn page(&self) -> TranscriptInput {
        TranscriptInput {
            recording_id: self.recording_id.clone(),
            generation: self.generation,
            segments: self.segments.values().cloned().collect(),
            provisional: self.provisional.clone(),
            dropped: u64::from(self.dropped),
        }
    }
}

/// One recording's open detail page. `position_samples` is the playhead; the
/// player drives it next, and for now seeking moves it directly.
#[derive(Debug, Clone, PartialEq)]
pub struct RecorderDetail {
    pub id: String,
    pub title: String,
    pub sample_rate: u64,
    pub samples: u64,
    pub peaks: Vec<f32>,
    pub peaks_loaded: bool,
    pub transcript_loaded: bool,
    pub position_samples: u64,
    /// The WAV fetch is still in flight.
    pub audio_loading: bool,
    /// A one-off line under the controls ("Playback coming soon").
    pub notice: Option<String>,
    /// Why the audio cannot play (the request failed or there is no device).
    pub audio_error: Option<String>,
    /// Transcript top while the wheel has suspended auto-follow.
    pub scroll_top: usize,
    /// When that suspension ends.
    pub scroll_hold_until: Option<Instant>,
}

impl RecorderDetail {
    fn input(
        &self,
        player: &crate::recorder_player::RecorderPlayer,
    ) -> crate::recorder_view::DetailInput {
        crate::recorder_view::DetailInput {
            title: self.title.clone(),
            sample_rate: Some(self.sample_rate),
            samples: self.samples,
            position_samples: self.position_samples,
            peaks: self.peaks.clone(),
            playing: player.is_playing(),
            loaded: player.loaded(),
            audio_error: self.audio_error.clone().or_else(|| player.error()),
            audio_loading: self.audio_loading,
        }
    }

    pub fn seek(&mut self, sample: u64) {
        self.position_samples = if self.samples > 0 {
            sample.min(self.samples)
        } else {
            sample
        };
    }
}

/// The recorder's client-side state. Capture, persistence and transcription
/// stay independent axes; the pure view-model combines them for drawing.
#[derive(Debug, Clone)]
pub struct RecorderUi {
    pub page: Page,
    /// The focused action or Recent row id (`recorder.stop`, `recent.0`).
    pub focus: String,
    /// Rows scrolled back from the bottom, per recording id. Zero follows live.
    pub scroll_back: HashMap<String, usize>,
    /// Recordings whose interrupted pill has been seen in the modal.
    pub seen_interrupted: HashSet<String>,
    pub owner: Option<RecorderOwner>,
    pub core: Option<CoreInput>,
    /// The recording the modal shows and the last id this client knew.
    pub current_id: Option<String>,
    pub transcript: RecorderTranscript,
    pub recent: Vec<RecentRecording>,
    /// The detail page's playback, shared with the app clock.
    pub player: crate::recorder_player::RecorderPlayer,
    /// The transcript top the playhead would use, and the visible segment
    /// count, from the last draw; the wheel clamps against them.
    pub detail_auto_top: Cell<usize>,
    pub detail_viewport: Cell<usize>,
    /// A left-button drag is scrubbing the detail waveform.
    pub wave_drag: bool,
    /// The recording whose detail page is open.
    pub detail: Option<RecorderDetail>,
    pub recent_limit: usize,
    pub failure: Option<FailureInput>,
    pub source: SourceInput,
    /// Spool recording ids this client can recover.
    pub recoverable: Vec<String>,
    pub dialog: Option<RecorderDialog>,
    /// The recording whose row menu is open, and its selected item.
    pub menu: Option<String>,
    pub menu_index: usize,
    /// Inline rename of one row; Enter sends it, Esc cancels.
    pub rename: Option<RecorderRename>,
    /// A quit is waiting for the stop drain, then exits (plan 54 §2.6).
    pub pending_quit: Option<Instant>,
    /// One idempotency key per Start press; retries reuse it.
    pub start_key: Option<String>,
    /// An earlier create intent still needs recovery, or Core needs a restart.
    pub startup_block: Option<String>,
    /// Create intents still on disk after the last startup recovery pass.
    pub pending_starts: usize,
}

impl Default for RecorderUi {
    fn default() -> Self {
        Self {
            page: Page::Recorder,
            focus: "recorder.start".into(),
            scroll_back: HashMap::new(),
            seen_interrupted: HashSet::new(),
            owner: None,
            core: None,
            current_id: None,
            transcript: RecorderTranscript::default(),
            recent: Vec::new(),
            player: crate::recorder_player::RecorderPlayer::default(),
            detail_auto_top: Cell::new(0),
            detail_viewport: Cell::new(0),
            wave_drag: false,
            detail: None,
            recent_limit: 50,
            failure: None,
            source: SourceInput::default(),
            recoverable: Vec::new(),
            dialog: None,
            menu: None,
            menu_index: 0,
            rename: None,
            pending_quit: None,
            start_key: None,
            startup_block: None,
            pending_starts: 0,
        }
    }
}

impl RecorderUi {
    /// The recording currently shown, preferring this client's own capture.
    pub fn shown_id(&self) -> Option<String> {
        self.owner
            .as_ref()
            .and_then(|owner| owner.recording_id.clone())
            .or_else(|| self.core.as_ref().map(|core| core.id.clone()))
            .or_else(|| self.current_id.clone())
    }

    fn owner_input(&self) -> Option<crate::recorder_view::OwnerInput> {
        self.owner
            .as_ref()
            .map(|owner| crate::recorder_view::OwnerInput {
                phase: owner.phase,
                recording_id: owner.recording_id.clone(),
                captured_samples: owner.captured_samples,
                pending_samples: owner.pending_samples,
                spool: owner.spool,
                recoverable: owner.recoverable,
                reason: owner.reason.clone(),
                level: owner.level,
            })
    }

    /// The header only needs the capture axes; the transcript and Recent rows
    /// are not built for it.
    pub fn header_input(
        &self,
        width: crate::recorder_view::Width,
    ) -> crate::recorder_view::RecorderViewInput {
        let id = self.shown_id();
        let follow = self
            .scroll_back
            .get(id.as_deref().unwrap_or_default())
            .copied()
            .unwrap_or(0)
            == 0;
        crate::recorder_view::RecorderViewInput {
            owner: self.owner_input(),
            core: self.core.clone(),
            transcript: None,
            failure: self.failure.clone(),
            recent: None,
            source: Some(self.source.clone()),
            detail: None,
            view: ViewInput {
                modal_open: true,
                page: Page::Recorder,
                transcript_follow: follow,
                seen_interrupted: id
                    .as_deref()
                    .is_some_and(|id| self.seen_interrupted.contains(id)),
            },
            width,
        }
    }

    pub fn view_input(
        &self,
        width: crate::recorder_view::Width,
    ) -> crate::recorder_view::RecorderViewInput {
        let id = self.shown_id();
        let follow = self
            .scroll_back
            .get(id.as_deref().unwrap_or_default())
            .copied()
            .unwrap_or(0)
            == 0;
        crate::recorder_view::RecorderViewInput {
            owner: self.owner_input(),
            core: self.core.clone(),
            transcript: Some(self.transcript.page()),
            failure: self.failure.clone(),
            recent: Some(crate::recorder_view::RecentInput {
                recordings: self.recent.clone(),
                limit: self.recent_limit,
            }),
            source: Some(self.source.clone()),
            detail: self
                .detail
                .as_ref()
                .map(|detail| detail.input(&self.player)),
            view: ViewInput {
                modal_open: true,
                page: self.page,
                transcript_follow: follow,
                seen_interrupted: id
                    .as_deref()
                    .is_some_and(|id| self.seen_interrupted.contains(id)),
            },
            width,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayKind {
    Inspector(crate::inspector::Inspector),
    Palette(Palette),
    /// The recorder modal. Its page, focus and scroll live in `RecorderUi`.
    Recorder,
    LearnChecklist(LearnChecklist),
    Notifications {
        selected: usize,
    },
    Help {
        top: usize,
    },
    ContextMeter,
    ContextDetail {
        title: String,
        text: String,
        top: usize,
    },
    /// A finished subagent notice: its facts, the exact model text, and a way
    /// to open the child session. Enter opens it; Esc closes.
    SubagentDone {
        session_id: String,
        agent: String,
        title: String,
        model: String,
        duration: String,
        state: String,
        text: String,
        top: usize,
    },
    /// A system prompt or instruction file, rendered as Markdown.
    ContextDoc {
        title: String,
        text: String,
        top: usize,
    },
    /// The tools, skills or servers of the starting context: each with its
    /// description, and its full definition under the row when opened.
    ContextEntries {
        title: String,
        entries: Vec<ContextEntry>,
        cursor: usize,
        open: Option<usize>,
        /// Rows scrolled inside the open entry.
        top: usize,
    },
    /// The full-size view of an attachment preview, over the scrim.
    ImagePreview {
        name: String,
        data_url: String,
    },
    /// Drawing on a composer image.
    Annotate(Box<crate::annotate::Annotation>),
    /// Usage of every connected provider (`/usage`, ctrl+u); `r` reads it again.
    Usage {
        rows: Vec<crate::usage::Row>,
        top: usize,
    },
    /// Live kernels and background shells of the viewed session tree, as an
    /// entry list like the context entries.
    Resources {
        /// Rows scrolled inside the open entry.
        top: usize,
        kind: ResourceKind,
        /// The selected entry: kernels first, then shells; `s` stops a running shell.
        selected: usize,
        /// The entry whose details are open under it.
        open: Option<usize>,
        /// The location-line chip it opens above; None centres the overlay.
        anchor: Option<Rect>,
    },
    /// Automations of this project (or all projects), as an entry list (plan 56).
    Automations {
        /// All projects (`a` switches); otherwise this project and the global ones that run in it.
        all: bool,
        selected: usize,
        /// The entry whose details and recent checks are open under it.
        open: Option<usize>,
        /// Rows scrolled inside the open entry.
        top: usize,
    },
    /// Pending and failed scheduled messages of every project (`scheduled.open`).
    Scheduled {
        selected: usize,
        /// The first row drawn.
        top: usize,
    },
    /// The full text of one alert (a toast or a past notification), wrapped
    /// and scrollable (DESIGN_PLAN.md D15). `back` is the notifications row
    /// it was opened from; Esc returns there.
    AlertDetail {
        id: u64,
        top: usize,
        back: Option<usize>,
    },
    /// Every project in its saved order, with active sessions and an archived
    /// toggle per project. Inactive projects sit in their own group.
    Projects(ProjectsOverview),
    /// The compact linked-worktree details: full path, branch and the main
    /// checkout, each copyable.
    WorktreeInfo(WorktreeInfo),
}

/// What the worktree modal shows. It is copied when the modal opens so the
/// values cannot change under the pointer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorktreeInfo {
    pub path: String,
    pub branch: String,
    pub main: String,
    /// False when the session is in the repository's main checkout.
    pub linked: bool,
    /// First body row shown while the modal scrolls.
    pub top: usize,
}

/// Schedule mode of the new-session composer (`schedule.open`): the strip above
/// the composer, separate from the draft it sends (plan 83).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleCompose {
    /// The project the scheduled session will belong to; strip-local, so
    /// changing it never switches the open project.
    pub project: String,
    pub preset: SchedulePreset,
    /// The typed `YYYY-MM-DD HH:MM` or `HH:MM` when `preset` is Custom.
    pub custom: Composer,
    /// Which strip field owns ←/→ (and whether Custom owns typing).
    pub field: ScheduleField,
    /// True while the strip, rather than the composer, owns the keys.
    pub focused: bool,
    /// A submit error, shown in the strip.
    pub error: Option<String>,
    /// Wall-clock seconds when schedule mode opened; presets resolve from it.
    pub now: u64,
}

impl Default for ScheduleCompose {
    fn default() -> Self {
        Self {
            project: String::new(),
            preset: SchedulePreset::In1Hour,
            custom: Composer::new(),
            field: ScheduleField::Project,
            focused: false,
            error: None,
            now: 0,
        }
    }
}

/// The strip's fields, in the order Tab walks them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleField {
    Project,
    SendAt,
    Custom,
}

/// The send-time choices, in the order the strip cycles them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulePreset {
    In1Hour,
    In2Hours,
    Tomorrow9,
    /// Deliver 60 s after the selected model's provider resets (plan 83).
    UsageReset,
    Custom,
}

/// Selection and expansion of the projects overview.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProjectsOverview {
    /// Index into `App::overview_rows`.
    pub cursor: usize,
    pub top: usize,
    /// Projects whose archived sessions are expanded.
    pub archived: std::collections::HashSet<String>,
}

/// A rail drag in progress: its source and current insertion target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RailDrag {
    pub from: usize,
    pub to: usize,
    pub start_row: u16,
    pub active: bool,
    pub cancelled: bool,
}

/// One candidate returned by `/api/skill/preview`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearnSkill {
    pub name: String,
    pub description: String,
    pub installed: bool,
}

/// Selection state for the second `/learn` modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearnChecklist {
    pub fetch_id: String,
    pub source: String,
    pub scope: String,
    pub project: String,
    /// The session `/learn` ran in, if any; carried to the install notice.
    pub session: Option<String>,
    pub skills: Vec<LearnSkill>,
    pub selected: Vec<bool>,
    pub cursor: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overlay {
    pub kind: OverlayKind,
    pub restore: Restore,
}

/// The anchored Turn details popover; `anchor` is the footer's rect and
/// `rect` the popover's last drawn rect, for leave and outside-click checks.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnDetailsPopover {
    pub session_id: String,
    pub block_key: String,
    pub text: String,
    pub anchor: Rect,
    pub rect: Rect,
}

/// The built-in editor over the open file (K10): the text being edited and the revision it was read at.
#[derive(Debug)]
pub struct FileEdit {
    pub buf: crate::code_editor::CodeBuffer,
    /// The `revision` the last read or save returned; a write is refused if the file moved on.
    pub revision: String,
    /// The text at that revision, to tell whether the buffer is dirty.
    pub saved: String,
    pub top: usize,
    pub saving: bool,
    /// A reload was asked: the next read of the file replaces the buffer.
    pub reloading: bool,
    /// The file changed on disk under unsaved text, or a save was refused.
    pub stale: bool,
    /// A left-button drag that began in the text is selecting.
    pub dragging: bool,
}

impl FileEdit {
    pub fn dirty(&self) -> bool {
        self.buf.text() != self.saved
    }
}

/// Settings › Manager Memory or Soul.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagerTextKind {
    Memory,
    Soul,
}

impl ManagerTextKind {
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "memory" => Some(Self::Memory),
            "soul" => Some(Self::Soul),
            _ => None,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::Soul => "soul",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Memory => "Memory",
            Self::Soul => "Soul",
        }
    }

    pub fn row_id(self) -> &'static str {
        match self {
            Self::Memory => "manager.memory",
            Self::Soul => "manager.soul",
        }
    }

    pub fn applies_text(self, applies: &str) -> &'static str {
        match applies {
            "next_voice_call" => "Applies from the next voice call",
            "next_episode" => "Applies from the next episode",
            _ => match self {
                Self::Memory => "Applies from the next episode",
                Self::Soul => "Applies from the next voice call",
            },
        }
    }
}

/// The Memory/Soul editor over Settings (a full sub-page with a CodeBuffer).
#[derive(Debug)]
pub struct ManagerEdit {
    pub kind: ManagerTextKind,
    pub buf: crate::code_editor::CodeBuffer,
    pub saved: String,
    pub revision: String,
    pub limit: usize,
    pub applies: String,
    pub saving: bool,
}

impl ManagerEdit {
    pub fn dirty(&self) -> bool {
        self.buf.text() != self.saved
    }
}

/// A deferred action that a confirm dialog performs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Confirmed {
    ForceGitDelete {
        project: String,
        worktree: Option<String>,
        value: String,
        confirmed_live: Vec<String>,
    },
    ProjectGitAction {
        project: String,
        worktree: Option<String>,
        action: String,
        value: String,
        paths: Vec<String>,
        confirmed_live: Vec<String>,
    },
    DeleteFile {
        project: String,
        session: Option<String>,
        path: String,
    },
    CloseTerminal(String),
    /// Send a paste the terminal guard asked about.
    PasteTerminal {
        id: String,
        text: String,
    },
    /// Delete an automation's file and its history (plan 56).
    DeleteAutomation {
        id: String,
    },
    /// Cancel a pending scheduled send.
    CancelScheduledSend {
        id: String,
    },
    /// Delete a kernel from its details.
    DeleteKernel(String),
    /// Remove an MCP server: (project, name).
    RemoveMcp(Option<String>, String),
    /// Closing a file tab with unsaved text: Save, Discard or Cancel.
    CloseDirty {
        group: crate::groups::GroupId,
        tab: crate::groups::Tab,
    },
    /// Closing a group that holds unsaved files: Save all, Discard all or Cancel.
    CloseDirtyGroup {
        group: crate::groups::GroupId,
    },
    AttachTerminalEvidence {
        draft: String,
        payload: String,
        offset: usize,
    },
    ResumeArchived {
        session: String,
        mode: Option<String>,
    },
    Unarchive(String),
    /// Fork a new session from a user message; the key is kept for every retry.
    ForkMessage {
        session: String,
        message_id: String,
        preview: String,
        key: crate::api::RequestId,
    },
    /// Read the file again and drop the unsaved text.
    ReloadEdit,
    /// Settings › Manager editor: discard unsaved text and close.
    DiscardManagerEdit,
    /// Settings › Manager save raced a 409; reload or overwrite with the new revision.
    ManagerTextConflict {
        kind: ManagerTextKind,
        text: String,
        revision: String,
    },
    /// A model or agent switch that would make the next request start cold (K9).
    /// Exactly one of `model` and `agent` is set.
    Switch {
        session: String,
        model: Option<String>,
        agent: Option<String>,
        revision: i64,
    },
    DeleteSession(String),
    /// Remove one pending input for good, rather than editing it back into the composer.
    RemoveInput {
        session: String,
        id: String,
    },
    RemoveProject(String),
    /// Sign out of a provider whose models are listed for subagents.
    Disconnect(String),
    DownloadStt,
    /// Download Nexus Chromium (Settings › Browser).
    DownloadBrowser,
    /// Delete the Nexus browser profile (Settings › Browser).
    ClearBrowser,
    DownloadVoice(crate::actions::VoiceTarget),
    RemoveVoice {
        target: crate::actions::VoiceTarget,
        repo: String,
    },
    /// Replace Core with the code on disk, interrupting the running turns.
    RestartCore,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dialog {
    pub title: String,
    pub body: Vec<String>,
    pub cancel: String,
    pub confirm: String,
    pub danger: bool,
    pub action: Confirmed,
    /// 0 = cancel (the safe choice is first and focused), 1 = confirm.
    pub button: usize,
    pub restore: Restore,
    /// The action was sent and its answer is pending: both buttons stay disabled.
    pub busy: bool,
    /// Why the action failed; the dialog stays open so it can be retried or cancelled.
    pub error: Option<String>,
    /// Identifies this dialog's in-flight action, so a late answer cannot touch a newer dialog.
    pub token: u64,
}

impl Dialog {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        title: impl Into<String>,
        body: Vec<String>,
        cancel: impl Into<String>,
        confirm: impl Into<String>,
        danger: bool,
        action: Confirmed,
        button: usize,
        restore: Restore,
    ) -> Self {
        Self {
            title: title.into(),
            body,
            cancel: cancel.into(),
            confirm: confirm.into(),
            danger,
            action,
            button,
            restore,
            busy: false,
            error: None,
            token: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditTarget {
    ProjectGitValue {
        project: String,
        worktree: Option<String>,
        action: String,
    },
    FilePath {
        project: String,
        session: Option<String>,
        action: String,
        path: String,
    },
    RenameTerminal {
        id: String,
    },
    RenameSession {
        id: String,
        revision: i64,
    },
    /// Move the session to an existing directory (applied at a safe boundary).
    ChangeDirectory {
        id: String,
    },
    /// Add a project by directory path.
    AddProject,
    /// A provider's API key (masked while typed).
    ProviderKey {
        id: String,
    },
    /// The address of a remote MCP server to add (Settings › MCP).
    McpAddress {
        project: Option<String>,
    },
    /// One header's value for an MCP server, typed as `Name: value` (masked while typed).
    McpHeader {
        project: Option<String>,
        name: String,
    },
    /// `[context] title_models`, comma separated; empty clears the list.
    TitleModels {
        revision: String,
    },
    /// `[wake] acknowledgements`, comma separated; empty turns the reply off.
    WakeAcknowledgements {
        revision: String,
    },
    BrowserSetting {
        revision: String,
        path: String,
    },
    /// `[manager] model`, one `provider/model` ref.
    ManagerModel {
        revision: String,
    },
    /// `[manager] duplex_url`, the Nexus Full Duplex WebSocket URL.
    ManagerDuplexUrl {
        revision: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    /// What the inline field edits ("rename", "directory").
    pub label: String,
    pub target: EditTarget,
    pub buf: Composer,
    pub restore: Restore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub id: u64,
    pub level: Level,
    pub text: String,
    pub born: Instant,
    /// Repeats of the same notice (shown as `×N`).
    pub count: u32,
    /// Carries an action or reports a blocked state: stays until handled or dismissed.
    pub sticky: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub id: u64,
    pub level: Level,
    pub text: String,
    pub session: Option<String>,
    pub read: bool,
    pub count: u32,
    pub last: Option<Instant>,
}

/// Toasts drawn at once; the rest wait behind `+N more`.
pub const SHOWN: usize = 3;
/// Toasts kept in all, drawn or queued.
const QUEUE: usize = 9;

/// A toast's title and body from its full text: the first line is the title
/// and the rest the body; a single line splits at its first `: ` when that
/// comes early (`Export failed: disk full`).
pub fn split_title(text: &str) -> (String, String) {
    if let Some((head, rest)) = text.split_once('\n') {
        return (head.trim().to_owned(), rest.trim().to_owned());
    }
    match text.split_once(": ") {
        Some((head, rest)) if head.chars().count() <= 32 && !rest.is_empty() => {
            (head.to_owned(), rest.to_owned())
        }
        _ => (text.to_owned(), String::new()),
    }
}

/// An identical notice within this many seconds refreshes the earlier one.
const DEDUP_SECS: u64 = 10;

fn normalize(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Toasts expire; every one is also kept as a notice (the notifications drawer).
#[derive(Debug, Default, Clone)]
pub struct Alerts {
    pub toasts: Vec<Toast>,
    pub history: Vec<Notice>,
    next: u64,
}

impl Alerts {
    pub fn push(&mut self, level: Level, text: impl Into<String>, now: Instant) {
        self.push_for(level, text, None, now)
    }

    /// A notice that blocks something or carries an action: no timed expiry.
    pub fn push_sticky(&mut self, level: Level, text: impl Into<String>, now: Instant) {
        self.push_with(level, text, None, now, true)
    }

    pub fn push_for(
        &mut self,
        level: Level,
        text: impl Into<String>,
        session: Option<String>,
        now: Instant,
    ) {
        self.push_with(level, text, session, now, false)
    }

    fn push_with(
        &mut self,
        level: Level,
        text: impl Into<String>,
        session: Option<String>,
        now: Instant,
        sticky: bool,
    ) {
        let text = text.into();
        let norm = normalize(&text);
        let found = self.history.iter().position(|n| {
            n.level == level
                && n.session == session
                && normalize(&n.text) == norm
                && (self.toasts.iter().any(|t| t.id == n.id)
                    || n.last
                        .is_some_and(|l| now.duration_since(l).as_secs() < DEDUP_SECS))
        });
        if let Some(h) = found {
            let mut n = self.history.remove(h);
            n.count += 1;
            n.read = false;
            n.last = Some(now);
            if let Some(t) = self.toasts.iter_mut().find(|t| t.id == n.id) {
                t.count = n.count;
                t.born = now;
                t.sticky |= sticky;
            }
            self.history.insert(0, n);
            return;
        }
        self.next += 1;
        let id = self.next;
        self.history.insert(
            0,
            Notice {
                id,
                level,
                text: text.clone(),
                session,
                read: false,
                count: 1,
                last: Some(now),
            },
        );
        self.history.truncate(100);
        self.toasts.push(Toast {
            id,
            level,
            text,
            born: now,
            count: 1,
            sticky,
        });
        // Three are drawn, the rest queue behind `+N more`; the oldest goes
        // past `QUEUE` (it stays in the history).
        while self.toasts.len() > QUEUE {
            self.toasts.remove(0);
        }
    }

    pub fn lifetime(level: Level) -> Duration {
        if level == Level::Error {
            Duration::from_secs(8)
        } else {
            Duration::from_secs(4)
        }
    }

    /// Drop expired toasts, except the one the pointer or focus holds.
    pub fn expire(&mut self, now: Instant, held: Option<u64>) {
        // A queued toast starts its lifetime when it is first drawn.
        for t in self.toasts.iter_mut().skip(SHOWN) {
            t.born = now;
        }
        self.toasts.retain(|t| {
            t.sticky || held == Some(t.id) || now.duration_since(t.born) < Self::lifetime(t.level)
        });
    }

    /// The full text and level of the alert `id`, toast or history entry.
    pub fn full(&self, id: u64) -> Option<(Level, &str)> {
        self.history
            .iter()
            .find(|n| n.id == id)
            .map(|n| (n.level, n.text.as_str()))
            .or_else(|| {
                self.toasts
                    .iter()
                    .find(|t| t.id == id)
                    .map(|t| (t.level, t.text.as_str()))
            })
    }

    pub fn dismiss(&mut self, id: u64) {
        self.toasts.retain(|t| t.id != id);
    }

    pub fn unread(&self) -> usize {
        self.history.iter().filter(|n| !n.read).count()
    }

    pub fn mark_all_read(&mut self) {
        self.history.iter_mut().for_each(|n| n.read = true);
    }
}

/// A banner derived from state each frame; stays until its condition clears.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BannerItem {
    pub level: Level,
    pub loading: bool,
    pub text: String,
    /// (key hint, label, command id)
    pub action: Option<(String, String, String)>,
    /// Index into `AppState::banners` when the user can hide it.
    pub hide: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitButton {
    Allow,
    AllowSession,
    Deny,
    DenyNote,
    Next,
    Submit,
}

/// Actions exposed on pending input rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PendingAction {
    Edit,
    Steer,
    Up,
    Down,
    Remove,
}

/// One copyable value in the worktree modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorktreeCopy {
    Path,
    Branch,
    Main,
}

/// What a click in the tour can mean.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnboardingTarget {
    Skip,
    Back,
    Next,
    Row(usize),
    /// The effort line under a model row in the first-run tour.
    Effort(usize),
    Retry,
}

/// The Manager control's right-click menu items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagerMenuItem {
    WakeWord,
    Mute,
    ReopenCard,
    OpenSession,
    AllSessions,
}

/// Everything the mouse can hit. Registered by the renderer as it draws.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Command(String),
    ToggleLeft,
    ToggleRight,
    Title,
    /// A tab in a group's strip, by group and position; its close control;
    /// the strip's `+` (new session) and `⋯` (group menu); the body (click to
    /// focus); a divider between groups (index into the last drawn dividers);
    /// the marker that other groups are hidden.
    GroupTab(crate::groups::GroupId, usize),
    GroupTabClose(crate::groups::GroupId, usize),
    GroupNew(crate::groups::GroupId),
    GroupMenu(crate::groups::GroupId),
    GroupBody(crate::groups::GroupId),
    /// The composer of a session an unfocused group shows: focus that group and its composer.
    PeerComposer(crate::groups::GroupId),
    GroupDivider(usize),
    /// The archive control on a hovered sidebar session row.
    ArchiveSession(String),
    SessionRowMenu(usize),
    /// The Files sidebar's empty area below the rows (right-click: Open location, New file, New folder).
    FilesBlank,
    /// The `×` on a hovered project row: remove it (after confirming).
    RemoveProject(String),
    /// The heading row's compact back control: return to the viewed session's root.
    SessionRootBack,
    Notifications,
    /// The header's Manager control (idle: the word or static wake wave).
    ManagerSession,
    /// One item of the Manager control's right-click menu.
    ManagerMenuItem(ManagerMenuItem),
    /// A recorder action-row button, by command id.
    RecorderButton(String),
    /// One row of the Recent recordings page.
    RecorderRecent(usize),
    /// A row's `⋯` menu control.
    RecorderRowMenu(usize),
    /// A row's `✕` delete control.
    RecorderRowDelete(usize),
    /// One item of the recording row menu.
    RecorderMenuItem(usize),
    /// A button of the recorder's own confirm dialog.
    RecorderDialogButton(usize),
    /// The transcript's `Jump to live` chip.
    RecorderJumpLive,
    /// The detail page's back arrow.
    RecorderDetailBack,
    /// The detail page's play/pause control (a placeholder until audio lands).
    RecorderDetailPlay,
    /// One waveform column of the detail page, by index.
    RecorderDetailWave(u16),
    /// One transcript block of the detail page, by index.
    RecorderDetailSegment(usize),
    /// The detail transcript viewport; the wheel scrolls it.
    RecorderDetailTranscript,
    Tab(Tab),
    SettingsEntry,
    UsageRefresh,
    /// The rail's Automations button.
    RailAutomations,
    /// The rail's Scheduled button.
    RailScheduled,
    /// The rail's Recorder button, directly above Usage.
    RailRecorder,
    /// The rail's Usage button.
    RailUsage,
    /// A rail chevron: one page of projects up (-1) or down (+1).
    RailPage(i8),
    /// A provider's usage page, opened in the browser.
    OpenUrl(String),
    SideRow(usize),
    /// A row of the sidebar's Subagents section (or its parent row): opens that session.
    SubagentRow(String),
    /// The left sidebar's inner edge: drag to resize.
    SidebarEdge,
    /// Rail search (opens the session switcher).
    RailSearch,
    SidebarFilter,
    ArchivedFilter,
    /// A row of the context entries modal.
    ContextEntry(usize),
    /// An inspector row (by record id) and a session-tree entry (by session id).
    InspectorRow(String),
    InspectorSession(String),
    /// A project on the rail, by its place in creation order.
    RailProject(usize),
    SessionScope,
    NewSession,
    /// The add-project control on the rail.
    AddProject,
    RightContext,
    /// The right sidebar's Inspector tab, and one of its step rows (by lane id).
    RightInspector,
    RightStep(String),
    Timeline,
    ContextSection(String),
    /// One switch row in the starting-context inventory.
    ContextToggle(usize),
    /// The list modal's detail pane; the wheel scrolls it.
    ContextDetailPane,
    /// The `Open location` control on a skill's detail name row: reveal SKILL.md.
    ContextOpenLocation(String),
    /// The name of a tool, skill or MCP server in the context: show what it is.
    ContextInfo(usize),
    ContextPreview {
        title: String,
        text: String,
    },
    /// One timeline block, by index in the last built timeline.
    Block(usize),
    /// The left edge of a user band: fold or unfold it.
    BandToggle(usize),
    CopyBlock(usize),
    /// The `fork` control beside `copy` on a user band: asks to fork from that message.
    ForkBlock(usize),
    CopyTurn(usize, bool),
    /// The pinned copy of a user band (sticky header): scrolls back to the band, by block index.
    StickyUser(usize),
    /// The message rail at the timeline's right edge: a mark (by turn block index)
    /// jumps to that message; the track (`None`) scrolls to where it was pressed.
    TurnRail(Option<usize>),
    /// A rail dot that stands for several messages (block indexes): opens the list of destinations.
    TurnRailGroup(Vec<usize>),
    /// An attachment preview (timeline or composer): open its full-size modal.
    ImagePreview {
        name: String,
        data_url: String,
    },
    /// A composer thumbnail: draw on it.
    ComposerImage(usize),
    /// A pen colour in the drawing modal.
    AnnotateInk(usize),
    AnnotateUndo,
    AnnotateClear,
    AnnotateDone,
    /// A collapsed paste marker in a user message: open its full text.
    TimelinePaste(std::rc::Rc<crate::timeline::PasteText>),
    MarkdownLink(String),
    JumpLatest,
    Composer,
    DictationStop,
    DictationSend,
    ComposerAgent,
    ComposerModel,
    ComposerEffort,
    ComposerContext,
    ContextMore,
    ComposerDirectory,
    ComposerWorktree,
    /// The location strip's linked-worktree icon: show the worktree modal.
    ComposerWorktreeInfo,
    /// The kernel and running-shell counts on the location strip.
    ComposerResources,
    ComposerShells,
    ComposerSubagents,
    /// A kernel or shell in the kernels-and-shells modal: select it and open or
    /// close its details.
    ResourceEntry(usize),
    /// A running background shell's `[stop]` action: kill the job.
    ResourceStop(String),
    /// Delete the kernel whose details are open.
    ResourceKernelDelete(String),
    ResourceTabClose(String),
    ResourceTabFront(String),
    ComposerBrowserTabs,
    /// An automation in the Automations list: open or close its details.
    AutomationEntry(usize),
    /// An automation's switch: pause or resume it.
    AutomationToggle(usize),
    /// An automation's `[run]` action: check it now.
    AutomationRun(usize),
    /// The schedule strip's Project field: focus it.
    ScheduleProject,
    /// The schedule strip's Send at field: focus it.
    ScheduleSendAt,
    /// The schedule strip's custom-time field: focus it.
    ScheduleCustom,
    /// The schedule strip's `×`: leave schedule mode and keep the text.
    ScheduleCancel,
    /// A pending scheduled send in the session sidebar's Scheduled group (click opens the view; right-click the menu).
    SidebarScheduled(usize),
    /// The Scheduled group's header.
    SidebarScheduledGroup,
    /// One row of the Scheduled messages list.
    ScheduledEntry(usize),
    /// A Scheduled messages row's `[send now]` action.
    ScheduledSendNow(usize),
    /// A failed Scheduled messages row's `[copy]` action.
    ScheduledCopy(usize),
    TerminalCopy,
    TerminalAttach,
    TerminalTakeControl,
    TerminalReleaseControl,
    TerminalRename,
    EditConfirm,
    EditCancel,
    /// The Files tree root line (project checkout / session worktree).
    FilesRoot,
    /// The panel header's `‹ Back`: close the file or diff panel.
    PanelBack,
    /// The panel header's `p source` / `p preview`: switch a Markdown file.
    FilePreview,
    /// The panel header's `e edit`: start the file editor.
    FileEdit,
    EditorFindInput,
    EditorReplaceInput,
    EditorFindCase,
    EditorFindPrevious,
    EditorFindNext,
    EditorFindClose,
    EditorReplaceOne,
    EditorReplaceAll,
    Wait(WaitButton),
    /// Option `i` of the question the waiting card asks.
    WaitOption(usize),
    /// The question card's custom answer field.
    WaitInput,
    /// One action on queued pending input `i`, right-aligned on its row.
    PendingAction(usize, PendingAction),
    PendingNext,
    /// Copy one value out of the open worktree modal.
    WorktreeCopy(WorktreeCopy),
    Continue,
    BannerAction(usize),
    BannerHide(usize),
    ToastDismiss(u64),
    /// Open the full text of a toast.
    ToastOpen(u64),
    PaletteItem(usize),
    LearnSkill(usize),
    NoticeItem(usize),
    DialogButton(usize),
    /// A control of the first-run tour.
    Onboarding(OnboardingTarget),
    /// A surface that swallows clicks (dialogs, palette body, drawers).
    Swallow,
    /// Outside an overlay: clicking closes it.
    Scrim,
    /// Outside a text edit or confirmation dialog.
    EditScrim,
    DialogScrim,
    /// Row `i` of the composer's completion popup.
    CompletionRow(usize),
    /// A row of the settings list, by index into `App::settings_items`.
    SettingsRow(usize),
    /// One option of a segmented Settings row, by row index and option position.
    SettingsSegment {
        row: usize,
        option: usize,
    },
    /// A section in Settings' left rail, by index into `App::settings_sections`.
    SettingsSection(usize),
    SettingsSearch,
    SettingsSearchClear,
    SettingsSearchResult(usize),
    /// A selectable item on a Settings page, by position among the page's items.
    SettingsPageRow(usize),
    /// A row of the connect provider picker.
    ProviderConnectRow(usize),
    /// A row of a provider's detail modal.
    ProviderDetailRow(usize),
    /// A row of an MCP server's detail modal.
    McpDetailRow(usize),
    /// The Manager's indicator: a click starts or ends the call.
    ManagerIndicator,
    /// Outside the Manager card modal: a click dismisses the card.
    ManagerScrim,
    /// The Manager card modal's body: clicks stop here.
    ManagerCard,
    /// One row of the projects overview.
    OverviewRow(usize),
    /// Row `n` of a Manager card: a click opens the session.
    ManagerRow(usize),
    /// Choices option `n` of a Manager card: a click picks it.
    ManagerChoice(usize),
}

/// One row of the composer's completion popup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionRow {
    /// The text that is accepted: `/name` or a workspace path.
    pub value: String,
    /// Muted help beside the value (a command's title); empty for paths.
    pub help: String,
    /// `Some` for a command that is off right now.
    pub reason: Option<String>,
}

#[cfg(test)]
mod notice_tests {
    use super::*;

    #[test]
    fn repeated_identical_notice_is_one_entry_with_a_count() {
        let t0 = Instant::now();
        let mut a = Alerts::default();
        a.push(Level::Info, "Saved  file", t0);
        a.push(Level::Info, "saved file", t0 + Duration::from_secs(2));
        a.push(Level::Info, "Saved file", t0 + Duration::from_secs(4));
        assert_eq!(
            (a.toasts.len(), a.history.len(), a.history[0].count),
            (1, 1, 3)
        );
        a.expire(t0 + Duration::from_secs(60), None);
        a.push(Level::Info, "Saved file", t0 + Duration::from_secs(60));
        assert_eq!(a.history.len(), 2);
    }

    #[test]
    fn actionable_notice_outlives_the_toast_expiry() {
        let t0 = Instant::now();
        let mut a = Alerts::default();
        a.push_sticky(Level::Error, "Core restart failed: x", t0);
        a.push(Level::Info, "quiet", t0);
        a.expire(t0 + Duration::from_secs(60), None);
        assert_eq!(a.toasts.len(), 1);
        let id = a.toasts[0].id;
        a.dismiss(id);
        assert!(a.toasts.is_empty());
    }

    #[test]
    fn badge_counts_unread_and_mark_all_read_keeps_history() {
        let t0 = Instant::now();
        let mut a = Alerts::default();
        a.push(Level::Info, "one", t0);
        a.push(Level::Info, "two", t0);
        assert_eq!(a.unread(), 2);
        a.mark_all_read();
        assert_eq!((a.unread(), a.history.len()), (0, 2));
    }
}
