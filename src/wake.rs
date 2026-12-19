//! Offline wake-word listening on native macOS (plan 83 client integration).
//!
//! Core coordinates one wake listener across clients. This module keeps the
//! client's small lease/status state machine, drives the Core HTTP contract,
//! and on macOS owns the detector worker thread and microphone capture. The
//! detector runs only on its own worker thread; the capture callback never
//! touches model inference.

use std::collections::VecDeque;
use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::api::CoreApi;
use crate::audio_capture::{acquire_mic, current_mic_owner, FramePump, FrameSink, MicOwner};
use crate::dictation::{open_input, AudioMessage};

const FRAME_QUEUE_CAPACITY: usize = 128;
const MIC_RESUME_DELAY: Duration = Duration::from_millis(50);
const TICK_INTERVAL: Duration = Duration::from_millis(50);
const NEAR_MISS_SCORE: f32 = 0.30;
const DIAGNOSTIC_WINDOW: Duration = Duration::from_secs(5);
const MAX_LOG_BYTES: u64 = 4 * 1024 * 1024;

static DIAG_LOG: OnceLock<PathBuf> = OnceLock::new();
static LISTENER_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Point the persistent `[wake]` / `[manager-audio]` diagnostics at
/// `<home>/logs/tui-audio.log`. Without it (tests, `--once`) only stderr sees them.
pub fn init_log(home: &Path) {
    let _ = DIAG_LOG.set(home.join("logs").join("tui-audio.log"));
}

fn iso_timestamp(now: SystemTime) -> String {
    let since = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = since.as_secs();
    let millis = since.subsec_millis();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60,
    )
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y, m, d)
}

fn write_diag(full: &str) {
    eprintln!("{full}");
    let Some(path) = DIAG_LOG.get() else {
        return;
    };
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
        let _ = std::fs::rename(path, path.with_extension("log.1"));
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{} {full}", iso_timestamp(SystemTime::now()));
    }
}

/// One `[wake]` diagnostic line (also echoed to stderr).
pub fn wake_log(line: impl AsRef<str>) {
    let line = line.as_ref();
    let full = if line.starts_with("[wake]") {
        line.to_owned()
    } else {
        format!("[wake] {line}")
    };
    write_diag(&full);
}

