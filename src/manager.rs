//! The Manager in the TUI (docs/manager.md section 10): state and behaviour.
//!
//! The Manager is a voice agent above all sessions. Here it is two layers
//! painted over the app and nothing more: a braille dot matrix in the header
//! and at most one card modal. This module is the model of those layers and
//! every way into them: the `manager.*` events, the keys taken while a card
//! modal is open, the voice flow, navigation, and the calls to Core. Drawing is
//! `stage.rs` (the header dot matrix, the modal and the menu).
//!
//! At rest, with no call, nothing here runs: no key is taken but the Manager's
//! own shortcuts, no tick does work and no frame is requested.

use std::cell::Cell;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use serde_json::{json, Value};

use crate::actions::{ActionDone, ApiCall};
use crate::api::Event;
use crate::app::{App, Effect, Sound};
use crate::composer::Composer;
use crate::indicator::{Indicator, IndicatorState};
use crate::sync::{Command as SyncCommand, ManagerCall, ManagerError};
use crate::ui::{Level, Target};

/// Capture generations of the Manager start here, clear of dictation's own.
pub const CAPTURE_BASE: u64 = 1 << 48;

/// Thinking this long earns a soft cue, so silence never reads as a dropped call.
const THINKING_CUE: Duration = Duration::from_secs(1);
/// A `say` that Core has not answered with a phase change yet still reads as thinking.
const AWAITING: Duration = Duration::from_secs(8);
pub const VOICE_UNAVAILABLE: &str =
    "Voice isn't set up. Type instead, or set it up in Settings \u{203a} Dictation.";
pub const MANAGER_OFF: &str = "Manager is off. Turn it on in Settings \u{203a} Manager.";
pub const ROW_GONE: &str = "That session no longer exists.";
pub const CARD_STALE: &str = "That card has changed";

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
            Self::Thinking => 1.7,
            Self::Interrupt => 0.16,
            Self::Ending => 0.20,
        }
    }
}

