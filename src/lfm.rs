//! LFM voice (docs/manager.md section 5): the Manager call's audio in `lfm` mode.
//!
//! Core starts the LFM server and proxies its voice protocol; the `nexus-voice` crate owns the microphone and
//! speaker (macOS, VoiceProcessingIO echo cancellation) and talks to Core's `/api/manager/lfm/voice`. This module
//! waits for the server to be ready, starts that session, and hands its events to the Manager as [`LfmEvent`]s.
//! While a session runs it holds the microphone (`MicOwner::Manager`), so the TUI's own capture and the wake
//! listener stay off it.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
#[cfg(target_os = "macos")]
use std::time::Duration;

use crate::audio_capture::{
    acquire_mic_after_dictation, MicGuard, MicOwner, DICTATION_RELEASE_STEP,
    DICTATION_RELEASE_TIMEOUT,
};

pub const NEEDS_MACOS: &str = "LFM voice needs macOS";
pub const LOADING: &str = "Loading voice model\u{2026}";
/// How long the voice model may take to load before the call gives up on the voice.
#[cfg(target_os = "macos")]
const READY_TIMEOUT: Duration = Duration::from_secs(300);
#[cfg(target_os = "macos")]
const READY_POLL: Duration = Duration::from_millis(500);

/// What the voice session reports, independent of the platform.
#[derive(Debug, Clone, PartialEq)]
pub enum LfmEvent {
    Listening,
    Thinking,
    Speaking,
    /// The microphone level for the header waveform (`rms` is raw 20 ms RMS).
    MicLevel {
        rms: f32,
        capturing: bool,
    },
    /// Reply audio RMS at the playback position (`SpeechLevel` from the voice crate).
    SpeechLevel {
        rms: f32,
    },
    Tool {
        name: String,
        text: String,
    },
    Text(String),
    Done,
    /// The user interrupted (barge) or the turn was cancelled.
    Interrupted,
    Error(String),
    Closed,
    /// The resource summary, one line, when the session ended.
    Metrics(String),
}

/// What the Manager shows for the voice, mapped from the latest [`LfmEvent`].
#[derive(Debug, Clone, PartialEq, Default)]
pub enum LfmStatus {
    #[default]
    Listening,
    Thinking,
    Speaking,
    Tool(String),
    Interrupted,
    Error(String),
}

impl LfmStatus {
    /// The status an event sets, if it sets one.
    pub fn after(event: &LfmEvent) -> Option<LfmStatus> {
        Some(match event {
            LfmEvent::Listening | LfmEvent::Done => LfmStatus::Listening,
            LfmEvent::Thinking => LfmStatus::Thinking,
            LfmEvent::Speaking => LfmStatus::Speaking,
            LfmEvent::Tool { name, .. } => LfmStatus::Tool(name.clone()),
            LfmEvent::Interrupted => LfmStatus::Interrupted,
            LfmEvent::Error(message) => LfmStatus::Error(message.clone()),
            LfmEvent::Text(_)
            | LfmEvent::MicLevel { .. }
            | LfmEvent::SpeechLevel { .. }
            | LfmEvent::Closed
            | LfmEvent::Metrics(_) => return None,
        })
    }
}

/// One event from a specific voice session generation.
#[derive(Debug, Clone, PartialEq)]
pub struct LfmSessionEvent {
    pub generation: u64,
    pub event: LfmEvent,
}

/// A session has finished stopping (or had no session); its generation lets the Manager drop stale stops.
#[derive(Debug, Clone, PartialEq)]
pub struct Stopped {
    pub generation: u64,
    pub summary: Option<String>,
}

/// The LFM server's state from `GET /api/manager/lfm`.
#[derive(Debug, Clone, PartialEq)]
pub enum Readiness {
    Ready { pid: Option<u32> },
    Loading,
    Failed(String),
}

pub fn readiness(body: &serde_json::Value) -> Readiness {
    let detail = || {
        body["error"]
            .as_str()
            .filter(|e| !e.is_empty())
            .map(str::to_owned)
    };
    match body["state"].as_str().unwrap_or("") {
        "ready" => Readiness::Ready {
            pid: body["pid"].as_u64().map(|p| p as u32),
        },
        "error" => {
            Readiness::Failed(detail().unwrap_or_else(|| "The voice model failed to load.".into()))
        }
        "runtime_missing" => Readiness::Failed(detail().unwrap_or_else(|| {
            "The LFM voice runtime is not installed. Run `nexus voice lfm init`.".into()
        })),
        _ => Readiness::Loading,
    }
}