/// One `[manager-audio]` diagnostic line, in the same file as wake diagnostics.
pub fn audio_log(line: impl AsRef<str>) {
    write_diag(line.as_ref());
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WakeSensitivity {
    Low,
    #[default]
    Normal,
    High,
}

impl WakeSensitivity {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "low" => Some(Self::Low),
            "normal" => Some(Self::Normal),
            "high" => Some(Self::High),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::High => "high",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WakeSettings {
    pub enabled: bool,
    pub nexus: bool,
    pub hey_nexus: bool,
    pub sensitivity: WakeSensitivity,
}

impl Default for WakeSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            nexus: true,
            hey_nexus: true,
            sensitivity: WakeSensitivity::Normal,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WakeHeader {
    #[default]
    Off,
    Listening,
    Elsewhere,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub enum WakeUpdate {
    Status(WakeHeader),
    Detected {
        phrase: String,
        score: f32,
        token: String,
        at: f64,
    },
    Error(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum WakeAction {
    Settings(WakeSettings),
    Focus(bool),
    Connected { stream_id: Option<String> },
    ConnectionLost,
    ViewReady,
    LocalBusy {
        busy: bool,
        reason: &'static str,
    },
    CoreEvent { kind: String, data: Value },
}

#[derive(Clone, Debug, PartialEq)]
pub enum ListenerEvent {
    Detection { phrase: String, score: f32, at: f64 },
    Preempted,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct WakeCoreError {
    pub status: Option<u16>,
    pub code: Option<String>,
    pub message: String,
}

impl WakeCoreError {
    fn is_conflict(&self) -> bool {
        self.status == Some(409)
    }
}

impl std::fmt::Display for WakeCoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

#[derive(Clone, PartialEq)]
pub struct WakeLease {
    pub token: String,
    pub lease_seconds: f64,
    pub heartbeat_seconds: f64,
}

impl std::fmt::Debug for WakeLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WakeLease")
            .field("token", &"<redacted>")
            .field("lease_seconds", &self.lease_seconds)
            .field("heartbeat_seconds", &self.heartbeat_seconds)
            .finish()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ListenerState {
    pub holder_client_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlaybackState {
    pub playing: bool,
    pub client_ids: Vec<String>,
}

/// Core contract used by the wake listener. Implemented by the real HTTP core
/// and by a fake Core in tests.
pub trait WakeCore: Clone + Send + Sync + 'static {
    fn acquire(
        &self,
        client_id: &str,
        stream_id: &str,
    ) -> impl Future<Output = Result<WakeLease, WakeCoreError>> + Send;
    fn heartbeat(&self, token: &str) -> impl Future<Output = Result<(), WakeCoreError>> + Send;
    fn release(&self, token: &str) -> impl Future<Output = ()> + Send;
    fn detect(
        &self,
        token: &str,
        phrase: &str,
        score: f64,
        at: f64,
    ) -> impl Future<Output = Result<(), WakeCoreError>> + Send;
    fn listener_state(&self) -> impl Future<Output = Result<ListenerState, WakeCoreError>> + Send;
    fn playback_state(&self) -> impl Future<Output = Result<PlaybackState, WakeCoreError>> + Send;
}

/// The local audio/detector listener. The controller starts it when a lease is
/// held, resumes capture after preemption, and stops it when listening ends.
pub trait WakeListener: Send {
    fn start(&mut self, settings: &WakeSettings, paused: bool);
    fn resume(&mut self, settings: &WakeSettings, paused: bool);
    fn update(&mut self, settings: &WakeSettings);
    fn set_paused(&mut self, paused: bool);
    fn stop(&mut self);
}

#[derive(Clone)]
pub struct HttpWakeCore {
    home: PathBuf,
}

impl HttpWakeCore {
    pub fn new(home: PathBuf) -> Self {
        Self { home }
    }

    async fn api(&self) -> Result<CoreApi, WakeCoreError> {
        crate::actions::api_for(&self.home).ok_or_else(|| WakeCoreError {
            status: None,
            code: None,
            message: "Core is not reachable".into(),
        })
    }

    async fn post(&self, path: &str, body: Value) -> Result<Value, WakeCoreError> {
        let api = self.api().await?;
        api.http
            .call(reqwest::Method::POST, path, &[], Some(&body), None, None)
            .await
            .map(|reply| reply.body)
            .map_err(core_error)
    }

    async fn get(&self, path: &str) -> Result<Value, WakeCoreError> {
        let api = self.api().await?;
        api.http.get(path, &[]).await.map_err(core_error)
    }
}

fn core_error(error: crate::transport::Error) -> WakeCoreError {
    match error.api() {
        Some(api) => WakeCoreError {
            status: Some(api.status),
            code: api.code.clone(),
            message: api.message.clone(),
        },
        None => WakeCoreError {
            status: None,
            code: None,
            message: error.to_string(),
        },
    }
}

impl WakeCore for HttpWakeCore {
    fn acquire(
        &self,
        client_id: &str,
        stream_id: &str,
    ) -> impl Future<Output = Result<WakeLease, WakeCoreError>> + Send {
        let this = self.clone();
        let client_id = client_id.to_owned();
        let stream_id = stream_id.to_owned();
        async move {
            let value = this
                .post(
                    "/api/wake/listener",
                    json!({"client_id": client_id, "stream_id": stream_id}),
                )
                .await?;
            let token = value["token"]
                .as_str()
                .filter(|token| !token.is_empty())
                .ok_or_else(|| WakeCoreError {
                    status: None,
                    code: None,
                    message: "Core did not return a wake listener token".into(),
                })?
                .to_owned();
            Ok(WakeLease {
                token,
                lease_seconds: value["lease_seconds"].as_f64().unwrap_or(20.0),
                heartbeat_seconds: value["heartbeat_seconds"]
                    .as_f64()
                    .filter(|seconds| *seconds > 0.0)
                    .unwrap_or(5.0),
            })
        }
    }

    fn heartbeat(&self, token: &str) -> impl Future<Output = Result<(), WakeCoreError>> + Send {
        let this = self.clone();
        let body = json!({"token": token});
        async move {
            this.post("/api/wake/listener/heartbeat", body)
                .await
                .map(|_| ())
        }
    }

    fn release(&self, token: &str) -> impl Future<Output = ()> + Send {
        let this = self.clone();
        let body = json!({"token": token});
        async move {
            let _ = this.post("/api/wake/listener/release", body).await;
        }
    }

    fn detect(
        &self,
        token: &str,
        phrase: &str,
        score: f64,
        at: f64,
    ) -> impl Future<Output = Result<(), WakeCoreError>> + Send {
        let this = self.clone();
        let body = json!({
            "token": token,
            "phrase": phrase,
            "score": score,
            "at": at,
        });
        async move { this.post("/api/wake", body).await.map(|_| ()) }
    }

    fn listener_state(&self) -> impl Future<Output = Result<ListenerState, WakeCoreError>> + Send {
        let this = self.clone();
        async move {
            let value = this.get("/api/wake/listener").await?;
            Ok(ListenerState {
                holder_client_id: value
                    .get("holder_client_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            })
        }
    }

    fn playback_state(&self) -> impl Future<Output = Result<PlaybackState, WakeCoreError>> + Send {
        let this = self.clone();
        async move {
            let value = this.get("/api/voice/playback").await?;
            Ok(PlaybackState {
                playing: value["playing"].as_bool().unwrap_or(false),
                client_ids: value["client_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
            })
        }
    }
}

/// Report this client's Nexus speech playback state to Core. Called by
/// `speech.rs` when TTS playback starts and stops.
pub async fn report_playback(http: &crate::transport::Http, playing: bool) {
    let (Some(stream_id), Some(client_id)) = (
        crate::sync::current_stream(),
        crate::sync::current_client_id(),
    ) else {
        return;
    };
    let body = json!({
        "client_id": client_id,
        "stream_id": stream_id,
        "playing": playing,
    });
    if let Err(error) = http
        .call(
            reqwest::Method::POST,
            "/api/voice/playback",
            &[],
            Some(&body),
            None,
            None,
        )
        .await
    {
        eprintln!("nexus-tui: voice playback report failed: {error}");
    }
}

#[derive(Debug)]
enum Effect {
    Acquire {
        epoch: u64,
        seq: u64,
        stream_id: String,
    },
    Heartbeat {
        epoch: u64,
        token: String,
    },
    Release {
        token: String,
    },
    Detect {
        token: String,
        phrase: String,
        score: f64,
        at: f64,
    },
    FetchListener {
        epoch: u64,
    },
    FetchPlayback {
        epoch: u64,
    },
    StartListener {
        settings: WakeSettings,
        paused: bool,
    },
    ResumeListener {
        settings: WakeSettings,
        paused: bool,
    },
    UpdateListener(WakeSettings),
    PauseListener(bool),
    StopListener,
}

#[derive(Default)]
struct EngineOut {
    effects: Vec<Effect>,
    updates: Vec<WakeUpdate>,
}

impl EngineOut {
    fn update(&mut self, update: WakeUpdate) {
        self.updates.push(update);
    }
}

#[derive(Debug)]
struct CoreReply {
    epoch: u64,
    kind: CoreReplyKind,
}

#[derive(Debug)]
enum CoreReplyKind {
    Acquire {
        seq: u64,
        result: Result<WakeLease, WakeCoreError>,
    },
    Heartbeat {
        token: String,
        result: Result<(), WakeCoreError>,
    },
    Listener(Result<ListenerState, WakeCoreError>),
    Playback(Result<PlaybackState, WakeCoreError>),
}

enum EngineInput {
    Action(WakeAction),
    Listener(ListenerEvent),
    Core(CoreReply),
    Tick,
}

struct WakeEngine {
    client_id: String,
    settings: WakeSettings,
    focused: bool,
    connected: bool,
    stream_id: Option<String>,
    view_ready: bool,
    listener_state_loaded: bool,
    should_hold: bool,
    reacquire_pending: bool,
    epoch: u64,
    acquire_seq: u64,
    acquire_inflight: bool,
    lease: Option<WakeLease>,
    heartbeat_inflight: bool,
    next_heartbeat: Option<Instant>,
    holder: Option<String>,
    playing: bool,
    local_busy: bool,
    local_busy_reason: &'static str,
    listening: bool,
    capture_lost: bool,
    resume_at: Option<Instant>,
    last_paused: bool,
    last_status: WakeHeader,
    error: bool,
}

impl WakeEngine {
    fn new(client_id: String) -> Self {
        Self {
            client_id,
            settings: WakeSettings::default(),
            focused: false,
            connected: false,
            stream_id: None,
            view_ready: false,
            listener_state_loaded: false,
            should_hold: false,
            reacquire_pending: false,
            epoch: 0,
            acquire_seq: 0,
            acquire_inflight: false,
            lease: None,
            heartbeat_inflight: false,
            next_heartbeat: None,
            holder: None,
            playing: false,
            local_busy: false,
            local_busy_reason: "local_busy",
            listening: false,
            capture_lost: false,
            resume_at: None,
            last_paused: false,
            last_status: WakeHeader::Off,
            error: false,
        }
    }

    fn status(&self) -> WakeHeader {
        if !self.settings.enabled {
            WakeHeader::Off
        } else if self.error {
            WakeHeader::Error
        } else if self.connected && self.lease.is_some() {
            WakeHeader::Listening
        } else if self
            .holder
            .as_deref()
            .is_some_and(|holder| holder != self.client_id)
        {
            WakeHeader::Elsewhere
        } else {
            WakeHeader::Off
        }
    }

    fn update_status(&mut self, out: &mut EngineOut) {
        let status = self.status();
        if status != self.last_status {
            self.last_status = status;
            out.update(WakeUpdate::Status(status));
        }
    }

    fn is_paused(&self) -> bool {
        self.playing || self.local_busy
    }

    fn pause_reason(&self) -> &'static str {
        if self.playing {
            "remote_playback"
        } else if self.local_busy {
            self.local_busy_reason
        } else {
            "none"
        }
    }

    fn update_pause(&mut self, out: &mut EngineOut) {
        let paused = self.is_paused();
        if self.listening && self.last_paused != paused {
            self.last_paused = paused;
            out.effects.push(Effect::PauseListener(paused));
        } else {
            self.last_paused = paused;
        }
    }

    fn start_listener(&mut self, out: &mut EngineOut) {
        if self.listening {
            return;
        }
        let paused = self.is_paused();
        self.listening = true;
        self.capture_lost = false;
        self.resume_at = None;
        self.last_paused = paused;
        out.effects.push(Effect::StartListener {
            settings: self.settings.clone(),
            paused,
        });
    }

    fn stop_listener(&mut self, out: &mut EngineOut) {
        if self.listening {
            self.listening = false;
            out.effects.push(Effect::StopListener);
        }
        self.capture_lost = false;
        self.resume_at = None;
    }

    fn release_lease(&mut self, out: &mut EngineOut) {
        if let Some(lease) = self.lease.take() {
            out.effects.push(Effect::Release { token: lease.token });
        }
        self.next_heartbeat = None;
        self.heartbeat_inflight = false;
    }

    fn fail_and_stop(&mut self, out: &mut EngineOut, message: String) {
        self.stop_listener(out);
        self.release_lease(out);
        self.acquire_inflight = false;
        self.acquire_seq = self.acquire_seq.wrapping_add(1);
        self.should_hold = false;
        self.reacquire_pending = false;
        self.error = true;
        if self.holder.as_deref() == Some(self.client_id.as_str()) {
            self.holder = None;
        }
        out.update(WakeUpdate::Error(message));
        self.update_status(out);
    }

    fn maybe_acquire(&mut self, out: &mut EngineOut) {
        if !self.settings.enabled
            || !self.should_hold
            || self.lease.is_some()
            || self.acquire_inflight
            || !self.connected
        {
            return;
        }
        if !self.view_ready || !self.listener_state_loaded {
            return;
        }
        let Some(stream_id) = self.stream_id.clone() else {
            return;
        };
        self.acquire_seq = self.acquire_seq.wrapping_add(1);
        self.acquire_inflight = true;
        out.effects.push(Effect::Acquire {
            epoch: self.epoch,
            seq: self.acquire_seq,
            stream_id,
        });
    }

    fn apply(&mut self, input: EngineInput, now: Instant) -> EngineOut {
        let mut out = EngineOut::default();
        match input {
            EngineInput::Action(action) => self.apply_action(action, &mut out, now),
            EngineInput::Listener(event) => self.apply_listener(event, &mut out, now),
            EngineInput::Core(reply) => self.apply_core(reply, &mut out, now),
            EngineInput::Tick => self.tick(&mut out, now),
        }
        out
    }

    fn apply_action(&mut self, action: WakeAction, out: &mut EngineOut, now: Instant) {
        match action {
            WakeAction::Settings(settings) => {
                let was_enabled = self.settings.enabled;
                let changed = self.settings != settings;
                self.settings = settings;
                if !self.settings.enabled {
                    if was_enabled {
                        self.stop_listener(out);
                        self.release_lease(out);
                        self.acquire_seq = self.acquire_seq.wrapping_add(1);
                        self.acquire_inflight = false;
                        self.should_hold = false;
                        self.reacquire_pending = false;
                        self.error = false;
                    }
                } else if !was_enabled {
                    self.error = false;
                    if self.focused {
                        self.should_hold = true;
                    }
                    self.maybe_acquire(out);
                } else if changed && self.listening {
                    out.effects
                        .push(Effect::UpdateListener(self.settings.clone()));
                }
                self.update_status(out);
            }
            WakeAction::Focus(focused) => {
                self.focused = focused;
                if focused {
                    if self.settings.enabled {
                        self.error = false;
                        self.should_hold = true;
                        self.maybe_acquire(out);
                    }
                } else if self.lease.is_none() && !self.acquire_inflight && !self.reacquire_pending
                {
                    self.should_hold = false;
                }
                self.update_status(out);
            }
            WakeAction::Connected { stream_id } => {
                self.epoch = self.epoch.wrapping_add(1);
                let epoch = self.epoch;
                self.connected = true;
                self.stream_id = stream_id;
                self.view_ready = false;
                self.listener_state_loaded = false;
                self.acquire_seq = self.acquire_seq.wrapping_add(1);
                self.acquire_inflight = false;
                self.heartbeat_inflight = false;
                self.next_heartbeat = None;
                if self.lease.take().is_some() {
                    self.reacquire_pending = true;
                }
                self.stop_listener(out);
                if self.settings.enabled && self.reacquire_pending {
                    self.should_hold = true;
                }
                out.effects.push(Effect::FetchListener { epoch });
                out.effects.push(Effect::FetchPlayback { epoch });
                self.update_status(out);
            }
            WakeAction::ConnectionLost => {
                self.epoch = self.epoch.wrapping_add(1);
                self.connected = false;
                self.stream_id = None;
                self.view_ready = false;
                self.listener_state_loaded = false;
                self.acquire_seq = self.acquire_seq.wrapping_add(1);
                self.acquire_inflight = false;
                let was_holding = self.lease.is_some() || self.reacquire_pending;
                self.stop_listener(out);
                self.release_lease(out);
                self.reacquire_pending = was_holding && self.settings.enabled;
                self.should_hold =
                    (self.settings.enabled && self.focused) || self.reacquire_pending;
                self.update_status(out);
            }
            WakeAction::ViewReady => {
                if self.connected {
                    self.view_ready = true;
                    self.maybe_acquire(out);
                }
            }
            WakeAction::LocalBusy { busy, reason } => {
                self.local_busy = busy;
                self.local_busy_reason = reason;
                self.update_pause(out);
            }
            WakeAction::CoreEvent { kind, data } => {
                self.apply_core_event(&kind, &data, out);
            }
        }
        let _ = now;
    }

    fn apply_core_event(&mut self, kind: &str, data: &Value, out: &mut EngineOut) {
        match kind {
            "wake.listener" => {
                let holder = data
                    .get("holder_client_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if holder.as_deref() == Some(self.client_id.as_str()) {
                    self.holder = holder;
                } else if let Some(other) = holder {
                    self.holder = Some(other);
                    self.stop_listener(out);
                    self.release_lease(out);
                    self.should_hold = self.focused
                        && self.settings.enabled
                        && (self.acquire_inflight
                            || !self.connected
                            || !self.view_ready
                            || !self.listener_state_loaded);
                    if !self.should_hold {
                        self.reacquire_pending = false;
                    }
                } else {
                    self.holder = None;
                    if self.lease.is_some() {
                        self.stop_listener(out);
                        self.release_lease(out);
                        self.should_hold = false;
                        self.reacquire_pending = false;
                    }
                    self.maybe_acquire(out);
                }
                self.update_status(out);
            }
            "voice.playback" => {
                let playing = data["playing"].as_bool().unwrap_or(false);
                if self.playing != playing {
                    self.playing = playing;
                    self.update_pause(out);
                }
            }
            _ => {}
        }
    }

    fn apply_listener(&mut self, event: ListenerEvent, out: &mut EngineOut, now: Instant) {
        match event {
            ListenerEvent::Detection { phrase, score, at } => {
                let gen = self.epoch;
                let reject = |reason: String, phrase: &str, score: f32| {
                    wake_log(format!(
                        "detection rejected reason={reason} gen={gen} phrase={phrase} score={score:.4}"
                    ));
                };
                if !self.settings.enabled {
                    reject("disabled".into(), &phrase, score);
                    return;
                }
                let Some(token) = self.lease.as_ref().map(|lease| lease.token.clone()) else {
                    reject("stale_lease".into(), &phrase, score);
                    return;
                };
                if !self.listening {
                    reject("not_listening".into(), &phrase, score);
                    return;
                }
                if self.capture_lost {
                    reject("capture_lost".into(), &phrase, score);
                    return;
                }
                if self.is_paused() {
                    reject(
                        format!("paused({})", self.pause_reason()),
                        &phrase,
                        score,
                    );
                    return;
                }
                let score = score.clamp(0.0, 1.0);
                wake_log(format!(
                    "detection accepted gen={gen} phrase={phrase} score={score:.4} at={at:.3} -> report + wake_start"
                ));
                out.update(WakeUpdate::Detected {
                    phrase: phrase.clone(),
                    score,
                    token: token.clone(),
                    at,
                });
                out.effects.push(Effect::Detect {
                    token,
                    phrase,
                    score: f64::from(score),
                    at,
                });
            }
            ListenerEvent::Preempted => {
                if self.listening && self.lease.is_some() && !self.capture_lost {
                    self.capture_lost = true;
                    self.resume_at = Some(now + MIC_RESUME_DELAY);
                }
            }
            ListenerEvent::Failed(message) => {
                if self.listening || self.lease.is_some() {
                    self.fail_and_stop(out, message);
                }
            }
        }
    }

    fn apply_core(&mut self, reply: CoreReply, out: &mut EngineOut, now: Instant) {
        match reply.kind {
            CoreReplyKind::Acquire { seq, result } => {
                if reply.epoch != self.epoch || seq != self.acquire_seq || !self.acquire_inflight {
                    if let Ok(lease) = result {
                        out.effects.push(Effect::Release { token: lease.token });
                    }
                    return;
                }
                self.acquire_inflight = false;
                match result {
                    Ok(lease) => {
                        if !self.settings.enabled || !self.should_hold {
                            out.effects.push(Effect::Release { token: lease.token });
                            self.update_status(out);
                            return;
                        }
                        let heartbeat = Duration::from_secs_f64(lease.heartbeat_seconds.max(0.01));
                        self.lease = Some(lease);
                        self.holder = Some(self.client_id.clone());
                        self.should_hold = true;
                        self.reacquire_pending = false;
                        self.error = false;
                        self.next_heartbeat = Some(now + heartbeat);
                        self.start_listener(out);
                        self.update_status(out);
                    }
                    Err(error) if error.is_conflict() => {
                        self.stop_listener(out);
                        self.lease = None;
                        self.next_heartbeat = None;
                        self.heartbeat_inflight = false;
                        self.should_hold = false;
                        self.reacquire_pending = false;
                        self.update_status(out);
                    }
                    Err(error) => {
                        self.fail_and_stop(out, format!("Wake word: {}", error.message));
                    }
                }
            }
            CoreReplyKind::Heartbeat { token, result } => {
                if reply.epoch != self.epoch
                    || self.lease.as_ref().map(|lease| lease.token.as_str()) != Some(token.as_str())
                {
                    return;
                }
                self.heartbeat_inflight = false;
                match result {
                    Ok(()) => {
                        if let Some(lease) = &self.lease {
                            let interval =
                                Duration::from_secs_f64(lease.heartbeat_seconds.max(0.01));
                            self.next_heartbeat = Some(now + interval);
                        }
                    }
                    Err(error) if error.is_conflict() => {
                        let detached = error.code.as_deref() == Some("stream_detached");
                        self.stop_listener(out);
                        self.lease = None;
                        self.next_heartbeat = None;
                        self.heartbeat_inflight = false;
                        if detached {
                            self.reacquire_pending = self.settings.enabled;
                            self.should_hold = self.settings.enabled;
                        } else {
                            self.should_hold = false;
                            self.reacquire_pending = false;
                        }
                        if self.holder.as_deref() == Some(self.client_id.as_str()) {
                            self.holder = None;
                        }
                        self.update_status(out);
                    }
                    Err(error) => {
                        self.fail_and_stop(out, format!("Wake word: {}", error.message));
                    }
                }
            }
            CoreReplyKind::Listener(result) => {
                if reply.epoch != self.epoch {
                    return;
                }
                self.listener_state_loaded = true;
                match result {
                    Ok(state) => {
                        let other = state
                            .holder_client_id
                            .as_deref()
                            .is_some_and(|holder| holder != self.client_id);
                        self.holder = state.holder_client_id;
                        if other {
                            if self.lease.is_some() {
                                self.stop_listener(out);
                                self.release_lease(out);
                            }
                            if !self.focused {
                                self.should_hold = false;
                                self.reacquire_pending = false;
                            }
                        } else if self.holder.as_deref() == Some(self.client_id.as_str())
                            && self.settings.enabled
                            && self.lease.is_none()
                        {
                            self.should_hold = true;
                            self.reacquire_pending = true;
                        }
                        self.maybe_acquire(out);
                        self.update_status(out);
                    }
                    Err(error) if error.is_conflict() => {
                        self.stop_listener(out);
                        self.release_lease(out);
                        self.should_hold = false;
                        self.reacquire_pending = false;
                        self.update_status(out);
                    }
                    Err(error) => {
                        if self.settings.enabled && (self.should_hold || self.lease.is_some()) {
                            self.fail_and_stop(out, format!("Wake word: {}", error.message));
                        }
                    }
                }
            }
            CoreReplyKind::Playback(result) => {
                if reply.epoch != self.epoch {
                    return;
                }
                match result {
                    Ok(state) => {
                        if self.playing != state.playing {
                            self.playing = state.playing;
                            self.update_pause(out);
                        }
                    }
                    Err(error) if error.is_conflict() => {}
                    Err(error) => {
                        if self.settings.enabled && (self.should_hold || self.lease.is_some()) {
                            self.fail_and_stop(out, format!("Wake word: {}", error.message));
                        }
                    }
                }
            }
        }
    }

    fn tick(&mut self, out: &mut EngineOut, now: Instant) {
        if let Some(lease) = &self.lease {
            if !self.heartbeat_inflight && self.next_heartbeat.is_some_and(|at| now >= at) {
                let interval = Duration::from_secs_f64(lease.heartbeat_seconds.max(0.01));
                self.heartbeat_inflight = true;
                self.next_heartbeat = Some(now + interval);
                out.effects.push(Effect::Heartbeat {
                    epoch: self.epoch,
                    token: lease.token.clone(),
                });
            }
        }
        if self.listening
            && self.capture_lost
            && self.lease.is_some()
            && self.resume_at.is_some_and(|at| now >= at)
            && current_mic_owner().is_none()
        {
            self.capture_lost = false;
            self.resume_at = None;
            let paused = self.is_paused();
            self.last_paused = paused;
            out.effects.push(Effect::ResumeListener {
                settings: self.settings.clone(),
                paused,
            });
        }
    }

    fn take_lease_token(&mut self) -> Option<String> {
        self.lease.take().map(|lease| lease.token)
    }
}

async fn execute(
    effect: Effect,
    client_id: &str,
    core: &impl WakeCore,
    core_tx: &mpsc::UnboundedSender<CoreReply>,
    listener: &mut impl WakeListener,
) {
    match effect {
        Effect::Acquire {
            epoch,
            seq,
            stream_id,
        } => {
            let core = core.clone();
            let tx = core_tx.clone();
            let client_id = client_id.to_owned();
            tokio::spawn(async move {
                let result = core.acquire(&client_id, &stream_id).await;
                let _ = tx.send(CoreReply {
                    epoch,
                    kind: CoreReplyKind::Acquire { seq, result },
                });
            });
        }
        Effect::Heartbeat { epoch, token } => {
            let core = core.clone();
            let tx = core_tx.clone();
            tokio::spawn(async move {
                let result = core.heartbeat(&token).await;
                let _ = tx.send(CoreReply {
                    epoch,
                    kind: CoreReplyKind::Heartbeat { token, result },
                });
            });
        }
        Effect::Release { token } => {
            let core = core.clone();
            tokio::spawn(async move {
                core.release(&token).await;
            });
        }
        Effect::Detect {
            token,
            phrase,
            score,
            at,
        } => {
            let core = core.clone();
            tokio::spawn(async move {
                match core.detect(&token, &phrase, score, at).await {
                    Ok(()) => wake_log(format!(
                        "POST /api/wake ok phrase={phrase} score={score:.4} at={at:.3}"
                    )),
                    Err(error) => wake_log(format!(
                        "POST /api/wake failed phrase={phrase} score={score:.4} at={at:.3} error={error}"
                    )),
                }
            });
        }
        Effect::FetchListener { epoch } => {
            let core = core.clone();
            let tx = core_tx.clone();
            tokio::spawn(async move {
                let result = core.listener_state().await;
                let _ = tx.send(CoreReply {
                    epoch,
                    kind: CoreReplyKind::Listener(result),
                });
            });
        }
        Effect::FetchPlayback { epoch } => {
            let core = core.clone();
            let tx = core_tx.clone();
            tokio::spawn(async move {
                let result = core.playback_state().await;
                let _ = tx.send(CoreReply {
                    epoch,
                    kind: CoreReplyKind::Playback(result),
                });
            });
        }
        Effect::StartListener { settings, paused } => listener.start(&settings, paused),
        Effect::ResumeListener { settings, paused } => listener.resume(&settings, paused),
        Effect::UpdateListener(settings) => listener.update(&settings),
        Effect::PauseListener(paused) => listener.set_paused(paused),
        Effect::StopListener => listener.stop(),
    }
}

pub async fn run_controller<C: WakeCore, L: WakeListener>(
    client_id: String,
    core: C,
    mut listener: L,
    mut actions: mpsc::UnboundedReceiver<WakeAction>,
    mut listener_events: mpsc::UnboundedReceiver<ListenerEvent>,
    updates: impl Fn(WakeUpdate) + Send + Sync + 'static,
) {
    let updates = Arc::new(updates);
    let (core_tx, mut core_rx) = mpsc::unbounded_channel::<CoreReply>();
    let mut engine = WakeEngine::new(client_id.clone());
    let mut tick = tokio::time::interval(TICK_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut listener_open = true;
    loop {
        let input = tokio::select! {
            action = actions.recv() => match action {
                Some(action) => EngineInput::Action(action),
                None => break,
            },
            event = listener_events.recv(), if listener_open => match event {
                Some(event) => EngineInput::Listener(event),
                None => {
                    listener_open = false;
                    continue;
                }
            },
            reply = core_rx.recv() => match reply {
                Some(reply) => EngineInput::Core(reply),
                None => continue,
            },
            _ = tick.tick() => EngineInput::Tick,
        };
        let now = Instant::now();
        let out = engine.apply(input, now);
        for update in out.updates {
            updates(update);
        }
        for effect in out.effects {
            execute(effect, &client_id, &core, &core_tx, &mut listener).await;
        }
    }
    listener.stop();
    if let Some(token) = engine.take_lease_token() {
        let _ = tokio::time::timeout(Duration::from_secs(1), core.release(&token)).await;
    }
}

pub fn spawn(
    home: PathBuf,
    client_id: String,
    actions: mpsc::UnboundedReceiver<WakeAction>,
    updates: impl Fn(WakeUpdate) + Send + Sync + 'static,
) {
    let (events_tx, events_rx) = mpsc::unbounded_channel();
    let listener = AudioWakeListener::new(events_tx);
    let core = HttpWakeCore::new(home);
    tokio::spawn(run_controller(
        client_id, core, listener, actions, events_rx, updates,
    ));
}

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(not(target_os = "macos"))]
struct AudioWakeListener {
    events: mpsc::UnboundedSender<ListenerEvent>,
}

#[cfg(not(target_os = "macos"))]
impl AudioWakeListener {
    fn new(events: mpsc::UnboundedSender<ListenerEvent>) -> Self {
        Self { events }
    }
}

#[cfg(not(target_os = "macos"))]
impl WakeListener for AudioWakeListener {
    fn start(&mut self, _settings: &WakeSettings, _paused: bool) {
        let _ = self.events.send(ListenerEvent::Failed(
            "Wake word listening is only available on macOS".into(),
        ));
    }
    fn resume(&mut self, _settings: &WakeSettings, _paused: bool) {}
    fn update(&mut self, _settings: &WakeSettings) {}
    fn set_paused(&mut self, _paused: bool) {}
    fn stop(&mut self) {}
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use cpal::traits::StreamTrait;
    use nexus_wake::{
        Detector, DetectorOptions, Phrase as NativePhrase, Sensitivity as NativeSensitivity,
    };
    use std::thread;

    fn native_sensitivity(sensitivity: WakeSensitivity) -> NativeSensitivity {
        match sensitivity {
            WakeSensitivity::Low => NativeSensitivity::Low,
            WakeSensitivity::Normal => NativeSensitivity::Normal,
            WakeSensitivity::High => NativeSensitivity::High,
        }
    }

    struct DetectorState {
        frames: VecDeque<Vec<i16>>,
        settings: WakeSettings,
        generation: u64,
        paused: bool,
        reset: bool,
        stop: bool,
        capture_alive: bool,
        chunks: u64,
        in_samples: u64,
        out_samples: u64,
        sum_sq: f64,
        peak: f32,
        clipped: u64,
        queue_drops: u64,
        window_start: Instant,
    }

    struct WindowSnapshot {
        elapsed_s: f64,
        chunks: u64,
        in_samples: u64,
        out_samples: u64,
        sum_sq: f64,
        peak: f32,
        clipped: u64,
        queue_drops: u64,
    }

    impl WindowSnapshot {
        fn rms(&self) -> f64 {
            if self.out_samples == 0 {
                0.0
            } else {
                (self.sum_sq / self.out_samples as f64).sqrt()
            }
        }
    }

    struct DetectorShared {
        state: Mutex<DetectorState>,
        cv: Condvar,
    }

    impl DetectorShared {
        fn new(settings: WakeSettings, paused: bool, generation: u64) -> Self {
            Self {
                state: Mutex::new(DetectorState {
                    frames: VecDeque::with_capacity(FRAME_QUEUE_CAPACITY),
                    settings,
                    generation,
                    paused,
                    reset: false,
                    stop: false,
                    capture_alive: false,
                    chunks: 0,
                    in_samples: 0,
                    out_samples: 0,
                    sum_sq: 0.0,
                    peak: 0.0,
                    clipped: 0,
                    queue_drops: 0,
                    window_start: Instant::now(),
                }),
                cv: Condvar::new(),
            }
        }

        fn lock(&self) -> std::sync::MutexGuard<'_, DetectorState> {
            self.state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }

        fn generation(&self) -> u64 {
            self.lock().generation
        }

        fn is_paused(&self) -> bool {
            self.lock().paused
        }

        fn set_capture_alive(&self, alive: bool) {
            self.lock().capture_alive = alive;
        }

        fn capture_alive(&self) -> bool {
            self.lock().capture_alive
        }

        fn note_input(&self, samples: usize) {
            let mut state = self.lock();
            state.chunks += 1;
            state.in_samples += samples as u64;
        }

        fn push_pcm(&self, pcm: Vec<i16>) {
            let mut state = self.lock();
            if state.stop || pcm.is_empty() {
                return;
            }
            state.out_samples += pcm.len() as u64;
            for sample in &pcm {
                let c = (*sample as f32 / i16::MAX as f32).clamp(-1.0, 1.0);
                if *sample == i16::MIN || *sample == i16::MAX {
                    state.clipped += 1;
                }
                state.peak = state.peak.max(c.abs());
                state.sum_sq += f64::from(c) * f64::from(c);
            }
            if state.frames.len() >= FRAME_QUEUE_CAPACITY {
                state.frames.pop_front();
                state.queue_drops += 1;
            }
            state.frames.push_back(pcm);
            self.cv.notify_one();
        }

        fn reset_window(&self) {
            let mut state = self.lock();
            state.chunks = 0;
            state.in_samples = 0;
            state.out_samples = 0;
            state.sum_sq = 0.0;
            state.peak = 0.0;
            state.clipped = 0;
            state.window_start = Instant::now();
        }

        fn take_window(&self) -> WindowSnapshot {
            let mut state = self.lock();
            let elapsed_s = state.window_start.elapsed().as_secs_f64();
            let snapshot = WindowSnapshot {
                elapsed_s,
                chunks: state.chunks,
                in_samples: state.in_samples,
                out_samples: state.out_samples,
                sum_sq: state.sum_sq,
                peak: state.peak,
                clipped: state.clipped,
                queue_drops: state.queue_drops,
            };
            state.chunks = 0;
            state.in_samples = 0;
            state.out_samples = 0;
            state.sum_sq = 0.0;
            state.peak = 0.0;
            state.clipped = 0;
            state.window_start = Instant::now();
            snapshot
        }

        fn update_settings(&self, settings: &WakeSettings) {
            let mut state = self.lock();
            if state.settings != *settings {
                state.settings = settings.clone();
                self.cv.notify_one();
            }
        }

        fn set_paused(&self, paused: bool) {
            let mut state = self.lock();
            if state.paused != paused {
                state.paused = paused;
                if paused {
                    state.frames.clear();
                } else {
                    state.reset = true;
                    state.chunks = 0;
                    state.in_samples = 0;
                    state.out_samples = 0;
                    state.sum_sq = 0.0;
                    state.peak = 0.0;
                    state.clipped = 0;
                    state.window_start = Instant::now();
                }
                self.cv.notify_one();
            }
        }

        fn request_reset(&self) {
            let mut state = self.lock();
            state.frames.clear();
            state.reset = true;
            self.cv.notify_one();
        }

        fn stop(&self) {
            let mut state = self.lock();
            state.stop = true;
            state.frames.clear();
            self.cv.notify_all();
        }

        fn is_stopped(&self) -> bool {
            self.lock().stop
        }
    }

    fn detector_thread(shared: Arc<DetectorShared>, events: mpsc::UnboundedSender<ListenerEvent>) {
        let (settings, paused) = {
            let state = shared.lock();
            (state.settings.clone(), state.paused)
        };
        let generation = shared.generation();
        wake_log(format!(
            "detector load start gen={generation} enabled_nexus={} enabled_hey_nexus={} sensitivity={}",
            settings.nexus, settings.hey_nexus, settings.sensitivity.as_str()
        ));
        let load_started = Instant::now();
        let mut detector = match Detector::embedded(DetectorOptions {
            sensitivity: native_sensitivity(settings.sensitivity),
            enabled_nexus: settings.nexus,
            enabled_hey_nexus: settings.hey_nexus,
            ..DetectorOptions::default()
        }) {
            Ok(detector) => {
                wake_log(format!(
                    "detector loaded gen={generation} load_ms={:.1}",
                    load_started.elapsed().as_secs_f64() * 1000.0
                ));
                detector
            }
            Err(error) => {
                wake_log(format!(
                    "detector load failed gen={generation} load_ms={:.1} error={error}",
                    load_started.elapsed().as_secs_f64() * 1000.0
                ));
                if !shared.is_stopped() {
                    let _ = events.send(ListenerEvent::Failed(format!(
                        "Could not load the wake-word model: {error}"
                    )));
                }
                return;
            }
        };
        let mut applied_settings = settings;
        let mut applied_paused = paused;
        let mut window_start = Instant::now();
        let mut window_max = [0.0f32; 2];
        let mut window_feeds = 0u32;
        loop {
            if !shared.is_paused() && window_start.elapsed() >= DIAGNOSTIC_WINDOW {
                let snap = shared.take_window();
                wake_log(format!(
                    "listen gen={generation} window_s={:.1} chunks={} in_samples={} out_samples={} rms={:.4} peak={:.3} clipped={} queue_drops={} feeds={} max_nexus={:.3} max_hey_nexus={:.3}",
                    window_start.elapsed().as_secs_f64(),
                    snap.chunks,
                    snap.in_samples,
                    snap.out_samples,
                    snap.rms(),
                    snap.peak,
                    snap.clipped,
                    snap.queue_drops,
                    window_feeds,
                    window_max[0],
                    window_max[1],
                ));
                if window_max[0] >= NEAR_MISS_SCORE || window_max[1] >= NEAR_MISS_SCORE {
                    wake_log(format!(
                        "near-miss gen={generation} window_s=5.0 nexus={:.3} hey_nexus={:.3} (below threshold, no detection)",
                        window_max[0], window_max[1]
                    ));
                }
                let _ = snap.elapsed_s;
                window_start = Instant::now();
                window_max = [0.0f32; 2];
                window_feeds = 0;
            }
            let chunk = {
                let mut state = shared.lock();
                if state.stop {
                    return;
                }
                if state.settings != applied_settings {
                    applied_settings = state.settings.clone();
                    detector.set_enabled(NativePhrase::Nexus, applied_settings.nexus);
                    detector.set_enabled(NativePhrase::HeyNexus, applied_settings.hey_nexus);
                    detector.set_sensitivity(native_sensitivity(applied_settings.sensitivity));
                }
                if applied_paused != state.paused {
                    applied_paused = state.paused;
                    if !applied_paused {
                        detector.reset();
                        state.reset = false;
                        window_start = Instant::now();
                        window_max = [0.0f32; 2];
                        window_feeds = 0;
                        state.chunks = 0;
                        state.in_samples = 0;
                        state.out_samples = 0;
                        state.sum_sq = 0.0;
                        state.peak = 0.0;
                        state.clipped = 0;
                        state.window_start = Instant::now();
                    }
                }
                if state.paused {
                    state.frames.clear();
                    let _ = shared
                        .cv
                        .wait_timeout(state, Duration::from_millis(20))
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    continue;
                }
                if state.reset {
                    detector.reset();
                    state.reset = false;
                }
                if let Some(chunk) = state.frames.pop_front() {
                    Some(chunk)
                } else {
                    let _ = shared
                        .cv
                        .wait_timeout(state, Duration::from_millis(20))
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    None
                }
            };
            let Some(chunk) = chunk else { continue };
            window_feeds += 1;
            match detector.feed_i16(&chunk) {
                Ok(steps) => {
                    for step in steps {
                        for (idx, key) in ["nexus", "hey_nexus"].iter().enumerate() {
                            if let Some(Some(score)) = step.scores.get(*key) {
                                window_max[idx] = window_max[idx].max(*score);
                            }
                        }
                        if let Some(detection) = step.detection {
                            let at = unix_now();
                            wake_log(format!(
                                "detected gen={generation} phrase={} score={:.4} at={at:.3}",
                                detection.phrase.key(),
                                detection.score,
                            ));
                            let _ = events.send(ListenerEvent::Detection {
                                phrase: detection.phrase.key().to_owned(),
                                score: detection.score,
                                at,
                            });
                        }
                    }
                }
                Err(error) => {
                    wake_log(format!(
                        "detector feed failed gen={generation} error={error}"
                    ));
                    let _ = events.send(ListenerEvent::Failed(format!(
                        "Wake-word detection failed: {error}"
                    )));
                    return;
                }
            }
        }
    }

    struct WakeSink {
        shared: Arc<DetectorShared>,
    }

    impl FrameSink for WakeSink {
        fn push_frame(&mut self, frames: &[f32]) {
            let mut pcm = Vec::with_capacity(frames.len());
            for sample in frames {
                let sample = sample.clamp(-1.0, 1.0);
                pcm.push(if sample <= -1.0 {
                    i16::MIN
                } else {
                    (sample * f32::from(i16::MAX)).round() as i16
                });
            }
            if !pcm.is_empty() {
                self.shared.push_pcm(pcm);
            }
        }
    }

    trait CaptureInput {
        fn stop(&mut self);
    }

    impl CaptureInput for cpal::Stream {
        fn stop(&mut self) {
            let _ = self.pause();
        }
    }

    fn open_capture_input(
        sender: std::sync::mpsc::Sender<AudioMessage>,
    ) -> Result<(Box<dyn CaptureInput>, u32, usize), String> {
        let (stream, rate, channels) = open_input(sender)?;
        stream
            .play()
            .map_err(|error| format!("Could not start the microphone input stream: {error}"))?;
        Ok((Box::new(stream), rate, channels))
    }

    fn capture_thread(shared: Arc<DetectorShared>, events: mpsc::UnboundedSender<ListenerEvent>) {
        struct Alive(Arc<DetectorShared>);
        impl Drop for Alive {
            fn drop(&mut self) {
                self.0.set_capture_alive(false);
            }
        }
        let _alive = Alive(shared.clone());
        run_capture(shared, events, open_capture_input);
    }

    fn run_capture<F>(
        shared: Arc<DetectorShared>,
        events: mpsc::UnboundedSender<ListenerEvent>,
        mut open: F,
    ) where
        F: FnMut(std::sync::mpsc::Sender<AudioMessage>)
            -> Result<(Box<dyn CaptureInput>, u32, usize), String>,
    {
        let generation = shared.generation();
        loop {
            {
                let mut state = shared.lock();
                if state.stop {
                    return;
                }
                if state.paused {
                    wake_log(format!(
                        "listener paused gen={generation} (not holding mic)"
                    ));
                    while state.paused && !state.stop {
                        state = shared
                            .cv
                            .wait_timeout(state, Duration::from_millis(20))
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .0;
                    }
                    if state.stop {
                        return;
                    }
                    wake_log(format!("listener resumed gen={generation}"));
                }
            }
            let guard = match acquire_mic(MicOwner::Wake) {
                Ok(guard) => guard,
                Err(message) => {
                    wake_log(format!("mic busy gen={generation}: {message}"));
                    if message.to_lowercase().contains("in use") {
                        let _ = events.send(ListenerEvent::Preempted);
                    } else {
                        let _ = events.send(ListenerEvent::Failed(message));
                    }
                    return;
                }
            };
            wake_log(format!("mic acquired gen={generation}"));
            let preempted = Arc::new(AtomicBool::new(false));
            let preempt_flag = preempted.clone();
            if !guard.set_stop_callback(move || preempt_flag.store(true, Ordering::SeqCst)) {
                wake_log(format!("mic guard stale gen={generation}; reacquiring"));
                drop(guard);
                continue;
            }
            if shared.is_stopped() || preempted.load(Ordering::SeqCst) {
                let reason = if shared.is_stopped() {
                    "stopped"
                } else {
                    "preempted"
                };
                wake_log(format!("mic released gen={generation} reason={reason}"));
                drop(guard);
                if !shared.is_stopped() {
                    let _ = events.send(ListenerEvent::Preempted);
                }
                return;
            }
            let (audio_tx, audio_rx) = std::sync::mpsc::channel();
            let (mut stream, sample_rate, channels) = match open(audio_tx) {
                Ok(opened) => opened,
                Err(message) => {
                    wake_log(format!(
                        "input stream open failed gen={generation} error={message}"
                    ));
                    wake_log(format!("mic released gen={generation} reason=error"));
                    drop(guard);
                    let _ = events.send(ListenerEvent::Failed(message));
                    return;
                }
            };
            wake_log(format!(
                "input stream open gen={generation} sample_rate={sample_rate}"
            ));
            let Some(mut pump) = FramePump::new(
                sample_rate,
                channels,
                WakeSink {
                    shared: shared.clone(),
                },
            ) else {
                stream.stop();
                drop(stream);
                wake_log(format!("mic released gen={generation} reason=error"));
                drop(guard);
                let _ = events.send(ListenerEvent::Failed(
                    "The microphone reported an invalid audio format".into(),
                ));
                return;
            };
            shared.request_reset();
            shared.reset_window();
            let mut paused_break = false;
            let mut failed = false;
            loop {
                {
                    let state = shared.lock();
                    if state.stop || preempted.load(Ordering::SeqCst) {
                        break;
                    }
                    if state.paused {
                        paused_break = true;
                        break;
                    }
                }
                match audio_rx.recv_timeout(Duration::from_millis(30)) {
                    Ok(AudioMessage::Samples(samples)) => {
                        shared.note_input(samples.len());
                        pump.push_block(&samples);
                    }
                    Ok(AudioMessage::Failed(message)) => {
                        let _ = events.send(ListenerEvent::Failed(message));
                        failed = true;
                        break;
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        let _ = events.send(ListenerEvent::Failed(
                            "Microphone input stopped unexpectedly".into(),
                        ));
                        failed = true;
                        break;
                    }
                }
            }
            drop(pump);
            stream.stop();
            drop(stream);
            drop(guard);
            shared.request_reset();
            let stopped = shared.is_stopped();
            let reason = if stopped {
                "stopped"
            } else if paused_break {
                "paused"
            } else if failed {
                "error"
            } else if preempted.load(Ordering::SeqCst) {
                "preempted"
            } else {
                "stopped"
            };
            wake_log(format!("mic released gen={generation} reason={reason}"));
            if failed || stopped {
                return;
            }
            if paused_break {
                continue;
            }
            if preempted.load(Ordering::SeqCst) {
                let _ = events.send(ListenerEvent::Preempted);
                return;
            }
            return;
        }
    }

    pub(super) struct AudioWakeListener {
        events: mpsc::UnboundedSender<ListenerEvent>,
        inner: Option<ListenerInner>,
    }

    struct ListenerInner {
        shared: Arc<DetectorShared>,
    }

    impl AudioWakeListener {
        pub(super) fn new(events: mpsc::UnboundedSender<ListenerEvent>) -> Self {
            Self {
                events,
                inner: None,
            }
        }

        fn stop_inner(&mut self) {
            if let Some(inner) = self.inner.take() {
                wake_log(format!(
                    "listener stop gen={}",
                    inner.shared.generation()
                ));
                inner.shared.stop();
            }
        }
    }

    impl WakeListener for AudioWakeListener {
        fn start(&mut self, settings: &WakeSettings, paused: bool) {
            self.stop_inner();
            let generation = LISTENER_GENERATION.fetch_add(1, Ordering::Relaxed);
            wake_log(format!(
                "listener start gen={generation} paused={paused} nexus={} hey_nexus={} sensitivity={}",
                settings.nexus,
                settings.hey_nexus,
                settings.sensitivity.as_str(),
            ));
            let shared = Arc::new(DetectorShared::new(settings.clone(), paused, generation));
            shared.set_capture_alive(true);
            let detector_shared = shared.clone();
            let detector_events = self.events.clone();
            let _ = thread::Builder::new()
                .name("nexus-wake-detector".into())
                .spawn(move || detector_thread(detector_shared, detector_events));
            let capture_shared = shared.clone();
            let capture_events = self.events.clone();
            let _ = thread::Builder::new()
                .name("nexus-wake-capture".into())
                .spawn(move || capture_thread(capture_shared, capture_events));
            self.inner = Some(ListenerInner { shared });
        }

        fn resume(&mut self, settings: &WakeSettings, paused: bool) {
            let Some(inner) = &self.inner else {
                self.start(settings, paused);
                return;
            };
            inner.shared.update_settings(settings);
            inner.shared.set_paused(paused);
            inner.shared.request_reset();
            if !inner.shared.capture_alive() {
                inner.shared.set_capture_alive(true);
                let capture_shared = inner.shared.clone();
                let capture_events = self.events.clone();
                let _ = thread::Builder::new()
                    .name("nexus-wake-capture".into())
                    .spawn(move || capture_thread(capture_shared, capture_events));
            }
        }

        fn update(&mut self, settings: &WakeSettings) {
            if let Some(inner) = &self.inner {
                inner.shared.update_settings(settings);
            }
        }

        fn set_paused(&mut self, paused: bool) {
            if let Some(inner) = &self.inner {
                inner.shared.set_paused(paused);
            }
        }

        fn stop(&mut self) {
            self.stop_inner();
        }
    }

    impl Drop for AudioWakeListener {
        fn drop(&mut self) {
            self.stop_inner();
        }
    }

    #[cfg(test)]
    mod pause_tests {
        use super::*;

        struct FakeInput {
            _sender: std::sync::mpsc::Sender<AudioMessage>,
        }
        impl CaptureInput for FakeInput {
            fn stop(&mut self) {}
        }

        #[test]
        fn pausing_stops_the_input_stream_and_drops_the_microphone_guard() {
            let _mic = crate::audio_capture::mic_test_guard();
            let shared = Arc::new(DetectorShared::new(WakeSettings::default(), false, 1));
            shared.set_capture_alive(true);
            let (events, _events_rx) = mpsc::unbounded_channel();
            let capture_shared = shared.clone();
            let handle = std::thread::spawn(move || {
                run_capture(capture_shared, events, |sender| {
                    Ok((
                        Box::new(FakeInput { _sender: sender }) as Box<dyn CaptureInput>,
                        48_000,
                        1,
                    ))
                });
            });
            let wait = |check: &dyn Fn() -> bool| {
                let deadline = Instant::now() + Duration::from_secs(2);
                while Instant::now() < deadline {
                    if check() {
                        return true;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                false
            };
            assert!(wait(&|| current_mic_owner() == Some(MicOwner::Wake)));
            shared.set_paused(true);
            assert!(
                wait(&|| current_mic_owner().is_none()),
                "pausing must release the microphone guard"
            );
            assert!(shared.is_paused());
            shared.set_paused(false);
            assert!(
                wait(&|| current_mic_owner() == Some(MicOwner::Wake)),
                "resuming must reacquire the microphone"
            );
            shared.stop();
            handle.join().unwrap();
            assert!(wait(&|| current_mic_owner().is_none()));
        }
    }
}

#[cfg(target_os = "macos")]
use macos::AudioWakeListener;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_capture::MicGuard;
    use std::sync::Mutex;

    #[derive(Clone)]
    struct FakeCore {
        state: Arc<Mutex<FakeCoreState>>,
    }

    struct FakeCoreState {
        acquire_result: Result<WakeLease, WakeCoreError>,
        heartbeat_result: Result<(), WakeCoreError>,
        detect_result: Result<(), WakeCoreError>,
        listener_state: Result<ListenerState, WakeCoreError>,
        playback_state: Result<PlaybackState, WakeCoreError>,
        acquire_calls: Vec<(String, String)>,
        heartbeat_calls: Vec<String>,
        releases: Vec<String>,
        detections: Vec<(String, String, f64, f64)>,
    }

    impl FakeCore {
        fn new() -> Self {
            Self {
                state: Arc::new(Mutex::new(FakeCoreState {
                    acquire_result: Ok(WakeLease {
                        token: "tok-1".into(),
                        lease_seconds: 20.0,
                        heartbeat_seconds: 60.0,
                    }),
                    heartbeat_result: Ok(()),
                    detect_result: Ok(()),
                    listener_state: Ok(ListenerState::default()),
                    playback_state: Ok(PlaybackState::default()),
                    acquire_calls: Vec::new(),
                    heartbeat_calls: Vec::new(),
                    releases: Vec::new(),
                    detections: Vec::new(),
                })),
            }
        }

        fn set_acquire(&self, result: Result<WakeLease, WakeCoreError>) {
            self.state.lock().unwrap().acquire_result = result;
        }

        fn set_heartbeat(&self, result: Result<(), WakeCoreError>) {
            self.state.lock().unwrap().heartbeat_result = result;
        }

        fn set_detect(&self, result: Result<(), WakeCoreError>) {
            self.state.lock().unwrap().detect_result = result;
        }

        fn acquire_calls(&self) -> Vec<(String, String)> {
            self.state.lock().unwrap().acquire_calls.clone()
        }

        fn heartbeat_calls(&self) -> Vec<String> {
            self.state.lock().unwrap().heartbeat_calls.clone()
        }

        fn releases(&self) -> Vec<String> {
            self.state.lock().unwrap().releases.clone()
        }

        fn detections(&self) -> Vec<(String, String, f64, f64)> {
            self.state.lock().unwrap().detections.clone()
        }
    }

    fn conflict(code: &str) -> WakeCoreError {
        WakeCoreError {
            status: Some(409),
            code: Some(code.into()),
            message: "conflict".into(),
        }
    }

    impl WakeCore for FakeCore {
        fn acquire(
            &self,
            client_id: &str,
            stream_id: &str,
        ) -> impl Future<Output = Result<WakeLease, WakeCoreError>> + Send {
            let this = self.clone();
            let client_id = client_id.to_owned();
            let stream_id = stream_id.to_owned();
            async move {
                let mut state = this.state.lock().unwrap();
                state.acquire_calls.push((client_id, stream_id));
                state.acquire_result.clone()
            }
        }

        fn heartbeat(&self, token: &str) -> impl Future<Output = Result<(), WakeCoreError>> + Send {
            let this = self.clone();
            let token = token.to_owned();
            async move {
                let mut state = this.state.lock().unwrap();
                state.heartbeat_calls.push(token);
                state.heartbeat_result.clone()
            }
        }

        fn release(&self, token: &str) -> impl Future<Output = ()> + Send {
            let this = self.clone();
            let token = token.to_owned();
            async move {
                this.state.lock().unwrap().releases.push(token);
            }
        }

        fn detect(
            &self,
            token: &str,
            phrase: &str,
            score: f64,
            at: f64,
        ) -> impl Future<Output = Result<(), WakeCoreError>> + Send {
            let this = self.clone();
            let token = token.to_owned();
            let phrase = phrase.to_owned();
            async move {
                let mut state = this.state.lock().unwrap();
                state.detections.push((token, phrase, score, at));
                state.detect_result.clone()
            }
        }

        fn listener_state(
            &self,
        ) -> impl Future<Output = Result<ListenerState, WakeCoreError>> + Send {
            let this = self.clone();
            async move { this.state.lock().unwrap().listener_state.clone() }
        }

        fn playback_state(
            &self,
        ) -> impl Future<Output = Result<PlaybackState, WakeCoreError>> + Send {
            let this = self.clone();
            async move { this.state.lock().unwrap().playback_state.clone() }
        }
    }

    #[derive(Default)]
    struct ListenerLog {
        started: usize,
        resumed: usize,
        stopped: usize,
        updates: Vec<WakeSettings>,
        pauses: Vec<bool>,
    }

    struct FakeListener {
        log: Arc<Mutex<ListenerLog>>,
        events: mpsc::UnboundedSender<ListenerEvent>,
        hold_mic: bool,
        mic: Option<Arc<Mutex<Option<MicGuard>>>>,
    }

    impl FakeListener {
        fn hold_wake_mic(&mut self) {
            if !self.hold_mic {
                return;
            }
            let guard = acquire_mic(MicOwner::Wake).expect("fake wake microphone");
            let cell = Arc::new(Mutex::new(Some(guard)));
            let callback_cell = cell.clone();
            let events = self.events.clone();
            {
                let held = cell.lock().unwrap();
                let registered = held
                    .as_ref()
                    .expect("wake guard")
                    .set_stop_callback(move || {
                        let guard = callback_cell.lock().unwrap().take();
                        drop(guard);
                        let _ = events.send(ListenerEvent::Preempted);
                    });
                assert!(registered, "wake guard accepts a stop callback");
            }
            self.mic = Some(cell);
        }
    }

    impl WakeListener for FakeListener {
        fn start(&mut self, settings: &WakeSettings, _paused: bool) {
            let mut log = self.log.lock().unwrap();
            log.started += 1;
            log.updates.push(settings.clone());
            drop(log);
            self.hold_wake_mic();
        }

        fn resume(&mut self, settings: &WakeSettings, _paused: bool) {
            self.log.lock().unwrap().resumed += 1;
            self.log.lock().unwrap().updates.push(settings.clone());
            self.hold_wake_mic();
        }

        fn update(&mut self, settings: &WakeSettings) {
            self.log.lock().unwrap().updates.push(settings.clone());
        }

        fn set_paused(&mut self, paused: bool) {
            self.log.lock().unwrap().pauses.push(paused);
        }

        fn stop(&mut self) {
            self.log.lock().unwrap().stopped += 1;
            if let Some(cell) = self.mic.take() {
                let guard = cell.lock().unwrap().take();
                drop(guard);
            }
        }
    }

    struct Harness {
        actions: mpsc::UnboundedSender<WakeAction>,
        listener_tx: mpsc::UnboundedSender<ListenerEvent>,
        updates: mpsc::UnboundedReceiver<WakeUpdate>,
        core: FakeCore,
        log: Arc<Mutex<ListenerLog>>,
    }

    const CLIENT: &str = "tui-test";

    fn harness(hold_mic: bool) -> Harness {
        let core = FakeCore::new();
        let (actions, actions_rx) = mpsc::unbounded_channel();
        let (listener_tx, listener_rx) = mpsc::unbounded_channel();
        let (updates_tx, updates) = mpsc::unbounded_channel();
        let log = Arc::new(Mutex::new(ListenerLog::default()));
        let listener = FakeListener {
            log: log.clone(),
            events: listener_tx.clone(),
            hold_mic,
            mic: None,
        };
        tokio::spawn(run_controller(
            CLIENT.into(),
            core.clone(),
            listener,
            actions_rx,
            listener_rx,
            move |update| {
                let _ = updates_tx.send(update);
            },
        ));
        Harness {
            actions,
            listener_tx,
            updates,
            core,
            log,
        }
    }

    fn enabled() -> WakeSettings {
        WakeSettings {
            enabled: true,
            ..WakeSettings::default()
        }
    }

    async fn wait_until(mut check: impl FnMut() -> bool) {
        for _ in 0..200 {
            if check() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(check(), "timed out waiting for condition");
    }

    async fn wait_status(updates: &mut mpsc::UnboundedReceiver<WakeUpdate>, want: WakeHeader) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for status {want:?}"
            );
            if let Ok(Some(update)) = tokio::time::timeout(remaining, updates.recv()).await {
                if update == WakeUpdate::Status(want) {
                    return;
                }
            } else {
                panic!("updates ended before status {want:?}");
            }
        }
    }

    async fn wait_update(
        updates: &mut mpsc::UnboundedReceiver<WakeUpdate>,
        matches: impl Fn(&WakeUpdate) -> bool,
    ) -> WakeUpdate {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(!remaining.is_zero(), "timed out waiting for update");
            match tokio::time::timeout(remaining, updates.recv()).await {
                Ok(Some(update)) if matches(&update) => return update,
                Ok(Some(_)) => {}
                _ => panic!("updates ended before the expected update"),
            }
        }
    }

    fn activate(h: &Harness) {
        h.actions.send(WakeAction::Settings(enabled())).unwrap();
        h.actions.send(WakeAction::Focus(true)).unwrap();
        h.actions
            .send(WakeAction::Connected {
                stream_id: Some("stream-1".into()),
            })
            .unwrap();
        h.actions.send(WakeAction::ViewReady).unwrap();
    }

    #[tokio::test]
    async fn focus_acquires_and_turning_the_setting_off_releases() {
        let mut h = harness(false);
        activate(&h);
        wait_until(|| h.core.acquire_calls().len() == 1).await;
        assert_eq!(
            h.core.acquire_calls()[0],
            (CLIENT.to_owned(), "stream-1".to_owned())
        );
        wait_status(&mut h.updates, WakeHeader::Listening).await;
        wait_until(|| h.log.lock().unwrap().started == 1).await;

        h.actions
            .send(WakeAction::Settings(WakeSettings::default()))
            .unwrap();
        wait_until(|| h.core.releases().iter().any(|token| token == "tok-1")).await;
        wait_status(&mut h.updates, WakeHeader::Off).await;
        wait_until(|| h.log.lock().unwrap().stopped == 1).await;
    }

    #[tokio::test]
    async fn acquire_conflict_stops_without_starting_the_listener() {
        let mut h = harness(false);
        h.core.set_acquire(Err(conflict("stream_unbound")));
        activate(&h);
        wait_until(|| h.core.acquire_calls().len() == 1).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(h.core.acquire_calls().len(), 1);
        assert_eq!(h.log.lock().unwrap().started, 0);
        assert!(h.updates.try_recv().is_err());
    }

    #[tokio::test]
    async fn heartbeat_conflict_stops_listening() {
        let mut h = harness(false);
        h.core.set_acquire(Ok(WakeLease {
            token: "tok-hb".into(),
            lease_seconds: 20.0,
            heartbeat_seconds: 0.05,
        }));
        h.core.set_heartbeat(Err(conflict("not_holder")));
        activate(&h);
        wait_status(&mut h.updates, WakeHeader::Listening).await;
        wait_until(|| !h.core.heartbeat_calls().is_empty()).await;
        wait_status(&mut h.updates, WakeHeader::Off).await;
        wait_until(|| h.log.lock().unwrap().stopped == 1).await;
        let count = h.core.heartbeat_calls().len();
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(h.core.heartbeat_calls().len(), count);
    }

    #[tokio::test]
    async fn another_clients_event_stops_and_shows_elsewhere() {
        let mut h = harness(false);
        activate(&h);
        wait_status(&mut h.updates, WakeHeader::Listening).await;
        h.actions
            .send(WakeAction::CoreEvent {
                kind: "wake.listener".into(),
                data: json!({"holder_client_id": "rune-1", "since": 1.0}),
            })
            .unwrap();
        wait_status(&mut h.updates, WakeHeader::Elsewhere).await;
        wait_until(|| h.log.lock().unwrap().stopped == 1).await;

        h.actions.send(WakeAction::Focus(true)).unwrap();
        wait_until(|| h.core.acquire_calls().len() == 2).await;
        wait_status(&mut h.updates, WakeHeader::Listening).await;
        wait_until(|| h.log.lock().unwrap().started == 2).await;
    }

    #[tokio::test]
    async fn reconnect_reacquires_on_the_new_stream() {
        let mut h = harness(false);
        activate(&h);
        wait_status(&mut h.updates, WakeHeader::Listening).await;
        h.actions.send(WakeAction::ConnectionLost).unwrap();
        wait_status(&mut h.updates, WakeHeader::Off).await;
        wait_until(|| !h.core.releases().is_empty()).await;
        h.actions
            .send(WakeAction::Connected {
                stream_id: Some("stream-2".into()),
            })
            .unwrap();
        h.actions.send(WakeAction::ViewReady).unwrap();
        wait_until(|| h.core.acquire_calls().len() == 2).await;
        assert_eq!(h.core.acquire_calls()[1].1, "stream-2");
        wait_status(&mut h.updates, WakeHeader::Listening).await;
        wait_until(|| h.log.lock().unwrap().started == 2).await;
    }

    #[tokio::test]
    async fn playback_pauses_detection_and_resumes_it() {
        let mut h = harness(false);
        activate(&h);
        wait_status(&mut h.updates, WakeHeader::Listening).await;
        h.actions
            .send(WakeAction::CoreEvent {
                kind: "voice.playback".into(),
                data: json!({"playing": true, "client_ids": [CLIENT]}),
            })
            .unwrap();
        wait_until(|| h.log.lock().unwrap().pauses == vec![true]).await;
        h.listener_tx
            .send(ListenerEvent::Detection {
                phrase: "nexus".into(),
                score: 0.93,
                at: 12.5,
            })
            .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(h.core.detections().is_empty());
        assert!(h.updates.try_recv().is_err());

        h.actions
            .send(WakeAction::CoreEvent {
                kind: "voice.playback".into(),
                data: json!({"playing": false, "client_ids": []}),
            })
            .unwrap();
        wait_until(|| h.log.lock().unwrap().pauses == vec![true, false]).await;
        h.listener_tx
            .send(ListenerEvent::Detection {
                phrase: "hey_nexus".into(),
                score: 0.97,
                at: 13.0,
            })
            .unwrap();
        wait_until(|| h.core.detections().len() == 1).await;
        let detected = h.core.detections().remove(0);
        assert_eq!(detected.0, "tok-1");
        assert_eq!(detected.1, "hey_nexus");
        assert!((detected.2 - 0.97).abs() < 1e-5);
        assert_eq!(detected.3, 13.0);
        let detected = wait_update(&mut h.updates, |update| {
            matches!(update, WakeUpdate::Detected { .. })
        })
        .await;
        assert_eq!(
            detected,
            WakeUpdate::Detected {
                phrase: "hey_nexus".into(),
                score: 0.97,
                token: "tok-1".into(),
                at: 13.0,
            }
        );
    }

    #[tokio::test]
    async fn detection_reports_once_even_if_core_rejects_it() {
        let mut h = harness(false);
        h.core.set_detect(Err(WakeCoreError {
            status: Some(409),
            code: Some("not_holder".into()),
            message: "gone".into(),
        }));
        activate(&h);
        wait_status(&mut h.updates, WakeHeader::Listening).await;
        h.listener_tx
            .send(ListenerEvent::Detection {
                phrase: "nexus".into(),
                score: 0.81,
                at: 7.25,
            })
            .unwrap();
        let update = wait_update(&mut h.updates, |update| {
            matches!(update, WakeUpdate::Detected { .. })
        })
        .await;
        assert_eq!(
            update,
            WakeUpdate::Detected {
                phrase: "nexus".into(),
                score: 0.81,
                token: "tok-1".into(),
                at: 7.25,
            }
        );
        wait_until(|| h.core.detections().len() == 1).await;
        assert_eq!(h.core.detections()[0].1, "nexus");
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(h.core.detections().len(), 1);
    }

    #[tokio::test]
    async fn settings_changes_apply_to_a_running_listener() {
        let mut h = harness(false);
        activate(&h);
        wait_status(&mut h.updates, WakeHeader::Listening).await;
        let changed = WakeSettings {
            enabled: true,
            nexus: false,
            hey_nexus: true,
            sensitivity: WakeSensitivity::High,
        };
        h.actions
            .send(WakeAction::Settings(changed.clone()))
            .unwrap();
        wait_until(|| h.log.lock().unwrap().updates.last() == Some(&changed)).await;
    }

    #[tokio::test]
    async fn listener_failure_is_visible_and_can_be_retried() {
        let mut h = harness(false);
        activate(&h);
        wait_status(&mut h.updates, WakeHeader::Listening).await;
        h.listener_tx
            .send(ListenerEvent::Failed(
                "Could not load the wake-word model: test".into(),
            ))
            .unwrap();
        let update = wait_update(&mut h.updates, |update| {
            matches!(update, WakeUpdate::Error(_))
        })
        .await;
        assert!(matches!(
            update,
            WakeUpdate::Error(ref message) if message.contains("wake-word model")
        ));
        wait_status(&mut h.updates, WakeHeader::Error).await;
        wait_until(|| !h.core.releases().is_empty()).await;
        wait_until(|| h.log.lock().unwrap().stopped == 1).await;
        assert!(h.core.acquire_calls().len() == 1);
        h.actions.send(WakeAction::Focus(true)).unwrap();
        wait_until(|| h.core.acquire_calls().len() == 2).await;
        wait_status(&mut h.updates, WakeHeader::Listening).await;
    }

    #[tokio::test]
    async fn closing_the_listener_task_releases_the_lease() {
        let mut h = harness(false);
        activate(&h);
        wait_status(&mut h.updates, WakeHeader::Listening).await;
        let core = h.core.clone();
        drop(h);
        wait_until(|| core.releases().iter().any(|token| token == "tok-1")).await;
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn dictation_preempts_wake_and_listening_resumes() {
        let _mic = crate::audio_capture::mic_test_guard();
        let mut h = harness(true);
        activate(&h);
        wait_status(&mut h.updates, WakeHeader::Listening).await;
        wait_until(|| current_mic_owner() == Some(MicOwner::Wake)).await;

        let dictation = acquire_mic(MicOwner::Dictation).unwrap();
        assert_eq!(current_mic_owner(), Some(MicOwner::Dictation));
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(
            h.log.lock().unwrap().resumed,
            0,
            "wake must not resume while dictation holds the mic"
        );

        drop(dictation);
        wait_until(|| current_mic_owner() == Some(MicOwner::Wake)).await;
        wait_until(|| h.log.lock().unwrap().resumed == 1).await;
        assert_eq!(h.log.lock().unwrap().started, 1);

        h.actions
            .send(WakeAction::Settings(WakeSettings::default()))
            .unwrap();
        wait_until(|| current_mic_owner().is_none()).await;
        let _ = &mut h.updates;
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn embedded_detector_loads_and_detects_the_fixture_wav() {
        use nexus_wake::{Detector, DetectorOptions, Phrase, Sensitivity};

        let path = std::env::var_os("NEXUS_WAKE_FIXTURE")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../nexus-wake/fixtures/nexus_positive.wav")
            });
        if !path.is_file() {
            eprintln!(
                "skipping wake Core ML smoke test: fixture {} is not available",
                path.display()
            );
            return;
        }
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        let sample_rate = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
        assert_eq!(sample_rate, 16_000);
        let mut offset = 12;
        let mut data = None;
        while offset + 8 <= bytes.len() {
            let id = &bytes[offset..offset + 4];
            let size =
                u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
            if id == b"data" {
                data = Some(&bytes[offset + 8..offset + 8 + size]);
                break;
            }
            offset += 8 + size + (size % 2);
        }
        let data = data.expect("WAV data chunk");
        let samples: Vec<i16> = data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect();

        let load_started = Instant::now();
        let mut detector = Detector::embedded(DetectorOptions {
            sensitivity: Sensitivity::Normal,
            ..DetectorOptions::default()
        })
        .expect("embedded wake models load");
        let load_time = load_started.elapsed();
        let detect_started = Instant::now();
        let steps = detector.feed_i16(&samples).expect("fixture audio scores");
        let detect_time = detect_started.elapsed();
        let detection = steps
            .into_iter()
            .find_map(|step| step.detection)
            .expect("the fixture detects Nexus at Normal sensitivity");
        assert_eq!(detection.phrase, Phrase::Nexus);
        assert!(
            (detection.at_sample as f64 / 16_000.0 - 2.16).abs() < 0.08,
            "detected at sample {} ({:.3} s)",
            detection.at_sample,
            detection.at_sample as f64 / 16_000.0
        );
        eprintln!(
            "wake Core ML smoke: loaded in {:.3}s, detected Nexus at {:.3}s (score {:.3}) in {:.3}s",
            load_time.as_secs_f64(),
            detection.at_sample as f64 / 16_000.0,
            detection.score,
            detect_time.as_secs_f64()
        );
    }
}
