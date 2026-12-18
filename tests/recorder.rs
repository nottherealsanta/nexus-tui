//! The recorder UI (plan 54, UI-TUI), driven by the shared
//! `interface/scenarios/recorder-flow.json` contract and a fake Core/driver.

mod common;
use common::*;

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use nexus_tui::api::Frame;
use nexus_tui::app::{App, Effect};
use nexus_tui::audio_capture::{acquire_mic, MicOwner};
use nexus_tui::recorder_driver::{RecoveryIssue, RecoveryIssueKind, RecoveryReport};
use nexus_tui::recorder_view::{CapturePhase, SpoolKind, Width};
use nexus_tui::sync::{rename_body, Command, RecorderAction, RecorderUpdate, SyncMsg};
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::{Level, RecorderDialog, RecorderOwner, Target};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const ID: &str = "0123456789abcdef0123456789abcdef";

/// Serialize the tests that can touch the process-wide microphone owner.
fn mic_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

fn app() -> App {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 40));
    a.state.config = Some(json!({"values": {"manager": {"enabled": false}}}));
    a.effects.clear();
    a
}

fn owner(phase: CapturePhase, captured: u64, mic_open: bool) -> RecorderOwner {
    RecorderOwner {
        phase,
        recording_id: Some(ID.into()),
        captured_samples: captured,
        pending_samples: 0,
        spool: SpoolKind::Persistent,
        recoverable: false,
        reason: None,
        level: 0.0,
        capture_open: mic_open,
    }
}

/// A fake Core and capture driver: it turns the app's recorder effects into
/// the request list the shared flow asserts, then answers like Core would.
#[derive(Default)]
struct Fake {
    requests: Vec<(String, String)>,
    mic_open: bool,
    owner: Option<RecorderOwner>,
    segments: Vec<Value>,
    recent: Vec<Value>,
    detail: Value,
    peaks: Vec<f64>,
    audio: Option<Vec<u8>>,
}

impl Fake {
    fn new() -> Self {
        Self {
            detail: json!({
                "id": ID, "generation": 1, "event_revision": 1,
                "capture_state": "recording", "active": true, "durable_offset": 0,
                "final_sample_count": null, "complete": false, "holes": 0,
                "transcription_state": "live",
                "transcription_progress": {"lag_samples": 0, "pending_finals": 0, "failed": 0},
            }),
            ..Self::default()
        }
    }

    fn status(&self, a: &mut App) {
        if let Some(owner) = self.owner.clone() {
            a.apply_sync(SyncMsg::Recorder(RecorderUpdate::Status {
                owner,
                recoverable: Vec::new(),
                warnings: Vec::new(),
            }));
        }
    }

    fn page(&self) -> Value {
        json!({
            "segments": self.segments,
            "live": {"provisional": Value::Null},
            "state": "live",
            "complete": false,
        })
    }

    fn run(&mut self, a: &mut App) {
        loop {
            let mut actions = Vec::new();
            let mut kept = Vec::new();
            for effect in std::mem::take(&mut a.effects) {
                match effect {
                    Effect::Sync(Command::Recorder(action)) => actions.push(action),
                    other => kept.push(other),
                }
            }
            a.effects = kept;
            if actions.is_empty() {
                break;
            }
            for action in actions {
                match action {
                    nexus_tui::sync::RecorderAction::Start { .. } => {
                        self.requests
                            .push(("POST".into(), "/api/recordings".into()));
                        self.mic_open = true;
                        self.owner = Some(owner(CapturePhase::Recording, 0, true));
                        self.status(a);
                    }
                    nexus_tui::sync::RecorderAction::Stop => {
                        self.requests
                            .push(("POST".into(), format!("/api/recordings/{ID}/stop")));
                        self.mic_open = false;
                        let captured = self
                            .owner
                            .as_ref()
                            .map_or(0, |owner| owner.captured_samples);
                        self.owner = Some(owner(CapturePhase::Stopping, captured, false));
                        self.status(a);
                    }
                    nexus_tui::sync::RecorderAction::List => {
                        self.requests
                            .push(("GET".into(), "/api/recordings?limit=50".into()));
                        a.apply_sync(SyncMsg::Recorder(RecorderUpdate::List(Ok(self
                            .recent
                            .clone()))));
                    }
                    nexus_tui::sync::RecorderAction::Detail { id } => {
                        self.requests
                            .push(("GET".into(), format!("/api/recordings/{id}")));
                        a.apply_sync(SyncMsg::Recorder(RecorderUpdate::Detail(Ok(self
                            .detail
                            .clone()))));
                    }
                    nexus_tui::sync::RecorderAction::Transcript { id } => {
                        self.requests.push((
                            "GET".into(),
                            format!("/api/recordings/{id}/transcript?after=-1&limit=200"),
                        ));
                        a.apply_sync(SyncMsg::Recorder(RecorderUpdate::Transcript {
                            id,
                            page: Ok(self.page()),
                        }));
                    }
                    nexus_tui::sync::RecorderAction::Peaks { id, buckets } => {
                        self.requests.push((
                            "GET".into(),
                            format!("/api/recordings/{id}/peaks?buckets={buckets}"),
                        ));
                        let samples = self.detail["final_sample_count"]
                            .as_u64()
                            .or_else(|| self.detail["durable_offset"].as_u64())
                            .unwrap_or(0);
                        let peaks = self.peaks.clone();
                        a.apply_sync(SyncMsg::Recorder(RecorderUpdate::Peaks {
                            id: id.clone(),
                            buckets,
                            result: Ok(json!({
                                "recording_id": id, "sample_rate": 16000,
                                "samples": samples, "buckets": peaks,
                            })),
                        }));
                    }
                    nexus_tui::sync::RecorderAction::Audio { id } => {
                        self.requests
                            .push(("GET".into(), format!("/api/recordings/{id}/audio.wav")));
                        let result = self
                            .audio
                            .clone()
                            .ok_or_else(|| "recording_not_sealed".to_owned());
                        a.apply_sync(SyncMsg::Recorder(RecorderUpdate::Audio { id, result }));
                    }
                    nexus_tui::sync::RecorderAction::Delete { id } => {
                        self.requests
                            .push(("DELETE".into(), format!("/api/recordings/{id}")));
                        self.recent
                            .retain(|row| row["id"] != Value::String(id.clone()));
                        a.apply_sync(SyncMsg::Recorder(RecorderUpdate::Deleted {
                            id,
                            result: Ok(()),
                        }));
                    }
                    nexus_tui::sync::RecorderAction::Retry { id } => {
                        self.requests.push((
                            "POST".into(),
                            format!("/api/recordings/{id}/transcript/retry"),
                        ));
                    }
                    nexus_tui::sync::RecorderAction::Rename { id, title } => {
                        self.requests
                            .push(("PATCH".into(), format!("/api/recordings/{id}")));
                        a.apply_sync(SyncMsg::Recorder(RecorderUpdate::Renamed {
                            id: id.clone(),
                            title: title.clone(),
                            result: Ok(json!({"id": id, "title": title})),
                        }));
                    }
                    nexus_tui::sync::RecorderAction::Export { id, title, audio } => {
                        let path = if audio {
                            format!("/api/recordings/{id}/audio.wav")
                        } else {
                            format!("/api/recordings/{id}/transcript.txt")
                        };
                        self.requests.push(("GET".into(), path));
                        let ext = if audio { "wav" } else { "txt" };
                        a.apply_sync(SyncMsg::Recorder(RecorderUpdate::Exported(Ok(format!(
                            "/tmp/{title}.{ext}"
                        )))));
                    }
                    nexus_tui::sync::RecorderAction::CopyTranscript { .. }
                    | nexus_tui::sync::RecorderAction::Recover
                    | nexus_tui::sync::RecorderAction::Connected => {}
                }
            }
        }
    }
}