/// Core's voice socket and turn-check URLs for this stream, and the headers the HTTP check needs.
/// The socket URL carries the token: treat it as a secret.
pub fn voice_urls(
    http: &crate::transport::Http,
    stream_id: &str,
) -> (String, String, Vec<(String, String)>) {
    (
        http.socket_url("/api/manager/lfm/voice", &[("stream_id", stream_id)]),
        http.http_url("/api/manager/lfm/turn-check", &[("stream_id", stream_id)]),
        http.auth_headers(),
    )
}

/// Hold the microphone for the voice session. Asks the wake listener to let go; fails if dictation (after a
/// short wait for it to close), the recorder or another call holds it.
pub fn claim_mic() -> Result<MicGuard, String> {
    acquire_mic_after_dictation(
        MicOwner::Manager,
        DICTATION_RELEASE_TIMEOUT,
        DICTATION_RELEASE_STEP,
    )
}

/// One line for the end of a session: the first few resource aggregates.
pub fn summarize<'a>(metrics: impl IntoIterator<Item = (&'a str, f64, f64)>) -> String {
    let parts: Vec<String> = metrics
        .into_iter()
        .take(3)
        .map(|(name, avg, peak)| format!("{name} avg {avg:.1} peak {peak:.1}"))
        .collect();
    if parts.is_empty() {
        "Voice session ended".to_owned()
    } else {
        format!("Voice session ended \u{b7} {}", parts.join(" \u{b7} "))
    }
}

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
/// Any open at or below this generation is stale (stopped or superseded).
static CANCELLED_THROUGH: AtomicU64 = AtomicU64::new(0);
static STOPPED: Mutex<Vec<Stopped>> = Mutex::new(Vec::new());
static RUN: Mutex<Option<Run>> = Mutex::new(None);
#[cfg(target_os = "macos")]
static STOP_WORKERS: Mutex<Vec<std::thread::JoinHandle<()>>> = Mutex::new(Vec::new());

#[allow(dead_code)]
struct Run {
    generation: u64,
    #[cfg(target_os = "macos")]
    handle: nexus_voice::session::VoiceHandle,
    #[cfg(target_os = "macos")]
    events: std::sync::mpsc::Receiver<nexus_voice::session::VoiceEvent>,
    mic: MicGuard,
}

/// A monotonic generation id for one LFM open/session.
pub fn next_generation() -> u64 {
    NEXT_GENERATION.fetch_add(1, Ordering::SeqCst)
}

fn cancel_through(generation: u64) {
    CANCELLED_THROUGH.fetch_max(generation, Ordering::SeqCst);
}

fn is_cancelled(generation: u64) -> bool {
    generation <= CANCELLED_THROUGH.load(Ordering::SeqCst)
}

fn push_stopped(stopped: Stopped) {
    if let Ok(mut list) = STOPPED.lock() {
        list.push(stopped);
    }
}

pub fn is_running() -> bool {
    RUN.lock().is_ok_and(|r| r.is_some())
}

/// Wait for the LFM server, then start the voice session. Errors are fit for the Manager's error line.
#[cfg(not(target_os = "macos"))]
pub async fn open(
    _http: &crate::transport::Http,
    _stream_id: &str,
    _generation: u64,
) -> Result<(), String> {
    Err(NEEDS_MACOS.to_owned())
}

#[cfg(target_os = "macos")]
fn join_previous_for_open() {
    let workers = STOP_WORKERS
        .lock()
        .map(|mut w| std::mem::take(&mut *w))
        .unwrap_or_default();
    for worker in workers {
        let _ = worker.join();
    }
    let old = RUN.lock().ok().and_then(|mut r| r.take());
    if let Some(run) = old {
        stop_run(run);
    }
}

#[cfg(target_os = "macos")]
fn stop_run(run: Run) {
    let Run {
        generation,
        mut handle,
        events,
        mic,
    } = run;
    handle.stop();
    let mut summary = None;
    for event in events.try_iter() {
        if let Some(LfmEvent::Metrics(line)) = convert(event) {
            summary = Some(line);
        }
    }
    drop(mic);
    push_stopped(Stopped {
        generation,
        summary,
    });
}

