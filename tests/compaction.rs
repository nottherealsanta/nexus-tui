//! Stopping a user-started compaction (handoff) in the timeline and with Esc.
//! The wording and JSON/event shapes come from the shared interface scenarios.

mod common;
use common::*;

use nexus_tui::actions::{ActionDone, ApiCall, Done};
use nexus_tui::api::{Event, Session};
use nexus_tui::app::{App, Effect};
use nexus_tui::sync::SyncMsg;
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::{Focus, OverlayKind, Target};

fn scenario(name: &str) -> serde_json::Value {
    serde_json::from_str(nexus_interface::scenarios::get(name).unwrap()).unwrap()
}

fn app() -> App {
    with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 40))
}

fn update_session(a: &mut App, json: &serde_json::Value) {
    let mut row = serde_json::to_value(a.state.model.sessions.get(SESSION).unwrap()).unwrap();
    for key in ["handoff", "stopped_handoffs", "handing_off", "revision"] {
        if let Some(v) = json.get(key) {
            row[key] = v.clone();
        }
    }
    row["id"] = serde_json::json!(SESSION);
    row["revision"] = serde_json::json!(a.state.model.sessions[SESSION].revision + 1);
    json_event(a, "session.updated", row);
}

fn json_event(a: &mut App, kind: &str, data: serde_json::Value) {
    let id = 1000 + a.state.events_applied as i64;
    a.apply_sync(SyncMsg::Event(Event {
        id,
        cursor: Some(format!(
            "{}:{id}",
            a.state.model.generation.as_deref().unwrap()
        )),
        seq: Some(id),
        time: id as f64,
        kind: kind.to_owned(),
        session_id: Some(SESSION.to_owned()),
        data,
    }));
    a.effects.clear();
}

fn timeline_text(a: &mut App) -> Vec<String> {
    draw(a, 200, 40).1
}

fn json_event_on(a: &mut App, sid: &str, kind: &str, data: serde_json::Value) {
    let id = 1000 + a.state.events_applied as i64;
    a.apply_sync(SyncMsg::Event(Event {
        id,
        cursor: Some(format!(
            "{}:{id}",
            a.state.model.generation.as_deref().unwrap()
        )),
        seq: Some(id),
        time: id as f64,
        kind: kind.to_owned(),
        session_id: Some(sid.to_owned()),
        data,
    }));
    a.effects.clear();
}

fn block_with_key(a: &mut App, contains: &str) -> usize {
    draw(a, 200, 40);
    a.ui.timeline_blocks
        .iter()
        .position(|b| b.key.contains(contains))
        .unwrap_or_else(|| {
            panic!(
                "no block {contains}: {:?}",
                a.ui.timeline_blocks
                    .iter()
                    .map(|b| &b.key)
                    .collect::<Vec<_>>()
            )
        })
}

#[test]
fn lifecycle_running_stopping_stopped_removed_uses_shared_scenario_wording() {
    let running = scenario("compaction-running");
    let stopped = scenario("compaction-stopped");
    let labels = &running["labels"];

    let mut a = app();
    update_session(&mut a, &running["session_running"]);
    let text = timeline_text(&mut a);
    assert!(
        text.iter()
            .any(|l| l.contains(labels["running"].as_str().unwrap())),
        "{text:#?}"
    );
    assert!(text.iter().any(|l| l.contains("Stop")), "{text:#?}");

    json_event(
        &mut a,
        "session.handoff_stopping",
        serde_json::json!({"handoff_id":"hnd_compact_1"}),
    );
    let text = timeline_text(&mut a);
    assert!(
        text.iter()
            .any(|l| l.contains(labels["stopping"].as_str().unwrap())),
        "{text:#?}"
    );
    assert!(
        text.iter().any(|l| l.contains("Stop")),
        "the disabled control stays visible: {text:#?}"
    );

    json_event(
        &mut a,
        "session.handoff_stopped",
        serde_json::json!({"handoff_id":"hnd_compact_1","started_at":120.0,"stopped_at":121.0}),
    );
    let text = timeline_text(&mut a);
    assert!(
        text.iter()
            .any(|l| l.contains(labels["stopped"].as_str().unwrap())),
        "{text:#?}"
    );
    assert!(
        text.iter()
            .any(|l| l.contains(labels["remove"].as_str().unwrap())),
        "{text:#?}"
    );
    assert!(!text.iter().any(|l| l.contains("Stop")), "{text:#?}");

    json_event(
        &mut a,
        "session.handoff_removed",
        serde_json::json!({"handoff_id":"hnd_compact_1"}),
    );
    let text = timeline_text(&mut a);
    assert!(
        !text
            .iter()
            .any(|l| l.contains(labels["stopped"].as_str().unwrap())),
        "{text:#?}"
    );
    assert!(
        !text
            .iter()
            .any(|l| l.contains(labels["running"].as_str().unwrap())),
        "{text:#?}"
    );

    // Rebuild from session JSON exactly as reopening/reconnecting does.
    let decoded: Session = serde_json::from_value(stopped["session_stopped"].clone()).unwrap();
    assert_eq!(decoded.stopped_handoffs.len(), 1);
    assert!(decoded.user_handoff().is_none());
    let decoded: Session = serde_json::from_value(running["session_stopping"].clone()).unwrap();
    assert!(decoded.user_handoff().unwrap().stopping());
    let mut a = app();
    update_session(&mut a, &stopped["session_stopped"]);
    let text = timeline_text(&mut a);
    assert!(
        text.iter()
            .any(|l| l.contains(labels["stopped"].as_str().unwrap())),
        "{text:#?}"
    );
}

