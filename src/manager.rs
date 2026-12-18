//! The Manager in the TUI (docs/manager.md section 10): state and behaviour.
//!
//! The Manager is a voice agent above all sessions. Here it is two layers
//! painted over the app and nothing more: a braille indicator in the header and
//! a notification dropdown below it, holding the caption, typed field and at
//! most one card. This module is the model of those layers and every way into
//! them: the `manager.*` events, the keys taken only while engaged, the voice
//! flow (microphone, transcription, speech), navigation, and the calls to Core.
//! Drawing is `indicator.rs` (the header field) and `stage.rs` (the dropdown).
//!
//! At rest, with no call, nothing here runs: no key is taken but the Manager's
//! own shortcuts, no tick does work and no frame is requested.

use std::cell::Cell;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use serde_json::{json, Value};

use crate::actions::{ActionDone, ApiCall};
use crate::api::Event;
use crate::app::{App, Effect, Sound};
use crate::composer::Composer;
use crate::dictation::{CaptureCommand, CaptureEvent};
use crate::indicator::{Indicator, IndicatorState};
use crate::sync::{Command as SyncCommand, ManagerCall, ManagerError};
use crate::ui::{Level, Target};

/// Capture generations of the Manager start here, clear of dictation's own.
pub const CAPTURE_BASE: u64 = 1 << 48;

/// A caption fades this long after the exchange goes quiet.
pub const CAPTION_QUIET: Duration = Duration::from_secs(5);
/// And takes this long to go.
pub const CAPTION_FADE: Duration = Duration::from_millis(300);
/// An unfocused card nobody engages collapses to its caption after this.
pub const UNFOCUSED_CARD: Duration = Duration::from_secs(12);
/// The card fades in and rises a few cells over this.
pub const CARD_ENTER: Duration = Duration::from_millis(220);
/// Thinking this long earns a soft cue, so silence never reads as a dropped call.
const THINKING_CUE: Duration = Duration::from_secs(1);
/// A `say` that Core has not answered with a phase change yet still reads as thinking.
const AWAITING: Duration = Duration::from_secs(8);
/// Speech RMS is small; the microphone's reading is scaled so a voice spans the indicator's range.
const MIC_GAIN: f32 = 7.0;

pub const VOICE_UNAVAILABLE: &str =
    "Voice isn't set up. Type instead, or set it up in Settings \u{203a} Dictation.";
pub const MANAGER_OFF: &str = "Manager is off. Turn it on in Settings \u{203a} Manager.";
pub const ROW_GONE: &str = "That session no longer exists.";
pub const PLACEHOLDER: &str = "Tell the Manager\u{2026}";

/// Whose voice the header dot waveform shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaveSpeaker {
    User,
    Manager,
}

/// What the header dot grid is showing; the control keeps one footprint in every state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HeaderMode {
    #[default]
    IdleOff,
    IdleOn,
    Starting,
    Listening,
    UserSpeaking,
    Thinking,
    ManagerSpeaking,
    Interrupt,
    Ending,
}

impl HeaderMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "off" | "idle-off" => Some(Self::IdleOff),
            "on" | "idle-on" => Some(Self::IdleOn),
            "starting" => Some(Self::Starting),
            "listening" => Some(Self::Listening),
            "user" | "user-speaking" => Some(Self::UserSpeaking),
            "thinking" => Some(Self::Thinking),
            "manager" | "manager-speaking" => Some(Self::ManagerSpeaking),
            "interrupt" => Some(Self::Interrupt),
            "ending" => Some(Self::Ending),
            _ => None,
        }
    }

    /// The static representative frame a state shows under reduced motion or a pinned frame.
    pub fn representative_t(self) -> f32 {
        match self {
            Self::IdleOff | Self::IdleOn => 0.0,
            Self::Starting => 0.42,
            Self::Listening => 0.98,
            Self::UserSpeaking | Self::ManagerSpeaking => 2.4,
            Self::Thinking => 0.55,
            Self::Interrupt => 0.16,
            Self::Ending => 0.20,
        }
    }
}

/// How long the closing dots take to collapse and fade back to idle.
pub const HEADER_ENDING: Duration = Duration::from_millis(400);
/// How long the barge-in interrupt transition takes before the header follows the user.
pub const HEADER_INTERRUPT: Duration = Duration::from_millis(350);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CallPhase {
    #[default]
    Idle,
    Thinking,
    Replying,
}

/// Where the microphone is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mic {
    #[default]
    Off,
    /// Asking whether speech recognition is ready.
    Checking,
    /// Capture has been asked for and has not reported yet.
    Opening,
    Listening,
    /// Stop was sent; the recording is on its way.
    Stopping,
    /// The recording is with Core's speech-to-text.
    Transcribing,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub id: String,
    pub holder: String,
    pub live: bool,
    /// `lfm` mode: the `nexus-voice` crate carries the audio (`lfm.rs`).
    pub lfm: bool,
}

/// The LFM voice on this client.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LfmUi {
    /// A voice session is starting or running.
    pub active: bool,
    /// Waiting for Core's LFM server to be ready.
    pub loading: bool,
    /// Monotonic generation of this open/session; stale events and callbacks are ignored.
    pub generation: u64,
    pub status: crate::lfm::LfmStatus,
    /// Core's call stop (tag, path) waits for the voice session's goodbye.
    pub then: Option<(&'static str, &'static str, Option<String>)>,
    /// `start_recording` arrived during the call: the recorder starts once the goodbye is done.
    pub record_after: bool,
    /// Smoothed microphone level from `MicLevel` events (0..1) and whether capture is live.
    pub mic_level: f32,
    pub capturing: bool,
    /// Reply audio RMS from `SpeechLevel` events (0..1) while the Manager speaks.
    pub speech_level: f32,
}

