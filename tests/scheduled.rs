//! The Scheduled messages view (`scheduled.open`, `/scheduled`): the rail button, the list of
//! every project's pending and failed sends, its per-state actions, live updates and the
//! failure notification. The `/schedule` modal shares the list.

mod common;
use common::*;

use nexus_tui::actions::ApiCall;
use nexus_tui::api::Frame;
use nexus_tui::app::{App, Effect, Notify};
use nexus_tui::sync::SyncMsg;
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::{Confirmed, OverlayKind, Target};
use serde_json::json;

fn app() -> App {
    with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 40))
}

fn project_id_of() -> String {
    "prj_1a17de160d3c070dfda".into()
}

fn record(id: &str, text: &str, deliver_at: &str) -> serde_json::Value {
    json!({
        "id": id,
        "project": project_id_of(),
        "project_name": "Nexus",
        "directory": null,
        "agent": "build",
        "model": "codex/gpt-6.1-terra",
        "effort": null,
        "worktree": false,
        "text": text,
        "deliver_at": deliver_at,
        "created_at": "2027-01-15T08:00:00Z",
        "state": "pending",
        "session_id": null,
        "sent_at": null,
        "late": false,
        "error": null,
        "dismissed": false
    })
}

fn failed(id: &str, error: &str) -> serde_json::Value {
    let mut value = record(id, "First line\nsecond line", "2027-01-15T09:00:00Z");
    value["state"] = json!("failed");
    value["error"] = json!(error);
    value
}

fn global_event(app: &App, id: i64, data: serde_json::Value) -> nexus_tui::api::Event {
    let generation = app.state.model.generation.as_deref().unwrap();
    let value = json!({
        "id": id,
        "type": "scheduled_send.updated",
        "session_id": null,
        "cursor": format!("{generation}:{id}"),
        "time": 1793113317.0,
        "data": data,
    });
    let Frame::Event(event) = Frame::from_value("scheduled_send.updated", None, &value).unwrap()
    else {
        panic!("expected a global event")
    };
    event
}

fn api_calls(app: &App) -> Vec<ApiCall> {
    app.effects
        .iter()
        .filter_map(|e| match e {
            Effect::Api(call) => Some(call.clone()),
            _ => None,
        })
        .collect()
}

fn open(app: &mut App) {
    app.run_command("scheduled.open");
    app.ui.scheduled_sends = Some(Vec::new());
}

fn selected(app: &mut App, index: usize) {
    match app.ui.overlay.as_mut().map(|o| &mut o.kind) {
        Some(OverlayKind::Scheduled { selected, .. }) => *selected = index,
        other => panic!("expected the Scheduled list, got {other:?}"),
    }
}

#[test]
fn the_project_rail_orders_automations_scheduled_usage_add_and_settings() {
    let mut app = app();
    let (_, _) = draw(&mut app, 120, 40);
    let automations = app
        .hits
        .rect_of(&Target::RailAutomations)
        .expect("automations button");
    let scheduled = app
        .hits
        .rect_of(&Target::RailScheduled)
        .expect("scheduled button");
    let usage = app.hits.rect_of(&Target::RailUsage).expect("usage");
    let add = app.hits.rect_of(&Target::AddProject).expect("add");
    let settings = app.hits.rect_of(&Target::SettingsEntry).expect("settings");
    assert_eq!(automations.bottom(), scheduled.y);
    assert_eq!(scheduled.bottom(), usage.y);
    assert_eq!(usage.bottom(), add.y);
    assert_eq!(add.bottom(), settings.y);
    let (_, rows) = draw(&mut app, 120, 40);
    let text = rows.join("\n");
    assert!(text.contains('⟳') && text.contains('◷'), "{text}");

    app.effects.clear();
    click(&mut app, automations.x, automations.y + 1);
    assert!(matches!(
        app.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::Automations { .. })
    ));
    press(&mut app, &["esc"]);
    click(&mut app, scheduled.x, scheduled.y + 1);
    assert!(matches!(
        app.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::Scheduled { .. })
    ));
}

#[test]
fn slash_scheduled_opens_the_list_of_every_project() {
    let mut app = app();
    typing(&mut app, "/scheduled");
    press(&mut app, &["enter"]);
    assert!(matches!(
        app.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::Scheduled { .. })
    ));
    assert!(api_calls(&app).contains(&ApiCall::ScheduledSends));
    let (_, rows) = draw(&mut app, 120, 40);
    let text = rows.join("\n");
    assert!(text.contains("Scheduled messages"), "{text}");
    assert!(text.contains("Loading…"), "{text}");
    press(&mut app, &["esc"]);
    assert!(app.ui.overlay.is_none());
}