#[test]
fn completion_wins_and_auto_and_old_core_have_no_controls_or_stopped_entry() {
    let running = scenario("compaction-running");
    let mut a = app();
    update_session(&mut a, &running["session_running"]);
    json_event(
        &mut a,
        "session.handoff",
        serde_json::json!({"handoff_id":"hnd_compact_1","reason":"user","to":"ses_next"}),
    );
    let s = &a.state.model.sessions[SESSION];
    assert!(s.handoff.is_none() && !s.handing_off && s.stopped_handoffs.is_empty());
    let text = timeline_text(&mut a);
    assert!(
        !text
            .iter()
            .any(|l| l.contains("Compaction stopped") || l.contains("Compacting")),
        "{text:#?}"
    );

    // Automatic compaction keeps the running row but never offers Stop/Remove or the Esc rule.
    let mut a = app();
    update_session(&mut a, &running["session_auto"]);
    assert!(a.state.model.sessions[SESSION].handing_off);
    assert!(a.state.model.sessions[SESSION].user_handoff().is_none());
    assert_eq!(a.escape_rule().unwrap(), "refocus");
    let text = timeline_text(&mut a);
    assert!(text.iter().any(|l| l.contains("Compacting")), "{text:#?}");
    assert!(
        !text
            .iter()
            .any(|l| l.contains("Stop") || l.contains("Remove")),
        "{text:#?}"
    );

    // Older Core: only handing_off.
    let legacy: Session =
        serde_json::from_value(serde_json::json!({"id":"s","handing_off":true})).unwrap();
    assert!(legacy.handing_off && legacy.user_handoff().is_none());
    let mut legacy = legacy;
    legacy.normalize_handoff();
    assert!(legacy.handing_off && legacy.handoff.is_some() && legacy.user_handoff().is_none());
}

#[test]
fn stale_events_and_results_do_not_affect_another_run_or_session() {
    let running = scenario("compaction-running");
    let mut a = app();
    update_session(&mut a, &running["session_running"]);
    // Second consecutive run on the same session.
    json_event(
        &mut a,
        "session.handoff_stopped",
        serde_json::json!({"handoff_id":"hnd_compact_1","started_at":120.0,"stopped_at":121.0}),
    );
    json_event(
        &mut a,
        "session.handoff_started",
        serde_json::json!({"handoff_id":"hnd_compact_2","reason":"user","started_at":140.0}),
    );
    assert_eq!(
        a.state.model.sessions[SESSION].user_handoff().unwrap().id,
        "hnd_compact_2"
    );
    // Late completion and stale stop for run 1 leave run 2 active.
    json_event(
        &mut a,
        "session.handoff",
        serde_json::json!({"handoff_id":"hnd_compact_1","reason":"user","to":"ses_old"}),
    );
    assert_eq!(
        a.state.model.sessions[SESSION].user_handoff().unwrap().id,
        "hnd_compact_2"
    );
    json_event(
        &mut a,
        "session.handoff_stopping",
        serde_json::json!({"handoff_id":"hnd_compact_1"}),
    );
    assert!(!a.state.model.sessions[SESSION]
        .user_handoff()
        .unwrap()
        .stopping());
    // A stale stop result for run 1 adds only its stopped entry; run 2 stays active.
    a.apply_done(ActionDone {
        call: ApiCall::HandoffStop {
            session: SESSION.into(),
            handoff_id: "hnd_compact_1".into(),
        },
        result: Ok(Done {
            handoff_reply: Some(serde_json::json!({"id":"hnd_compact_1","status":"stopped"})),
            ..Done::default()
        }),
    });
    let s = &a.state.model.sessions[SESSION];
    assert_eq!(s.user_handoff().unwrap().id, "hnd_compact_2");
    assert!(s.stopped_handoffs.iter().any(|h| h.id == "hnd_compact_1"));

    // Two sessions: an action targeting one never changes the other.
    let mut a = app();
    update_session(&mut a, &running["session_running"]);
    let mut other = serde_json::to_value(a.state.model.sessions.get(SESSION).unwrap()).unwrap();
    other["id"] = serde_json::json!("ses_other");
    other["revision"] = serde_json::json!(1);
    other["handoff"] =
        serde_json::json!({"id":"hnd_other","reason":"user","status":"running","started_at":120.0});
    json_event_on(&mut a, "ses_other", "session.created", other);
    a.apply_done(ActionDone {
        call: ApiCall::HandoffStop {
            session: SESSION.into(),
            handoff_id: "hnd_compact_1".into(),
        },
        result: Ok(Done {
            handoff_reply: Some(serde_json::json!({"status":"stopped"})),
            ..Done::default()
        }),
    });
    assert!(
        a.state.model.sessions["ses_other"].user_handoff().is_some(),
        "the other session's run is untouched"
    );
    assert!(a.state.model.sessions[SESSION].user_handoff().is_none());
}