/// Only public web pages open from a Manager event: `http` and `https`, one line, a host.
pub fn open_url_allowed(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"));
    rest.is_some_and(|rest| {
        !rest.is_empty()
            && !rest.starts_with('/')
            && !url.chars().any(|c| c.is_control() || c.is_whitespace())
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub code: String,
    pub message: String,
    pub fix: String,
}

/// The words above the indicator: what the user said (dim) and the Manager's current sentence.
#[derive(Debug, Clone, PartialEq)]
pub struct Caption {
    pub user: Option<String>,
    pub manager: Option<String>,
    pub since: Instant,
}

#[derive(Debug, Clone)]
pub struct CardState {
    pub id: String,
    pub value: Value,
    pub focused: bool,
    pub shown: Instant,
    /// An unfocused card that nobody engaged has gone back to its caption.
    pub collapsed: bool,
    /// First visible line of a long body.
    pub scroll: usize,
}

#[derive(Debug, Clone, PartialEq)]
struct Sentence {
    turn: String,
    seq: u64,
    text: String,
}

#[derive(Debug, Clone)]
struct Playing {
    token: u64,
    text: String,
    /// Real audio is being fetched and played; false when the text is just read.
    audio: bool,
    /// The caption for this sentence has been shown.
    shown: bool,
    until: Option<Instant>,
}

/// The privacy notice Core wants acknowledged (`409 consent_required`).
#[derive(Debug, Clone, PartialEq)]
pub struct Consent {
    pub notice: String,
    pub provider: String,
    pub version: Value,
    talk: bool,
    say: Option<String>,
}

/// The header button's read-only view of the Manager's hidden context. It is
/// painted above the stage, never a second timeline: the text comes from Core.
#[derive(Debug, Clone)]
pub struct ManagerContext {
    pub title: String,
    pub text: String,
    pub top: usize,
}

/// A view the Manager moved the user away from, so "go back" can return.
#[derive(Debug, Clone, PartialEq)]
pub struct View {
    pub project: Option<String>,
    pub session: Option<String>,
    pub panel: Option<String>,
}

pub struct ManagerUi {
    pub call: Option<Call>,
    pub starting: bool,
    pub dropdown_open: bool,
    /// The Manager control's right-click menu is open (Wake word, Open Manager panel, View all sessions).
    pub menu_open: bool,
    /// The keyboard-selected item of that menu, 0..3.
    pub menu_index: usize,
    pub dropdown_interactive: bool,
    pub audio_requested: bool,
    pub voice_enabled: bool,
    pub debug_session: Option<String>,
    debug_refreshed: Option<Instant>,
    debug_dirty: bool,
    start_epoch: u64,
    pub details_scroll: usize,
    pub details_max: Cell<usize>,
    talk_after_start: bool,
    say_after_start: Option<String>,
    early: Vec<Event>,
    pub phase: CallPhase,
    pub error: Option<Failure>,
    pub awaiting: Option<Instant>,
    pub mic: Mic,
    capture_gen: u64,
    capture_seq: u64,
    pub mic_level: f32,
    /// The header dot-grid waveform: eased level (fast attack, slow release) and
    /// the cross-fade between the user's blue and the Manager's violet (0..1).
    pub wave_level: f32,
    pub wave_mix: f32,
    wave_last: Option<Instant>,
    /// The header control's animation state, previous state and cross-fade progress.
    pub header_mode: HeaderMode,
    pub header_prev: HeaderMode,
    pub header_mix: f32,
    pub header_t: f32,
    pub(crate) header_prev_t: f32,
    header_last: Option<Instant>,
    header_call_active: bool,
    header_end_pending: bool,
    /// Start of the ~350 ms barge-in Interrupt transition, cleared when it expires.
    pub header_interrupt_start: Option<Instant>,
    pub ending_from: HeaderMode,
    header_ending_start: Option<Instant>,
    /// Frame-only pins for screenshots and deterministic tests.
    pub header_pin: Option<HeaderMode>,
    pub header_time_pin: Option<f32>,
    /// GPT-Live: Core holds the call and this client only carries its audio (`live.rs`).
    pub live_call: bool,
    pub lfm: LfmUi,
    /// The microphone is muted for the live voice; the connection stays open. Cleared on disconnect.
    pub mic_muted: bool,
    pub voice_ok: Option<bool>,
    pub speaking: bool,
    queue: VecDeque<Sentence>,
    playing: Option<Playing>,
    muted_turn: Option<String>,
    last_turn: Option<String>,
    token: u64,
    pub playback: crate::speech::Playback,
    tts_ok: bool,
    pub caption: Option<Caption>,
    pub field: Option<Composer>,
    pub card: Option<CardState>,
    /// The call is open but out of the way: the header keeps its indicator and the
    /// app has its keys back. `/manager` starts this way; the palette action
    /// `manager.minimise` does it on demand. Esc always ends the call.
    pub minimised: bool,
    /// The privacy notice waiting to be accepted before a call can start.
    pub consent: Option<Consent>,
    /// The debugging modal opened by the header's Manager button.
    pub context: Option<ManagerContext>,
    pub preview: Option<Value>,
    pub back: Vec<View>,
    reported: (bool, bool),
    pub indicator: Indicator,
    /// No audio device is touched: speech is shown as text, the microphone is
    /// pretended. `--dump-frame` and tests set this.
    pub silent: bool,
    /// Dev-only, `NEXUS_TUI_MANAGER_PIN` in `--dump-frame`: the indicator is held at a
    /// state and level (`Some(Some(..))`) or held away (`Some(None)`). It is never
    /// read outside `--dump-frame`, so it ships inert.
    pub pin: Option<Option<(IndicatorState, f32)>>,
    thinking_since: Option<Instant>,
    cued: bool,
    anim_until: Option<Instant>,
    /// Where the typed field's cursor was drawn last, for the terminal cursor.
    pub cursor: Cell<Option<(u16, u16)>>,
}

impl Default for ManagerUi {
    fn default() -> Self {
        Self {
            call: None,
            starting: false,
            dropdown_open: false,
            menu_open: false,
            menu_index: 0,
            dropdown_interactive: false,
            audio_requested: false,
            voice_enabled: true,
            debug_session: None,
            debug_refreshed: None,
            debug_dirty: false,
            start_epoch: 0,
            details_scroll: 0,
            details_max: Cell::new(0),
            talk_after_start: false,
            say_after_start: None,
            early: Vec::new(),
            phase: CallPhase::Idle,
            error: None,
            awaiting: None,
            mic: Mic::Off,
            capture_gen: 0,
            capture_seq: 0,
            mic_level: 0.0,
            wave_level: 0.0,
            wave_mix: 0.0,
            wave_last: None,
            header_mode: HeaderMode::IdleOff,
            header_prev: HeaderMode::IdleOff,
            header_mix: 1.0,
            header_t: 0.0,
            header_prev_t: 0.0,
            header_last: None,
            header_call_active: false,
            header_end_pending: false,
            header_interrupt_start: None,
            ending_from: HeaderMode::Listening,
            header_ending_start: None,
            header_pin: None,
            header_time_pin: None,
            live_call: false,
            lfm: LfmUi::default(),
            mic_muted: false,
            voice_ok: None,
            speaking: false,
            queue: VecDeque::new(),
            playing: None,
            muted_turn: None,
            last_turn: None,
            token: 0,
            playback: crate::speech::Playback::default(),
            tts_ok: true,
            caption: None,
            field: None,
            card: None,
            minimised: false,
            consent: None,
            context: None,
            preview: None,
            back: Vec::new(),
            reported: (false, false),
            indicator: Indicator::default(),
            silent: false,
            pin: None,
            thinking_since: None,
            cued: false,
            anim_until: None,
            cursor: Cell::new(None),
        }
    }
}

impl ManagerUi {
    /// The dropdown owns the screen: it dims the app and takes the call's keys.
    pub fn focused_call(&self) -> bool {
        self.dropdown_open && self.dropdown_interactive
    }

    /// A call that is open but out of the way; the app keeps its keys.
    pub fn minimised_call(&self) -> bool {
        (self.call.is_some() || self.starting) && self.minimised
    }

    pub fn focused_card(&self) -> bool {
        !self.minimised
            && self
                .card
                .as_ref()
                .is_some_and(|c| c.focused && !c.collapsed)
    }

    /// The voice shows as connected: Disconnect is offered, not Connect.
    pub fn voice_connected(&self) -> bool {
        self.voice_enabled && (self.live_call || self.lfm.active || self.audio_requested)
    }

    pub fn listening(&self) -> bool {
        matches!(self.mic, Mic::Checking | Mic::Opening | Mic::Listening)
    }

    /// Something of the Manager is on screen or about to be.
    pub fn live(&self) -> bool {
        self.dropdown_open
            || self.menu_open
            || self.call.is_some()
            || self.starting
            || self.caption.is_some()
            || self.card.is_some()
            || self.consent.is_some()
            || self.indicator.visible()
    }

    /// The exchange is still going on: the indicator stays and the caption stays.
    fn exchange(&self, now: Instant) -> bool {
        self.listening()
            || matches!(self.mic, Mic::Stopping | Mic::Transcribing)
            || self.speaking
            || self.playing.is_some()
            || !self.queue.is_empty()
            || self.phase != CallPhase::Idle
            || self
                .awaiting
                .is_some_and(|at| now.saturating_duration_since(at) < AWAITING)
            || self.field.is_some()
            || self.focused_card()
    }

    fn touch(&mut self, now: Instant) {
        self.anim_until = Some(now + CARD_ENTER.max(CAPTION_FADE) + Duration::from_millis(60));
    }

    fn set_caption(&mut self, now: Instant, user: Option<String>, manager: Option<String>) {
        self.caption = Some(Caption {
            user,
            manager,
            since: now,
        });
        self.touch(now);
    }

    /// What was said and what was answered, both lines kept apart.
    fn caption_mut(&mut self, now: Instant) -> &mut Caption {
        self.touch(now);
        let caption = self.caption.get_or_insert(Caption {
            user: None,
            manager: None,
            since: now,
        });
        caption.since = now;
        caption
    }

    /// How long reading `text` takes, for a sentence that is shown but not spoken.
    fn reading_time(text: &str) -> Duration {
        let secs = (text.chars().count() as f32 / 14.0).clamp(1.4, 7.0);
        Duration::from_secs_f32(secs)
    }
}

/// One row of a card as the client draws it.
#[derive(Debug, Clone, PartialEq)]
pub struct RowView {
    pub n: usize,
    pub session_id: String,
    pub handle: String,
    pub title: String,
    pub project: String,
    /// What the state is called on screen.
    pub state: String,
    pub kind: RowKind,
    pub why: String,
    /// Board column: 0 needs you, 1 running, 2 finished.
    pub column: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    Needs,
    Running,
    Done,
    Idle,
    Failed,
}

fn kind_of_payload(state: &str) -> (RowKind, &'static str) {
    match state {
        "needs_approval" => (RowKind::Needs, "needs approval"),
        "needs_answer" => (RowKind::Needs, "needs an answer"),
        "waiting" | "needs_you" => (RowKind::Needs, "waiting"),
        "blocked" => (RowKind::Needs, "blocked"),
        "failed" | "error" => (RowKind::Failed, "failed"),
        "working" | "running" => (RowKind::Running, "running"),
        "archived" => (RowKind::Done, "archived"),
        "done" | "finished" | "finished_unread" => (RowKind::Done, "finished"),
        _ => (RowKind::Idle, "idle"),
    }
}

impl App {
    // ---- terms, keys, mouse -----------------------------------------------------

    /// The `manager.*` terms of the manifest.
    pub fn manager_term(&self, name: &str) -> bool {
        let m = &self.ui.manager;
        match name {
            "manager.in_call" => m.call.is_some() || m.starting,
            "manager.focused" => m.focused_call(),
            "manager.minimised" => m.minimised_call(),
            "manager.listening" => m.listening(),
            "manager.speaking" => m.speaking,
            "manager.voice" => m.live_call,
            "manager.field" => m.field.is_some(),
            "manager.card_focused" => m.focused_card(),
            "manager.engaged" => m.focused_call() || m.consent.is_some(),
            _ => false,
        }
    }

    /// A key before the app sees it. True when the Manager took it. With no
    /// call only the Manager's own shortcuts are taken; every other key, `esc`
    /// included, goes on to the app as if the Manager were not there. A focused
    /// call takes every key but quit/suspend; a minimised call leaves bare keys
    /// to the app except Esc, which ends the call. The manifest also keeps Esc
    /// off the session interrupt while any call is open.
    pub fn manager_key(&mut self, ev: &KeyEvent, name: &str) -> bool {
        if self.blocking().is_some() {
            return false;
        }
        if self.ui.manager.menu_open {
            match name {
                "esc" => {
                    self.ui.manager.menu_open = false;
                    self.ui.manager.menu_index = 0;
                    return true;
                }
                "up" => {
                    self.ui.manager.menu_index = (self.ui.manager.menu_index + 2) % 3;
                    return true;
                }
                "down" => {
                    self.ui.manager.menu_index = (self.ui.manager.menu_index + 1) % 3;
                    return true;
                }
                "enter" => {
                    let item = crate::ui::ManagerMenuItem::ALL[self.ui.manager.menu_index.min(2)];
                    self.manager_menu_activate(item);
                    return true;
                }
                _ => {
                    self.ui.manager.menu_open = false;
                    self.ui.manager.menu_index = 0;
                }
            }
        }
        let alt_shift = |letter: char| {
            ev.modifiers.contains(KeyModifiers::ALT)
                && match ev.code {
                    KeyCode::Char(c) if c == letter.to_ascii_uppercase() => true,
                    KeyCode::Char(c) if c == letter => ev.modifiers.contains(KeyModifiers::SHIFT),
                    _ => false,
                }
        };
        if self.ui.manager.consent.is_some() {
            // The notice takes every key until it is accepted or cancelled.
            match name {
                "enter" => self.answer_consent(true),
                "esc" => self.answer_consent(false),
                _ => {}
            }
            return true;
        }
        if self.ui.manager.context.is_some() {
            // A read-only modal takes the keys; Esc closes it (a second Esc then
            // ends the call). Global modifier shortcuts still work.
            if ev
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER)
            {
                return false;
            }
            match name {
                "esc" => self.ui.manager.context = None,
                "up" => self.scroll_manager_context(-1),
                "down" => self.scroll_manager_context(1),
                "pageup" => self.scroll_manager_context(-10),
                "pagedown" => self.scroll_manager_context(10),
                "home" => self.set_manager_context_top(0),
                "end" => self.set_manager_context_top(usize::MAX),
                _ => {}
            }
            return true;
        }
        if alt_shift('m') {
            self.run_command("manager.stop");
            return true;
        }
        if name == "alt+m" {
            self.run_command("manager.talk");
            return true;
        }
        if name == "esc" && self.ui.manager.dropdown_open {
            self.ui.manager.dropdown_open = false;
            self.ui.manager.dropdown_interactive = false;
            return true;
        }
        if !self.ui.manager.focused_call() {
            return false;
        }
        // The four call actions stay distinct: silent speech, a cancelled turn,
        // a dismissed card, and the call ending. Esc does none of them.
        if name == "alt+s" {
            self.run_command("manager.speech_stop");
            return true;
        }
        if name == "alt+c" {
            self.run_command("manager.turn_cancel");
            return true;
        }
        if alt_shift('d') {
            self.run_command("manager.card_dismiss");
            return true;
        }
        if name == "pageup" || name == "pagedown" {
            self.manager_execute(if name == "pageup" {
                "manager.details_up"
            } else {
                "manager.details_down"
            });
            return true;
        }
        if self.ui.manager.field.is_some() {
            if name == "enter" {
                self.execute("manager.field_send");
            } else if let Some(field) = self.ui.manager.field.as_mut() {
                crate::app::edit_buffer(field, ev, name, true);
            }
            return true;
        }
        // Global modifier shortcuts (palette, settings, leader) stay the app's,
        // as they are in NSH. Bare keys remain the call's; Esc is handled above.
        if ev
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER)
        {
            return false;
        }
        if name == "space" {
            if self.ui.manager.listening() {
                self.execute("manager.send");
            } else {
                self.run_command("manager.talk");
            }
            return true;
        }
        if name == "enter" && self.ui.manager.listening() {
            self.execute("manager.send");
            return true;
        }
        if self.ui.manager.focused_card() {
            if let Some(c) = crate::keys::printable(ev) {
                if let Some(n) = c.to_digit(10).filter(|n| *n >= 1) {
                    if self.card_max_n() > 0 {
                        self.pick_row(n as usize);
                        return true;
                    }
                }
                self.open_field(Some(c));
                return true;
            }
        } else if let Some(c) = crate::keys::printable(ev) {
            self.open_field(Some(c));
            return true;
        }
        // A focused call takes everything else, so a keystroke never lands in a
        // session behind it.
        true
    }

    /// A mouse press on one of the Manager's own targets.
    pub fn manager_mouse(&mut self, ev: &MouseEvent) -> bool {
        if self.ui.manager.dropdown_open
            && self.ui.manager.context.is_none()
            && matches!(
                ev.kind,
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
            )
        {
            if self.hits.at(ev.column, ev.row) == Some(&Target::ManagerDetails) {
                self.manager_scroll_details(if ev.kind == MouseEventKind::ScrollUp {
                    -3
                } else {
                    3
                });
            }
            return true;
        }
        if matches!(ev.kind, MouseEventKind::Down(MouseButton::Right)) {
            let target = self.hits.at(ev.column, ev.row).cloned();
            if matches!(
                target,
                Some(Target::ManagerSession | Target::ManagerIndicator)
            ) {
                self.ui.manager.menu_open = !self.ui.manager.menu_open;
                self.ui.manager.menu_index = 0;
                return true;
            }
            if self.ui.manager.menu_open {
                self.ui.manager.menu_open = false;
                self.ui.manager.menu_index = 0;
                return true;
            }
            return false;
        }
        if !matches!(ev.kind, MouseEventKind::Down(MouseButton::Left)) {
            return false;
        }
        let Some(target) = self.hits.at(ev.column, ev.row).cloned() else {
            if self.ui.manager.menu_open {
                self.ui.manager.menu_open = false;
                return true;
            }
            return false;
        };
        if self.ui.manager.menu_open {
            if let Target::ManagerMenuItem(item) = target {
                self.manager_menu_activate(item);
            } else {
                self.ui.manager.menu_open = false;
                self.ui.manager.menu_index = 0;
            }
            return true;
        }
        if self.ui.manager.dropdown_open
            && !matches!(
                target,
                Target::ManagerSession
                    | Target::ManagerIndicator
                    | Target::ManagerVoice
                    | Target::ManagerMute
                    | Target::ManagerDebugSession
                    | Target::ManagerAllSessions
                    | Target::ManagerInput
                    | Target::ManagerDetails
                    | Target::ManagerRow(_)
                    | Target::ManagerCard
                    | Target::ManagerMenuItem(_)
                    | Target::Swallow
            )
        {
            self.ui.manager.dropdown_open = false;
            self.ui.manager.dropdown_interactive = false;
            return true;
        }
        match target {
            // The header's Manager control: a quiet start with voice when there is no call,
            // and the end of the call when one is active.
            Target::ManagerIndicator | Target::ManagerSession => self.manager_control_click(),
            Target::ManagerVoice => self.run_command("manager.audio_toggle"),
            Target::ManagerMute => self.run_command("manager.mute_toggle"),
            Target::ManagerDebugSession => self.run_command("manager.open_session"),
            Target::ManagerAllSessions => self.run_command("manager.all_sessions"),
            Target::ManagerInput => {
                self.ui.manager.dropdown_interactive = true;
                self.ui.manager.field.get_or_insert_with(Composer::new);
            }
            Target::ManagerScrim => self.execute("manager.card_dismiss"),
            Target::ManagerEnd => self.run_command("manager.stop"),
            Target::ManagerRow(n) => self.pick_row(n),
            Target::ManagerCard => self.focus_card(),
            _ => return false,
        }
        true
    }

    // ---- commands ------------------------------------------------------------------

    pub fn manager_execute(&mut self, id: &str) {
        match id {
            "manager.details_up" => self.manager_scroll_details(-10),
            "manager.details_down" => self.manager_scroll_details(10),
            "manager.talk" => self.talk(),
            "manager.start" => self.start_call(false),
            "manager.header" => self.open_manager_menu(),
            "manager.audio_toggle" => self.toggle_manager_audio(),
            "manager.mute_toggle" => self.toggle_manager_mute(),
            "manager.context" => self.open_manager_context(),
            "manager.open_session" => self.open_manager_session(),
            "manager.all_sessions" => self.show_all_manager_sessions(),
            "manager.stop" => self.stop_call(),
            "manager.minimise" => self.minimise(),
            "manager.send" => self.send_recording(),
            "manager.field_send" => self.send_field(),
            "manager.card_mic" => self.open_mic(),
            "manager.listen_cancel" => self.cancel_listening(),
            "manager.speech_stop" => self.stop_speech(),
            "manager.turn_cancel" => self.cancel_turn(),
            "manager.field_close" => self.close_field(),
            "manager.card_dismiss" => self.dismiss_card(),
            "manager.field_open" => self.open_field(None),
            _ => {}
        }
    }

    /// `/manager`, `/manager stop` and `/manager <text>`. True when handled.
    pub fn manager_slash(&mut self, arg: &str) -> bool {
        let arg = arg.trim();
        match arg {
            "" => self.run_command("manager.start"),
            "stop" => self.run_command("manager.stop"),
            text => {
                let now = self.clock;
                if self.ui.manager.call.is_some() {
                    self.say(text.to_owned(), "typed", now);
                } else {
                    self.ui.manager.say_after_start = Some(text.to_owned());
                    self.start_call(false);
                }
            }
        }
        true
    }

    fn call_core(&mut self, tag: &str, path: &str, body: Value) {
        self.effects
            .push(Effect::Sync(SyncCommand::Manager(ManagerCall {
                tag: tag.to_owned(),
                method: "POST",
                path: path.to_owned(),
                body: Some(body),
                with_stream: true,
            })));
    }

    fn stop_manager_call(
        &mut self,
        tag: &'static str,
        path: &'static str,
        call_id: Option<String>,
    ) {
        let mut body = json!({});
        if let Some(id) = call_id.filter(|id| !id.is_empty()) {
            body["call_id"] = Value::String(id);
        }
        self.call_core(tag, path, body);
    }

    /// GPT-Live mode: Core opens its call, then this client carries the microphone and speaker.
    fn start_live(&mut self) {
        self.ui.manager.live_call = true;
        self.ui.manager.touch(self.clock);
        let Some(stream_id) = crate::sync::current_stream() else {
            self.ui.manager.live_call = false;
            self.ui.manager.error = Some(Failure {
                code: "live_failed".into(),
                message: "Core is not connected, so the voice call could not start.".into(),
                fix: "The call is still open for typing; start it again to retry the voice.".into(),
            });
            return;
        };
        self.effects
            .push(Effect::Api(ApiCall::ManagerLive { stream_id }));
    }

    /// LFM mode: Core starts its voice server, then the `nexus-voice` crate carries the audio.
    fn start_lfm(&mut self) {
        if self.ui.manager.lfm.active {
            return;
        }
        if !cfg!(target_os = "macos") {
            self.ui.manager.error = Some(Failure {
                code: "lfm_unsupported".into(),
                message: crate::lfm::NEEDS_MACOS.into(),
                fix: "The call is still open for typing.".into(),
            });
            return;
        }
        if self.ui.dictation.phase != crate::dictation::Phase::Idle {
            self.cancel_dictation_for_manager();
        }
        let generation = crate::lfm::next_generation();
        let m = &mut self.ui.manager;
        m.error = None;
        m.mic_muted = false;
        m.lfm = LfmUi {
            active: true,
            loading: true,
            generation,
            ..LfmUi::default()
        };
        m.touch(self.clock);
        if !m.silent {
            self.effects
                .push(Effect::Api(ApiCall::ManagerLfm { generation }));
        }
    }

    /// The voice session is over on this side. The crate's goodbye plays on its own thread; `then` is Core's
    /// call stop, sent when it has finished.
    fn end_lfm(&mut self, then: Option<(&'static str, &'static str, Option<String>)>) {
        if !self.ui.manager.lfm.active {
            return;
        }
        let generation = self.ui.manager.lfm.generation;
        crate::lfm::stop(generation);
        let m = &mut self.ui.manager;
        m.lfm = LfmUi {
            generation,
            then,
            ..LfmUi::default()
        };
        m.mic_muted = false;
        m.speaking = false;
        m.mic_level = 0.0;
        m.phase = CallPhase::Idle;
    }

    /// Apply one event from the voice session to what the Manager shows.
    pub fn lfm_event(&mut self, event: crate::lfm::LfmEvent) {
        let generation = self.ui.manager.lfm.generation;
        self.lfm_event_for(generation, event);
    }

    /// Apply one event from a specific session generation; stale generations are ignored.
    pub fn lfm_event_for(&mut self, generation: u64, event: crate::lfm::LfmEvent) {
        use crate::lfm::{LfmEvent, LfmStatus};
        let now = self.clock;
        if !self.ui.manager.lfm.active || generation != self.ui.manager.lfm.generation {
            return;
        }
        if matches!(event, LfmEvent::Interrupted) {
            self.header_interrupt(now);
        }
        if let Some(status) = LfmStatus::after(&event) {
            let m = &mut self.ui.manager;
            m.speaking = status == LfmStatus::Speaking;
            m.phase = match status {
                LfmStatus::Thinking | LfmStatus::Tool(_) => CallPhase::Thinking,
                LfmStatus::Speaking => CallPhase::Replying,
                _ => CallPhase::Idle,
            };
            if let LfmStatus::Error(message) = &status {
                m.error = Some(Failure {
                    code: "lfm_error".into(),
                    message: message.clone(),
                    fix: "End the call and start it again to retry the voice.".into(),
                });
            }
            if status != LfmStatus::Speaking {
                m.lfm.speech_level = 0.0;
            }
            m.lfm.status = status;
            m.touch(now);
        }
        match event {
            LfmEvent::Text(text) => {
                self.ui.manager.set_caption_manager(now, text);
                self.ui.manager.touch(now);
            }
            LfmEvent::MicLevel { rms, capturing } => {
                let m = &mut self.ui.manager;
                m.lfm.capturing = capturing;
                m.lfm.mic_level = if capturing {
                    (rms * 5.0).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                m.touch(now);
            }
            LfmEvent::SpeechLevel { rms } => {
                let m = &mut self.ui.manager;
                m.lfm.speech_level = (rms * 5.0).clamp(0.0, 1.0);
                m.touch(now);
            }
            LfmEvent::Closed => {
                let (code, message) = match &self.ui.manager.error {
                    Some(error) if error.code == "lfm_error" => {
                        ("lfm_error", error.message.clone())
                    }
                    _ => ("lfm_closed", "The voice connection closed.".to_owned()),
                };
                self.lfm_abort_to_idle(code, message);
            }
            _ => {}
        }
    }

    /// The voice died unexpectedly or could not start: stop the Core call, clear it, and return to idle.
    fn lfm_abort_to_idle(&mut self, code: &'static str, message: String) {
        let call_id = self.ui.manager.call.as_ref().map(|c| c.id.clone());
        if self.ui.manager.lfm.active {
            self.end_lfm(None);
        } else {
            let generation = self.ui.manager.lfm.generation;
            crate::lfm::stop(generation);
            self.ui.manager.lfm = LfmUi {
                generation,
                ..LfmUi::default()
            };
            self.ui.manager.speaking = false;
            self.ui.manager.mic_level = 0.0;
            self.ui.manager.phase = CallPhase::Idle;
        }
        if let Some(call_id) = call_id {
            self.stop_manager_call("stop", "/api/manager/stop", Some(call_id));
        }
        self.clear_all();
        self.ui.manager.error = Some(Failure {
            code: code.into(),
            message,
            fix: "Start the call again to retry the voice.".into(),
        });
    }

    /// The global `open_url` event: the system browser, for `http(s)` only.
    pub fn open_url_event(&mut self, data: &Value) {
        match data["url"].as_str().filter(|url| open_url_allowed(url)) {
            Some(url) => self.effects.push(Effect::OpenUrl(url.to_owned())),
            None => self.toast(Level::Warning, "Ignored a link that is not http or https"),
        }
    }

    /// The global `start_recording` event: end any voice call first (the goodbye included), then start the recorder.
    pub fn start_recording_event(&mut self) {
        let m = &self.ui.manager;
        let lfm = m.lfm.active;
        if m.call.is_some() || m.starting || lfm || m.live_call {
            self.stop_call();
            if lfm {
                self.ui.manager.lfm.record_after = true;
                return;
            }
        }
        self.recorder_start();
    }

    /// The voice session's events, and Core's stop once its goodbye is done. Runs even with nothing on screen.
    fn lfm_tick(&mut self) -> bool {
        let mut changed = false;
        let generation = self.ui.manager.lfm.generation;
        for _stopped in crate::lfm::take_stopped_for(generation) {
            if std::mem::take(&mut self.ui.manager.lfm.record_after) {
                self.recorder_start();
            }
            if let Some((tag, path, call_id)) = self.ui.manager.lfm.then.take() {
                self.stop_manager_call(tag, path, call_id);
            }
            changed = true;
        }
        if self.ui.manager.lfm.active && !self.ui.manager.lfm.loading {
            for event in crate::lfm::poll() {
                self.lfm_event_for(event.generation, event.event);
                changed = true;
            }
        }
        changed
    }

    /// The live call's audio is down on this side: release it and clear what depended on it.
    fn end_live(&mut self) {
        if self.ui.manager.live_call {
            crate::live::close();
            let m = &mut self.ui.manager;
            m.live_call = false;
            m.mic_muted = false;
            m.speaking = false;
            m.mic_level = 0.0;
        }
    }

    /// The Manager button: ask Core for the Manager's current episode, then open it in the inspector (the one place
    /// its full context can be read, since the Manager has no timeline here).
    fn open_manager_session(&mut self) {
        if self.state.core.is_none() {
            self.toast(Level::Info, "Not connected to Core");
            return;
        }
        self.effects
            .push(Effect::Sync(SyncCommand::Manager(ManagerCall {
                tag: "debug_session".into(),
                method: "POST",
                path: "/api/manager/session".into(),
                body: None,
                with_stream: false,
            })));
    }

    /// The dropdown's View all sessions: close it and list every Manager session in the
    /// sessions sidebar (the General list).
    fn show_all_manager_sessions(&mut self) {
        self.ui.manager.dropdown_open = false;
        self.ui.manager.dropdown_interactive = false;
        self.show_general();
    }

    /// The header's Manager button: a read-only, scrollable view of the hidden
    /// context, in the same detail modal the rest of the TUI uses.
    fn open_manager_context(&mut self) {
        if self.state.core.is_none() {
            self.toast(Level::Info, "Not connected to Core");
            return;
        }
        self.effects
            .push(Effect::Sync(SyncCommand::Manager(ManagerCall {
                tag: "context".into(),
                method: "GET",
                path: "/api/manager/context".into(),
                body: None,
                with_stream: false,
            })));
    }

    fn scroll_manager_context(&mut self, delta: isize) {
        let area = self.regions.area;
        if let Some(context) = self.ui.manager.context.as_mut() {
            let max = crate::render::context_detail_max(area, &context.text);
            context.top = (context.top as isize + delta).clamp(0, max as isize) as usize;
        }
    }

    fn set_manager_context_top(&mut self, top: usize) {
        let area = self.regions.area;
        if let Some(context) = self.ui.manager.context.as_mut() {
            let max = crate::render::context_detail_max(area, &context.text);
            context.top = top.min(max);
        }
    }

    fn talk(&mut self) {
        self.ui.manager.dropdown_open = true;
        self.ui.manager.dropdown_interactive = true;
        self.ui.manager.audio_requested = true;
        self.ui.manager.voice_enabled = true;
        let now = self.clock;
        if self.ui.manager.call.is_none() {
            return self.start_call(true);
        }
        // Talking brings a minimised call back to the stage.
        self.ui.manager.minimised = false;
        self.ui.manager.touch(now);
        if self.ui.manager.call.as_ref().is_some_and(|c| c.lfm) {
            if !self.ui.manager.lfm.active {
                self.start_call(true);
            } else {
                // The voice listens by itself: the key only interrupts what it is saying.
                self.call_core("cancel", "/api/manager/cancel", json!({}));
            }
            return;
        }
        if self.ui.manager.call.as_ref().is_some_and(|c| c.live) {
            if !self.ui.manager.live_call {
                self.start_call(true);
                return;
            }
            // The call listens by itself: the key only interrupts what the voice is saying.
            self.header_interrupt(now);
            crate::live::interrupt();
            self.call_core("cancel", "/api/manager/cancel", json!({}));
            return;
        }
        if self
            .ui
            .manager
            .card
            .as_ref()
            .is_some_and(|c| !c.focused || c.collapsed)
        {
            return self.focus_card();
        }
        let m = &self.ui.manager;
        if m.listening() {
            return self.send_recording();
        }
        if matches!(m.mic, Mic::Stopping | Mic::Transcribing) {
            return;
        }
        let busy = m.speaking
            || m.playing.is_some()
            || !m.queue.is_empty()
            || m.phase != CallPhase::Idle
            || m.awaiting.is_some();
        if busy {
            // Barge-in: stop what is being said and the turn if it is safe.
            self.silence(now);
            self.call_core("cancel", "/api/manager/cancel", json!({}));
        }
        self.open_mic();
    }

    /// `manager.minimise`: out of the way, not ended. A recording is dropped and
    /// the typed field closes, so nothing of the call keeps the app's input.
    fn minimise(&mut self) {
        if self.ui.manager.call.is_none() || self.ui.manager.consent.is_some() {
            return;
        }
        self.cancel_listening();
        self.close_field();
        let now = self.clock;
        let m = &mut self.ui.manager;
        m.minimised = true;
        m.dropdown_open = false;
        m.dropdown_interactive = false;
        m.touch(now);
    }

    fn start_call(&mut self, talk: bool) {
        self.start_call_via(talk, "/api/manager/start");
    }

    /// `manager.header`: open the Manager control's small menu (the keyboard equivalent of right click).
    pub fn open_manager_menu(&mut self) {
        self.ui.manager.menu_open = true;
        self.ui.manager.menu_index = 0;
    }

    /// Open or close the former Manager dropdown (the menu's Open Manager panel item).
    pub fn open_manager_panel(&mut self) {
        self.ui.manager.menu_open = false;
        self.ui.manager.menu_index = 0;
        self.toggle_manager_dropdown();
    }

    pub(crate) fn manager_menu_activate(&mut self, item: crate::ui::ManagerMenuItem) {
        self.ui.manager.menu_open = false;
        self.ui.manager.menu_index = 0;
        match item {
            crate::ui::ManagerMenuItem::WakeWord => self.toggle_wake(),
            crate::ui::ManagerMenuItem::OpenPanel => self.open_manager_panel(),
            crate::ui::ManagerMenuItem::AllSessions => {
                self.manager_execute("manager.all_sessions");
            }
        }
    }

    /// The header Manager control's left click: start a call with voice (no panel), or end one.
    pub fn manager_control_click(&mut self) {
        if self.ui.manager.call.is_some() || self.ui.manager.starting {
            self.manager_execute("manager.stop");
            return;
        }
        if !self.writable() {
            self.toast(Level::Warning, crate::app::READ_ONLY);
            return;
        }
        let m = &mut self.ui.manager;
        m.dropdown_open = false;
        m.dropdown_interactive = false;
        m.menu_open = false;
        m.menu_index = 0;
        m.voice_enabled = true;
        m.audio_requested = true;
        self.start_call(true);
    }

    /// The wake word always starts the Manager: Core enables it if needed and starts a call in its mode.
    /// It starts the call the same way as the header control, without opening the dropdown.
    pub(crate) fn wake_start_manager(&mut self) {
        if !self.writable() {
            self.toast(Level::Warning, crate::app::READ_ONLY);
            return;
        }
        let m = &mut self.ui.manager;
        m.dropdown_open = false;
        m.dropdown_interactive = false;
        m.menu_open = false;
        m.audio_requested = true;
        m.voice_enabled = true;
        self.start_call_via(true, "/api/manager/wake");
    }

    fn start_call_via(&mut self, talk: bool, path: &str) {
        if self.ui.manager.call.is_some()
            && !(talk && !self.ui.manager.live_call && !self.ui.manager.lfm.active)
        {
            if talk {
                self.open_mic();
            }
            return;
        }
        let m = &mut self.ui.manager;
        m.talk_after_start |= talk;
        m.audio_requested |= talk;
        if m.starting {
            return;
        }
        m.starting = true;
        m.indicator.pin(IndicatorState::Thinking, 0.3);
        m.minimised = !talk && m.say_after_start.is_none();
        m.start_epoch += 1;
        let epoch = m.start_epoch;
        m.touch(self.clock);
        if self.ui.sound && !self.ui.manager.silent {
            self.effects.push(Effect::Sound(Sound::ManagerStart));
        }
        self.call_core(
            &format!("start:{epoch}"),
            path,
            json!({ "client_id": "TUI", "audio": talk }),
        );
    }

    fn stop_call(&mut self) {
        if self.ui.manager.starting {
            self.clear_all();
            return;
        }
        if self.ui.manager.call.is_none() {
            return;
        }
        let call_id = self.ui.manager.call.as_ref().map(|c| c.id.clone());
        if self.ui.manager.lfm.active {
            // The goodbye plays first; Core's stop follows in `lfm_tick`.
            self.end_lfm(Some(("stop", "/api/manager/stop", call_id)));
        } else {
            self.stop_manager_call("stop", "/api/manager/stop", call_id);
        }
        self.clear_all();
    }

    /// Drop everything the Manager had on screen and in flight. The indicator is
    /// left to ease out.
    fn clear_all(&mut self) {
        self.end_live();
        self.end_lfm(None);
        let now = self.clock;
        let (listening, generation) = {
            let m = &self.ui.manager;
            (
                !matches!(m.mic, Mic::Off | Mic::Transcribing),
                m.capture_gen,
            )
        };
        if listening && generation != 0 {
            self.effects
                .push(Effect::Dictation(CaptureCommand::Cancel { generation }));
        }
        if self.ui.manager.speaking || self.ui.manager.playing.is_some() {
            self.effects.push(Effect::Api(ApiCall::ManagerSpeakStop));
        }
        let m = &mut self.ui.manager;
        if m.call.is_some() || m.starting || m.header_call_active {
            let from = if m.header_mode == HeaderMode::Ending {
                m.ending_from
            } else {
                m.header_mode
            };
            m.ending_from = from;
            m.header_mode = HeaderMode::Ending;
            m.header_prev = HeaderMode::Ending;
            m.header_prev_t = 0.0;
            m.header_mix = 1.0;
            m.header_t = 0.0;
            m.header_last = None;
            m.header_interrupt_start = None;
            m.header_end_pending = true;
        }
        m.call = None;
        m.dropdown_open = false;
        m.dropdown_interactive = false;
        m.menu_open = false;
        m.start_epoch += 1;
        m.details_scroll = 0;
        m.details_max.set(0);
        m.starting = false;
        m.audio_requested = false;
        m.talk_after_start = false;
        m.say_after_start = None;
        m.early.clear();
        m.phase = CallPhase::Idle;
        m.error = None;
        m.awaiting = None;
        m.mic = Mic::Off;
        m.mic_level = 0.0;
        m.wave_level = 0.0;
        m.wave_mix = 0.0;
        m.wave_last = None;
        m.speaking = false;
        m.queue.clear();
        m.playing = None;
        m.muted_turn = None;
        m.tts_ok = true;
        m.caption = None;
        m.field = None;
        m.card = None;
        m.minimised = false;
        m.context = None;
        m.preview = None;
        m.back.clear();
        m.reported = (false, false);
        m.thinking_since = None;
        m.cued = false;
        m.touch(now);
    }

    // ---- microphone -------------------------------------------------------------------

    fn open_mic(&mut self) {
        if self.ui.manager.call.is_none() {
            return;
        }
        if self
            .ui
            .manager
            .call
            .as_ref()
            .is_some_and(|c| c.live || c.lfm)
        {
            return;
        }
        if self.ui.dictation.phase != crate::dictation::Phase::Idle {
            self.cancel_dictation_for_manager();
        }
        let now = self.clock;
        let m = &mut self.ui.manager;
        m.field = None;
        m.mic_level = 0.0;
        m.mic = Mic::Checking;
        m.touch(now);
        if m.silent {
            m.mic = Mic::Listening;
            return self.sync_activity();
        }
        match m.voice_ok {
            Some(true) => self.launch_mic(),
            Some(false) => self.voice_unavailable(),
            None => {
                m.token += 1;
                let token = m.token;
                self.effects
                    .push(Effect::Api(ApiCall::ManagerVoice { token }));
            }
        }
    }

    fn cancel_dictation_for_manager(&mut self) {
        // Dictation into the composer and the Manager never share the microphone.
        let generation = self.ui.dictation.generation;
        self.effects
            .push(Effect::Dictation(CaptureCommand::Cancel { generation }));
        self.ui.dictation.cancel();
    }

    fn launch_mic(&mut self) {
        let m = &mut self.ui.manager;
        m.capture_seq += 1;
        m.capture_gen = CAPTURE_BASE + m.capture_seq;
        m.mic = Mic::Opening;
        let generation = m.capture_gen;
        self.effects
            .push(Effect::Dictation(CaptureCommand::Start { generation }));
    }

    /// Voice cannot be used: the typed field opens and the caption says why.
    fn voice_unavailable(&mut self) {
        let now = self.clock;
        let m = &mut self.ui.manager;
        m.mic = Mic::Off;
        m.field = Some(Composer::new());
        m.set_caption(now, None, Some(VOICE_UNAVAILABLE.to_owned()));
        self.sync_activity();
    }

    fn send_recording(&mut self) {
        let m = &mut self.ui.manager;
        match m.mic {
            Mic::Listening => {
                m.mic = Mic::Stopping;
                let generation = m.capture_gen;
                if m.silent {
                    // Nothing was recorded; the pretend microphone just closes.
                    m.mic = Mic::Off;
                } else {
                    self.effects
                        .push(Effect::Dictation(CaptureCommand::Stop { generation }));
                }
                self.sync_activity();
            }
            Mic::Checking | Mic::Opening => self.cancel_listening(),
            _ => {}
        }
    }

    fn cancel_listening(&mut self) {
        let m = &mut self.ui.manager;
        if !m.listening() {
            return;
        }
        let generation = m.capture_gen;
        let opened = m.mic != Mic::Checking;
        m.mic = Mic::Off;
        m.mic_level = 0.0;
        if opened && generation != 0 && !m.silent {
            self.effects
                .push(Effect::Dictation(CaptureCommand::Cancel { generation }));
        }
        self.sync_activity();
    }

    /// A capture event for the Manager's own generation.
    pub fn manager_capture(&mut self, event: CaptureEvent) {
        let now = self.clock;
        let generation = match &event {
            CaptureEvent::Started { generation }
            | CaptureEvent::Cancelled { generation }
            | CaptureEvent::Failed { generation, .. }
            | CaptureEvent::CueWarning { generation, .. }
            | CaptureEvent::Level { generation, .. }
            | CaptureEvent::Preview { generation, .. }
            | CaptureEvent::Stopped { generation, .. } => *generation,
        };
        if generation != self.ui.manager.capture_gen {
            return;
        }
        match event {
            CaptureEvent::Started { .. } => {
                if self.ui.manager.mic == Mic::Opening {
                    self.ui.manager.mic = Mic::Listening;
                    self.sync_activity();
                }
            }
            CaptureEvent::Level { level, .. } => {
                self.ui.manager.mic_level = (level * MIC_GAIN).clamp(0.0, 1.0);
            }
            CaptureEvent::Preview { .. } | CaptureEvent::CueWarning { .. } => {}
            CaptureEvent::Stopped { seconds, wav, .. } => {
                let m = &mut self.ui.manager;
                if !matches!(m.mic, Mic::Stopping | Mic::Listening) {
                    return;
                }
                m.mic_level = 0.0;
                if seconds < crate::dictation::MIN_SECONDS {
                    m.mic = Mic::Off;
                } else {
                    m.mic = Mic::Transcribing;
                    m.token += 1;
                    let token = m.token;
                    m.touch(now);
                    self.effects
                        .push(Effect::Api(ApiCall::ManagerTranscribe { wav, token }));
                }
                self.sync_activity();
            }
            CaptureEvent::Cancelled { .. } => {
                let m = &mut self.ui.manager;
                if m.listening() || m.mic == Mic::Stopping {
                    m.mic = Mic::Off;
                    m.mic_level = 0.0;
                }
                self.sync_activity();
            }
            CaptureEvent::Failed { .. } => {
                // The microphone was refused or is missing.
                self.ui.manager.voice_ok = Some(false);
                self.voice_unavailable();
            }
        }
    }

    /// The reply to `ManagerVoice`, `ManagerTranscribe` or `ManagerSpeak`.
    pub fn manager_done(&mut self, done: ActionDone) {
        let now = self.clock;
        match done.call {
            ApiCall::ManagerVoice { token } => {
                if token != self.ui.manager.token || self.ui.manager.mic != Mic::Checking {
                    return;
                }
                let ready = done.result.as_ref().ok().is_some_and(|d| {
                    d.voice.as_ref().is_some_and(|v| {
                        matches!(v["stt"]["state"].as_str(), Some("ready" | "loaded"))
                    })
                });
                self.ui.manager.voice_ok = Some(ready);
                if ready {
                    self.launch_mic();
                } else {
                    self.voice_unavailable();
                }
            }
            ApiCall::ManagerLive { .. } => {
                if !self.ui.manager.live_call {
                    crate::live::close();
                    return;
                }
                if done.result.is_ok() {
                    if self.ui.manager.mic_muted {
                        crate::live::set_muted(true);
                    }
                    if self.ui.sound && !self.ui.manager.silent {
                        self.effects.push(Effect::Sound(Sound::LiveConnected));
                    }
                } else if let Err(message) = done.result {
                    // The call stays open for typing; say why the voice did not start.
                    self.ui.manager.live_call = false;
                    self.ui.manager.error = Some(Failure {
                        code: "live_failed".into(),
                        message,
                        fix:
                            "The call is still open for typing; start it again to retry the voice."
                                .into(),
                    });
                }
            }
            ApiCall::ManagerLfm { generation } => {
                if generation != self.ui.manager.lfm.generation || !self.ui.manager.lfm.active {
                    // A stale open, or the call ended while the model was loading.
                    return;
                }
                self.ui.manager.lfm.loading = false;
                if self.ui.manager.mic_muted {
                    crate::lfm::set_muted(true);
                }
                if let Err(message) = done.result {
                    self.lfm_abort_to_idle("lfm_failed", message);
                } else if self.ui.sound && !self.ui.manager.silent {
                    self.effects.push(Effect::Sound(Sound::LiveConnected));
                }
            }
            ApiCall::ManagerTranscribe { token, .. } => {
                if token != self.ui.manager.token || self.ui.manager.mic != Mic::Transcribing {
                    return;
                }
                self.ui.manager.mic = Mic::Off;
                match done.result {
                    Ok(done) => {
                        let text = done.transcript.unwrap_or_default().trim().to_owned();
                        if text.is_empty() {
                            self.ui.manager.set_caption(
                                now,
                                None,
                                Some("I didn't catch that.".to_owned()),
                            );
                            self.sync_activity();
                        } else if ends_call(&text) {
                            // "that's all" is the spoken End.
                            self.stop_call();
                        } else {
                            self.say(text, "speech", now);
                        }
                    }
                    Err(_) => {
                        self.ui.manager.voice_ok = Some(false);
                        self.voice_unavailable();
                    }
                }
            }
            ApiCall::ManagerSpeak { token, text, .. } => {
                let Some(playing) = self.ui.manager.playing.clone() else {
                    return;
                };
                if playing.token != token {
                    return;
                }
                if done.result.is_err() {
                    // TTS is not available: show the text for about as long as it takes to read.
                    let m = &mut self.ui.manager;
                    m.tts_ok = false;
                    m.set_caption_manager(now, text);
                    if let Some(p) = m.playing.as_mut() {
                        p.audio = false;
                        p.shown = true;
                        p.until = Some(now + ManagerUi::reading_time(&p.text));
                    }
                    return;
                }
                let m = &mut self.ui.manager;
                if !playing.shown {
                    m.set_caption_manager(now, playing.text);
                }
                m.playing = None;
                self.pump_speech(now);
            }
            _ => {}
        }
        self.sync_activity();
    }

    // ---- say, speech --------------------------------------------------------------------

    fn say(&mut self, text: String, source: &str, now: Instant) {
        let m = &mut self.ui.manager;
        m.minimised = false;
        m.set_caption(now, Some(text.clone()), None);
        m.awaiting = Some(now);
        m.muted_turn = None;
        self.call_core(
            "say",
            "/api/manager/say",
            json!({ "text": text, "source": source }),
        );
    }

    /// Stop what is being said here and forget what was queued.
    fn silence(&mut self, now: Instant) {
        let audio =
            self.ui.manager.speaking || self.ui.manager.playing.as_ref().is_some_and(|p| p.audio);
        if audio {
            self.header_interrupt(now);
        }
        let m = &mut self.ui.manager;
        m.queue.clear();
        m.playing = None;
        m.speaking = false;
        m.awaiting = None;
        m.touch(now);
        if audio {
            self.effects.push(Effect::Api(ApiCall::ManagerSpeakStop));
        }
        self.sync_activity();
    }

    /// A barge-in while the Manager is speaking plays the short Interrupt transition.
    fn header_interrupt(&mut self, now: Instant) {
        let m = &self.ui.manager;
        let speaking = m.speaking
            || m.playing.as_ref().is_some_and(|p| p.audio)
            || matches!(m.header_mode, HeaderMode::ManagerSpeaking)
            || (m.lfm.active && matches!(m.lfm.status, crate::lfm::LfmStatus::Speaking));
        if speaking {
            self.ui.manager.header_interrupt_start = Some(now);
        }
    }

    /// `manager.speech_stop`: the speech stops, the turn's work goes on, and the
    /// rest of this turn's sentences are only shown.
    fn stop_speech(&mut self) {
        let now = self.clock;
        let turn = self.ui.manager.last_turn.clone();
        self.silence(now);
        self.ui.manager.muted_turn = turn;
    }

    /// `alt+c`: stop the speech and ask Core to cancel the turn. It is not the
    /// same action as stopping speech or ending the call.
    fn cancel_turn(&mut self) {
        if self.ui.manager.call.is_none() {
            return;
        }
        let now = self.clock;
        self.header_interrupt(now);
        self.silence(now);
        if self.ui.manager.live_call {
            crate::live::interrupt();
        }
        self.call_core("cancel", "/api/manager/cancel", json!({}));
    }

    /// Start the next queued sentence if none is playing.
    fn pump_speech(&mut self, now: Instant) {
        let m = &mut self.ui.manager;
        if m.playing.is_some() {
            return;
        }
        let Some(sentence) = m.queue.pop_front() else {
            m.speaking = false;
            m.touch(now);
            return;
        };
        let muted = m.muted_turn.as_deref() == Some(sentence.turn.as_str());
        m.token += 1;
        let token = m.token;
        if m.silent || !m.tts_ok || muted {
            m.set_caption_manager(now, sentence.text.clone());
            m.playing = Some(Playing {
                token,
                text: sentence.text.clone(),
                audio: false,
                shown: true,
                until: Some(now + ManagerUi::reading_time(&sentence.text)),
            });
            return;
        }
        m.playing = Some(Playing {
            token,
            text: sentence.text.clone(),
            audio: true,
            shown: false,
            until: None,
        });
        let playback = m.playback.clone();
        self.effects.push(Effect::Api(ApiCall::ManagerSpeak {
            text: sentence.text,
            token,
            playback,
        }));
    }

    // ---- field --------------------------------------------------------------------------

    fn open_field(&mut self, first: Option<char>) {
        self.ui.manager.dropdown_open = true;
        self.ui.manager.dropdown_interactive = true;
        if self.ui.manager.listening() {
            self.cancel_listening();
        }
        let now = self.clock;
        let m = &mut self.ui.manager;
        m.minimised = false;
        let mut field = Composer::new();
        if let Some(c) = first {
            field.insert_char(c);
        }
        m.field = Some(field);
        m.touch(now);
    }

    fn send_field(&mut self) {
        let Some(field) = self.ui.manager.field.as_ref() else {
            return;
        };
        let text = field.text().trim().to_owned();
        self.ui.manager.field = Some(Composer::new());
        if text.is_empty() {
            return;
        }
        if self.ui.manager.call.is_none() {
            self.ui.manager.say_after_start = Some(text);
            self.start_call(false);
        } else {
            self.say(text, "typed", self.clock);
        }
    }

    fn close_field(&mut self) {
        let now = self.clock;
        let m = &mut self.ui.manager;
        m.field = None;
        m.touch(now);
    }

    // ---- cards ------------------------------------------------------------------------------

    fn focus_card(&mut self) {
        let now = self.clock;
        self.ui.manager.minimised = false;
        if let Some(card) = self.ui.manager.card.as_mut() {
            card.focused = true;
            card.collapsed = false;
            card.shown = now;
        }
        self.ui.manager.touch(now);
    }

    fn dismiss_card(&mut self) {
        let now = self.clock;
        let Some(card) = self.ui.manager.card.take() else {
            return;
        };
        self.ui.manager.touch(now);
        self.call_core(
            "dismiss",
            "/api/manager/card/dismiss",
            json!({ "card_id": card.id }),
        );
    }

    /// The highest row number on the card on the stage, 0 when it has none.
    pub fn card_max_n(&self) -> usize {
        self.ui.manager.card.as_ref().map_or(0, |c| {
            self.card_rows(&c.value)
                .iter()
                .map(|r| r.n)
                .max()
                .unwrap_or(0)
        })
    }

    /// Rows of a `board` or `sessions` card, drawn from the live store where it
    /// has the session and from the payload where it does not. A board row
    /// moves column with its session.
    pub fn card_rows(&self, card: &Value) -> Vec<RowView> {
        let mut out: Vec<RowView> = Vec::new();
        let mut push = |row: &Value, hint: usize| {
            let id = row["session_id"].as_str().unwrap_or("").to_owned();
            let live = self.state.model.sessions.get(&id);
            let title = live
                .map(|s| s.title.clone())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| row["title"].as_str().unwrap_or("").to_owned());
            let (kind, word) = match live {
                Some(_) => match self.session_state(&id) {
                    "needs input" => (RowKind::Needs, "needs input"),
                    "failed" => (RowKind::Failed, "failed"),
                    "running" => (RowKind::Running, "running"),
                    "archived" => (RowKind::Done, "archived"),
                    "finished" => (RowKind::Done, "finished"),
                    _ => (RowKind::Idle, "idle"),
                },
                None => kind_of_payload(row["state"].as_str().unwrap_or("")),
            };
            let project = live
                .and_then(|s| self.state.model.projects.get(&s.project_id))
                .map(|p| p.name.clone())
                .unwrap_or_else(|| row["project"].as_str().unwrap_or("").to_owned());
            let column = match live {
                Some(_) => match kind {
                    RowKind::Needs | RowKind::Failed => 0,
                    RowKind::Running => 1,
                    _ => 2,
                },
                None => hint,
            };
            out.push(RowView {
                n: row["n"].as_u64().unwrap_or(0) as usize,
                session_id: id,
                handle: row["handle"].as_str().unwrap_or("").to_owned(),
                title,
                project,
                state: word.to_owned(),
                kind,
                why: row["why"].as_str().unwrap_or("").to_owned(),
                column,
            });
        };
        match card["type"].as_str() {
            Some("board") => {
                for (index, column) in ["needs_you", "running", "finished"].iter().enumerate() {
                    for row in card["columns"][*column].as_array().into_iter().flatten() {
                        push(row, index);
                    }
                }
            }
            Some("sessions") => {
                for row in card["rows"].as_array().into_iter().flatten() {
                    push(row, 0);
                }
            }
            _ => {}
        }
        out.sort_by_key(|r| r.n);
        out
    }

    /// Open row `n` of the card as a click would, or say it is gone.
    fn pick_row(&mut self, n: usize) {
        let now = self.clock;
        let Some(card) = self.ui.manager.card.as_ref() else {
            return;
        };
        let rows = self.card_rows(&card.value);
        let Some(row) = rows.into_iter().find(|r| r.n == n) else {
            return;
        };
        if !self.state.model.sessions.contains_key(&row.session_id) {
            self.ui
                .manager
                .set_caption(now, None, Some(ROW_GONE.to_owned()));
            return;
        }
        self.open_session(&row.session_id);
        self.dismiss_card();
    }

    // ---- events from Core -----------------------------------------------------------------------

    /// Restore the call after a reconnect: ask Core what it holds.
    pub fn manager_restore(&mut self) {
        if self.ui.manager.call.is_none() {
            return;
        }
        self.effects
            .push(Effect::Sync(SyncCommand::Manager(ManagerCall {
                tag: "restore".into(),
                method: "GET",
                path: "/api/manager".into(),
                body: None,
                with_stream: false,
            })));
    }

    /// A `manager.*` event.
    pub fn manager_event(&mut self, event: &Event) {
        if !event.kind.starts_with("manager.") || event.kind == "manager.acted" {
            return;
        }
        self.ui.manager.debug_dirty = true;
        self.refresh_manager_debug();
        if event.kind == "manager.session" {
            return;
        }
        let call_id = event.data["call_id"].as_str().unwrap_or("");
        let mine = self.ui.manager.call.as_ref().map(|c| c.id.clone());
        match mine {
            None => {
                // A call being started: its events can beat the reply.
                if self.ui.manager.starting && self.ui.manager.early.len() < 64 {
                    self.ui.manager.early.push(event.clone());
                }
            }
            Some(id) if id != call_id => {
                if event.kind == "manager.state" && event.data["active"].as_bool() == Some(true) {
                    let holder = event.data["holder"].as_str().unwrap_or("another client");
                    self.moved_to(holder.to_owned());
                }
            }
            Some(_) => self.apply_manager_event(event),
        }
    }

    fn moved_to(&mut self, holder: String) {
        let now = self.clock;
        self.clear_all();
        self.ui
            .manager
            .set_caption(now, None, Some(format!("Moved to {holder}")));
    }

    fn apply_manager_event(&mut self, event: &Event) {
        let now = self.clock;
        let d = &event.data;
        match event.kind.as_str() {
            "manager.state" => {
                if d["active"].as_bool() == Some(false) {
                    return self.clear_all();
                }
                let m = &mut self.ui.manager;
                m.awaiting = None;
                let phase = match d["phase"].as_str() {
                    Some("thinking") => CallPhase::Thinking,
                    Some("replying") => CallPhase::Replying,
                    _ => CallPhase::Idle,
                };
                if phase == CallPhase::Idle {
                    m.thinking_since = None;
                    m.cued = false;
                } else if m.phase == CallPhase::Idle {
                    m.thinking_since = Some(now);
                }
                m.phase = phase;
                if let Some(preview) = d.get("preview") {
                    m.preview = preview.is_object().then(|| preview.clone());
                }
                if let Some(call) = m.call.as_mut() {
                    if let Some(holder) = d["holder"].as_str() {
                        call.holder = holder.to_owned();
                    }
                }
                m.error = d["error"].is_object().then(|| Failure {
                    code: d["error"]["code"].as_str().unwrap_or("").to_owned(),
                    message: d["error"]["message"].as_str().unwrap_or("").to_owned(),
                    fix: d["error"]["fix"].as_str().unwrap_or("").to_owned(),
                });
                m.touch(now);
            }
            "manager.preview" => {
                self.ui.manager.preview = d.get("preview").filter(|p| p.is_object()).cloned();
            }
            "manager.caption" => {
                let text = d["text"].as_str().unwrap_or("").to_owned();
                let role = d["role"].as_str().unwrap_or("manager");
                let voice_mode = self
                    .ui
                    .manager
                    .call
                    .as_ref()
                    .is_some_and(|c| c.live || c.lfm)
                    || self.ui.manager.live_call
                    || self.ui.manager.lfm.active;
                if role == "user"
                    && voice_mode
                    && d.get("final").and_then(Value::as_bool).unwrap_or(true)
                    && ends_call(&text)
                {
                    self.stop_call();
                    return;
                }
                let caption = self.ui.manager.caption_mut(now);
                if role == "user" {
                    caption.user = Some(text);
                    caption.manager = None;
                } else {
                    caption.manager = Some(text);
                }
            }
            "manager.speech" => {
                if !self.ui.manager.audio_requested {
                    self.ui
                        .manager
                        .set_caption(now, None, d["text"].as_str().map(str::to_owned));
                    return;
                }
                let text = d["text"].as_str().unwrap_or("").trim().to_owned();
                if text.is_empty() {
                    return;
                }
                let turn = d["turn_id"].as_str().unwrap_or("").to_owned();
                let seq = d["seq"].as_u64().unwrap_or(0);
                let m = &mut self.ui.manager;
                m.last_turn = Some(turn.clone());
                m.awaiting = None;
                let at = m
                    .queue
                    .iter()
                    .position(|s| s.turn == turn && s.seq > seq)
                    .unwrap_or(m.queue.len());
                m.queue.insert(at, Sentence { turn, seq, text });
                self.pump_speech(now);
            }
            "manager.card" => {
                if d["card"].is_object() {
                    self.ui.manager.dropdown_open = true;
                }

                let m = &mut self.ui.manager;
                m.touch(now);
                match d["card"].as_object() {
                    None => m.card = None,
                    Some(_) => {
                        let value = d["card"].clone();
                        m.card = Some(CardState {
                            id: value["id"].as_str().unwrap_or("").to_owned(),
                            focused: value["focused"].as_bool().unwrap_or(true),
                            value,
                            shown: now,
                            collapsed: false,
                            scroll: 0,
                        });
                        // A new card closes the field: the moment has moved on.
                        m.field = None;
                    }
                }
            }
            "manager.navigate" => self.manager_navigate(d),
            _ => {}
        }
        self.sync_activity();
    }

    /// `manager.navigate`: move the view as a user click would, answer, then report the view.
    fn manager_navigate(&mut self, d: &Value) {
        let now = self.clock;
        let request = d["request_id"].as_str().unwrap_or("").to_owned();
        let back = d["back"].as_bool() == Some(true);
        let before = self.view_now();
        let target = if back {
            self.ui.manager.back.pop().or_else(|| {
                Some(View {
                    project: d["project"].as_str().map(str::to_owned),
                    session: d["session"].as_str().map(str::to_owned),
                    panel: d["panel"].as_str().map(str::to_owned),
                })
            })
        } else {
            Some(View {
                project: d["project"].as_str().map(str::to_owned),
                session: d["session"].as_str().map(str::to_owned),
                panel: d["panel"].as_str().map(str::to_owned),
            })
        };
        let result = match target {
            Some(view) => self.go_to(&view),
            None => Err("There is nowhere to go back to.".to_owned()),
        };
        if result.is_ok() && !back {
            let m = &mut self.ui.manager;
            m.back.push(before);
            if m.back.len() > 8 {
                m.back.remove(0);
            }
        }
        // Navigation closes any open card.
        self.ui.manager.card = None;
        self.ui.manager.touch(now);
        let body = match &result {
            Ok(()) => json!({ "request_id": request, "ok": true }),
            Err(reason) => json!({ "request_id": request, "ok": false, "reason": reason }),
        };
        self.call_core("navigate", "/api/manager/navigate/result", body);
        // The answer first, then the new view.
        self.sync_view();
    }

    fn view_now(&self) -> View {
        let v = self.client_view();
        View {
            project: v.project,
            session: v.session,
            panel: v.panel,
        }
    }

    fn go_to(&mut self, view: &View) -> Result<(), String> {
        if let Some(session) = &view.session {
            if !self.state.model.sessions.contains_key(session) {
                return Err(ROW_GONE.to_owned());
            }
            self.open_session(session);
        } else if let Some(project) = &view.project {
            let Some(index) = self.rail_project_ids().iter().position(|id| id == project) else {
                return Err("That project no longer exists.".to_owned());
            };
            self.rail_activate(index);
        }
        if let Some(panel) = view.panel.as_deref() {
            if matches!(panel, "files" | "file" | "diff") {
                self.execute("sidebar.tab.files");
            }
        }
        Ok(())
    }

    /// The answer to a call made through the supervisor.
    pub fn manager_reply(&mut self, tag: &str, result: Result<Value, ManagerError>) {
        let tag = if let Some(epoch) = tag.strip_prefix("start:") {
            if epoch.parse::<u64>().ok() != Some(self.ui.manager.start_epoch) {
                if result.is_ok() && !self.ui.manager.starting && self.ui.manager.call.is_none() {
                    let call_id = result
                        .as_ref()
                        .ok()
                        .and_then(|body| body["call_id"].as_str().map(str::to_owned));
                    self.stop_manager_call("stop", "/api/manager/stop", call_id);
                }
                return;
            }
            "start"
        } else {
            tag
        };
        let now = self.clock;
        match tag {
            "start" => {
                let talk = std::mem::take(&mut self.ui.manager.talk_after_start);
                let say = self.ui.manager.say_after_start.take();
                self.ui.manager.starting = false;
                match result {
                    Ok(body) => {
                        self.ui.manager.call = Some(Call {
                            id: body["call_id"].as_str().unwrap_or("").to_owned(),
                            holder: body["holder"].as_str().unwrap_or("").to_owned(),
                            live: body["mode"].as_str() == Some("live"),
                            lfm: body["mode"].as_str() == Some("lfm"),
                        });
                        // `/manager` opens quietly in the corner; a talk or a
                        // typed line takes the stage.
                        self.ui.manager.minimised = !self.ui.manager.dropdown_open;
                        self.ui.manager.tts_ok = true;
                        self.ui.manager.preview =
                            body.get("preview").filter(|p| p.is_object()).cloned();
                        for event in std::mem::take(&mut self.ui.manager.early) {
                            self.manager_event(&event);
                        }
                        let mode_live = body["mode"].as_str() == Some("live");
                        let mode_lfm = body["mode"].as_str() == Some("lfm");
                        if mode_live && self.ui.manager.audio_requested {
                            self.start_live();
                        }
                        if mode_lfm && self.ui.manager.audio_requested {
                            self.start_lfm();
                        }
                        if let Some(text) = say {
                            self.say(text, "typed", now);
                        }
                        if mode_live || mode_lfm {
                            // GPT-Live and LFM listen by themselves; the talk key only interrupts.
                        } else if talk && self.ui.manager.audio_requested {
                            self.open_mic();
                        } else if self.ui.manager.silent {
                            // Nothing to announce in a captured frame.
                        } else if let Some(key) = self
                            .manifest
                            .command("manager.talk")
                            .and_then(|c| c.tui_key().map(str::to_owned))
                        {
                            self.toast(Level::Info, format!("Manager is on. {key} to talk."));
                        }
                    }
                    Err(e) if e.code.as_deref() == Some("consent_required") => {
                        self.ui.manager.early.clear();
                        self.ask_consent(&e.body, talk, say);
                    }
                    Err(e) => {
                        self.ui.manager.early.clear();
                        if e.code.as_deref() == Some("manager_disabled") {
                            self.toast(Level::Info, MANAGER_OFF);
                        } else {
                            self.toast(Level::Error, format!("Manager: {}", e.message));
                        }
                    }
                }
            }
            "consent" => {
                let Some(held) = self.ui.manager.consent.take() else {
                    return;
                };
                match result {
                    Ok(_) => {
                        self.ui.manager.say_after_start = held.say;
                        self.start_call(held.talk);
                    }
                    Err(e) => self.toast(Level::Error, format!("Manager: {}", e.message)),
                }
            }
            "say" => {
                if let Err(e) = &result {
                    if e.code.as_deref() == Some("consent_required") {
                        let text = self
                            .ui
                            .manager
                            .caption
                            .as_ref()
                            .and_then(|c| c.user.clone());
                        self.ask_consent(&e.body, false, text);
                        self.ui.manager.awaiting = None;
                        return;
                    }
                }
                if let Err(e) = result {
                    let m = &mut self.ui.manager;
                    m.awaiting = None;
                    m.set_caption(now, None, Some(e.message));
                }
            }
            "debug_session" | "debug_refresh" => {
                let Ok(body) = result else {
                    self.toast(Level::Error, "Could not open the Manager session");
                    return;
                };
                let Ok(session) = serde_json::from_value::<crate::api::Session>(body) else {
                    return;
                };
                if tag == "debug_refresh" && !self.manager_debug_view() {
                    return;
                }
                let id = session.id.clone();
                self.state.model.sessions.insert(id.clone(), session);
                self.ui.manager.debug_session = Some(id.clone());
                if tag == "debug_session" {
                    self.ui.manager.dropdown_open = false;
                    self.ui.manager.dropdown_interactive = false;
                    self.open_session(&id);
                } else if self.viewed_id() != Some(id.as_str()) {
                    self.open_session(&id);
                } else {
                    self.effects
                        .push(Effect::Sync(SyncCommand::Select(Some(id))));
                }
            }
            "audio_stop" => {}
            "context" => {
                let Ok(body) = result else {
                    self.toast(
                        Level::Error,
                        "Could not read the Manager's context from Core",
                    );
                    return;
                };
                let title = body["title"]
                    .as_str()
                    .filter(|t| !t.is_empty())
                    .unwrap_or("Manager context")
                    .to_owned();
                let text = body["document"]
                    .as_str()
                    .filter(|t| !t.is_empty())
                    .unwrap_or("The Manager has no context yet.")
                    .to_owned();
                self.ui.manager.context = Some(ManagerContext {
                    title,
                    text,
                    top: 0,
                });
            }
            "restore" => {
                let Ok(body) = result else { return };
                let mine = self.ui.manager.call.as_ref().map(|c| c.id.clone());
                match body["call"]["call_id"].as_str() {
                    Some(id) if mine.as_deref() == Some(id) => {
                        self.ui.manager.preview = body["call"]
                            .get("preview")
                            .filter(|p| p.is_object())
                            .cloned();
                    }
                    Some(_) => {
                        let holder = body["call"]["holder"].as_str().unwrap_or("another client");
                        self.moved_to(holder.to_owned());
                    }
                    None => self.clear_all(),
                }
            }
            _ => {
                // activity, cancel, dismiss, navigate result, stop: best effort.
                if let Err(e) = result {
                    if e.code.as_deref() == Some("not_holder") {
                        self.clear_all();
                    }
                }
            }
        }
        self.sync_activity();
    }

    /// Tell Core when the user starts or stops talking, or the Manager speaking starts or ends.
    fn sync_activity(&mut self) {
        let m = &self.ui.manager;
        if m.call.is_none() {
            return;
        }
        let now = (m.mic == Mic::Listening, m.speaking);
        if now == m.reported {
            return;
        }
        self.ui.manager.reported = now;
        self.call_core(
            "activity",
            "/api/manager/activity",
            json!({ "listening": now.0, "speaking": now.1 }),
        );
    }

    // ---- time -----------------------------------------------------------------------------------

    /// What the indicator shows now, `None` when it should not be there.
    pub fn indicator_target(&self, now: Instant) -> Option<IndicatorState> {
        let m = &self.ui.manager;
        if let Some(pin) = m.pin {
            return pin.map(|(state, _)| state);
        }
        if m.starting || m.lfm.loading || (m.live_call && !crate::live::is_open()) {
            return Some(IndicatorState::Thinking);
        }
        // Waves only while the voice is connected: a disconnected voice is a still, quiet mark.
        if !m.voice_connected() {
            return (m.call.is_some() || m.dropdown_open).then_some(IndicatorState::Still);
        }
        if m.call.is_none() && m.dropdown_open {
            return Some(IndicatorState::Idle);
        }
        m.call.as_ref()?;
        if m.lfm.active {
            use crate::lfm::LfmStatus;
            return Some(if m.mic_muted {
                IndicatorState::Muted
            } else {
                match m.lfm.status {
                    LfmStatus::Speaking => IndicatorState::Speaking,
                    LfmStatus::Thinking | LfmStatus::Tool(_) => IndicatorState::Thinking,
                    LfmStatus::Listening | LfmStatus::Interrupted => IndicatorState::Listening,
                    LfmStatus::Error(_) => IndicatorState::Idle,
                }
            });
        }
        if m.live_call {
            let levels = crate::live::levels();
            if levels.as_ref().is_some_and(|l| l.speaking(now)) {
                return Some(IndicatorState::Speaking);
            }
            if levels.is_some() && m.phase == CallPhase::Idle && !m.mic_muted {
                return Some(IndicatorState::Listening);
            }
            if levels.is_some() && m.phase == CallPhase::Idle && m.mic_muted {
                return Some(IndicatorState::Muted);
            }
        }
        if m.listening() {
            return Some(IndicatorState::Listening);
        }
        if m.speaking {
            return Some(IndicatorState::Speaking);
        }
        if m.phase != CallPhase::Idle
            || m.mic == Mic::Transcribing
            || m.mic == Mic::Stopping
            || m.awaiting
                .is_some_and(|at| now.saturating_duration_since(at) < AWAITING)
            || m.playing.is_some()
            || !m.queue.is_empty()
        {
            return Some(IndicatorState::Thinking);
        }
        if m.field.is_some() || m.focused_card() {
            return Some(IndicatorState::Idle);
        }
        // A call is open, so the stage is there even when the exchange is quiet:
        // large while focused, small in the corner while minimised.
        Some(IndicatorState::Idle)
    }

    /// Who the header dot grid colours for right now and the measured level (0..1).
    /// None means nobody is speaking (quiet call, silence, thinking): all dots grey.
    pub fn manager_wave(&self, now: Instant) -> (Option<WaveSpeaker>, f32) {
        let m = &self.ui.manager;
        if let Some(pin) = m.pin {
            return match pin {
                Some((state, level)) => (
                    match state {
                        IndicatorState::Listening => Some(WaveSpeaker::User),
                        IndicatorState::Speaking => Some(WaveSpeaker::Manager),
                        _ => None,
                    },
                    level.clamp(0.0, 1.0),
                ),
                None => (None, 0.0),
            };
        }
        let live = if m.live_call {
            crate::live::levels()
        } else {
            None
        };
        let live_speaking = live.as_ref().is_some_and(|l| l.speaking(now));
        let lfm_speaking = m.lfm.active && matches!(m.lfm.status, crate::lfm::LfmStatus::Speaking);
        if lfm_speaking {
            return (
                Some(WaveSpeaker::Manager),
                m.lfm.speech_level.clamp(0.0, 1.0),
            );
        }
        if m.speaking || m.playing.is_some() || live_speaking {
            let level = live
                .as_ref()
                .map(|l| l.speech())
                .filter(|v| *v > 0.0)
                .unwrap_or_else(|| m.playback.level())
                .max(if live_speaking || m.speaking {
                    m.indicator.level
                } else {
                    0.0
                });
            return (Some(WaveSpeaker::Manager), level.clamp(0.0, 1.0));
        }
        let lfm_mic = if m.lfm.active && !m.lfm.loading && !m.mic_muted {
            m.lfm.mic_level.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if lfm_mic > 0.03 {
            return (Some(WaveSpeaker::User), lfm_mic);
        }
        let lfm_listening = m.lfm.active
            && !m.lfm.loading
            && matches!(
                m.lfm.status,
                crate::lfm::LfmStatus::Listening | crate::lfm::LfmStatus::Interrupted
            );
        let live_listening = m.live_call && m.phase == CallPhase::Idle && !m.mic_muted;
        if m.listening() || lfm_listening || live_listening {
            let mic = live.as_ref().map_or(m.mic_level, |l| l.mic());
            if mic > 0.01 {
                return (Some(WaveSpeaker::User), mic.clamp(0.0, 1.0));
            }
        }
        (None, 0.0)
    }

    /// The caption word for a state, where the indicator cannot say it itself.
    pub fn indicator_word(&self, now: Instant) -> Option<&'static str> {
        let plain = self.theme.opts.reduced_motion
            || self.theme.mono()
            || self.theme.opts.tier != crate::theme::Tier::TrueColor
            || self.theme.opts.ascii;
        if !plain {
            return None;
        }
        self.indicator_target(now).and_then(IndicatorState::word)
    }

    /// One quiet hint line under the indicator: the current state's keys, including
    /// how to end the call. Wording is shared with NSH; only key labels differ.
    pub fn manager_hint(&self) -> String {
        let m = &self.ui.manager;
        if m.consent.is_some() {
            return "enter accept · esc cancel".to_owned();
        }
        if self.manager_connecting() {
            return "esc end".to_owned();
        }
        if m.call.is_none() {
            return String::new();
        }
        let key = |id: &str| {
            self.manifest
                .command(id)
                .and_then(|c| c.tui_key())
                .unwrap_or("")
                .to_owned()
        };
        let talk = key("manager.talk");
        let stop_speech = key("manager.speech_stop");
        let cancel = key("manager.turn_cancel");
        let dismiss = key("manager.card_dismiss");
        let mut parts: Vec<String> = Vec::new();
        if m.minimised {
            parts.push(if m.card.is_some() {
                format!("{talk} open")
            } else {
                format!("{talk} talk")
            });
            if m.speaking {
                parts.push(format!("{stop_speech} stop"));
            }
            parts.push("esc end".to_owned());
            return parts.join(" · ");
        }
        if m.field.is_some() {
            return "enter send · esc end".to_owned();
        }
        if m.listening() {
            return "space send · type to type · esc end".to_owned();
        }
        if m.focused_card() {
            let max = self.card_max_n();
            if max == 1 {
                parts.push("1 open".to_owned());
            } else if max > 1 {
                parts.push(format!("1-{} open", max.min(9)));
            }
            parts.push("space talk".to_owned());
            parts.push(format!("{dismiss} dismiss"));
            parts.push("esc end".to_owned());
            return parts.join(" · ");
        }
        if m.speaking {
            return format!("space talk · {stop_speech} stop · esc end");
        }
        if m.phase != CallPhase::Idle {
            return format!("space talk · {cancel} cancel · esc end");
        }
        "space talk · esc end".to_owned()
    }

    /// Is the connection down while a call is held?
    pub fn manager_reconnecting(&self) -> bool {
        self.ui.manager.call.is_some() && !self.state.connection.is_live()
    }

    /// Do frames need to run? Only while something of the Manager is moving.
    pub fn manager_animating(&self, now: Instant) -> bool {
        let m = &self.ui.manager;
        if self.theme.opts.reduced_motion || m.pin.is_some() || m.header_pin.is_some() {
            return false;
        }
        // The collapse after a call stops runs even after the call/indicator are gone.
        if m.header_end_pending
            || m.header_ending_start
                .is_some_and(|start| now.saturating_duration_since(start) < HEADER_ENDING)
        {
            return true;
        }
        if !m.live() {
            return false;
        }
        // Every call state animates: starting ripple, listening breath, thinking sweep, speaking wave.
        if m.call.is_some() || m.starting {
            return true;
        }
        let target = self.indicator_target(now);
        // An idle call left in the background stays still (no frame clock); the
        // dropdown being open means the user is looking, so even idle waves travel.
        let idle_wave = m.dropdown_open
            && matches!(target, Some(IndicatorState::Idle))
            && m.indicator.visible();
        if idle_wave || m.indicator.moving(target) {
            return true;
        }
        if m.anim_until.is_some_and(|until| now < until) {
            return true;
        }
        m.caption.as_ref().is_some_and(|c| {
            let age = now.saturating_duration_since(c.since);
            !m.exchange(now) && age >= CAPTION_QUIET && age < CAPTION_QUIET + CAPTION_FADE
        })
    }

    /// Advance the header control's mode, animations and cross-fade.
    fn advance_header(&mut self, now: Instant, reduced: bool) {
        if self.ui.manager.header_end_pending {
            self.ui.manager.header_end_pending = false;
            self.ui.manager.header_ending_start = Some(now);
        }
        let ending_active = self
            .ui
            .manager
            .header_ending_start
            .is_some_and(|start| now.saturating_duration_since(start) < HEADER_ENDING);
        if self.ui.manager.header_ending_start.is_some() && !ending_active {
            self.ui.manager.header_ending_start = None;
        }
        if let Some(start) = self.ui.manager.header_interrupt_start {
            if now.saturating_duration_since(start) >= HEADER_INTERRUPT {
                self.ui.manager.header_interrupt_start = None;
            }
        }
        let interrupting = self.ui.manager.header_interrupt_start.is_some();
        let call_active = self.ui.manager.call.is_some() || self.ui.manager.starting;
        if self.ui.manager.header_call_active
            && !call_active
            && self.ui.manager.header_mode != HeaderMode::Ending
        {
            let from = self.ui.manager.header_mode;
            let m = &mut self.ui.manager;
            m.ending_from = from;
            m.header_mode = HeaderMode::Ending;
            m.header_prev = HeaderMode::Ending;
            m.header_prev_t = 0.0;
            m.header_mix = 1.0;
            m.header_t = 0.0;
            m.header_last = None;
            m.header_ending_start = Some(now);
        }
        self.ui.manager.header_call_active = call_active;
        let ending = self.ui.manager.header_ending_start.is_some();
        let connecting = self.manager_connecting()
            || matches!(self.ui.manager.mic, Mic::Checking | Mic::Opening);
        let phase_thinking = self.ui.manager.phase == CallPhase::Thinking;
        let (speaker, _) = self.manager_wave(now);
        let mode = if let Some(pin) = self.ui.manager.header_pin {
            pin
        } else if ending {
            HeaderMode::Ending
        } else if interrupting {
            HeaderMode::Interrupt
        } else if !call_active {
            if self.ui.wake {
                HeaderMode::IdleOn
            } else {
                HeaderMode::IdleOff
            }
        } else if connecting {
            HeaderMode::Starting
        } else if matches!(speaker, Some(WaveSpeaker::User)) {
            HeaderMode::UserSpeaking
        } else if matches!(speaker, Some(WaveSpeaker::Manager)) {
            HeaderMode::ManagerSpeaking
        } else if phase_thinking {
            HeaderMode::Thinking
        } else {
            HeaderMode::Listening
        };
        let dt = self
            .ui
            .manager
            .header_last
            .map_or(0.0, |last| {
                now.saturating_duration_since(last).as_secs_f32()
            })
            .min(0.1);
        let m = &mut self.ui.manager;
        m.header_last = Some(now);
        if m.header_pin.is_some() {
            m.header_prev = mode;
            m.header_mode = mode;
            m.header_prev_t = m.header_t;
            m.header_mix = 1.0;
            m.header_t = m.header_time_pin.unwrap_or_else(|| mode.representative_t());
            return;
        }
        if mode != m.header_mode {
            m.header_prev = m.header_mode;
            m.header_prev_t = m.header_t;
            m.header_mode = mode;
            m.header_mix = if reduced { 1.0 } else { 0.0 };
            m.header_t = 0.0;
        } else if !reduced {
            m.header_t += dt;
        }
        if reduced {
            m.header_mix = 1.0;
            m.header_t = m.header_time_pin.unwrap_or_else(|| mode.representative_t());
        } else if let Some(t) = m.header_time_pin {
            m.header_t = t;
            m.header_mix = 1.0;
        } else if m.header_mix < 1.0 {
            m.header_mix = (m.header_mix + dt / 0.2).min(1.0);
        }
    }

    /// Advance the indicator to `now`. Called by the renderer before it draws.
    pub fn manager_frame(&mut self, now: Instant) {
        let reduced = self.theme.opts.reduced_motion;
        self.advance_header(now, reduced);
        if !self.ui.manager.live() {
            return;
        }
        let target = self.indicator_target(now);
        let wave = self.manager_wave(now);
        let m = &mut self.ui.manager;
        if let Some(pin) = m.pin {
            match pin {
                Some((state, level)) => {
                    m.indicator.pin(state, level);
                    m.wave_level = level.clamp(0.0, 1.0);
                    m.wave_mix = match state {
                        IndicatorState::Listening => 0.0,
                        IndicatorState::Speaking => 1.0,
                        _ => m.wave_mix,
                    };
                }
                None => {
                    m.indicator = Indicator::default();
                    m.wave_level = 0.0;
                }
            }
            return;
        }
        let live = if m.live_call {
            crate::live::levels()
        } else {
            None
        };
        let raw = match target {
            Some(IndicatorState::Listening) => live.as_ref().map_or(m.mic_level, |l| l.mic()),
            Some(IndicatorState::Speaking) => live
                .as_ref()
                .map_or_else(|| m.playback.level(), |l| l.speech()),
            _ => 0.0,
        };
        m.indicator.advance(now, target, raw, reduced);
        let (speaker, raw_wave) = wave;
        let target_mix = match speaker {
            Some(WaveSpeaker::User) => 0.0,
            Some(WaveSpeaker::Manager) => 1.0,
            None => m.wave_mix,
        };
        if reduced {
            m.wave_level = raw_wave.clamp(0.0, 1.0);
            m.wave_mix = target_mix;
            m.wave_last = Some(now);
        } else {
            let dt = m
                .wave_last
                .map_or(0.0, |last| {
                    now.saturating_duration_since(last).as_secs_f32()
                })
                .min(0.1);
            m.wave_last = Some(now);
            let tau = if raw_wave > m.wave_level { 0.05 } else { 0.20 };
            let k = 1.0 - (-dt / tau).exp();
            m.wave_level += (raw_wave.clamp(0.0, 1.0) - m.wave_level) * k;
            let km = 1.0 - (-dt / 0.20).exp();
            m.wave_mix += (target_mix - m.wave_mix) * km;
        }
    }

    /// The slow clock (and the frame clock while animating). True when something changed.
    pub fn manager_tick(&mut self, now: Instant) -> bool {
        if self.ui.manager.debug_dirty {
            self.refresh_manager_debug();
        }
        let mut changed = self.lfm_tick();
        if !self.ui.manager.live() {
            return changed;
        }
        if self.ui.manager.live_call {
            if let Some(why) = crate::live::take_lost() {
                self.end_live();
                self.ui.manager.error = Some(Failure {
                    code: "live_lost".into(),
                    message: why,
                    fix: "Start the call again.".into(),
                });
                changed = true;
            }
        }
        // Playback has begun: the sentence is now the caption and the indicator speaks.
        if let Some(p) = self.ui.manager.playing.as_ref() {
            if p.audio && !p.shown && self.ui.manager.playback.started() {
                let text = p.text.clone();
                let m = &mut self.ui.manager;
                m.set_caption_manager(now, text);
                m.speaking = true;
                if let Some(p) = m.playing.as_mut() {
                    p.shown = true;
                }
                changed = true;
            }
        }
        // A sentence that is only read moves on when its time is up.
        if self
            .ui
            .manager
            .playing
            .as_ref()
            .is_some_and(|p| !p.audio && p.until.is_some_and(|until| now >= until))
        {
            self.ui.manager.playing = None;
            self.pump_speech(now);
            changed = true;
        }
        let m = &mut self.ui.manager;
        // An unfocused card nobody engaged goes back to its caption.
        if let Some(card) = m.card.as_mut() {
            if !card.focused
                && !card.collapsed
                && now.saturating_duration_since(card.shown) >= UNFOCUSED_CARD
            {
                card.collapsed = true;
                let line = card_caption(&card.value);
                m.set_caption(now, None, line);
                changed = true;
            }
        }
        if m.awaiting
            .is_some_and(|at| now.saturating_duration_since(at) >= AWAITING)
        {
            m.awaiting = None;
            changed = true;
        }
        // The exchange has gone quiet: the caption goes, after a fade.
        if !m.exchange(now) {
            if let Some(caption) = &m.caption {
                if now.saturating_duration_since(caption.since) >= CAPTION_QUIET + CAPTION_FADE {
                    m.caption = None;
                    changed = true;
                } else if now.saturating_duration_since(caption.since) >= CAPTION_QUIET {
                    changed = true;
                }
            }
        }
        // A soft cue once thinking has gone on for a second.
        let thinking = m.phase != CallPhase::Idle && !m.speaking && m.playing.is_none();
        if thinking {
            if let Some(since) = m.thinking_since {
                if !m.cued && now.saturating_duration_since(since) >= THINKING_CUE && !m.silent {
                    m.cued = true;
                    if self.ui.sound {
                        self.effects.push(Effect::Sound(Sound::Thinking));
                    }
                }
            }
        }
        if self.ui.manager.indicator.visible() {
            changed = true;
        }
        self.sync_activity();
        changed
    }
}