fn event(a: &mut App, id: i64, kind: &str, data: Value) -> nexus_tui::api::Event {
    let generation = a.state.model.generation.as_deref().unwrap_or("log");
    let value = json!({"id": id, "type": kind, "session_id": null,
        "cursor": format!("{generation}:{id}"), "time": 1793113317.0, "data": data});
    let Frame::Event(event) = Frame::from_value(kind, None, &value).unwrap() else {
        panic!("event")
    };
    event
}

fn step(fake: &mut Fake, a: &mut App, action: &str) {
    a.execute(action);
    fake.run(a);
}

fn send_event(fake: &mut Fake, a: &mut App, id: i64, kind: &str, data: Value) {
    let segment = kind == "recorder.segment";
    if segment {
        let segment = data["segment_id"].as_u64().unwrap();
        fake.segments
            .retain(|row| row["segment_id"].as_u64() != Some(segment));
        fake.segments.push(data.clone());
        if let Some(owner) = fake.owner.as_mut() {
            owner.captured_samples = data["end"].as_u64().unwrap_or(owner.captured_samples);
        }
    }
    let ev = event(a, id, kind, data);
    a.apply_sync(SyncMsg::Event(ev));
    if segment {
        fake.status(a);
    }
}

fn header(a: &App) -> String {
    a.recorder_view(Width::Wide).header
}

fn dialog_focus(dialog: &RecorderDialog) -> &'static str {
    match dialog {
        RecorderDialog::Quit { button } => {
            if *button == 0 {
                "stop_and_exit"
            } else {
                "keep_recording"
            }
        }
        RecorderDialog::Delete { button, .. } => {
            if *button == 0 {
                "delete"
            } else {
                "cancel"
            }
        }
    }
}

fn assert_requests(fake: &Fake, want: &[(&str, &str)]) {
    let want: Vec<(String, String)> = want
        .iter()
        .map(|(method, path)| (method.to_string(), path.to_string()))
        .collect();
    assert_eq!(fake.requests, want, "requests");
}

fn clear(fake: &mut Fake) {
    fake.requests.clear();
}