#[test]
fn stop_and_remove_rows_are_clickable_and_remove_is_keyboard_reachable() {
    let running = scenario("compaction-running");
    let mut a = app();
    update_session(&mut a, &running["session_running"]);
    let idx = block_with_key(&mut a, "compacting:");
    a.click(Target::Block(idx));
    assert!(
        a.effects.iter().any(|e| matches!(e, Effect::Api(ApiCall::HandoffStop { session, handoff_id }) if session == SESSION && handoff_id == "hnd_compact_1")),
        "{:?}", a.effects
    );
    // Stopping: the same button is disabled (no new request).
    assert_eq!(
        a.state.model.sessions[SESSION]
            .user_handoff()
            .unwrap()
            .status,
        "stopping"
    );
    a.effects.clear();
    let idx = block_with_key(&mut a, "compacting:");
    a.click(Target::Block(idx));
    assert!(
        a.effects.is_empty(),
        "disabled Stop sends nothing: {:?}",
        a.effects
    );

    // Stopped: Remove is clickable and removes just that entry.
    json_event(
        &mut a,
        "session.handoff_stopped",
        serde_json::json!({"handoff_id":"hnd_compact_1","started_at":120.0,"stopped_at":121.0}),
    );
    let idx = block_with_key(&mut a, "stopped-handoff:");
    a.ui.focus = Focus::Timeline;
    a.ui.timeline_sel = Some(idx);
    a.ui.timeline_sel_key = Some(a.ui.timeline_blocks[idx].key.clone());
    press(&mut a, &["enter"]);
    assert!(
        a.effects.iter().any(|e| matches!(e, Effect::Api(ApiCall::HandoffRemove { session, handoff_id }) if session == SESSION && handoff_id == "hnd_compact_1")),
        "{:?}", a.effects
    );
    a.effects.clear();
    a.apply_done(ActionDone {
        call: ApiCall::HandoffRemove {
            session: SESSION.into(),
            handoff_id: "hnd_compact_1".into(),
        },
        result: Ok(Done {
            handoff_reply: Some(serde_json::json!({"id":"hnd_compact_1","status":"removed"})),
            ..Done::default()
        }),
    });
    draw(&mut a, 120, 40);
    assert!(!a
        .ui
        .timeline_blocks
        .iter()
        .any(|b| b.key.contains("stopped-handoff:")));
    assert!(a.effects.is_empty());
}

#[test]
fn compaction_rows_are_placed_by_time_and_stopped_survives_reopen() {
    let stopped = scenario("compaction-stopped");
    let mut a = app();
    let mut json = stopped["session_stopped"].clone();
    json["stopped_handoffs"] = serde_json::json!([
        {"id":"hnd_a","started_at":1793113320.0,"stopped_at":1793113321.0},
        {"id":"hnd_b","started_at":1793113420.0,"stopped_at":1793113421.0}
    ]);
    update_session(&mut a, &json);
    draw(&mut a, 120, 40);
    let keys: Vec<&str> =
        a.ui.timeline_blocks
            .iter()
            .map(|b| b.key.as_str())
            .collect();
    let a_at = keys.iter().position(|k| k.contains("hnd_a")).unwrap();
    let b_at = keys.iter().position(|k| k.contains("hnd_b")).unwrap();
    assert!(a_at < b_at, "oldest first: {keys:?}");
    let text = timeline_text(&mut a);
    assert_eq!(
        text.iter()
            .filter(|l| l.contains("Compaction stopped"))
            .count(),
        2,
        "{text:#?}"
    );
}