impl ManagerUi {
    fn set_caption_manager(&mut self, now: Instant, text: String) {
        let caption = self.caption_mut(now);
        caption.manager = Some(text);
    }
}

/// The one line a card is remembered by once it has collapsed.
pub fn card_caption(card: &Value) -> Option<String> {
    let handle = card["handle"].as_str().unwrap_or("A session");
    match card["type"].as_str()? {
        "approval" => Some(format!(
            "{handle}: {}",
            card["summary"].as_str().unwrap_or("needs your approval")
        )),
        "question" => Some(format!(
            "{handle}: {}",
            card["question"].as_str().unwrap_or("has a question")
        )),
        _ => card["title"].as_str().map(str::to_owned),
    }
}

/// A spoken "that's all" ends the call, like the End button and the stop key.
/// Only the words are matched; nothing else is sent.
pub fn ends_call(text: &str) -> bool {
    let words: String = text
        .to_lowercase()
        .replace(['\'', '\u{2019}'], "")
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    matches!(
        words.as_str(),
        "thats all"
            | "that is all"
            | "thats all for now"
            | "that is all for now"
            | "end the call"
            | "hang up"
            | "goodbye"
            | "bye"
    )
}

// ---- Settings › Manager ---------------------------------------------------------------------

impl App {
    pub fn manager_debug_view(&self) -> bool {
        self.viewed_id()
            .is_some_and(|id| self.ui.manager.debug_session.as_deref() == Some(id))
    }