#[cfg(target_os = "macos")]
pub async fn open(
    http: &crate::transport::Http,
    stream_id: &str,
    generation: u64,
) -> Result<(), String> {
    use nexus_voice::session::{VoiceConfig, VoiceSession};

    cancel_through(generation.saturating_sub(1));
    if is_cancelled(generation) {
        return Err("The voice call was ended.".to_owned());
    }
    tokio::task::spawn_blocking(join_previous_for_open)
        .await
        .map_err(|e| e.to_string())?;
    if is_cancelled(generation) {
        return Err("The voice call was ended.".to_owned());
    }
    let mic = tokio::task::spawn_blocking(claim_mic)
        .await
        .map_err(|e| e.to_string())??;
    let started = std::time::Instant::now();
    let pid = loop {
        if is_cancelled(generation) {
            return Err("The voice call was ended.".to_owned());
        }
        let body = http
            .get("/api/manager/lfm", &[])
            .await
            .map_err(|e| match e.api() {
                Some(a) => a.message.clone(),
                None => e.to_string(),
            })?;
        match readiness(&body) {
            Readiness::Ready { pid } => break pid,
            Readiness::Failed(message) => return Err(message),
            Readiness::Loading => {}
        }
        if started.elapsed() >= READY_TIMEOUT {
            return Err("The voice model took too long to load.".to_owned());
        }
        tokio::time::sleep(READY_POLL).await;
    };
    if is_cancelled(generation) {
        return Err("The voice call was ended.".to_owned());
    }
    let session_dir = crate::discovery::home()?
        .join("lfm-voice")
        .join("sessions")
        .join(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs())
                .to_string(),
        );
    let (url, turn_check_url, headers) = voice_urls(http, stream_id);
    let config = VoiceConfig {
        url,
        turn_check_url,
        headers,
        session_dir,
        server_pid: pid,
        wav_samples: None,
        sounds: true,
        volume: 1.0,
        barge_grace_ms: 600,
    };
    log_note(&format!(
        "lfm: ready (pid {pid:?}); opening the voice socket for stream {stream_id}"
    ));
    let (handle, events) = tokio::task::spawn_blocking(move || VoiceSession::start(config))
        .await
        .map_err(|e| e.to_string())?;
    let rejected = {
        match RUN.lock() {
            Ok(mut slot) => {
                if is_cancelled(generation)
                    || slot.as_ref().is_some_and(|r| r.generation > generation)
                {
                    Some((handle, events, mic))
                } else {
                    if let Some(previous) = slot.replace(Run {
                        generation,
                        handle,
                        events,
                        mic,
                    }) {
                        let _ = std::thread::Builder::new()
                            .name("nexus-lfm-stop".into())
                            .spawn(move || stop_run(previous));
                    }
                    None
                }
            }
            Err(_) => Some((handle, events, mic)),
        }
    };
    if let Some((mut handle, _events, mic)) = rejected {
        let _ = tokio::task::spawn_blocking(move || {
            handle.stop();
            drop(mic);
        })
        .await;
        return Err("The voice call was ended.".to_owned());
    }
    Ok(())
}

/// A line in the log named by `NEXUS_TUI_LFM_LOG`, for checking the flow without audio.
#[cfg(target_os = "macos")]
fn log_note(line: &str) {
    use std::io::Write;
    if let Some(path) = std::env::var_os("NEXUS_TUI_LFM_LOG") {
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(file, "{line}");
        }
    }
}

#[cfg(target_os = "macos")]
fn convert(event: nexus_voice::session::VoiceEvent) -> Option<LfmEvent> {
    use nexus_voice::session::VoiceEvent as V;
    Some(match event {
        V::Listening => LfmEvent::Listening,
        V::Thinking | V::TurnSent { .. } => LfmEvent::Thinking,
        V::Speaking => LfmEvent::Speaking,
        V::MicLevel { rms, capturing } => LfmEvent::MicLevel { rms, capturing },
        V::SpeechLevel { rms } => LfmEvent::SpeechLevel { rms },
        V::Tool { name, text } => LfmEvent::Tool { name, text },
        V::AssistantText { text } => LfmEvent::Text(text),
        V::Done => LfmEvent::Done,
        V::Barge { .. } | V::Cancelled => LfmEvent::Interrupted,
        V::Error(message) => LfmEvent::Error(message),
        V::Closed => LfmEvent::Closed,
        V::Metrics(summary) => LfmEvent::Metrics(summarize(
            summary
                .metrics
                .iter()
                .map(|(name, a)| (name.as_str(), a.avg, a.peak)),
        )),
        V::Heard { .. } | V::TurnCheck { .. } | V::Fallback => return None,
    })
}