#[test]
fn esc_stops_user_handoff_without_interrupting_a_child_or_clearing_the_draft() {
    let running = scenario("compaction-running");
    let mut a = app();
    update_session(&mut a, &running["session_running"]);
    // A child turn is running while the root is compacting.
    let mut child = serde_json::to_value(a.state.model.sessions.get(SESSION).unwrap()).unwrap();
    child["id"] = serde_json::json!("ses_child");
    child["parent_id"] = serde_json::json!(SESSION);
    child["status"] = serde_json::json!("busy");
    child["handoff"] = serde_json::Value::Null;
    child["stopped_handoffs"] = serde_json::json!([]);
    child["handing_off"] = serde_json::json!(false);
    child["revision"] = serde_json::json!(1);
    json_event_on(&mut a, "ses_child", "session.created", child);
    json_event_on(
        &mut a,
        "ses_child",
        "session.status",
        serde_json::json!({"status":"busy","turn_id":"trn_child"}),
    );
    typing(&mut a, "keep this draft");
    assert_eq!(a.composer_ref().text(), "keep this draft");
    assert!(a.state.model.running.contains_key("ses_child"));
    assert_eq!(a.escape_rule().unwrap(), "handoff_stop");
    press(&mut a, &["esc"]);
    assert_eq!(
        a.state.model.sessions[SESSION]
            .user_handoff()
            .unwrap()
            .status,
        "stopping"
    );
    assert_eq!(a.composer_ref().text(), "keep this draft");
    assert_eq!(a.state.model.running["ses_child"], "trn_child");
    assert!(
        a.effects.iter().any(|e| matches!(e, Effect::Api(ApiCall::HandoffStop { handoff_id, .. }) if handoff_id == "hnd_compact_1")),
        "{:?}", a.effects
    );
    assert!(
        !a.effects
            .iter()
            .any(|e| matches!(e, Effect::Api(ApiCall::Interrupt { .. }))),
        "Esc did not interrupt: {:?}",
        a.effects
    );
    // Pressing Esc again while stopping does nothing (no repeat stop, no interrupt).
    a.effects.clear();
    assert_eq!(a.escape_rule().unwrap(), "handoff_stop");
    press(&mut a, &["esc"]);
    assert!(
        a.effects.is_empty(),
        "repeat Esc while stopping does nothing: {:?}",
        a.effects
    );
    assert_eq!(a.composer_ref().text(), "keep this draft");
    // An overlay still takes Esc first.
    a.execute("palette.open");
    assert!(matches!(
        a.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::Palette(_))
    ));
    a.effects.clear();
    press(&mut a, &["esc"]);
    assert!(a.ui.overlay.is_none(), "Esc closes the overlay first");
    assert!(a.effects.is_empty());
}

#[test]
fn handoff_stopped_reply_and_completion_result_show_no_error_or_success_toast() {
    let mut a = app();
    a.apply_done(ActionDone {
        call: ApiCall::Handoff {
            session: SESSION.into(),
        },
        result: Ok(Done {
            suppress_error: true,
            ..Done::default()
        }),
    });
    assert!(a.ui.alerts.toasts.is_empty(), "{:?}", a.ui.alerts.toasts);
    // Completion won the stop race: the completed state replaces the entry, no stopped entry.
    let running = scenario("compaction-running");
    let mut a = app();
    update_session(&mut a, &running["session_running"]);
    let mut next = serde_json::to_value(a.state.model.sessions.get(SESSION).unwrap()).unwrap();
    next["id"] = serde_json::json!("ses_next");
    next["handoff"] = serde_json::Value::Null;
    next["stopped_handoffs"] = serde_json::json!([]);
    next["handing_off"] = serde_json::json!(false);
    next["revision"] = serde_json::json!(1);
    a.apply_done(ActionDone {
        call: ApiCall::HandoffStop {
            session: SESSION.into(),
            handoff_id: "hnd_compact_1".into(),
        },
        result: Ok(Done {
            handoff_reply: Some(
                serde_json::json!({"id":"hnd_compact_1","status":"completed","session": next}),
            ),
            ..Done::default()
        }),
    });
    assert!(a.state.model.sessions[SESSION].handoff.is_none());
    assert!(a.state.model.sessions[SESSION].stopped_handoffs.is_empty());
    assert_eq!(a.viewed_id(), Some("ses_next"));
    assert!(
        a.ui.alerts.toasts.is_empty(),
        "completion is not an error: {:?}",
        a.ui.alerts.toasts
    );
}