    fn refresh_manager_debug(&mut self) {
        if !self.manager_debug_view() {
            return;
        }
        if self
            .ui
            .manager
            .debug_refreshed
            .is_some_and(|at| self.clock.saturating_duration_since(at) < Duration::from_millis(750))
        {
            return;
        }
        self.ui.manager.debug_refreshed = Some(self.clock);
        self.ui.manager.debug_dirty = false;
        self.effects
            .push(Effect::Sync(SyncCommand::Manager(ManagerCall {
                tag: "debug_refresh".into(),
                method: "GET",
                path: "/api/manager/session".into(),
                body: None,
                with_stream: false,
            })));
    }

    fn toggle_manager_dropdown(&mut self) {
        let m = &mut self.ui.manager;
        m.menu_open = false;
        m.menu_index = 0;
        m.dropdown_open = !m.dropdown_open;
        m.dropdown_interactive = m.dropdown_open;
        m.minimised = !m.dropdown_open;
        if m.dropdown_open {
            m.field.get_or_insert_with(Composer::new);
            m.indicator.pin(IndicatorState::Idle, 0.2);
        }
        m.touch(self.clock);
        if m.dropdown_open && m.voice_enabled && !m.audio_requested {
            self.start_call(true);
        }
    }

    fn toggle_manager_audio(&mut self) {
        self.set_manager_audio(!self.ui.manager.voice_connected());
    }

