//! The TUI has no Manager control, card, call or wake word: Manager and wake SSE events arriving because another
//! client holds a call are consumed with no effect (no state, toast, request, drawing or redraw).

mod common;
use common::*;
use nexus_tui::api::Frame;
use nexus_tui::app::App;
use nexus_tui::sync::SyncMsg;
use nexus_tui::theme::{Mode, Tier};

fn event(a: &App, id: i64, kind: &str, data: serde_json::Value) -> nexus_tui::api::Event {
    let generation = a.state.model.generation.as_deref().unwrap();
    let value = serde_json::json!({
        "id": id,
        "type": kind,
        "session_id": null,
        "cursor": format!("{generation}:{id}"),
        "time": 1793113317.0,
        "data": data,
    });
    let Frame::Event(event) = Frame::from_value(kind, None, &value).unwrap() else {
        panic!("expected a global event")
    };
    event
}

#[test]
fn manager_and_wake_events_are_consumed_with_no_effect() {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    // A Manager-enabled config would have shown the header control before; the TUI shows none.
    a.state.config =
        Some(serde_json::json!({"revision": "cfg-1", "values": {"manager": {"enabled": true}}}));
    let (_, rows) = draw(&mut a, 120, 36);
    let header = &rows[0];
    assert!(!header.contains("Manager"), "{header}");
    assert!(
        !header
            .chars()
            .any(|c| ('\u{2800}'..='\u{28ff}').contains(&c)),
        "no dot-matrix wave in the header: {header}"
    );
    a.effects.clear();
    a.ui.alerts.toasts.clear();
    let revision = a.timeline_revision.get();
    let events_applied = a.state.events_applied;
    let before = draw(&mut a, 120, 36);

    let events = [
        (
            "manager.state",
            serde_json::json!({"state": "listening", "call_id": "call_1", "holder": "Rune"}),
        ),
        (
            "manager.card",
            serde_json::json!({"id": "card-1", "type": "markdown", "focused": true, "title": "Hi"}),
        ),
        (
            "manager.caption",
            serde_json::json!({"text": "The Manager is speaking"}),
        ),
        (
            "manager.preview",
            serde_json::json!({"text": "Preview text"}),
        ),
        (
            "manager.navigate",
            serde_json::json!({"project": "p", "session": "s", "panel": "diff"}),
        ),
        ("wake.listener", serde_json::json!({"state": "listening"})),
        (
            "wake.detected",
            serde_json::json!({"phrase": "nexus", "score": 0.95, "token": "tok-1"}),
        ),
        ("voice.playback", serde_json::json!({"playing": true})),
    ];
    for (i, (kind, data)) in events.into_iter().enumerate() {
        let event = event(&a, 900 + i as i64, kind, data);
        a.apply_sync(SyncMsg::Event(event));
    }
    assert!(
        a.effects.is_empty(),
        "no request or effect: {:?}",
        a.effects
    );
    assert!(
        a.ui.alerts.toasts.is_empty(),
        "no toast: {:?}",
        a.ui.alerts.toasts
    );
    assert_eq!(
        a.timeline_revision.get(),
        revision,
        "no redraw was requested"
    );
    assert_eq!(a.state.events_applied, events_applied);
    let after = draw(&mut a, 120, 36);
    assert_eq!(before.1, after.1, "nothing was drawn differently");
    assert_eq!(before.0, after.0, "the frame is unchanged");
    assert!(a.effects.is_empty() && a.ui.alerts.toasts.is_empty());
}

#[test]
fn the_tui_manifest_hides_manager_commands_and_wake_settings() {
    let a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    for id in ["manager.header", "manager.talk", "manager.start"] {
        assert!(!a.manifest.command(id).is_some_and(|c| c.for_tui()));
    }
    assert!(a.manifest.slash("manager").is_none());
    let rows: Vec<String> = a
        .manifest
        .settings_for_tui()
        .into_iter()
        .flat_map(|section| section.row)
        .map(|row| row.id)
        .collect();
    assert!(
        !rows.iter().any(|id| id.starts_with("dictation.wake")),
        "{rows:?}"
    );
    // Settings › Manager stays.
    assert!(rows.iter().any(|id| id == "manager.memory"));
    assert!(rows.iter().any(|id| id == "manager.soul"));
    assert!(rows.iter().any(|id| id == "dictation.tts_test"));
}