fn pending_recorder_actions(a: &App) -> Vec<RecorderAction> {
    a.effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Sync(Command::Recorder(action)) => Some(action.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn the_recording_flow_matches_the_shared_scenario() {
    let _mic = mic_lock();
    let mut a = app();
    let mut fake = Fake::new();

    // 0. open from the header
    step(&mut fake, &mut a, "recorder.open");
    assert_requests(&fake, &[("GET", "/api/recordings?limit=50")]);
    assert!(a.recorder_modal());
    assert!(!fake.mic_open);
    assert_eq!(a.ui.recorder.focus, "recorder.start");
    assert_eq!(header(&a), "Recorder");
    assert_eq!(a.ui.recorder.page, nexus_tui::recorder_view::Page::Recent);
    clear(&mut fake);

    // 1. start recording
    step(&mut fake, &mut a, "recorder.start");
    assert_requests(&fake, &[("POST", "/api/recordings")]);
    assert!(fake.mic_open);
    assert_eq!(header(&a), "● REC 00:00");
    assert_eq!(a.ui.recorder.focus, "recorder.minimize");
    assert_eq!(
        a.recorder_view(Width::Wide)
            .buttons
            .iter()
            .map(|b| b.id.as_str())
            .collect::<Vec<_>>(),
        ["recorder.minimize", "recorder.stop"]
    );
    clear(&mut fake);

    // 2. live provisional segment
    send_event(
        &mut fake,
        &mut a,
        20,
        "recorder.segment",
        json!({"id": ID, "generation": 1, "segment_id": 0, "revision": 1,
               "start": 0, "end": 3360, "status": "provisional", "text": "Hello there"}),
    );
    let view = a.recorder_view(Width::Wide);
    assert_eq!(view.rows.last().unwrap().label, "00:00–  Hello there…");
    assert!(view.follow);
    assert!(!view.jump_live);
    assert_requests(&fake, &[]);

    // 3. quit while recording asks first
    a.execute("app.quit");
    let dialog = a.ui.recorder.dialog.clone().expect("quit dialog");
    assert_eq!(dialog_focus(&dialog), "keep_recording");
    assert!(a.recorder_modal());
    assert!(fake.mic_open);
    assert_requests(&fake, &[]);
    a.recorder_dialog_cancel();
    assert_eq!(a.ui.recorder.focus, "recorder.minimize");

    // 5. a final segment replaces the provisional tail
    send_event(
        &mut fake,
        &mut a,
        21,
        "recorder.segment",
        json!({"id": ID, "generation": 1, "segment_id": 0, "revision": 2,
               "start": 0, "end": 112000, "status": "final", "text": "Hello there."}),
    );
    assert_eq!(header(&a), "● REC 00:07");
    assert_eq!(
        a.recorder_view(Width::Wide).rows[0].label,
        "00:00–00:07  Hello there."
    );
    clear(&mut fake);

    // 6. esc minimises while recording
    press(&mut a, &["esc"]);
    assert!(!a.recorder_modal());
    assert!(fake.mic_open);
    clear(&mut fake);

    // 7. switching sessions keeps capture
    a.open_session(SESSION);
    assert!(a.recorder_owner_active());
    assert!(fake.mic_open);
    assert_requests(&fake, &[]);

    // 8. typing in the composer keeps capture
    a.ui.focus = nexus_tui::ui::Focus::Composer;
    typing(&mut a, "a note for later");
    assert!(a.recorder_owner_active());
    assert!(fake.mic_open);
    clear(&mut fake);

    // 9. reopen reads the snapshot and transcript again
    step(&mut fake, &mut a, "recorder.open");
    assert_requests(
        &fake,
        &[
            ("GET", "/api/recordings?limit=50"),
            ("GET", "/api/recordings/0123456789abcdef0123456789abcdef"),
            (
                "GET",
                "/api/recordings/0123456789abcdef0123456789abcdef/transcript?after=-1&limit=200",
            ),
        ],
    );
    assert_eq!(header(&a), "● REC 00:07");
    assert_eq!(a.ui.recorder.focus, "recorder.minimize");
    assert_eq!(
        a.recorder_view(Width::Wide).rows[0].label,
        "00:00–00:07  Hello there."
    );
    clear(&mut fake);

    // 10. scroll up shows Jump to live
    press(&mut a, &["up"]);
    let view = a.recorder_view(Width::Wide);
    assert!(!view.follow);
    assert!(view.jump_live);
    assert_requests(&fake, &[]);

    // 11. a new final segment does not yank the scroll
    send_event(
        &mut fake,
        &mut a,
        22,
        "recorder.segment",
        json!({"id": ID, "generation": 1, "segment_id": 1, "revision": 1,
               "start": 112000, "end": 240000, "status": "final",
               "text": "This is still recording."}),
    );
    let view = a.recorder_view(Width::Wide);
    assert_eq!(view.rows.len(), 2);
    assert!(!view.follow);
    assert!(view.jump_live);
    assert_eq!(header(&a), "● REC 00:15");

    // 12. stop releases the microphone and drains
    step(&mut fake, &mut a, "recorder.stop");
    assert_requests(
        &fake,
        &[(
            "POST",
            "/api/recordings/0123456789abcdef0123456789abcdef/stop",
        )],
    );
    assert!(!fake.mic_open);
    assert_eq!(header(&a), "Saving audio…");
    assert_eq!(a.ui.recorder.focus, "recorder.minimize");
    clear(&mut fake);

    // 13. Core reports stopped and the modal returns to the recordings list
    fake.recent = vec![json!({
        "id": ID, "capture_state": "stopped", "created_at": "2026-11-26T14:02:00",
        "final_sample_count": 240000, "durable_offset": 240000,
        "transcription_state": "complete", "holes": 0,
    })];
    send_event(
        &mut fake,
        &mut a,
        23,
        "recorder.state",
        json!({"id": ID, "generation": 1, "revision": 5,
               "capture_state": "stopped", "transcription_state": "catching_up",
               "transcription_progress": {"lag_samples": 112000, "pending_finals": 1,
                                          "failed": 0, "transcript_revision": 2},
               "transcript_revision": 2, "active": false, "durable_offset": 240000,
               "final_sample_count": 240000, "complete": true, "holes": 0,
               "lag_seconds": 7, "reason": "stopped"}),
    );
    fake.run(&mut a);
    assert_requests(&fake, &[("GET", "/api/recordings?limit=50")]);
    assert_eq!(a.ui.recorder.page, nexus_tui::recorder_view::Page::Recent);
    assert_eq!(a.ui.recorder.focus, "recent.0");
    let view = a.recorder_view(Width::Wide);
    let text = draw(&mut a, 120, 40).1.join("\n");
    assert!(text.contains("esc close"), "{text}");
    assert_eq!(
        view.recent.as_ref().unwrap().rows,
        ["26 Nov 14:02 · 0:15 · Complete"]
    );
    let item = &view.recent.as_ref().unwrap().items[0];
    assert_eq!(item.label, "26 Nov 14:02");
    assert_eq!(item.subtitle, "0:15");
    assert_eq!(
        view.buttons
            .iter()
            .map(|b| b.id.as_str())
            .collect::<Vec<_>>(),
        ["recorder.start", "recorder.delete"]
    );
    clear(&mut fake);

    // 14. Core reports the transcript complete; the list stays put
    send_event(
        &mut fake,
        &mut a,
        24,
        "recorder.state",
        json!({"id": ID, "generation": 1, "revision": 6,
               "capture_state": "stopped", "transcription_state": "complete",
               "transcription_progress": {"lag_samples": 0, "pending_finals": 0,
                                          "failed": 0, "transcript_revision": 4},
               "transcript_revision": 4, "active": false, "durable_offset": 240000,
               "final_sample_count": 240000, "complete": true, "holes": 0,
               "lag_seconds": 0, "reason": "transcription"}),
    );
    assert_eq!(a.ui.recorder.page, nexus_tui::recorder_view::Page::Recent);

    // 15. the Recent command refreshes the list page
    step(&mut fake, &mut a, "recorder.recent");
    assert_requests(&fake, &[("GET", "/api/recordings?limit=50")]);
    assert_eq!(a.ui.recorder.page, nexus_tui::recorder_view::Page::Recent);
    assert_eq!(a.ui.recorder.focus, "recent.0");
    clear(&mut fake);

    // 16. delete asks first
    step(&mut fake, &mut a, "recorder.delete");
    assert_requests(&fake, &[]);
    let dialog = a.ui.recorder.dialog.clone().expect("delete dialog");
    assert_eq!(dialog_focus(&dialog), "cancel");

    // 17. cancel keeps the recording
    press(&mut a, &["esc"]);
    assert!(a.ui.recorder.dialog.is_none());
    assert_eq!(a.ui.recorder.focus, "recent.0");
    assert_requests(&fake, &[]);

    // 18. esc on the list closes the modal
    press(&mut a, &["esc"]);
    assert!(!a.recorder_modal());
    assert_requests(&fake, &[]);
}

#[test]
fn opening_without_capture_lands_on_the_list_start_is_live_and_stop_returns() {
    let _mic = mic_lock();
    let mut a = app();
    let mut fake = Fake::new();

    step(&mut fake, &mut a, "recorder.open");
    assert!(a.recorder_modal());
    assert_eq!(a.ui.recorder.page, nexus_tui::recorder_view::Page::Recent);
    assert_eq!(a.ui.recorder.focus, "recorder.start");
    let view = a.recorder_view(Width::Wide);
    assert_eq!(view.header, "Recorder");
    assert_eq!(
        view.recent
            .as_ref()
            .and_then(|recent| recent.empty.as_deref()),
        Some("No recordings yet.")
    );
    clear(&mut fake);

    step(&mut fake, &mut a, "recorder.start");
    assert!(fake.mic_open);
    assert_eq!(a.ui.recorder.page, nexus_tui::recorder_view::Page::Recorder);
    assert_eq!(header(&a), "● REC 00:00");
    clear(&mut fake);

    step(&mut fake, &mut a, "recorder.stop");
    assert!(!fake.mic_open);
    assert_eq!(a.ui.recorder.page, nexus_tui::recorder_view::Page::Recorder);

    fake.owner = Some(owner(CapturePhase::Stopped, 112000, false));
    fake.recent = vec![json!({
        "id": ID, "title": "Interview", "sample_rate": 16000,
        "capture_state": "stopped", "created_at": "2026-11-26T14:02:00",
        "final_sample_count": 112000, "durable_offset": 112000,
        "transcription_state": "complete", "holes": 0,
    })];
    fake.status(&mut a);
    fake.run(&mut a);

    assert_eq!(a.ui.recorder.page, nexus_tui::recorder_view::Page::Recent);
    assert_eq!(a.ui.recorder.focus, "recent.0");
    let view = a.recorder_view(Width::Wide);
    let item = &view.recent.as_ref().unwrap().items[0];
    assert_eq!(item.label, "Interview");
    assert_eq!(item.subtitle, "26 Nov 14:02 · 0:07");
}

fn one_recent(title: &str) -> Vec<Value> {
    vec![json!({
        "id": ID, "title": title, "sample_rate": 16000,
        "capture_state": "stopped", "created_at": "2026-11-26T14:02:00",
        "final_sample_count": 112000, "durable_offset": 112000,
        "transcription_state": "complete", "holes": 0,
    })]
}

#[test]
fn row_menu_opens_moves_closes_and_takes_mouse_and_delete() {
    let mut a = app();
    let mut fake = Fake::new();
    fake.recent = one_recent("Interview");
    step(&mut fake, &mut a, "recorder.open");
    assert_eq!(a.ui.recorder.focus, "recent.0");

    press(&mut a, &["m"]);
    assert_eq!(a.ui.recorder.menu.as_deref(), Some(ID));
    assert_eq!(a.ui.recorder.menu_index, 0);
    press(&mut a, &["down"]);
    assert_eq!(a.ui.recorder.menu_index, 1);
    press(&mut a, &["down"]);
    assert_eq!(a.ui.recorder.menu_index, 2);
    press(&mut a, &["up"]);
    assert_eq!(a.ui.recorder.menu_index, 1);
    press(&mut a, &["esc"]);
    assert!(a.ui.recorder.menu.is_none());

    // A click on Export audio picks that item and emits the export action.
    press(&mut a, &["m"]);
    let _ = draw(&mut a, 120, 40);
    let item = a
        .hits
        .rect_of(&Target::RecorderMenuItem(2))
        .expect("export audio item");
    click(&mut a, item.x + 1, item.y);
    assert!(a.ui.recorder.menu.is_none());
    let actions = pending_recorder_actions(&a);
    assert!(matches!(
        actions.as_slice(),
        [RecorderAction::Export { id, audio: true, .. }] if id == ID
    ));

    // The row's ✕ opens the existing delete confirmation.
    let _ = draw(&mut a, 120, 40);
    let delete = a
        .hits
        .rect_of(&Target::RecorderRowDelete(0))
        .expect("delete control");
    click(&mut a, delete.x, delete.y);
    assert!(matches!(
        a.ui.recorder.dialog,
        Some(RecorderDialog::Delete { .. })
    ));
    press(&mut a, &["esc"]);
    assert!(a.ui.recorder.dialog.is_none());
}

#[test]
fn rename_from_the_row_menu_sends_the_patch_body_and_updates_the_row() {
    let mut a = app();
    let mut fake = Fake::new();
    fake.recent = one_recent("Old");
    step(&mut fake, &mut a, "recorder.open");

    press(&mut a, &["m"]);
    press(&mut a, &["down"]);
    press(&mut a, &["enter"]);
    let rename = a.ui.recorder.rename.clone().expect("inline rename");
    assert_eq!(rename.title, "Old");
    assert!(a.ui.recorder.menu.is_none());

    typing(&mut a, " New");
    assert_eq!(
        a.ui.recorder
            .rename
            .as_ref()
            .map(|rename| rename.title.as_str()),
        Some("Old New")
    );
    press(&mut a, &["enter"]);
    let actions = pending_recorder_actions(&a);
    assert_eq!(
        actions,
        vec![RecorderAction::Rename {
            id: ID.into(),
            title: "Old New".into(),
        }]
    );
    assert_eq!(rename_body("Old New"), json!({"title": "Old New"}));

    clear(&mut fake);
    fake.run(&mut a);
    assert_requests(
        &fake,
        &[("PATCH", "/api/recordings/0123456789abcdef0123456789abcdef")],
    );
    assert_eq!(a.ui.recorder.recent[0].title.as_deref(), Some("Old New"));
}

#[test]
fn opening_never_creates_a_recording_or_opens_the_microphone() {
    let mut a = app();
    let mut fake = Fake::new();
    step(&mut fake, &mut a, "recorder.open");
    assert!(a.recorder_modal());
    assert!(!fake.mic_open);
    assert_eq!(
        fake.requests,
        vec![("GET".into(), "/api/recordings?limit=50".into())]
    );
    assert!(a
        .effects
        .iter()
        .all(|e| !matches!(e, Effect::Sync(Command::Recorder(_)))));
}

#[test]
fn header_order_is_bell_then_manager_then_toggle_and_recorder_is_on_the_rail() {
    let mut a = app();
    a.state.config = Some(json!({"values": {"manager": {"enabled": true}}}));
    a.ui.alerts
        .push(Level::Info, "notice", std::time::Instant::now());
    let _ = draw(&mut a, 120, 40);
    let bell = a.hits.rect_of(&Target::Notifications).expect("bell");
    let manager = a.hits.rect_of(&Target::ManagerSession).expect("manager");
    assert!(bell.right() <= manager.x, "{bell:?} {manager:?}");
    let recorder = a
        .hits
        .rect_of(&Target::RailRecorder)
        .expect("recorder rail entry");
    let usage = a
        .hits
        .rect_of(&Target::RailUsage)
        .expect("usage rail entry");
    assert_eq!(
        recorder.bottom(),
        usage.y,
        "the Recorder rail entry sits directly above Usage"
    );
}

#[test]
fn the_entry_shows_with_zero_notifications_and_manager_disabled() {
    let mut a = app();
    let (_, rows) = draw(&mut a, 120, 40);
    assert!(!rows[0].contains("\u{25c9}"), "{}", rows[0]);
    assert!(!rows[0].contains("Record"), "{}", rows[0]);
    assert!(a.hits.rect_of(&Target::RailRecorder).is_some());
    assert!(a.hits.rect_of(&Target::Notifications).is_none());
    assert!(a.hits.rect_of(&Target::ManagerSession).is_none());
}

#[test]
fn the_header_glyph_keeps_the_state_text_and_drops_the_dot() {
    let mut a = app();
    a.ui.recorder.owner = Some(owner(CapturePhase::Recording, 112000, true));
    let (_, rows) = draw(&mut a, 120, 40);
    assert!(!rows[0].contains("REC"), "{}", rows[0]);
    assert!(!rows[0].contains('\u{25cf}'), "{}", rows[0]);
    assert!(a.hits.rect_of(&Target::RailRecorder).is_some());
}

#[test]
fn the_record_entry_opens_the_recorder() {
    let mut a = app();
    let (_, rows) = draw(&mut a, 120, 40);
    assert!(!rows[0].contains("\u{25c9}"), "{}", rows[0]);
    let r = a
        .hits
        .rect_of(&Target::RailRecorder)
        .expect("recorder rail entry");
    click(&mut a, r.x + r.width / 2, r.y + 1);
    assert!(a.recorder_modal());
}

#[test]
fn an_active_recording_is_visible_at_fifty_columns() {
    let mut a = app();
    a.ui.recorder.owner = Some(owner(CapturePhase::Recording, 112000, true));
    let (_, rows) = draw(&mut a, 50, 24);
    assert!(!rows[0].contains("REC"), "{}", rows[0]);
    assert!(!rows[0].contains('\u{25cf}'), "{}", rows[0]);
    assert!(a.hits.rect_of(&Target::RailRecorder).is_none());

    let mut idle = app();
    let _ = draw(&mut idle, 50, 24);
    assert!(idle.hits.rect_of(&Target::RailRecorder).is_none());
}

#[test]
fn esc_minimises_while_recording_and_closes_when_stopped() {
    let _mic = mic_lock();
    let mut a = app();
    let mut fake = Fake::new();
    step(&mut fake, &mut a, "recorder.open");
    step(&mut fake, &mut a, "recorder.start");
    press(&mut a, &["esc"]);
    assert!(!a.recorder_modal());
    assert!(a.recorder_owner_active());

    fake.owner = Some(owner(CapturePhase::Stopped, 112000, false));
    fake.status(&mut a);
    step(&mut fake, &mut a, "recorder.open");
    press(&mut a, &["esc"]);
    assert!(!a.recorder_modal());
}

#[test]
fn reopening_keeps_the_transcript_scroll() {
    let _mic = mic_lock();
    let mut a = app();
    let mut fake = Fake::new();
    step(&mut fake, &mut a, "recorder.open");
    step(&mut fake, &mut a, "recorder.start");
    send_event(
        &mut fake,
        &mut a,
        30,
        "recorder.segment",
        json!({"id": ID, "generation": 1, "segment_id": 0, "revision": 1,
               "start": 0, "end": 112000, "status": "final", "text": "Hello."}),
    );
    press(&mut a, &["up"]);
    assert!(!a.recorder_view(Width::Wide).follow);
    press(&mut a, &["esc"]);
    step(&mut fake, &mut a, "recorder.open");
    assert!(!a.recorder_view(Width::Wide).follow);
    assert!(a.recorder_view(Width::Wide).jump_live);
}

#[test]
fn quit_offers_stop_and_exit_or_keep_recording() {
    let _mic = mic_lock();
    let mut a = app();
    let mut fake = Fake::new();
    step(&mut fake, &mut a, "recorder.open");
    step(&mut fake, &mut a, "recorder.start");
    clear(&mut fake);

    a.execute("app.quit");
    let dialog = a.ui.recorder.dialog.clone().expect("quit dialog");
    assert_eq!(dialog_focus(&dialog), "keep_recording");
    a.recorder_dialog_activate();
    assert!(a.ui.recorder.dialog.is_none());
    assert!(fake.mic_open);
    assert!(a.effects.iter().all(|e| !matches!(e, Effect::Quit)));

    a.execute("app.quit");
    a.recorder_dialog_move(false); // Stop and exit
    a.recorder_dialog_activate();
    assert!(a.ui.recorder.pending_quit.is_some());
    assert!(a.effects.iter().any(|e| matches!(
        e,
        Effect::Sync(Command::Recorder(nexus_tui::sync::RecorderAction::Stop))
    )));
}

#[test]
fn quitting_while_minimised_shows_the_confirmation() {
    let _mic = mic_lock();
    let mut a = app();
    let mut fake = Fake::new();
    step(&mut fake, &mut a, "recorder.open");
    step(&mut fake, &mut a, "recorder.start");
    press(&mut a, &["esc"]);
    assert!(!a.recorder_modal());
    clear(&mut fake);
    a.execute("app.quit");
    assert!(a.recorder_modal());
    assert!(a.ui.recorder.dialog.is_some());
    assert!(fake.requests.is_empty());
    a.recorder_dialog_cancel();
    assert!(!a.effects.iter().any(|e| matches!(e, Effect::Quit)));
}

#[test]
fn stop_is_never_the_initial_focus() {
    let mut a = app();
    a.ui.recorder.owner = Some(owner(CapturePhase::Recording, 0, true));
    a.execute("recorder.open");
    assert_eq!(a.ui.recorder.focus, "recorder.minimize");
    assert_ne!(a.ui.recorder.focus, "recorder.stop");
}

#[test]
fn delete_requires_confirmation() {
    let mut a = app();
    let mut fake = Fake::new();
    fake.recent = vec![json!({
        "id": ID, "capture_state": "stopped", "created_at": "2026-11-26T14:02:00",
        "final_sample_count": 240000, "transcription_state": "complete", "holes": 0,
    })];
    fake.detail = json!({
        "id": ID, "generation": 1, "event_revision": 1, "capture_state": "stopped",
        "active": false, "durable_offset": 240000, "final_sample_count": 240000,
        "complete": true, "holes": 0, "transcription_state": "complete",
        "transcription_progress": {"lag_samples": 0, "pending_finals": 0, "failed": 0},
    });
    step(&mut fake, &mut a, "recorder.open");
    step(&mut fake, &mut a, "recorder.recent");
    clear(&mut fake);
    a.execute("recorder.delete");
    assert!(a.ui.recorder.dialog.is_some());
    assert!(fake.requests.is_empty());
    a.recorder_dialog_move(false);
    a.recorder_dialog_activate();
    fake.run(&mut a);
    assert_requests(
        &fake,
        &[
            ("DELETE", "/api/recordings/0123456789abcdef0123456789abcdef"),
            ("GET", "/api/recordings?limit=50"),
        ],
    );
}

#[test]
fn recorder_delete_works_from_current_recording_and_recent_opens_from_closed() {
    let mut a = app();
    let mut fake = Fake::new();
    fake.detail = json!({
        "id": ID, "generation": 1, "event_revision": 1, "capture_state": "stopped",
        "active": false, "durable_offset": 240000, "final_sample_count": 240000,
        "complete": true, "holes": 0, "transcription_state": "complete",
        "transcription_progress": {"lag_samples": 0, "pending_finals": 0, "failed": 0},
    });
    // recorder.recent from the palette while the recorder is closed opens on Recent.
    assert!(!a.recorder_modal());
    step(&mut fake, &mut a, "recorder.recent");
    assert!(a.recorder_modal());
    assert_eq!(a.ui.recorder.page, nexus_tui::recorder_view::Page::Recent);

    // recorder.delete on the Recorder page deletes the current recording after confirmation.
    a.ui.recorder.page = nexus_tui::recorder_view::Page::Recorder;
    a.ui.recorder.current_id = Some(ID.into());
    clear(&mut fake);
    a.execute("recorder.delete");
    assert!(matches!(
        a.ui.recorder.dialog,
        Some(RecorderDialog::Delete { ref id, .. }) if id == ID
    ));
    a.recorder_dialog_move(false);
    a.recorder_dialog_activate();
    fake.run(&mut a);
    assert_requests(
        &fake,
        &[("DELETE", "/api/recordings/0123456789abcdef0123456789abcdef")],
    );
}

#[test]
fn a_spool_left_after_restart_offers_recovery() {
    let mut a = app();
    a.apply_sync(SyncMsg::Recorder(RecorderUpdate::Recoverable(vec![
        nexus_tui::sync::RecoverableAudio {
            id: ID.into(),
            accepted_samples: 128000,
            pending_samples: 32000,
        },
    ])));
    let view = a.recorder_view(Width::Wide);
    assert_eq!(view.header, "! Recording interrupted");
    assert_eq!(
        view.buttons
            .iter()
            .map(|b| b.id.as_str())
            .collect::<Vec<_>>(),
        ["recorder.recover"]
    );
    a.execute("recorder.recover");
    assert!(a.effects.iter().any(|e| matches!(
        e,
        Effect::Sync(Command::Recorder(nexus_tui::sync::RecorderAction::Recover))
    )));
}

#[test]
fn a_busy_start_shows_the_shared_reason_and_never_opens_the_mic() {
    let mut a = app();
    let mut busy = owner(CapturePhase::Failed, 0, false);
    busy.recording_id = None;
    busy.reason = Some("recorder_busy: another client is recording".into());
    a.apply_sync(SyncMsg::Recorder(RecorderUpdate::Status {
        owner: busy,
        recoverable: Vec::new(),
        warnings: Vec::new(),
    }));
    let view = a.recorder_view(Width::Wide);
    assert_eq!(view.header, "Record");
    assert_eq!(
        view.capture.as_deref(),
        Some("Failed: Another client is recording. Only one recording can run at a time.")
    );
    assert_eq!(
        view.buttons
            .iter()
            .map(|b| b.id.as_str())
            .collect::<Vec<_>>(),
        ["recorder.start", "recorder.recent"]
    );
}

#[test]
fn reconnect_rereads_the_snapshot_and_transcript() {
    let _mic = mic_lock();
    let mut a = app();
    let mut fake = Fake::new();
    step(&mut fake, &mut a, "recorder.open");
    step(&mut fake, &mut a, "recorder.start");
    clear(&mut fake);
    a.apply_sync(SyncMsg::Recorder(RecorderUpdate::Reconnected));
    fake.run(&mut a);
    assert_requests(
        &fake,
        &[
            ("GET", "/api/recordings?limit=50"),
            ("GET", "/api/recordings/0123456789abcdef0123456789abcdef"),
            (
                "GET",
                "/api/recordings/0123456789abcdef0123456789abcdef/transcript?after=-1&limit=200",
            ),
        ],
    );
}

#[test]
fn the_level_meter_uses_the_driver_level() {
    let mut a = app();
    let mut recording = owner(CapturePhase::Recording, 112000, true);
    recording.level = 0.75;
    a.ui.recorder.owner = Some(recording);
    a.execute("recorder.open");
    let view = a.recorder_view(Width::Wide);
    assert_eq!(view.level, Some(0.75));
    let (_, rows) = draw(&mut a, 120, 40);
    assert!(
        rows.iter().any(|row| row.contains('\u{2586}')),
        "no lit level cell in:\n{}",
        rows.join("\n")
    );
}

#[test]
fn a_busy_microphone_refuses_start_with_the_shared_text() {
    let _mic = mic_lock();
    let guard = acquire_mic(MicOwner::Dictation).expect("microphone free");
    let mut a = app();
    a.execute("recorder.open");
    a.effects.clear();
    a.execute("recorder.start");
    assert!(!a.effects.iter().any(|e| matches!(
        e,
        Effect::Sync(Command::Recorder(
            nexus_tui::sync::RecorderAction::Start { .. }
        ))
    )));
    let view = a.recorder_view(Width::Wide);
    assert_eq!(
        view.capture.as_deref(),
        Some("Failed: The microphone is in use by dictation.")
    );
    assert_eq!(
        view.buttons
            .iter()
            .map(|b| b.id.as_str())
            .collect::<Vec<_>>(),
        ["recorder.start", "recorder.recent"]
    );
    drop(guard);
    let guard = acquire_mic(MicOwner::Manager).expect("microphone free");
    a.execute("recorder.start");
    let view = a.recorder_view(Width::Wide);
    assert_eq!(
        view.capture.as_deref(),
        Some("Failed: The microphone is in use by the Manager call.")
    );
    drop(guard);
}

fn interrupted_detail() -> Value {
    json!({
        "id": ID, "generation": 1, "event_revision": 3,
        "capture_state": "interrupted", "active": false,
        "durable_offset": 192000, "final_sample_count": null,
        "complete": false, "holes": 0, "transcription_state": "live",
        "transcription_progress": {"lag_samples": 0, "pending_finals": 0, "failed": 0},
        "reason": "stream_detached",
    })
}

#[test]
fn startup_loads_interrupted_state_without_opening_the_modal() {
    let mut a = app();
    let mut fake = Fake::new();
    fake.recent = vec![json!({
        "id": ID, "capture_state": "interrupted", "created_at": "2026-11-26T14:02:00",
        "durable_offset": 192000, "final_sample_count": null,
        "transcription_state": "live", "holes": 0,
    })];
    fake.detail = interrupted_detail();
    a.apply_sync(SyncMsg::Recorder(RecorderUpdate::Reconnected));
    fake.run(&mut a);
    assert!(!a.recorder_modal());
    assert_eq!(
        a.recorder_header_view().header_wide,
        "! Recording interrupted"
    );
    assert_eq!(
        a.ui.recorder.core.as_ref().map(|core| core.capture_state),
        Some(CapturePhase::Interrupted)
    );
    assert_requests(
        &fake,
        &[
            ("GET", "/api/recordings?limit=50"),
            ("GET", "/api/recordings/0123456789abcdef0123456789abcdef"),
            (
                "GET",
                "/api/recordings/0123456789abcdef0123456789abcdef/transcript?after=-1&limit=200",
            ),
        ],
    );
}

#[test]
fn opening_the_modal_keeps_the_interrupted_header_until_closed() {
    let mut a = app();
    a.apply_sync(SyncMsg::Recorder(RecorderUpdate::Detail(Ok(
        interrupted_detail(),
    ))));
    assert_eq!(
        a.recorder_header_view().header_wide,
        "! Recording interrupted"
    );
    a.execute("recorder.open");
    assert!(a.recorder_modal());
    assert_eq!(
        a.recorder_header_view().header_wide,
        "! Recording interrupted"
    );
    press(&mut a, &["esc"]);
    assert!(!a.recorder_modal());
    assert_eq!(a.recorder_header_view().header_wide, "Record");
}

#[test]
fn unresolved_startup_intent_refuses_start() {
    let _mic = mic_lock();
    let mut a = app();
    let detail =
        "Core's recorder create guard is full; restart Core before creating another recording";
    a.apply_sync(SyncMsg::Recorder(RecorderUpdate::Startup {
        result: Ok(RecoveryReport {
            attempted: 1,
            recovered: 0,
            truncated: false,
            issues: vec![RecoveryIssue {
                recording_id: None,
                kind: RecoveryIssueKind::CoreRestartRequired,
                detail: detail.into(),
            }],
        }),
        pending: 1,
        ready: false,
    }));
    assert_eq!(a.ui.recorder.pending_starts, 1);
    assert_eq!(a.ui.recorder.startup_block.as_deref(), Some(detail));
    a.execute("recorder.open");
    a.effects.clear();
    a.execute("recorder.start");
    assert!(!a.effects.iter().any(|e| matches!(
        e,
        Effect::Sync(Command::Recorder(
            nexus_tui::sync::RecorderAction::Start { .. }
        ))
    )));
    let view = a.recorder_view(Width::Wide);
    assert_eq!(
        view.capture.as_deref(),
        Some(format!("Failed: {detail}").as_str())
    );
}

#[test]
fn recovered_empty_recording_is_kept_and_start_is_unblocked() {
    let _mic = mic_lock();
    let mut a = app();
    let mut fake = Fake::new();
    fake.recent = vec![json!({
        "id": ID, "capture_state": "stopped", "created_at": "2026-11-26T14:02:00",
        "durable_offset": 0, "final_sample_count": 0,
        "transcription_state": "complete", "holes": 0,
    })];
    fake.detail = json!({
        "id": ID, "generation": 1, "event_revision": 1, "capture_state": "stopped",
        "active": false, "durable_offset": 0, "final_sample_count": 0,
        "complete": true, "holes": 0, "transcription_state": "complete",
        "transcription_progress": {"lag_samples": 0, "pending_finals": 0, "failed": 0},
    });
    a.apply_sync(SyncMsg::Recorder(RecorderUpdate::Startup {
        result: Ok(RecoveryReport {
            attempted: 1,
            recovered: 1,
            truncated: false,
            issues: Vec::new(),
        }),
        pending: 0,
        ready: true,
    }));
    fake.run(&mut a);
    assert_eq!(a.ui.recorder.pending_starts, 0);
    assert!(a.ui.recorder.startup_block.is_none());
    assert_eq!(a.ui.recorder.recent.len(), 1);
    assert_eq!(a.ui.recorder.recent[0].final_sample_count, Some(0));
    a.effects.clear();
    a.execute("recorder.start");
    assert!(a.effects.iter().any(|e| matches!(
        e,
        Effect::Sync(Command::Recorder(
            nexus_tui::sync::RecorderAction::Start { .. }
        ))
    )));
}

#[test]
fn persistent_storage_denial_uses_the_shared_neutral_text() {
    let _mic = mic_lock();
    let mut a = app();
    a.apply_sync(SyncMsg::Recorder(RecorderUpdate::Failed {
        kind: "spool".into(),
        message: "could not create the recorder spool: permission denied".into(),
    }));
    assert_eq!(
        a.ui.recorder.startup_block.as_deref(),
        Some("Persistent storage is required for recording")
    );
    a.execute("recorder.open");
    a.effects.clear();
    a.execute("recorder.start");
    assert!(!a.effects.iter().any(|e| matches!(
        e,
        Effect::Sync(Command::Recorder(
            nexus_tui::sync::RecorderAction::Start { .. }
        ))
    )));
    let view = a.recorder_view(Width::Wide);
    assert_eq!(
        view.capture.as_deref(),
        Some("Failed: Persistent storage is required for recording")
    );
}

/// A stopped recording in the list, with a transcript and peaks.
fn detail_app() -> (App, Fake) {
    let mut a = app();
    a.ui.recorder.player =
        nexus_tui::recorder_player::RecorderPlayer::with_sink(Box::new(NullSink));
    let mut fake = Fake::new();
    fake.recent = vec![json!({
        "id": ID, "title": "Morning notes", "sample_rate": 16000,
        "capture_state": "stopped", "created_at": "2026-11-26T14:02:00",
        "final_sample_count": 320000, "transcription_state": "complete", "holes": 0,
    })];
    fake.detail = json!({
        "id": ID, "generation": 1, "event_revision": 1, "capture_state": "stopped",
        "active": false, "durable_offset": 320000, "final_sample_count": 320000,
        "complete": true, "holes": 0, "transcription_state": "complete",
        "transcription_progress": {"lag_samples": 0, "pending_finals": 0, "failed": 0},
    });
    fake.segments = vec![
        json!({"segment_id": 0, "revision": 1, "start": 0, "end": 80000,
               "status": "final", "text": "First part"}),
        json!({"segment_id": 1, "revision": 1, "start": 80000, "end": 160000,
               "status": "final", "text": "Second part"}),
    ];
    fake.peaks = vec![0.0, 0.2, 0.9, 0.4];
    fake.audio = Some(wav16(320_000, 16_000, 1));
    step(&mut fake, &mut a, "recorder.open");
    step(&mut fake, &mut a, "recorder.recent");
    a.ui.recorder.focus = "recent.0".into();
    clear(&mut fake);
    (a, fake)
}

/// A sink that keeps the state machine exercising without a device.
struct NullSink;

impl nexus_tui::recorder_player::AudioSink for NullSink {
    fn start(&mut self, _samples: Vec<f32>, _sample_rate: u32) -> Result<(), String> {
        Ok(())
    }

    fn stop(&mut self) {}
}

/// A PCM16 WAV of `frames` silent frames.
fn wav16(frames: usize, rate: u32, channels: u16) -> Vec<u8> {
    let data_len = frames * usize::from(channels) * 2;
    let mut bytes = Vec::with_capacity(44 + data_len);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
    bytes.extend_from_slice(&(channels * 2).to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(data_len as u32).to_le_bytes());
    bytes.resize(44 + data_len, 0);
    bytes
}

#[test]
fn opening_the_detail_fetches_the_transcript_and_peaks() {
    let (mut a, mut fake) = detail_app();
    press(&mut a, &["enter"]);
    assert_eq!(
        a.recorder_view(Width::Wide)
            .detail
            .as_ref()
            .unwrap()
            .loading
            .as_deref(),
        Some("Loading audio…")
    );
    fake.run(&mut a);
    assert!(fake
        .requests
        .iter()
        .any(|(_, path)| path == &format!("/api/recordings/{ID}/transcript?after=-1&limit=200")));
    let peaks = fake
        .requests
        .iter()
        .find_map(|(_, path)| path.strip_prefix(&format!("/api/recordings/{ID}/peaks?buckets=")))
        .expect("peaks request");
    assert!(peaks.parse::<usize>().unwrap() >= 16);
    assert!(fake
        .requests
        .iter()
        .any(|(_, path)| path == &format!("/api/recordings/{ID}/audio.wav")));
    assert_eq!(a.ui.recorder.page, nexus_tui::recorder_view::Page::Detail);
    let detail = a.ui.recorder.detail.as_ref().unwrap();
    assert!(detail.peaks_loaded);
    assert!(detail.transcript_loaded);
    assert_eq!(detail.title, "Morning notes");
    assert_eq!(detail.samples, 320000);
    let view = a.recorder_view(Width::Wide);
    assert_eq!(view.detail.as_ref().unwrap().rows.len(), 2);
    assert_eq!(view.detail.as_ref().unwrap().rows[1].timestamp, "0:05");
}

#[test]
fn the_active_segment_follows_the_playhead() {
    use nexus_tui::recorder_view::{active_detail_row, DetailRow};
    let rows: Vec<DetailRow> = [(0, Some(80_000)), (80_000, None)]
        .iter()
        .map(|(start, end)| DetailRow {
            start: *start,
            end: *end,
            timestamp: String::new(),
            text: String::new(),
        })
        .collect();
    assert_eq!(active_detail_row(&rows, 0), Some(0));
    assert_eq!(active_detail_row(&rows, 79_999), Some(0));
    assert_eq!(active_detail_row(&rows, 80_000), Some(1));
    assert_eq!(active_detail_row(&rows, 320_000), Some(1));
}

#[test]
fn peaks_resample_collapse_and_map_to_waveform_glyphs() {
    use nexus_tui::recorder_view::{waveform_columns, waveform_glyph};
    assert_eq!(waveform_columns(&[0.0, 1.0, 0.25, 0.5], 2), vec![1.0, 0.5]);
    assert_eq!(waveform_columns(&[0.4], 4), vec![0.4; 4]);
    assert_eq!(waveform_columns(&[], 3), vec![0.0; 3]);
    assert_eq!(waveform_glyph(0.0), '\u{2581}');
    assert_eq!(waveform_glyph(1.0), '\u{2588}');
    assert_eq!(waveform_glyph(0.5), '\u{2584}');
    assert_eq!(waveform_glyph(f32::NAN), '\u{2581}');
}

#[test]
fn a_waveform_column_maps_to_a_sample() {
    use nexus_tui::recorder_view::sample_for_column;
    assert_eq!(sample_for_column(0, 4, 4000), 0);
    assert_eq!(sample_for_column(2, 4, 4000), 2000);
    assert_eq!(sample_for_column(3, 4, 4000), 3000);
    assert_eq!(sample_for_column(9, 4, 4000), 3000);
    assert_eq!(sample_for_column(0, 0, 4000), 0);
}

#[test]
fn detail_times_format_minutes_and_hours() {
    use nexus_tui::recorder_view::format_position;
    assert_eq!(format_position(0, 16_000), "0:00");
    assert_eq!(format_position(65 * 16_000, 16_000), "1:05");
    assert_eq!(format_position(3_661 * 16_000, 16_000), "1:01:01");
}

#[test]
fn escape_leaves_the_detail_page_without_deleting() {
    let (mut a, mut fake) = detail_app();
    press(&mut a, &["enter"]);
    fake.run(&mut a);
    assert_eq!(a.ui.recorder.page, nexus_tui::recorder_view::Page::Detail);
    clear(&mut fake);
    press(&mut a, &["esc"]);
    fake.run(&mut a);
    assert_eq!(a.ui.recorder.page, nexus_tui::recorder_view::Page::Recent);
    assert!(a.ui.recorder.detail.is_none());
    assert!(a.ui.recorder.dialog.is_none());
    assert!(!fake.requests.iter().any(|(method, _)| method == "DELETE"));
}

#[test]
fn seek_keys_move_five_seconds_and_space_toggles_playback() {
    let (mut a, mut fake) = detail_app();
    press(&mut a, &["enter"]);
    fake.run(&mut a);
    press(&mut a, &["right"]);
    assert_eq!(
        a.ui.recorder.detail.as_ref().unwrap().position_samples,
        80_000
    );
    press(&mut a, &["left", "left"]);
    assert_eq!(a.ui.recorder.detail.as_ref().unwrap().position_samples, 0);
    press(&mut a, &["space"]);
    assert!(a.ui.recorder.player.is_playing());
    assert!(a.recorder_animating());
    press(&mut a, &["space"]);
    assert!(!a.ui.recorder.player.is_playing());
    assert!(!a.recorder_animating());
    assert_eq!(a.ui.recorder.focus, "detail.play");
}

#[test]
fn failed_audio_disables_playback_and_shows_the_hint() {
    let (mut a, mut fake) = detail_app();
    fake.audio = None;
    press(&mut a, &["enter"]);
    fake.run(&mut a);
    let view = a.recorder_view(Width::Wide);
    let detail = view.detail.as_ref().unwrap();
    assert_eq!(
        detail.audio_error.as_deref(),
        Some("Audio unavailable: recording_not_sealed")
    );
    assert!(!detail.loaded);
    press(&mut a, &["space"]);
    assert!(!a.ui.recorder.player.is_playing());
}

fn mouse(a: &mut App, kind: MouseEventKind, column: u16, row: u16) {
    a.handle_mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: crossterm::event::KeyModifiers::NONE,
    });
}