    /// `manager.mute_toggle`: the live voice stays connected; only the microphone stops or resumes.
    fn toggle_manager_mute(&mut self) {
        let lfm = self.ui.manager.lfm.active && !self.ui.manager.lfm.loading;
        if !self.ui.manager.live_call && !lfm {
            return;
        }
        let muted = !self.ui.manager.mic_muted;
        self.ui.manager.mic_muted = muted;
        if lfm {
            crate::lfm::set_muted(muted);
        } else {
            crate::live::set_muted(muted);
        }
        self.ui.manager.touch(self.clock);
    }

    /// The Voice toggle and the indicator's **Stop** share this one path.
    fn set_manager_audio(&mut self, on: bool) {
        self.ui.manager.voice_enabled = on;
        if on {
            if !self.ui.manager.voice_connected() {
                self.talk();
            }
        } else {
            self.end_live();
            let call_id = self.ui.manager.call.as_ref().map(|c| c.id.clone());
            let lfm = self.ui.manager.lfm.active;
            if lfm {
                self.end_lfm(Some((
                    "audio_stop",
                    "/api/manager/live/stop",
                    call_id.clone(),
                )));
            }
            self.cancel_listening();
            self.silence(self.clock);
            self.ui.manager.audio_requested = false;
            if call_id.is_some() && !lfm {
                self.stop_manager_call("audio_stop", "/api/manager/live/stop", call_id);
            }
        }
    }