#[test]
fn the_list_shows_pending_and_failed_of_all_projects() {
    let mut app = app();
    open(&mut app);
    let mut other = record("ss_2", "Other project message", "2027-01-16T09:00:00Z");
    other["project"] = json!("prj_other");
    other["project_name"] = json!("Other project");
    app.ui.scheduled_sends = Some(vec![
        record("ss_1", "First line\nsecond line", "2027-01-15T09:00:00Z"),
        failed("ss_2", "choose a model first"),
    ]);
    let (_, rows) = draw(&mut app, 120, 40);
    let text = rows.join("\n");
    assert!(text.contains("Scheduled messages"), "{text}");
    assert!(text.contains("Nexus"), "{text}");
    assert!(text.contains("First line"), "{text}");
    assert!(!text.contains("second line"), "{text}");
    assert!(text.contains("not sent: choose a model first"), "{text}");
    assert!(text.contains('✗'), "a failed mark: {text}");
    assert!(
        text.contains("[send now]") && text.contains("[copy]"),
        "{text}"
    );
}

#[test]
fn a_failed_row_copies_its_text_and_dismisses_without_asking() {
    let mut app = app();
    open(&mut app);
    app.ui.scheduled_sends = Some(vec![failed("ss_1", "boom")]);
    selected(&mut app, 0);
    app.effects.clear();
    press(&mut app, &["enter"]);
    assert!(app
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Copy(text) if text == "First line\nsecond line")));
    assert!(api_calls(&app).is_empty());

    app.effects.clear();
    press(&mut app, &["d"]);
    assert!(app.ui.dialog.is_none(), "dismissing asks nothing");
    assert!(api_calls(&app).contains(&ApiCall::DismissScheduledSend { id: "ss_1".into() }));
}

#[test]
fn a_pending_row_sends_now_and_cancels_after_asking() {
    let mut app = app();
    open(&mut app);
    app.ui.scheduled_sends = Some(vec![record("ss_1", "First line", "2027-01-15T09:00:00Z")]);
    selected(&mut app, 0);
    app.effects.clear();
    press(&mut app, &["enter"]);
    assert!(api_calls(&app).contains(&ApiCall::SendScheduledNow { id: "ss_1".into() }));

    app.effects.clear();
    press(&mut app, &["d"]);
    assert!(matches!(
        app.ui.dialog.as_ref().map(|d| &d.action),
        Some(Confirmed::CancelScheduledSend { id }) if id == "ss_1"
    ));
    assert!(
        api_calls(&app)
            .iter()
            .all(|call| !matches!(call, ApiCall::CancelScheduledSend { .. })),
        "nothing is cancelled before the answer"
    );
    press(&mut app, &["right", "enter"]);
    assert!(api_calls(&app).contains(&ApiCall::CancelScheduledSend { id: "ss_1".into() }));
}

#[test]
fn the_bottom_action_labels_are_clickable() {
    let mut app = app();
    open(&mut app);
    app.ui.scheduled_sends = Some(vec![
        record("ss_1", "First line", "2027-01-15T09:00:00Z"),
        failed("ss_2", "boom"),
    ]);
    let (_, _) = draw(&mut app, 120, 40);
    app.effects.clear();
    let copy = app.hits.rect_of(&Target::ScheduledCopy(1)).expect("copy");
    click(&mut app, copy.x, copy.y);
    assert!(app.effects.iter().any(|e| matches!(e, Effect::Copy(_))));
    let send = app
        .hits
        .rect_of(&Target::ScheduledSendNow(0))
        .expect("send now");
    app.effects.clear();
    click(&mut app, send.x, send.y);
    assert!(api_calls(&app).contains(&ApiCall::SendScheduledNow { id: "ss_1".into() }));
}