/// How long the closing dots take to collapse and fade back to idle.
pub const HEADER_ENDING: Duration = Duration::from_millis(400);
/// How long the barge-in interrupt transition takes before the header follows the user.
pub const HEADER_INTERRUPT: Duration = Duration::from_millis(350);
/// The working handoff sweep: energy enters from the edges and turns green.
pub const WORKING_HANDOFF_SECS: f32 = 0.6;
/// The hover word's left-to-right reveal/shimmer.
pub const HOVER_SECS: f32 = 0.35;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CallPhase {
    #[default]
    Idle,
    Thinking,
    Replying,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub id: String,
    pub holder: String,
    /// Voice modes (duplex, live and cascade) carry voice over the live audio route.
    pub live: bool,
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

#[derive(Debug, Clone)]
pub struct CardState {
    pub id: String,
    pub value: Value,
    pub focused: bool,
    pub shown: Instant,
    /// First visible line of a long body.
    pub scroll: usize,
    /// The selected choices option (arrows); 0 before the user moves it.
    pub choice: usize,
    /// The most the body can scroll, set by the renderer.
    pub max_scroll: Cell<usize>,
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
    /// The Manager control's right-click menu is open.
    pub menu_open: bool,
    /// The keyboard-selected item of that menu.
    pub menu_index: usize,
    pub audio_requested: bool,
    pub voice_enabled: bool,
    pub debug_session: Option<String>,
    debug_refreshed: Option<Instant>,
    debug_dirty: bool,
    start_epoch: u64,
    /// When the last `/api/manager/wake` request was sent, for its diagnostics.
    wake_start: Option<Instant>,
    talk_after_start: bool,
    say_after_start: Option<String>,
    early: Vec<Event>,
    pub phase: CallPhase,
    /// The Manager has a turn or delegated voice work in flight (`working` on
    /// `manager.state` / `GET /api/manager`; absent means false).
    pub working: bool,
    /// Seconds since the working handoff began (clamped), for the green sweep.
    pub working_t: f32,
    working_was_active: bool,
    /// Hover word reveal/shimmer progress, reset when the pointer leaves.
    pub hover_t: f32,
    hover_last: Option<Instant>,
    pub error: Option<Failure>,
    pub awaiting: Option<Instant>,
    /// The header dot-grid waveform's two lanes, each eased (fast attack, slow
    /// release): the user's blue microphone level and the Manager's violet voice.
    /// Both can be lit at once, as in a barge-in.
    pub wave_user: f32,
    pub wave_mgr: f32,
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
    /// Core holds the call and this client only carries its audio (`live.rs`).
    pub live_call: bool,
    /// The microphone is muted for the live voice; the connection stays open. Cleared on disconnect.
    pub mic_muted: bool,
    pub speaking: bool,
    pub card: Option<CardState>,
    /// The most recently dismissed card, from `GET /api/manager` or a local dismiss.
    pub last_card: Option<Value>,
    /// A notice shown in the modal (for example a stale choices card).
    pub card_notice: Option<String>,
    closed_by_client: Option<String>,
    /// Whether the user's microphone lane was active on the previous frame.
    user_talking: bool,
    last_user_said: Option<String>,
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
}

impl Default for ManagerUi {
    fn default() -> Self {
        Self {
            call: None,
            starting: false,
            menu_open: false,
            menu_index: 0,
            audio_requested: false,
            voice_enabled: true,
            debug_session: None,
            debug_refreshed: None,
            debug_dirty: false,
            start_epoch: 0,
            wake_start: None,
            talk_after_start: false,
            say_after_start: None,
            early: Vec::new(),
            phase: CallPhase::Idle,
            working: false,
            working_t: 0.0,
            working_was_active: false,
            hover_t: 0.0,
            hover_last: None,
            error: None,
            awaiting: None,
            wave_user: 0.0,
            wave_mgr: 0.0,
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
            mic_muted: false,
            speaking: false,
            card: None,
            last_card: None,
            card_notice: None,
            closed_by_client: None,
            user_talking: false,
            last_user_said: None,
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
        }
    }
}

impl ManagerUi {
    /// A card modal is open: it owns the screen over the scrim and takes the keys.
    pub fn modal_open(&self) -> bool {
        self.card.is_some()
    }

    /// The card modal is the focused card (always true while it is open).
    pub fn focused_card(&self) -> bool {
        self.card.is_some()
    }

    /// The voice shows as connected: Disconnect is offered, not Connect.
    pub fn voice_connected(&self) -> bool {
        self.voice_enabled && (self.live_call || self.audio_requested)
    }

    /// Something of the Manager is on screen or about to be.
    pub fn live(&self) -> bool {
        self.menu_open
            || self.call.is_some()
            || self.starting
            || self.card.is_some()
            || self.consent.is_some()
            || self.indicator.visible()
    }

    /// The word a hovered header control offers: Start with no call, Stop during
    /// a call (any phase); no word while starting or ending.
    pub fn hover_label(&self) -> Option<&'static str> {
        if self.starting || self.header_mode == HeaderMode::Ending || self.header_ending_start.is_some()
        {
            return None;
        }
        if self.call.is_some() || self.live_call {
            Some("Stop")
        } else {
            Some("Start")
        }
    }

    fn touch(&mut self, now: Instant) {
        self.anim_until = Some(now + Duration::from_millis(80));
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
            "manager.listening" => false,
            "manager.speaking" => m.speaking,
            "manager.voice" => m.live_call,
            "manager.card_focused" => m.card.is_some(),
            "manager.last_card" => m.last_card.is_some(),
            _ => false,
        }
    }

    /// A key before the app sees it. True when the Manager took it. The header
    /// menu and an open card modal take the keys; otherwise only the Manager's
    /// own shortcuts are taken and the rest goes to the app.
    pub fn manager_key(&mut self, ev: &KeyEvent, name: &str) -> bool {
        if self.blocking().is_some() {
            return false;
        }
        if self.ui.manager.menu_open {
            let items = self.manager_menu_items();
            let len = items.len().max(1);
            match name {
                "esc" => {
                    self.ui.manager.menu_open = false;
                    self.ui.manager.menu_index = 0;
                    return true;
                }
                "up" => {
                    self.ui.manager.menu_index =
                        (self.ui.manager.menu_index + len - 1) % len;
                    return true;
                }
                "down" => {
                    self.ui.manager.menu_index = (self.ui.manager.menu_index + 1) % len;
                    return true;
                }
                "enter" => {
                    let item = items[self.ui.manager.menu_index.min(len - 1)];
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
        if name == "alt+s" && self.ui.manager.call.is_some() {
            self.run_command("manager.speech_stop");
            return true;
        }
        if name == "alt+c" && self.ui.manager.call.is_some() {
            self.run_command("manager.turn_cancel");
            return true;
        }
        if alt_shift('d') && self.ui.manager.card.is_some() {
            self.run_command("manager.card_dismiss");
            return true;
        }
        let Some(card) = self.ui.manager.card.as_ref() else {
            return false;
        };
        let kind = card.value["type"].as_str().unwrap_or("").to_owned();
        let options = card.value["options"]
            .as_array()
            .map_or(0, Vec::len);
        // Global modifier shortcuts (palette, settings, leader) stay the app's.
        if ev
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER)
        {
            return false;
        }
        match name {
            "esc" => {
                self.dismiss_card();
                return true;
            }
            "space" => {
                self.run_command("manager.talk");
                return true;
            }
            "pageup" => {
                self.scroll_card(-10);
                return true;
            }
            "pagedown" => {
                self.scroll_card(10);
                return true;
            }
            "home" => {
                self.scroll_card_to(0);
                return true;
            }
            "end" => {
                self.scroll_card_to(usize::MAX);
                return true;
            }
            "up" | "left" if kind == "choices" => {
                self.move_choice(-1);
                return true;
            }
            "down" | "right" if kind == "choices" => {
                self.move_choice(1);
                return true;
            }
            "enter" if kind == "choices" => {
                self.choose_choice_at(None);
                return true;
            }
            "up" => {
                self.scroll_card(-1);
                return true;
            }
            "down" => {
                self.scroll_card(1);
                return true;
            }
            _ => {}
        }
        if let Some(c) = crate::keys::printable(ev) {
            if let Some(n) = c.to_digit(10).filter(|n| *n >= 1) {
                let n = n as usize;
                if kind == "choices" && n <= options && n <= 6 {
                    self.choose_choice_at(Some(n - 1));
                    return true;
                }
                if self.card_max_n() >= n {
                    self.pick_row(n);
                    return true;
                }
            }
        }
        // The modal owns every other key while it is open.
        true
    }

    /// A mouse press on one of the Manager's own targets.
    pub fn manager_mouse(&mut self, ev: &MouseEvent) -> bool {
        if self.ui.manager.card.is_some()
            && self.ui.manager.context.is_none()
            && self.ui.manager.consent.is_none()
            && matches!(
                ev.kind,
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
            )
        {
            self.scroll_card(if ev.kind == MouseEventKind::ScrollUp {
                -3
            } else {
                3
            });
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
        match target {
            // The header's Manager control: a quiet start with voice when there is no call,
            // and the end of the call when one is active.
            Target::ManagerIndicator | Target::ManagerSession => self.manager_control_click(),
            Target::ManagerScrim => self.dismiss_card(),
            Target::ManagerRow(n) => self.pick_row(n),
            Target::ManagerChoice(i) => self.choose_choice_at(Some(i)),
            Target::ManagerCard | Target::Swallow => {}
            _ => return false,
        }
        true
    }

    // ---- commands ------------------------------------------------------------------

    pub fn manager_execute(&mut self, id: &str) {
        match id {
            "manager.talk" => self.talk(),
            "manager.start" => self.start_call(false),
            "manager.header" => self.open_manager_menu(),
            "manager.audio_toggle" => self.toggle_manager_audio(),
            "manager.mute_toggle" => self.toggle_manager_mute(),
            "manager.context" => self.open_manager_context(),
            "manager.open_session" => self.open_manager_session(),
            "manager.all_sessions" => self.show_all_manager_sessions(),
            "manager.stop" => self.stop_call(),
            "manager.speech_stop" => self.stop_speech(),
            "manager.turn_cancel" => self.cancel_turn(),
            "manager.card_dismiss" => self.dismiss_card(),
            "manager.reopen_card" => self.reopen_last_card(),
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

    /// Voice modes (duplex, live and cascade): Core opens its call, then this client carries the
    /// microphone and speaker over the same 24 kHz live audio route.
    fn start_live(&mut self) {
        self.ui.manager.live_call = true;
        self.ui.manager.touch(self.clock);
        let stream_id = match crate::sync::current_stream() {
            Some(stream_id) => stream_id,
            None => {
                self.ui.manager.live_call = false;
                self.ui.manager.error = Some(Failure {
                    code: "live_failed".into(),
                    message: "Core is not connected, so the voice call could not start.".into(),
                    fix: "The call is still open for typing; start it again to retry the voice."
                        .into(),
                });
                String::new()
            }
        };
        self.effects
            .push(Effect::Api(ApiCall::ManagerLive { stream_id }));
    }

    /// The global `open_url` event: the system browser, for `http(s)` only.
    pub fn open_url_event(&mut self, data: &Value) {
        match data["url"].as_str().filter(|url| open_url_allowed(url)) {
            Some(url) => self.effects.push(Effect::OpenUrl(url.to_owned())),
            None => self.toast(Level::Warning, "Ignored a link that is not http or https"),
        }
    }

    /// The global `start_recording` event: end any voice call first, then start the recorder.
    pub fn start_recording_event(&mut self) {
        let m = &self.ui.manager;
        if m.call.is_some() || m.starting || m.live_call {
            self.stop_call();
        }
        self.recorder_start();
    }

    /// The live call's audio is down on this side: release it and clear what depended on it.
    fn end_live(&mut self) {
        if self.ui.manager.live_call {
            crate::live::close();
            let m = &mut self.ui.manager;
            m.live_call = false;
            m.mic_muted = false;
            m.speaking = false;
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

    /// The header menu's View all sessions: list every Manager session in the
    /// sessions sidebar (the General list).
    fn show_all_manager_sessions(&mut self) {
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
        self.ui.manager.audio_requested = true;
        self.ui.manager.voice_enabled = true;
        let now = self.clock;
        if self.ui.manager.call.is_none() {
            return self.start_call(true);
        }
        self.ui.manager.touch(now);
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
        self.ui.manager.touch(now);
    }

    fn start_call(&mut self, talk: bool) {
        self.start_call_via(talk, "/api/manager/start");
    }

    /// `manager.header`: open the Manager control's small menu (the keyboard equivalent of right click).
    pub fn open_manager_menu(&mut self) {
        self.ui.manager.menu_open = true;
        self.ui.manager.menu_index = 0;
    }

    pub fn manager_menu_items(&self) -> Vec<crate::ui::ManagerMenuItem> {
        use crate::ui::ManagerMenuItem as I;
        let m = &self.ui.manager;
        let mut items = vec![I::WakeWord];
        if m.call.is_some() || m.starting {
            items.push(I::Mute);
        }
        if m.last_card.is_some() {
            items.push(I::ReopenCard);
        }
        items.push(I::OpenSession);
        items.push(I::AllSessions);
        items
    }

    pub(crate) fn manager_menu_activate(&mut self, item: crate::ui::ManagerMenuItem) {
        self.ui.manager.menu_open = false;
        self.ui.manager.menu_index = 0;
        match item {
            crate::ui::ManagerMenuItem::WakeWord => self.toggle_wake(),
            crate::ui::ManagerMenuItem::Mute => self.toggle_manager_mute(),
            crate::ui::ManagerMenuItem::ReopenCard => self.reopen_last_card(),
            crate::ui::ManagerMenuItem::OpenSession => {
                self.manager_execute("manager.open_session")
            }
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
        m.menu_open = false;
        m.menu_index = 0;
        m.voice_enabled = true;
        m.audio_requested = true;
        self.start_call(true);
    }

    /// The wake word always starts the Manager: Core enables it if needed and starts a call in its mode.
    /// It starts the call the same way as the header control.
    pub(crate) fn wake_start_manager(&mut self, token: String, detected_at: f64) {
        crate::wake::wake_log(format!(
            "wake_start begin live={} starting={} live_call={} call={} consent={}",
            self.writable(),
            self.ui.manager.starting,
            self.ui.manager.live_call,
            self.ui.manager.call.is_some(),
            self.ui.manager.consent.is_some(),
        ));
        if !self.writable() {
            crate::wake::wake_log("wake_start rejected reason=read_only_core");
            self.toast(Level::Warning, crate::app::READ_ONLY);
            return;
        }
        self.effects.push(crate::app::Effect::WakeAck {
            token: Some(token),
            detected_at,
        });
        let m = &mut self.ui.manager;
        m.menu_open = false;
        m.audio_requested = true;
        m.voice_enabled = true;
        self.start_call_via(true, "/api/manager/wake");
    }

    fn start_call_via(&mut self, talk: bool, path: &str) {
        let wake = path == "/api/manager/wake";
        if self.ui.manager.call.is_some() && !(talk && !self.ui.manager.live_call) {
            if wake {
                crate::wake::wake_log(format!(
                    "wake_start rejected reason=existing_call call={} live_call={}",
                    self.ui.manager.call.is_some(),
                    self.ui.manager.live_call,
                ));
            }
            return;
        }
        let m = &mut self.ui.manager;
        m.talk_after_start |= talk;
        m.audio_requested |= talk;
        if m.starting {
            if wake {
                crate::wake::wake_log(format!(
                    "wake_start rejected reason=busy call={} starting=true",
                    m.call.is_some()
                ));
            }
            return;
        }
        m.starting = true;
        if wake {
            m.wake_start = Some(Instant::now());
            crate::wake::wake_log("POST /api/manager/wake sent client=TUI audio=true");
        }
        m.indicator.pin(IndicatorState::Thinking, 0.3);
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

    pub(crate) fn stop_call(&mut self) {
        if self.ui.manager.starting {
            self.clear_all();
            return;
        }
        if self.ui.manager.call.is_none() {
            return;
        }
        let call_id = self.ui.manager.call.as_ref().map(|c| c.id.clone());
        self.stop_manager_call("stop", "/api/manager/stop", call_id);
        self.clear_all();
    }

    /// Drop everything the Manager had on screen and in flight. The indicator is
    /// left to ease out.
    fn clear_all(&mut self) {
        self.end_live();
        let now = self.clock;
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
        m.menu_open = false;
        m.start_epoch += 1;
        m.starting = false;
        m.wake_start = None;
        m.audio_requested = false;
        m.talk_after_start = false;
        m.say_after_start = None;
        m.early.clear();
        m.phase = CallPhase::Idle;
        m.working = false;
        m.working_t = 0.0;
        m.working_was_active = false;
        m.hover_t = 0.0;
        m.hover_last = None;
        m.error = None;
        m.awaiting = None;
        m.wave_user = 0.0;
        m.wave_mgr = 0.0;
        m.wave_last = None;
        m.speaking = false;
        m.card = None;
        m.card_notice = None;
        m.closed_by_client = None;
        m.user_talking = false;
        m.last_user_said = None;
        m.context = None;
        m.preview = None;
        m.back.clear();
        m.reported = (false, false);
        m.thinking_since = None;
        m.cued = false;
        m.touch(now);
    }

    /// The reply to opening the shared live audio route.
    pub fn manager_done(&mut self, done: ActionDone) {
        if let ApiCall::ManagerLive { .. } = done.call {
            if !self.ui.manager.live_call {
                crate::live::close();
                return;
            }
            if done.result.is_ok() {
                self.ui.manager.error = None;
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
                    fix: "The call is still open for typing; start it again to retry the voice."
                        .into(),
                });
            }
        }
        self.sync_activity();
    }

    // ---- say, speech --------------------------------------------------------------------

    fn say(&mut self, text: String, source: &str, now: Instant) {
        let m = &mut self.ui.manager;
        m.awaiting = Some(now);
        if source == "typed" || source == "speech" {
            m.last_user_said = Some(text.clone());
        }
        self.call_core(
            "say",
            "/api/manager/say",
            json!({ "text": text, "source": source }),
        );
    }

    /// Stop the live voice's queued speech locally.
    fn silence(&mut self, now: Instant) {
        let audio = self.ui.manager.speaking;
        if audio {
            self.header_interrupt(now);
        }
        if self.ui.manager.live_call {
            crate::live::interrupt();
        }
        let m = &mut self.ui.manager;
        m.speaking = false;
        m.awaiting = None;
        m.touch(now);
        self.sync_activity();
    }

    /// A barge-in while the Manager is speaking plays the short Interrupt transition.
    fn header_interrupt(&mut self, now: Instant) {
        let m = &self.ui.manager;
        let speaking = m.speaking || matches!(m.header_mode, HeaderMode::ManagerSpeaking);
        if speaking {
            self.ui.manager.header_interrupt_start = Some(now);
        }
    }

    /// `manager.speech_stop`: flush the queued speech, the turn keeps working.
    fn stop_speech(&mut self) {
        let now = self.clock;
        self.silence(now);
        self.ui.manager.touch(now);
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

    // ---- cards ------------------------------------------------------------------------------

    /// Show a card in the modal; a new card replaces the open one and clears
    /// the remembered last card.
    fn show_card(&mut self, value: Value) {
        let now = self.clock;
        let m = &mut self.ui.manager;
        m.card = Some(CardState {
            id: value["id"].as_str().unwrap_or("").to_owned(),
            focused: value["focused"].as_bool().unwrap_or(true),
            value,
            shown: now,
            scroll: 0,
            choice: 0,
            max_scroll: Cell::new(0),
        });
        m.last_card = None;
        m.card_notice = None;
        m.closed_by_client = None;
        m.touch(now);
    }

    fn dismiss_card(&mut self) {
        let now = self.clock;
        let Some(card) = self.ui.manager.card.take() else {
            return;
        };
        self.ui.manager.last_card = Some(card.value.clone());
        self.ui.manager.closed_by_client = Some(card.id.clone());
        self.ui.manager.card_notice = None;
        self.ui.manager.touch(now);
        self.call_core(
            "dismiss",
            "/api/manager/card/dismiss",
            json!({ "card_id": card.id }),
        );
    }

    fn reopen_last_card(&mut self) {
        let Some(value) = self.ui.manager.last_card.clone() else {
            return;
        };
        let now = self.clock;
        let card = CardState {
            id: value["id"].as_str().unwrap_or("").to_owned(),
            focused: value["focused"].as_bool().unwrap_or(true),
            value,
            shown: now,
            scroll: 0,
            choice: 0,
            max_scroll: Cell::new(0),
        };
        let m = &mut self.ui.manager;
        m.card = Some(card);
        m.card_notice = None;
        m.closed_by_client = None;
        m.touch(now);
    }

    fn scroll_card(&mut self, delta: isize) {
        if let Some(card) = self.ui.manager.card.as_mut() {
            let max = card.max_scroll.get();
            card.scroll = (card.scroll as isize + delta).clamp(0, max as isize) as usize;
        }
    }

    fn scroll_card_to(&mut self, top: usize) {
        if let Some(card) = self.ui.manager.card.as_mut() {
            card.scroll = top.min(card.max_scroll.get());
        }
    }

    fn move_choice(&mut self, delta: isize) {
        if let Some(card) = self.ui.manager.card.as_mut() {
            let len = card.value["options"].as_array().map_or(0, Vec::len);
            if len == 0 {
                return;
            }
            card.choice = (card.choice as isize + delta).rem_euclid(len as isize) as usize;
        }
    }

    fn choose_choice_at(&mut self, index: Option<usize>) {
        let Some(card) = self.ui.manager.card.as_ref() else {
            return;
        };
        if card.value["type"].as_str() != Some("choices") {
            return;
        }
        let at = index.unwrap_or(card.choice);
        let Some(option) = card
            .value["options"]
            .as_array()
            .and_then(|opts| opts.get(at))
            .and_then(Value::as_str)
        else {
            return;
        };
        let id = card.id.clone();
        let option = option.to_owned();
        self.ui.manager.touch(self.clock);
        self.call_core(
            &format!("choose:{id}"),
            "/api/manager/card/choose",
            json!({ "card_id": id, "option": option }),
        );
    }

    /// The highest row number on the card modal, 0 when it has none.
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
        let Some(card) = self.ui.manager.card.as_ref() else {
            return;
        };
        let rows = self.card_rows(&card.value);
        let Some(row) = rows.into_iter().find(|r| r.n == n) else {
            return;
        };
        if !self.state.model.sessions.contains_key(&row.session_id) {
            self.toast(Level::Info, ROW_GONE);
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
        self.clear_all();
        self.ui.manager.last_card = None;
        self.toast(Level::Info, format!("Moved to {holder}"));
    }

    fn apply_manager_event(&mut self, event: &Event) {
        let now = self.clock;
        let d = &event.data;
        match event.kind.as_str() {
            "manager.state" => {
                if d["active"].as_bool() == Some(false) {
                    self.clear_all();
                    self.ui.manager.last_card = None;
                    return;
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
                // Optional while Core rolls out the field: absent means false.
                m.working = d["working"].as_bool().unwrap_or(false);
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
                let voice_mode = self.ui.manager.call.as_ref().is_some_and(|c| c.live)
                    || self.ui.manager.live_call;
                if role == "user"
                    && voice_mode
                    && d.get("final").and_then(Value::as_bool).unwrap_or(true)
                    && ends_call(&text)
                {
                    self.stop_call();
                    return;
                }
                if role == "user" {
                    self.ui.manager.last_user_said = Some(text);
                }
            }
            "manager.card" => {
                match d["card"].as_object() {
                    None => {
                        let m = &mut self.ui.manager;
                        let ours = m.closed_by_client.take().is_some();
                        if !ours {
                            m.last_card = None;
                        }
                        m.card = None;
                        m.card_notice = None;
                        m.touch(now);
                    }
                    Some(_) => {
                        self.show_card(d["card"].clone());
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
        self.ui.manager.card_notice = None;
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
        let choice = tag.strip_prefix("choose:").map(str::to_owned);
        let tag = if let Some(epoch) = tag.strip_prefix("start:") {
            if epoch.parse::<u64>().ok() != Some(self.ui.manager.start_epoch) {
                if let Some(sent) = self.ui.manager.wake_start.take() {
                    crate::wake::wake_log(format!(
                        "wake_start ignored reason=stale_start roundtrip_ms={:.1}",
                        sent.elapsed().as_secs_f64() * 1000.0
                    ));
                }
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
        } else if choice.is_some() {
            "choose"
        } else {
            tag
        };
        let now = self.clock;
        match tag {
            "start" => {
                let talk = std::mem::take(&mut self.ui.manager.talk_after_start);
                let say = self.ui.manager.say_after_start.take();
                let wake_sent = self.ui.manager.wake_start.take();
                self.ui.manager.starting = false;
                match result {
                    Ok(body) => {
                        let mode = body["mode"].as_str().unwrap_or("duplex");
                        if let Some(sent) = wake_sent {
                            crate::wake::wake_log(format!(
                                "POST /api/manager/wake ok call_id={} mode={} enabled_now={} roundtrip_ms={:.1}",
                                body["call_id"].as_str().unwrap_or("?"),
                                mode,
                                body["enabled_now"].as_bool().unwrap_or(false),
                                sent.elapsed().as_secs_f64() * 1000.0,
                            ));
                        }
                        let voice = matches!(mode, "duplex" | "live" | "cascade");
                        self.ui.manager.call = Some(Call {
                            id: body["call_id"].as_str().unwrap_or("").to_owned(),
                            holder: body["holder"].as_str().unwrap_or("").to_owned(),
                            live: voice,
                        });
                        // Core clears its last_card when a new call starts.
                        self.ui.manager.last_card = None;
                        self.ui.manager.preview =
                            body.get("preview").filter(|p| p.is_object()).cloned();
                        for event in std::mem::take(&mut self.ui.manager.early) {
                            self.manager_event(&event);
                        }
                        if voice && self.ui.manager.audio_requested {
                            self.start_live();
                        }
                        if let Some(text) = say {
                            self.say(text, "typed", now);
                        }
                    }
                    Err(e) if e.code.as_deref() == Some("consent_required") => {
                        if let Some(sent) = wake_sent {
                            crate::wake::wake_log(format!(
                                "wake_start deferred reason=consent roundtrip_ms={:.1}",
                                sent.elapsed().as_secs_f64() * 1000.0
                            ));
                            crate::wake::wake_log(format!(
                                "POST /api/manager/wake failed roundtrip_ms={:.1} error={}",
                                sent.elapsed().as_secs_f64() * 1000.0,
                                e.message,
                            ));
                        }
                        self.ui.manager.early.clear();
                        self.ask_consent(&e.body, talk, say);
                    }
                    Err(e) => {
                        if let Some(sent) = wake_sent {
                            crate::wake::wake_log(format!(
                                "POST /api/manager/wake failed roundtrip_ms={:.1} error={}",
                                sent.elapsed().as_secs_f64() * 1000.0,
                                e.message,
                            ));
                        }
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
                        let text = self.ui.manager.last_user_said.clone();
                        self.ask_consent(&e.body, false, text);
                        self.ui.manager.awaiting = None;
                        return;
                    }
                }
                if let Err(e) = result {
                    self.ui.manager.awaiting = None;
                    self.toast(Level::Error, format!("Manager: {}", e.message));
                }
            }
            "choose" => match result {
                Ok(_) => {
                    if let Some(card_id) = choice {
                        let m = &mut self.ui.manager;
                        if m.card.as_ref().is_some_and(|c| c.id == card_id) {
                            m.card = None;
                            m.last_card = None;
                            m.card_notice = None;
                            m.closed_by_client = None;
                            m.touch(now);
                        }
                    }
                }
                Err(e) if e.status == 409 || e.code.as_deref() == Some("card_stale") => {
                    self.ui.manager.card_notice = Some(CARD_STALE.to_owned());
                    self.toast(Level::Warning, CARD_STALE);
                    self.manager_restore();
                }
                Err(e) => self.toast(Level::Error, format!("Manager: {}", e.message)),
            },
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
                if tag == "debug_session" || self.viewed_id() != Some(id.as_str()) {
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
                        let call = &body["call"];
                        self.ui.manager.preview = call
                            .get("preview")
                            .filter(|p| p.is_object())
                            .cloned();
                        self.ui.manager.working = body["working"]
                            .as_bool()
                            .or_else(|| body["call"].get("working").and_then(Value::as_bool))
                            .unwrap_or(false);
                        let last = call["last_card"].as_object().cloned().map(Value::Object);
                        match call["card"].as_object() {
                            Some(card) => {
                                let id = card["id"].as_str().unwrap_or("");
                                if self.ui.manager.card.as_ref().map(|c| c.id.as_str()) != Some(id) {
                                    self.show_card(Value::Object(card.clone()));
                                }
                                self.ui.manager.last_card = last;
                            }
                            None => {
                                let reopened = self.ui.manager.card.as_ref().is_some_and(|c| {
                                    last.as_ref().and_then(|v| v["id"].as_str())
                                        == Some(c.id.as_str())
                                });
                                if !reopened {
                                    self.ui.manager.card = None;
                                }
                                self.ui.manager.last_card = last;
                            }
                        }
                    }
                    Some(_) => {
                        let holder = body["call"]["holder"].as_str().unwrap_or("another client");
                        self.moved_to(holder.to_owned());
                    }
                    None => {
                        self.clear_all();
                        self.ui.manager.last_card = None;
                    }
                }
            }
            _ => {
                // activity, cancel, dismiss, navigate result, stop: best effort.
                if let Err(e) = result {
                    if e.code.as_deref() == Some("not_holder") {
                        self.clear_all();
                        self.ui.manager.last_card = None;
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
        let now = (false, m.speaking);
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
        if m.starting || (m.live_call && !crate::live::is_open()) {
            return Some(IndicatorState::Thinking);
        }
        // Waves only while the voice is connected: a disconnected voice is a still, quiet mark.
        if !m.voice_connected() {
            return m.call.is_some().then_some(IndicatorState::Still);
        }
        m.call.as_ref()?;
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
        if m.speaking {
            return Some(IndicatorState::Speaking);
        }
        if m.phase != CallPhase::Idle
            || m.awaiting
                .is_some_and(|at| now.saturating_duration_since(at) < AWAITING)
        {
            return Some(IndicatorState::Thinking);
        }
        // A call is open, so the indicator is there even when the exchange is quiet.
        Some(IndicatorState::Idle)
    }

    /// The raw levels (0..1) of the header dot grid's two lanes: the user's microphone
    /// (blue) and the Manager's voice (violet). Either, both or neither can be lit.
    pub fn manager_wave(&self, now: Instant) -> (f32, f32) {
        let m = &self.ui.manager;
        if let Some(pin) = m.pin {
            return match pin {
                Some((IndicatorState::Listening, level)) => (level.clamp(0.0, 1.0), 0.0),
                Some((IndicatorState::Speaking, level)) => (0.0, level.clamp(0.0, 1.0)),
                _ => (0.0, 0.0),
            };
        }
        let live = if m.live_call {
            crate::live::levels()
        } else {
            None
        };
        let live_speaking = live.as_ref().is_some_and(|l| l.speaking(now));
        let mgr = if m.speaking || live_speaking {
            live.as_ref()
                .map(|l| l.speech())
                .filter(|v| *v > 0.0)
                .unwrap_or(m.indicator.level)
                .max(m.indicator.level)
                .clamp(0.0, 1.0)
        } else {
            0.0
        };
        let user = if m.live_call && !m.mic_muted {
            live.as_ref()
                .map_or(0.0, |l| l.mic())
                .clamp(0.0, 1.0)
        } else {
            0.0
        };
        (if user > 0.01 { user } else { 0.0 }, mgr)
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
        let mut parts: Vec<String> = Vec::new();
        if m.focused_card() {
            let choices = m
                .card
                .as_ref()
                .is_some_and(|c| c.value["type"].as_str() == Some("choices"));
            if choices {
                parts.push("1-6 choose".to_owned());
            } else {
                let max = self.card_max_n();
                if max == 1 {
                    parts.push("1 open".to_owned());
                } else if max > 1 {
                    parts.push(format!("1-{} open", max.min(9)));
                }
            }
            parts.push("space talk".to_owned());
            parts.push("esc dismiss".to_owned());
            return parts.join(" · ");
        }
        if m.speaking {
            return format!("{talk} talk · {stop_speech} stop");
        }
        if m.phase != CallPhase::Idle {
            return format!("{talk} talk · {cancel} cancel");
        }
        format!("{talk} talk")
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
        let enabled = self.manager_setting_value("manager.enabled").as_deref() == Some("on");
        let pending_hover = enabled
            && self
                .mouse
                .and_then(|(x, y)| self.hits.at(x, y))
                .is_some_and(|t| matches!(t, Target::ManagerIndicator | Target::ManagerSession))
            && m.hover_label().is_some()
            && m.hover_t < HOVER_SECS;
        if pending_hover {
            return true;
        }
        // Wake armed without a call: sparse dots blink on a settled background.
        let idle = m.call.is_none() && !m.starting && m.header_ending_start.is_none();
        if enabled && idle && self.ui.wake {
            return true;
        }
        if !m.live() {
            return false;
        }
        // Every call state animates: starting ripple, listening breath, working field, speaking wave.
        if m.call.is_some() || m.starting {
            return true;
        }
        let target = self.indicator_target(now);
        if m.indicator.moving(target) {
            return true;
        }
        if m.anim_until.is_some_and(|until| now < until) {
            return true;
        }
        false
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
        let connecting = self.manager_connecting();
        let phase_thinking = self.ui.manager.phase == CallPhase::Thinking;
        let working_now = call_active
            && !ending
            && (self.ui.manager.working || phase_thinking);
        let (user_wave, mgr_wave) = self.manager_wave(now);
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
        } else if mgr_wave > 0.0 {
            HeaderMode::ManagerSpeaking
        } else if user_wave > 0.0 {
            HeaderMode::UserSpeaking
        } else if working_now {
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
        if working_now {
            if !m.working_was_active {
                m.working_t = 0.0;
            } else if !reduced {
                m.working_t = (m.working_t + dt).min(WORKING_HANDOFF_SECS + 30.0);
            }
            if reduced {
                m.working_t = WORKING_HANDOFF_SECS;
            }
        } else {
            m.working_t = 0.0;
        }
        m.working_was_active = working_now;
        if m.header_pin.is_some() {
            m.header_prev = mode;
            m.header_mode = mode;
            m.header_prev_t = m.header_t;
            m.header_mix = 1.0;
            m.header_t = m.header_time_pin.unwrap_or_else(|| mode.representative_t());
            m.working_t = m.header_time_pin.unwrap_or(WORKING_HANDOFF_SECS);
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
        let hovered = self
            .mouse
            .and_then(|(x, y)| self.hits.at(x, y))
            .is_some_and(|t| matches!(t, Target::ManagerIndicator | Target::ManagerSession));
        let hover_word = self.ui.manager.hover_label().is_some();
        {
            let m = &mut self.ui.manager;
            if hovered && hover_word {
                if reduced {
                    m.hover_t = HOVER_SECS;
                    m.hover_last = Some(now);
                } else {
                    let dt = m
                        .hover_last
                        .map_or(0.0, |last| now.saturating_duration_since(last).as_secs_f32())
                        .clamp(0.0, 0.1);
                    m.hover_last = Some(now);
                    m.hover_t = (m.hover_t + dt).min(HOVER_SECS);
                }
            } else {
                m.hover_t = 0.0;
                m.hover_last = None;
            }
        }
        self.advance_header(now, reduced);
        if !self.ui.manager.live() {
            return;
        }
        let target = self.indicator_target(now);
        let wave = self.manager_wave(now);
        let pin = self.ui.manager.pin;
        if let Some(pin) = pin {
            let m = &mut self.ui.manager;
            match pin {
                Some((state, level)) => {
                    m.indicator.pin(state, level);
                    let level = level.clamp(0.0, 1.0);
                    m.wave_user = if state == IndicatorState::Listening { level } else { 0.0 };
                    m.wave_mgr = if state == IndicatorState::Speaking { level } else { 0.0 };
                }
                None => {
                    m.indicator = Indicator::default();
                    m.wave_user = 0.0;
                    m.wave_mgr = 0.0;
                }
            }
            let talking = matches!(pin, Some((IndicatorState::Listening, level)) if level > 0.05);
            self.maybe_auto_dismiss(talking);
            return;
        }
        let live = if self.ui.manager.live_call {
            crate::live::levels()
        } else {
            None
        };
        let raw = match target {
            Some(IndicatorState::Listening) => live.as_ref().map_or(0.0, |l| l.mic()),
            Some(IndicatorState::Speaking) => {
                live.as_ref().map_or(self.ui.manager.indicator.level, |l| l.speech())
            }
            _ => 0.0,
        };
        let m = &mut self.ui.manager;
        m.indicator.advance(now, target, raw, reduced);
        let (raw_user, raw_mgr) = wave;
        if reduced {
            m.wave_user = raw_user;
            m.wave_mgr = raw_mgr;
            m.wave_last = Some(now);
        } else {
            let dt = m
                .wave_last
                .map_or(0.0, |last| {
                    now.saturating_duration_since(last).as_secs_f32()
                })
                .min(0.1);
            m.wave_last = Some(now);
            let ease = |current: f32, raw: f32| {
                let tau = if raw > current { 0.05 } else { 0.20 };
                current + (raw - current) * (1.0 - (-dt / tau).exp())
            };
            m.wave_user = ease(m.wave_user, raw_user);
            m.wave_mgr = ease(m.wave_mgr, raw_mgr);
        }
        self.maybe_auto_dismiss(raw_user > 0.05);
    }

    /// Auto-dismiss a non-sticky card when the user's microphone lane starts
    /// becoming active during a call. Choices, approval and question stay.
    fn maybe_auto_dismiss(&mut self, user_talking: bool) {
        let m = &mut self.ui.manager;
        let started = user_talking && !m.user_talking;
        m.user_talking = user_talking;
        if !started || m.call.is_none() || m.card.is_none() {
            return;
        }
        let sticky = m.card.as_ref().is_some_and(|c| {
            matches!(
                c.value["type"].as_str(),
                Some("choices" | "approval" | "question")
            )
        });
        if !sticky {
            self.dismiss_card();
        }
    }

    /// The slow clock (and the frame clock while animating). True when something changed.
    pub fn manager_tick(&mut self, now: Instant) -> bool {
        if self.ui.manager.debug_dirty {
            self.refresh_manager_debug();
        }
        let mut changed = false;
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
            let speaking = crate::live::levels().is_some_and(|l| l.speaking(now));
            if self.ui.manager.speaking != speaking {
                self.ui.manager.speaking = speaking;
                changed = true;
            }
        }
        let m = &mut self.ui.manager;
        if m.awaiting
            .is_some_and(|at| now.saturating_duration_since(at) >= AWAITING)
        {
            m.awaiting = None;
            changed = true;
        }
        // A soft cue once thinking has gone on for a second.
        let thinking = m.phase != CallPhase::Idle && !m.speaking;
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

    fn toggle_manager_audio(&mut self) {
        self.set_manager_audio(!self.ui.manager.voice_connected());
    }

    /// `manager.mute_toggle`: the live voice stays connected; only the microphone stops or resumes.
    fn toggle_manager_mute(&mut self) {
        if !self.ui.manager.live_call {
            return;
        }
        let muted = !self.ui.manager.mic_muted;
        self.ui.manager.mic_muted = muted;
        crate::live::set_muted(muted);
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
            self.silence(self.clock);
            self.ui.manager.audio_requested = false;
            if call_id.is_some() {
                self.stop_manager_call("audio_stop", "/api/manager/live/stop", call_id);
            }
        }
    }

    pub fn manager_connecting(&self) -> bool {
        self.ui.manager.starting || (self.ui.manager.live_call && !crate::live::is_open())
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
            "manager.mode" => Some(
                match values["mode"].as_str() {
                    Some("live") => "live",
                    Some("cascade") => "cascade",
                    _ => "duplex",
                }
                .into(),
            ),
            "manager.duplex_url" => Some(
                values["duplex_url"]
                    .as_str()
                    .filter(|v| !v.is_empty())
                    .unwrap_or("ws://127.0.0.1:8765/voice")
                    .into(),
            ),
            "manager.live_warm" => Some(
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
            "manager.live_warm" => {
                let on = self.manager_setting_value(id).as_deref() == Some("on");
                self.manager_set_config(revision, id, json!(!on));
            }
            "manager.mode" | "manager.effort" => {
                let choices: &[&str] = if id == "manager.mode" {
                    &["duplex", "live", "cascade"]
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

    pub(crate) fn manager_edit_duplex_url(&mut self) {
        let Some(config) = &self.state.config else {
            self.toast(Level::Warning, "Configuration is not loaded");
            return;
        };
        let Some(revision) = config["revision"].as_str().map(str::to_owned) else {
            return;
        };
        let current = self
            .manager_setting_value("manager.duplex_url")
            .unwrap_or_default();
        let mut buf = Composer::new();
        buf.set_text(&current);
        let restore = self.restore_point();
        self.ui.edit = Some(crate::ui::TextEdit {
            label: "Nexus Full Duplex URL".into(),
            target: crate::ui::EditTarget::ManagerDuplexUrl { revision },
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