    pub fn manager_connecting(&self) -> bool {
        self.ui.manager.starting
            || self.ui.manager.lfm.loading
            || (self.ui.manager.live_call && !crate::live::is_open())
    }

    fn manager_scroll_details(&mut self, delta: isize) {
        let m = &mut self.ui.manager;
        m.details_scroll = m
            .details_scroll
            .saturating_add_signed(delta)
            .min(m.details_max.get());
    }

    pub fn manager_dropdown_text(&self) -> String {
        let m = &self.ui.manager;
        let mut lines = Vec::new();
        if m.lfm.loading {
            lines.push(crate::lfm::LOADING.into());
        } else if self.manager_connecting() {
            lines.push("Connecting…".into());
        }
        if let Some(error) = &m.error {
            lines.push(error.message.clone());
        }
        if let Some(caption) = &m.caption {
            if let Some(text) = caption.manager.as_ref().or(caption.user.as_ref()) {
                lines.push(text.clone());
            }
        }
        if lines.is_empty() {
            lines.push(
                if m.speaking {
                    "Speaking"
                } else if (m.live_call || m.lfm.active) && m.mic_muted {
                    "Muted"
                } else if m.listening()
                    || (m.lfm.active
                        && !m.lfm.loading
                        && matches!(
                            m.lfm.status,
                            crate::lfm::LfmStatus::Listening | crate::lfm::LfmStatus::Interrupted
                        ))
                {
                    "Listening"
                } else if m.phase != CallPhase::Idle {
                    "Thinking"
                } else {
                    "Ready"
                }
                .into(),
            );
        }
        // The Manager's model context is not shown here: it is the debug session view (Open Manager session).
        lines.join("\n")
    }