#[cfg(target_os = "macos")]
fn drain_receiver(
    generation: u64,
    receiver: &std::sync::mpsc::Receiver<nexus_voice::session::VoiceEvent>,
) -> (Vec<LfmSessionEvent>, bool) {
    let mut events = Vec::new();
    let mut saw_closed = false;
    loop {
        match receiver.try_recv() {
            Ok(event) => {
                if let Some(event) = convert(event) {
                    if matches!(event, LfmEvent::Closed) {
                        saw_closed = true;
                    }
                    events.push(LfmSessionEvent { generation, event });
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => break,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                if !saw_closed {
                    events.push(LfmSessionEvent {
                        generation,
                        event: LfmEvent::Closed,
                    });
                }
                return (events, true);
            }
        }
    }
    (events, false)
}

/// The events since the last poll, each tagged with its session generation.
pub fn poll() -> Vec<LfmSessionEvent> {
    #[cfg(target_os = "macos")]
    {
        let mut detached = None;
        let mut events = Vec::new();
        if let Ok(mut slot) = RUN.lock() {
            if let Some(run) = slot.as_ref() {
                let (drained, disconnected) = drain_receiver(run.generation, &run.events);
                events = drained;
                if disconnected {
                    detached = slot.take();
                }
            }
        }
        drop(detached);
        events
    }
    #[cfg(not(target_os = "macos"))]
    {
        Vec::new()
    }
}

/// Mute or unmute the microphone for the running session.
pub fn set_muted(muted: bool) {
    #[cfg(target_os = "macos")]
    if let Ok(run) = RUN.lock() {
        if let Some(run) = run.as_ref() {
            if muted {
                run.handle.mute();
            } else {
                run.handle.unmute();
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = muted;
}

/// End the session. The crate plays its goodbye and saves its metrics; that blocks, so it runs on its own
/// thread and [`take_stopped`] reports the end (with the generation and metrics line). Also cancels a model
/// still loading. A delayed stop for an older generation never touches a newer running session.
pub fn stop(generation: u64) {
    cancel_through(generation);
    #[cfg(target_os = "macos")]
    {
        let taken = {
            match RUN.lock() {
                Ok(mut slot) => match slot.as_ref() {
                    Some(run) if run.generation > generation => return,
                    _ => slot.take(),
                },
                Err(_) => None,
            }
        };
        if let Some(run) = taken {
            let run_generation = run.generation;
            if let Ok(mut workers) = STOP_WORKERS.lock() {
                workers.retain(|w| !w.is_finished());
                if let Ok(worker) = std::thread::Builder::new()
                    .name("nexus-lfm-stop".into())
                    .spawn(move || stop_run(run))
                {
                    workers.push(worker);
                }
            } else {
                stop_run(run);
            }
            if run_generation != generation {
                push_stopped(Stopped {
                    generation,
                    summary: None,
                });
            }
        } else {
            push_stopped(Stopped {
                generation,
                summary: None,
            });
        }
    }
    #[cfg(not(target_os = "macos"))]
    push_stopped(Stopped {
        generation,
        summary: None,
    });
}

/// The stops that finished since the last poll.
pub fn take_stopped() -> Vec<Stopped> {
    STOPPED
        .lock()
        .ok()
        .map(|mut list| std::mem::take(&mut *list))
        .unwrap_or_default()
}

/// The stops for one generation, leaving other generations' stops untouched.
pub fn take_stopped_for(generation: u64) -> Vec<Stopped> {
    let Ok(mut list) = STOPPED.lock() else {
        return Vec::new();
    };
    let mut matched = Vec::new();
    let mut rest = Vec::with_capacity(list.len());
    for stopped in list.drain(..) {
        if stopped.generation == generation {
            matched.push(stopped);
        } else {
            rest.push(stopped);
        }
    }
    *list = rest;
    matched
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn readiness_follows_core_states() {
        assert_eq!(
            readiness(&json!({"state": "ready", "pid": 42})),
            Readiness::Ready { pid: Some(42) }
        );
        assert_eq!(readiness(&json!({"state": "starting"})), Readiness::Loading);
        assert_eq!(readiness(&json!({"state": "absent"})), Readiness::Loading);
        assert!(matches!(
            readiness(&json!({"state": "error", "error": "boom"})),
            Readiness::Failed(m) if m == "boom"
        ));
        assert!(matches!(
            readiness(&json!({"state": "runtime_missing"})),
            Readiness::Failed(m) if m.contains("nexus voice lfm init")
        ));
    }

    #[test]
    fn events_map_to_statuses() {
        use LfmEvent as E;
        let cases = [
            (E::Listening, Some(LfmStatus::Listening)),
            (E::Done, Some(LfmStatus::Listening)),
            (E::Thinking, Some(LfmStatus::Thinking)),
            (E::Speaking, Some(LfmStatus::Speaking)),
            (
                E::Tool {
                    name: "delegate".into(),
                    text: String::new(),
                },
                Some(LfmStatus::Tool("delegate".into())),
            ),
            (E::Interrupted, Some(LfmStatus::Interrupted)),
            (E::Error("x".into()), Some(LfmStatus::Error("x".into()))),
            (E::Text("hi".into()), None),
            (
                E::MicLevel {
                    rms: 0.2,
                    capturing: true,
                },
                None,
            ),
            (E::SpeechLevel { rms: 0.2 }, None),
        ];
        for (event, status) in cases {
            assert_eq!(LfmStatus::after(&event), status, "{event:?}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn voice_events_convert() {
        use nexus_voice::session::VoiceEvent as V;
        assert_eq!(convert(V::TurnSent { turn: 1 }), Some(LfmEvent::Thinking));
        assert_eq!(
            convert(V::Barge { reason: "x".into() }),
            Some(LfmEvent::Interrupted)
        );
        assert_eq!(convert(V::Cancelled), Some(LfmEvent::Interrupted));
        assert_eq!(
            convert(V::MicLevel {
                rms: 0.2,
                capturing: true,
            }),
            Some(LfmEvent::MicLevel {
                rms: 0.2,
                capturing: true,
            })
        );
        assert_eq!(
            convert(V::AssistantText { text: "hi".into() }),
            Some(LfmEvent::Text("hi".into()))
        );
        assert_eq!(
            convert(V::SpeechLevel { rms: 0.2 }),
            Some(LfmEvent::SpeechLevel { rms: 0.2 })
        );
        assert_eq!(convert(V::Fallback), None);
    }

    #[test]
    fn generations_are_monotonic() {
        let first = next_generation();
        let second = next_generation();
        assert!(second > first, "{second} > {first}");
    }

    #[test]
    fn older_stops_only_cancel_their_generation() {
        let old = next_generation();
        let new = next_generation();
        stop(old);
        assert!(is_cancelled(old));
        assert!(
            !is_cancelled(new),
            "a newer open is not cancelled by an old stop"
        );
        let _ = take_stopped_for(old);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn joining_previous_run_waits_for_old_stop_workers() {
        use std::sync::Arc;
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        let worker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            flag.store(true, Ordering::SeqCst);
        });
        STOP_WORKERS.lock().unwrap().push(worker);
        join_previous_for_open();
        assert!(done.load(Ordering::SeqCst), "the previous stop finished");
        assert!(STOP_WORKERS.lock().unwrap().is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn drain_tags_every_event_and_posts_terminal_closed_on_disconnect() {
        use nexus_voice::session::VoiceEvent as V;
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(V::Listening).unwrap();
        tx.send(V::Error("boom".into())).unwrap();
        drop(tx);
        let (events, disconnected) = drain_receiver(7, &rx);
        assert!(disconnected);
        assert_eq!(
            events,
            vec![
                LfmSessionEvent {
                    generation: 7,
                    event: LfmEvent::Listening,
                },
                LfmSessionEvent {
                    generation: 7,
                    event: LfmEvent::Error("boom".into()),
                },
                LfmSessionEvent {
                    generation: 7,
                    event: LfmEvent::Closed,
                },
            ]
        );
        // An explicit Closed is not duplicated on disconnect.
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(V::Closed).unwrap();
        drop(tx);
        let (events, disconnected) = drain_receiver(9, &rx);
        assert!(disconnected);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event, LfmEvent::Closed);
        assert_eq!(events[0].generation, 9);
    }

    #[test]
    fn the_microphone_is_claimed_over_the_wake_listener_and_released() {
        let _guard = crate::audio_capture::mic_test_guard();
        let wake = crate::audio_capture::acquire_mic(MicOwner::Wake).unwrap();
        let asked = std::sync::Arc::new(AtomicBool::new(false));
        let slot = std::sync::Arc::new(Mutex::new(None));
        let flag = asked.clone();
        let release = slot.clone();
        wake.set_stop_callback(move || {
            flag.store(true, Ordering::SeqCst);
            release.lock().unwrap().take();
        });
        *slot.lock().unwrap() = Some(wake);
        let mic = claim_mic().unwrap();
        assert!(
            asked.load(Ordering::SeqCst),
            "the wake listener was asked to stop"
        );
        assert_eq!(
            crate::audio_capture::current_mic_owner(),
            Some(MicOwner::Manager)
        );
        assert!(crate::audio_capture::acquire_mic(MicOwner::Wake).is_err());
        drop(mic);
        assert!(crate::audio_capture::acquire_mic(MicOwner::Wake).is_ok());
    }

    #[test]
    fn stop_without_a_session_reports_at_once() {
        let generation = next_generation();
        stop(generation);
        assert_eq!(
            take_stopped_for(generation),
            vec![Stopped {
                generation,
                summary: None,
            }]
        );
    }
}