#[test]
fn dragging_the_waveform_seeks_across_it() {
    let (mut a, mut fake) = detail_app();
    press(&mut a, &["enter"]);
    fake.run(&mut a);
    draw(&mut a, 120, 40);
    let columns: Vec<ratatui::layout::Rect> = a
        .hits
        .all()
        .iter()
        .filter(|(_, target)| matches!(target, Target::RecorderDetailWave(_)))
        .map(|(rect, _)| *rect)
        .collect();
    assert!(!columns.is_empty());
    let left = columns.iter().map(|rect| rect.x).min().unwrap();
    let right = columns.iter().map(|rect| rect.right()).max().unwrap();
    let y = columns[0].y;

    mouse(&mut a, MouseEventKind::Down(MouseButton::Left), left, y);
    assert!(a.ui.recorder.wave_drag);
    assert_eq!(a.ui.recorder.detail.as_ref().unwrap().position_samples, 0);

    mouse(
        &mut a,
        MouseEventKind::Drag(MouseButton::Left),
        right.saturating_sub(1),
        y,
    );
    let columns = usize::from(right - left);
    let want = ((columns - 1) as u64 * 320_000) / columns as u64;
    assert_eq!(
        a.ui.recorder.detail.as_ref().unwrap().position_samples,
        want
    );

    mouse(
        &mut a,
        MouseEventKind::Up(MouseButton::Left),
        right.saturating_sub(1),
        y,
    );
    assert!(!a.ui.recorder.wave_drag);
}

#[test]
fn the_wheel_suspends_auto_follow_for_three_seconds() {
    let (mut a, mut fake) = detail_app();
    press(&mut a, &["enter"]);
    fake.run(&mut a);
    let now = Instant::now();
    a.ui.recorder.detail_auto_top.set(0);
    a.ui.recorder.detail_viewport.set(1);
    a.recorder_detail_scroll(1, now);
    assert_eq!(a.ui.recorder.detail.as_ref().unwrap().scroll_top, 1);
    assert!(a.recorder_detail_scroll_hold(now + Duration::from_secs(2)));
    assert_eq!(a.recorder_detail_top(now + Duration::from_secs(2), 0), 1);
    assert!(!a.recorder_detail_scroll_hold(now + Duration::from_secs(3)));
    assert_eq!(a.recorder_detail_top(now + Duration::from_secs(3), 0), 0);
}
