//! LFM voice (docs/manager.md section 5): the Manager call's audio in `lfm` mode.
//!
//! Core starts the LFM server and proxies its voice protocol; the `nexus-voice` crate owns the microphone and
//! speaker (macOS, VoiceProcessingIO echo cancellation) and talks to Core's `/api/manager/lfm/voice`. This module
//! waits for the server to be ready, starts that session, and hands its events to the Manager as [`LfmEvent`]s.
//! While a session runs it holds the microphone (`MicOwner::Manager`), so the TUI's own capture and the wake
//! listener stay off it.

#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};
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
            | LfmEvent::Closed
            | LfmEvent::Metrics(_) => return None,
        })
    }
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

#[cfg(target_os = "macos")]
static CANCEL: AtomicBool = AtomicBool::new(false);
static STOPPED: Mutex<Option<Option<String>>> = Mutex::new(None);
static RUN: Mutex<Option<Run>> = Mutex::new(None);

#[allow(dead_code)]
struct Run {
    #[cfg(target_os = "macos")]
    handle: nexus_voice::session::VoiceHandle,
    #[cfg(target_os = "macos")]
    events: std::sync::mpsc::Receiver<nexus_voice::session::VoiceEvent>,
    mic: MicGuard,
}

pub fn is_running() -> bool {
    RUN.lock().is_ok_and(|r| r.is_some())
}

/// Wait for the LFM server, then start the voice session. Errors are fit for the Manager's error line.
#[cfg(not(target_os = "macos"))]
pub async fn open(_http: &crate::transport::Http, _stream_id: &str) -> Result<(), String> {
    Err(NEEDS_MACOS.to_owned())
}

#[cfg(target_os = "macos")]
pub async fn open(http: &crate::transport::Http, stream_id: &str) -> Result<(), String> {
    use nexus_voice::session::{VoiceConfig, VoiceSession};

    CANCEL.store(false, Ordering::SeqCst);
    if let Ok(mut stopped) = STOPPED.lock() {
        *stopped = None;
    }
    let mic = tokio::task::spawn_blocking(claim_mic)
        .await
        .map_err(|e| e.to_string())??;
    let started = std::time::Instant::now();
    let pid = loop {
        if CANCEL.load(Ordering::SeqCst) {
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
    if CANCEL.load(Ordering::SeqCst) {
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
    if let Ok(mut run) = RUN.lock() {
        *run = Some(Run {
            handle,
            events,
            mic,
        });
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

/// The events since the last call.
pub fn poll() -> Vec<LfmEvent> {
    #[cfg(target_os = "macos")]
    if let Ok(run) = RUN.lock() {
        if let Some(run) = run.as_ref() {
            return run.events.try_iter().filter_map(convert).collect();
        }
    }
    Vec::new()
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
/// thread and [`take_stopped`] reports the end (with the metrics line). Also cancels a model still loading.
pub fn stop() {
    #[cfg(target_os = "macos")]
    CANCEL.store(true, Ordering::SeqCst);
    let run = RUN.lock().ok().and_then(|mut r| r.take());
    let Some(run) = run else {
        if let Ok(mut stopped) = STOPPED.lock() {
            *stopped = Some(None);
        }
        return;
    };
    std::thread::spawn(move || {
        #[allow(unused_mut)]
        let mut summary = None;
        #[cfg(target_os = "macos")]
        {
            let Run {
                mut handle,
                events,
                mic,
            } = run;
            handle.stop();
            for event in events.try_iter() {
                if let Some(LfmEvent::Metrics(line)) = convert(event) {
                    summary = Some(line);
                }
            }
            drop(mic);
        }
        #[cfg(not(target_os = "macos"))]
        drop(run);
        if let Ok(mut stopped) = STOPPED.lock() {
            *stopped = Some(summary);
        }
    });
}

/// `Some(metrics line)` once, after [`stop`] has finished.
pub fn take_stopped() -> Option<Option<String>> {
    STOPPED.lock().ok().and_then(|mut s| s.take())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
        assert_eq!(convert(V::Fallback), None);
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
        take_stopped();
        stop();
        assert_eq!(take_stopped(), Some(None));
    }
}