#[test]
fn a_live_event_sends_a_record_away_and_keeps_a_failed_one() {
    let mut app = app();
    open(&mut app);
    app.ui.scheduled_sends = Some(vec![
        record("ss_1", "First line", "2027-01-15T09:00:00Z"),
        record("ss_2", "Second line", "2027-01-16T09:00:00Z"),
    ]);
    let event = global_event(
        &app,
        90,
        json!({"scheduled_send": {"id": "ss_1", "state": "sent", "project": project_id_of()}}),
    );
    app.apply_sync(SyncMsg::Event(event));
    let ids: Vec<&str> = app
        .ui
        .scheduled_sends
        .as_deref()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["id"].as_str())
        .collect();
    assert_eq!(ids, vec!["ss_2"]);
    assert_eq!(
        app.ui.scheduled_sends.as_deref().unwrap()[0]["state"],
        "pending"
    );

    let event = global_event(
        &app,
        91,
        json!({"scheduled_send": {
            "id": "ss_2", "state": "failed", "project": project_id_of(),
            "project_name": "Nexus", "error": "choose a model first",
            "text": "Second line", "deliver_at": "2027-01-16T09:00:00Z", "dismissed": false
        }}),
    );
    app.apply_sync(SyncMsg::Event(event));
    let entries = app.ui.scheduled_sends.as_deref().unwrap();
    assert_eq!(entries.len(), 1, "pending to failed stays in the list");
    assert_eq!(entries[0]["state"], "failed");
    assert_eq!(entries[0]["error"], "choose a model first");

    let event = global_event(
        &app,
        92,
        json!({"scheduled_send": {
            "id": "ss_2", "state": "failed", "dismissed": true,
            "project": project_id_of(), "error": "choose a model first"
        }}),
    );
    app.apply_sync(SyncMsg::Event(event));
    assert!(app.ui.scheduled_sends.as_deref().unwrap().is_empty(), "dismissed leaves");
}

#[test]
fn a_failed_send_notifies_once_with_the_project_name_and_error() {
    let mut app = app();
    app.ui.notify = Notify::All;
    let event = global_event(
        &app,
        90,
        json!({"scheduled_send": {
            "id": "ss_1", "state": "failed", "project": project_id_of(),
            "project_name": "Nexus", "error": "choose a model first"
        }}),
    );
    app.apply_sync(SyncMsg::Event(event.clone()));
    assert!(app
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Notify(text) if text == "Nexus: Scheduled message not sent: Nexus: choose a model first")));
    assert!(app
        .ui
        .alerts
        .toasts
        .iter()
        .any(|toast| { toast.text == "Scheduled message not sent\nNexus: choose a model first" }));
    app.effects.clear();
    app.apply_sync(SyncMsg::Event(event));
    assert!(
        !app.ui
            .alerts
            .toasts
            .iter()
            .filter(|toast| toast.text.starts_with("Scheduled message not sent"))
            .count()
            .gt(&1),
        "one notification per record"
    );
    assert!(app.effects.is_empty(), "nothing is raised twice");
}

#[test]
fn the_notification_falls_back_to_the_local_project_name_then_the_id() {
    let mut app = app();
    let event = global_event(
        &app,
        90,
        json!({"scheduled_send": {
            "id": "ss_1", "state": "failed", "project": project_id_of(),
            "project_name": null, "error": "boom"
        }}),
    );
    app.apply_sync(SyncMsg::Event(event));
    assert!(
        app.ui
            .alerts
            .toasts
            .iter()
            .any(|toast| toast.text.contains("x: boom")),
        "the local project name"
    );

    let event = global_event(
        &app,
        91,
        json!({"scheduled_send": {
            "id": "ss_2", "state": "failed", "project": "prj_gone",
            "project_name": null, "error": "boom"
        }}),
    );
    app.apply_sync(SyncMsg::Event(event));
    assert!(
        app.ui
            .alerts
            .toasts
            .iter()
            .any(|toast| toast.text.contains("prj_gone: boom")),
        "the raw id"
    );
}

#[test]
fn the_schedule_modal_list_keeps_failed_rows() {
    let mut app = app();
    app.run_command("schedule.open");
    let event = global_event(&app, 90, json!({"scheduled_send": failed("ss_1", "boom")}));
    app.apply_sync(SyncMsg::Event(event));
    let entries = app.ui.scheduled_sends.as_deref().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["state"], "failed");
    let (_, rows) = draw(&mut app, 120, 40);
    let text = rows.join("\n");
    assert!(text.contains("Schedule a message"), "{text}");
    assert!(text.contains("First line"), "{text}");
    assert!(text.contains('✗'), "a failed mark: {text}");
}

#[test]
fn the_empty_list_says_no_scheduled_messages() {
    let mut app = app();
    open(&mut app);
    let (_, rows) = draw(&mut app, 120, 40);
    assert!(rows.join("\n").contains("No scheduled messages"));
}