    pub fn manager_details_text(&self) -> String {
        let m = &self.ui.manager;
        let mut sections = Vec::new();
        if m.lfm.loading {
            sections.push(crate::lfm::LOADING.to_owned());
        } else if self.manager_connecting() {
            sections.push("Connecting…".to_owned());
        }
        if let Some(error) = &m.error {
            sections.push(format!("{}\n{}", error.message, error.fix));
        }
        if let Some(c) = &m.caption {
            if let Some(user) = &c.user {
                sections.push(format!("You\n{user}"));
            }
            if let Some(text) = &c.manager {
                sections.push(format!("Manager\n{text}"));
            }
        }
        if let Some(p) = &m.preview {
            let fallback = p["lines"]
                .as_array()
                .map(|v| {
                    v.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            let text = p["text"].as_str().unwrap_or(&fallback);
            let clipped = if p["details_clipped"].as_bool() == Some(true) {
                "Earlier content omitted.\n"
            } else {
                ""
            };
            sections.push(format!(
                "Model context · {}\n{clipped}{text}",
                p["source"].as_str().unwrap_or("Response")
            ));
            if let Some(tool) = p.get("tool").filter(|t| t.is_object()) {
                sections.push(format!(
                    "Tool · {} · {}\n{}{}",
                    tool["name"].as_str().unwrap_or("tool"),
                    tool["status"].as_str().unwrap_or("running"),
                    tool["arguments"].as_str().unwrap_or(""),
                    if tool["clipped"].as_bool() == Some(true) {
                        "\nArguments clipped; full details in Manager context."
                    } else {
                        ""
                    }
                ));
            }
        }
        if sections.is_empty() {
            sections.push("Ready".to_owned());
        }
        sections.join("\n\n")
    }

    /// The value shown for a Manager row of Settings, from Core's config.
    pub fn manager_setting_value(&self, id: &str) -> Option<String> {
        let values = &self.state.config.as_ref()?["values"]["manager"];
        match id {
            "manager.enabled" => Some(
                if values["enabled"].as_bool().unwrap_or(false) {
                    "on"
                } else {
                    "off"
                }
                .into(),
            ),
            "manager.mode" => Some(values["mode"].as_str().unwrap_or("lfm").into()),
            "manager.lfm_warm" | "manager.live_warm" => Some(
                if values[&id["manager.".len()..]].as_bool().unwrap_or(false) {
                    "on"
                } else {
                    "off"
                }
                .into(),
            ),
            "manager.effort" => Some(values["effort"].as_str().unwrap_or("medium").into()),
            "manager.model" => Some(
                values["model"]
                    .as_str()
                    .unwrap_or("copilot/gpt-6-luna")
                    .into(),
            ),
            _ => None,
        }
    }

    pub(crate) fn manager_set_config(&mut self, revision: String, path: &str, value: Value) {
        if !self.writable() {
            self.toast(Level::Warning, crate::app::READ_ONLY);
            return;
        }
        self.effects.push(Effect::Sync(SyncCommand::PatchConfig {
            revision,
            path: path.to_owned(),
            value,
        }));
    }

    /// Left and right, or enter: flip the switch or step through the choices.
    pub(crate) fn manager_setting_change(&mut self, id: &str, step: isize) {
        let Some(revision) = self
            .state
            .config
            .as_ref()
            .and_then(|c| c["revision"].as_str().map(str::to_owned))
        else {
            self.toast(Level::Warning, "Configuration is not loaded");
            return;
        };
        match id {
            "manager.enabled" => {
                let on = self.manager_setting_value(id).as_deref() == Some("on");
                self.manager_set_config(revision, "manager.enabled", json!(!on));
            }
            "manager.lfm_warm" | "manager.live_warm" => {
                let on = self.manager_setting_value(id).as_deref() == Some("on");
                self.manager_set_config(revision, id, json!(!on));
            }
            "manager.mode" | "manager.effort" => {
                let choices: &[&str] = if id == "manager.mode" {
                    &["lfm", "live", "pipeline"]
                } else {
                    &["low", "medium", "high", "xhigh"]
                };
                let now = self.manager_setting_value(id).unwrap_or_default();
                let at = choices.iter().position(|c| *c == now).unwrap_or(0) as isize;
                let next =
                    choices[(at + step.signum()).rem_euclid(choices.len() as isize) as usize];
                self.manager_set_config(revision, id, json!(next));
            }
            _ => {}
        }
    }

    pub(crate) fn manager_edit_model(&mut self) {
        let Some(config) = &self.state.config else {
            self.toast(Level::Warning, "Configuration is not loaded");
            return;
        };
        let Some(revision) = config["revision"].as_str().map(str::to_owned) else {
            return;
        };
        let current = self
            .manager_setting_value("manager.model")
            .unwrap_or_default();
        let mut buf = Composer::new();
        buf.set_text(&current);
        let restore = self.restore_point();
        self.ui.edit = Some(crate::ui::TextEdit {
            label: "Manager model (provider/model)".into(),
            target: crate::ui::EditTarget::ManagerModel { revision },
            buf,
            restore,
        });
    }
}

/// `state[:level]` or `none`: how `--dump-frame` holds the indicator for a screenshot.
/// States are `listening`, `thinking`, `speaking` and `idle`; the level is 0 to 1.
pub fn parse_pin(spec: &str) -> Option<Option<(IndicatorState, f32)>> {
    let spec = spec.trim();
    if spec == "none" {
        return Some(None);
    }
    let (name, level) = spec.split_once(':').unwrap_or((spec, "0.6"));
    let state = match name {
        "listening" => IndicatorState::Listening,
        "thinking" => IndicatorState::Thinking,
        "speaking" => IndicatorState::Speaking,
        "idle" => IndicatorState::Idle,
        "still" => IndicatorState::Still,
        "muted" => IndicatorState::Muted,
        _ => return None,
    };
    Some(Some((state, level.parse::<f32>().ok()?.clamp(0.0, 1.0))))
}

impl App {
    /// Show the privacy notice; nothing is sent and no microphone opens until it is accepted.
    fn ask_consent(&mut self, body: &Value, talk: bool, say: Option<String>) {
        let c = &body["consent"];
        self.ui.manager.consent = Some(Consent {
            notice: c["notice"].as_str().unwrap_or("").to_owned(),
            provider: c["provider"].as_str().unwrap_or("").to_owned(),
            version: c["version"].clone(),
            talk,
            say,
        });
    }

    fn answer_consent(&mut self, accept: bool) {
        if !accept {
            // Esc cancels the start and nothing is sent.
            self.ui.manager.consent = None;
            return;
        }
        let Some((version, provider)) = self
            .ui
            .manager
            .consent
            .as_ref()
            .map(|c| (c.version.clone(), c.provider.clone()))
        else {
            return;
        };
        let mut body = json!({ "accept": true, "version": version });
        if provider == "codex" {
            body["provider"] = json!("codex"); // the GPT-Live notice, not the Manager model's
        }
        self.effects
            .push(Effect::Sync(SyncCommand::Manager(ManagerCall {
                tag: "consent".into(),
                method: "POST",
                path: "/api/manager/consent".into(),
                body: Some(body),
                with_stream: false,
            })));
    }
}
