mod common;

use common::*;
use nexus_tui::actions::{ActionDone, ApiCall, Done};
use nexus_tui::api::{Frame, History};
use nexus_tui::app::{App, Effect};
use nexus_tui::state::ConnectionState;
use nexus_tui::sync::{ResyncCause, SyncMsg};
use nexus_tui::theme::{Mode, Tier};
use serde_json::{json, Value};
use std::time::Duration;

fn scenario() -> Value {
    serde_json::from_str(nexus_interface::scenarios::get("optimistic-send").unwrap()).unwrap()
}

fn app() -> App {
    let s = scenario();
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    let mut session = a.state.model.sessions[SESSION].clone();
    session.id = s["session"].as_str().unwrap().into();
    session.status = Some("idle".into());
    a.state
        .model
        .sessions
        .insert(session.id.clone(), session.clone());
    a.open_session(&session.id);
    a.state.model.selected.as_mut().unwrap().loaded = true;
    a.effects.clear();
    a
}

fn send(a: &mut App, item: &Value, key: &str) -> ApiCall {
    a.composer().set_text(item["text"].as_str().unwrap());
    if let Some(images) = item["images"].as_array() {
        a.composer().images = images
            .iter()
            .map(|image| serde_json::from_value(image.clone()).unwrap())
            .collect();
    }
    a.effects.clear();
    press(a, &[key]);
    a.effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Api(call @ ApiCall::Prompt { .. }) => Some(call.clone()),
            _ => None,
        })
        .expect("prompt dispatched")
}

fn event(a: &mut App, fixture: &Value, session: &str, id: i64) {
    let kind = fixture["type"].as_str().unwrap();
    let mut wire = fixture.clone();
    wire["id"] = json!(id);
    wire["session_id"] = json!(session);
    wire["data"]["session_id"] = json!(session);
    wire["data"]["seq"] = json!(id);
    wire["data"]["created"] = json!(1.0);
    wire["cursor"] = json!(format!(
        "{}:{id}",
        a.state.model.generation.as_deref().unwrap()
    ));
    wire["time"] = json!(1.0);
    let Frame::Event(event) = Frame::from_value(kind, None, &wire).unwrap() else {
        panic!("event")
    };
    a.apply_sync(SyncMsg::Event(event));
}

fn texts(a: &App) -> Vec<String> {
    a.ui.pending_messages
        .get(a.viewed_id().unwrap())
        .into_iter()
        .flatten()
        .map(|row| row.text.clone())
        .collect()
}

#[test]
fn immediately_draws_a_muted_local_user_band_with_attachments() {
    let s = scenario();
    let mut a = app();
    let before = a.messages().len();
    send(&mut a, &s["send"], "enter");
    assert_eq!(a.messages().len(), before, "local row is not model context");
    assert!(a.composer_ref().is_empty());
    let (buf, rows) = draw(&mut a, 120, 36);
    let rendered = rows.join("\n");
    assert!(
        rendered.contains(s["send"]["text"].as_str().unwrap()),
        "{rendered}"
    );
    assert!(
        rendered.contains(s["sending_note"].as_str().unwrap()),
        "{rendered}"
    );
    assert!(rendered.contains("Image A"));
    let row = a
        .timeline_for(100)
        .lines
        .iter()
        .find(|line| {
            line.spans
                .iter()
                .any(|span| span.content.contains("Please inspect"))
        })
        .unwrap()
        .clone();
    assert_eq!(
        row.spans.last().unwrap().style.fg,
        a.theme.color("text.muted")
    );
    if let Ok(path) = std::env::var("NEXUS_OPTIMISTIC_SHOT") {
        std::fs::write(path, nexus_tui::svg::to_svg(&buf, "#ededed", "#0b0b0b")).unwrap();
    }
}

#[test]
fn confirmation_replaces_sends_fifo_and_ignores_other_sessions_and_duplicates() {
    let s = scenario();
    let sid = s["session"].as_str().unwrap();
    let mut a = app();
    send(&mut a, &s["send"], "enter");
    a.ui.pending_turns.clear();
    let mut second = s["send"].clone();
    second["text"] = json!("second send");
    second["images"] = json!([]);
    send(&mut a, &second, "enter");
    event(
        &mut a,
        &s["send"]["confirmation"],
        s["other_session"].as_str().unwrap(),
        5000,
    );
    assert_eq!(texts(&a).len(), 2);
    event(&mut a, &s["send"]["confirmation"], sid, 5001);
    assert_eq!(texts(&a), vec!["second send"]);
    event(&mut a, &s["send"]["confirmation"], sid, 5001);
    assert_eq!(texts(&a), vec!["second send"], "duplicate event is ignored");
    let mut confirmation = s["send"]["confirmation"].clone();
    confirmation["data"]["id"] = json!("msg2");
    confirmation["data"]["parts"][0]["text"] = json!("second send");
    event(&mut a, &confirmation, sid, 5002);
    assert!(texts(&a).is_empty());
    assert_eq!(a.messages().iter().filter(|m| m.role == "user").count(), 2);
}

#[test]
fn steer_and_queue_confirm_fifo_on_input_added() {
    let s = scenario();
    let sid = s["session"].as_str().unwrap();
    let mut a = app();
    a.state.model.sessions.get_mut(sid).unwrap().status = Some("busy".into());
    send(&mut a, &s["steer"], "enter");
    send(&mut a, &s["queue"], "tab");
    assert_eq!(
        texts(&a),
        vec![
            s["steer"]["text"].as_str().unwrap(),
            s["queue"]["text"].as_str().unwrap()
        ]
    );
    event(
        &mut a,
        &s["steer"]["confirmation"],
        s["other_session"].as_str().unwrap(),
        5000,
    );
    assert_eq!(texts(&a).len(), 2);
    a.apply_sync(SyncMsg::Inputs {
        session: sid.into(),
        data: json!({"inputs": [s["steer"]["confirmation"]["data"].clone()]}),
    });
    event(&mut a, &s["steer"]["confirmation"], sid, 5001);
    assert_eq!(texts(&a), vec![s["queue"]["text"].as_str().unwrap()]);
    assert_eq!(
        a.pending_inputs()[0]["id"],
        s["steer"]["confirmation"]["data"]["id"]
    );
    event(&mut a, &s["queue"]["confirmation"], sid, 5002);
    assert!(texts(&a).is_empty());
}

#[test]
fn each_session_keeps_its_own_rows_and_confirmation_type() {
    let s = scenario();
    let sid = s["session"].as_str().unwrap();
    let other = s["other_session"].as_str().unwrap();
    let mut a = app();
    send(&mut a, &s["send"], "enter");
    let mut other_session = a.state.model.sessions[sid].clone();
    other_session.id = other.into();
    a.state.model.sessions.insert(other.into(), other_session);
    a.open_session(other);
    a.state.model.selected.as_mut().unwrap().loaded = true;
    a.state.model.sessions.get_mut(other).unwrap().status = Some("busy".into());
    send(&mut a, &s["queue"], "tab");
    event(&mut a, &s["send"]["confirmation"], other, 5000);
    assert_eq!(
        a.ui.pending_messages[other].len(),
        1,
        "user confirmation cannot remove queued input"
    );
    event(&mut a, &s["queue"]["confirmation"], sid, 5001);
    assert_eq!(
        a.ui.pending_messages[sid].len(),
        1,
        "input confirmation cannot remove a send"
    );
    event(&mut a, &s["queue"]["confirmation"], other, 5002);
    assert!(a.ui.pending_messages[other].is_empty());
    assert_eq!(a.ui.pending_messages[sid].len(), 1);
    a.open_session(sid);
    assert_eq!(texts(&a), vec![s["send"]["text"].as_str().unwrap()]);
    event(&mut a, &s["send"]["confirmation"], sid, 5003);
    assert!(texts(&a).is_empty());
}

#[test]
fn failure_removes_only_its_identity_and_restores_only_an_empty_composer() {
    let s = scenario();
    let mut a = app();
    let first = send(&mut a, &s["send"], "enter");
    a.ui.pending_turns.clear();
    let second = send(&mut a, &s["send"], "enter");
    let ids: Vec<_> = a.ui.pending_messages[a.viewed_id().unwrap()]
        .iter()
        .map(|r| r.id)
        .collect();
    assert_ne!(ids[0], ids[1]);
    a.apply_done(ActionDone {
        call: second,
        result: Err(s["failure"]["error"].as_str().unwrap().into()),
    });
    assert_eq!(a.ui.pending_messages[a.viewed_id().unwrap()][0].id, ids[0]);
    assert_eq!(a.composer_ref().text(), s["send"]["text"].as_str().unwrap());
    assert_eq!(a.composer_ref().images.len(), 1);
    assert!(a
        .ui
        .alerts
        .toasts
        .last()
        .unwrap()
        .text
        .contains(s["failure"]["error"].as_str().unwrap()));
    a.composer().set_text("new draft");
    a.apply_done(ActionDone {
        call: first,
        result: Err("offline".into()),
    });
    assert!(texts(&a).is_empty());
    assert_eq!(a.composer_ref().text(), "new draft");
}

#[test]
fn snapshot_and_reconnect_clear_pending_rows() {
    let s = scenario();
    let mut a = app();
    let call = send(&mut a, &s["send"], "enter");
    a.apply_sync(SyncMsg::Snapshot {
        snapshot: Box::new(snapshot()),
        cause: ResyncCause::Initial,
    });
    assert!(a.ui.pending_messages.is_empty());
    a.apply_done(ActionDone {
        call,
        result: Err("offline".into()),
    });
    assert!(a.ui.pending_messages.is_empty());
    assert_eq!(
        a.ui.drafts[s["session"].as_str().unwrap()].text(),
        s["send"]["text"].as_str().unwrap()
    );
    let mut a = app();
    send(&mut a, &s["send"], "enter");
    a.apply_sync(SyncMsg::Connection(ConnectionState::Reconnecting {
        attempt: 1,
        retry_in: Duration::from_secs(1),
        reason: "offline".into(),
    }));
    assert!(a.ui.pending_messages.is_empty());
}

fn accept(a: &mut App, call: ApiCall, field: &str, id: &str) {
    a.apply_done(ActionDone {
        call,
        result: Ok(Done {
            accepted: Some(json!({ field: id })),
            ..Default::default()
        }),
    });
}

/// The `n`th turn and its user message, as history loads them.
fn history(a: &mut App, turns: usize) {
    let sid = a.viewed_id().unwrap().to_owned();
    let messages = (1..=turns)
        .map(|n| {
            serde_json::from_value(
                json!({"id": format!("msg{n}"), "session_id": sid, "seq": n * 10,
                "role": "user", "parts": [{"type": "text", "text": "same words"}]}),
            )
            .unwrap()
        })
        .collect();
    let turns = (1..=turns)
        .map(|n| {
            serde_json::from_value(json!({"id": format!("trn{n}"), "start_seq": n * 10 - 1}))
                .unwrap()
        })
        .collect();
    a.apply_sync(SyncMsg::History(Box::new(History {
        session_id: sid,
        messages,
        turns,
        ..Default::default()
    })));
}

fn busy_turn(a: &mut App, turn: &str, id: i64) {
    let sid = a.viewed_id().unwrap().to_owned();
    let status = json!({"type": "session.status", "data": {"status": "busy", "turn_id": turn}});
    event(a, &status, &sid, id);
}

#[test]
fn a_send_goes_with_the_202_and_history_in_either_order() {
    let s = scenario();
    for history_first in [false, true] {
        let mut a = app();
        let call = send(&mut a, &s["send"], "enter");
        if history_first {
            history(&mut a, 1);
            assert_eq!(texts(&a).len(), 1, "unnamed rows are never dropped");
            accept(&mut a, call, "turn_id", "trn1");
        } else {
            accept(&mut a, call, "turn_id", "trn1");
            assert_eq!(texts(&a).len(), 1, "no gap before the real row");
            history(&mut a, 1);
        }
        assert!(texts(&a).is_empty(), "history_first={history_first}");
    }
}

#[test]
fn an_input_goes_with_the_202_and_the_pending_list_in_either_order() {
    let s = scenario();
    let sid = s["session"].as_str().unwrap();
    for list_first in [false, true] {
        let mut a = app();
        a.state.model.sessions.get_mut(sid).unwrap().status = Some("busy".into());
        let call = send(&mut a, &s["steer"], "enter");
        let list = SyncMsg::Inputs {
            session: sid.into(),
            data: json!({"inputs": [s["steer"]["confirmation"]["data"].clone()]}),
        };
        if list_first {
            a.apply_sync(list);
            accept(&mut a, call, "input_id", "inp1");
        } else {
            accept(&mut a, call, "input_id", "inp1");
            assert_eq!(texts(&a).len(), 1);
            a.apply_sync(list);
        }
        assert!(texts(&a).is_empty(), "list_first={list_first}");
    }
}

#[test]
fn a_guessed_steer_that_started_a_turn_goes_either_side_of_the_202() {
    let s = scenario();
    let sid = s["session"].as_str().unwrap();
    for event_first in [false, true] {
        let mut a = app();
        a.state.model.sessions.get_mut(sid).unwrap().status = Some("busy".into());
        let call = send(&mut a, &s["steer"], "enter");
        let live = |a: &mut App| {
            busy_turn(a, "trn1", 5000);
            event(a, &s["send"]["confirmation"], sid, 5001);
        };
        if event_first {
            live(&mut a);
            accept(&mut a, call, "turn_id", "trn1");
        } else {
            accept(&mut a, call, "turn_id", "trn1");
            assert_eq!(texts(&a).len(), 1);
            live(&mut a);
        }
        assert!(texts(&a).is_empty(), "event_first={event_first}");
    }
}

#[test]
fn a_guessed_send_that_became_an_input_goes_either_side_of_the_202() {
    let s = scenario();
    let sid = s["session"].as_str().unwrap();
    for event_first in [false, true] {
        let mut a = app();
        let call = send(&mut a, &s["send"], "enter");
        if event_first {
            event(&mut a, &s["steer"]["confirmation"], sid, 5000);
            accept(&mut a, call, "input_id", "inp1");
        } else {
            accept(&mut a, call, "input_id", "inp1");
            assert_eq!(texts(&a).len(), 1);
            event(&mut a, &s["steer"]["confirmation"], sid, 5000);
        }
        assert!(texts(&a).is_empty(), "event_first={event_first}");
    }
}

#[test]
fn identical_sends_show_exactly_two_and_a_late_event_takes_neither_twice() {
    let s = scenario();
    let sid = s["session"].as_str().unwrap();
    let mut a = app();
    let mut item = s["send"].clone();
    item["text"] = json!("same words");
    item["images"] = json!([]);
    let first = send(&mut a, &item, "enter");
    a.ui.pending_turns.clear();
    let second = send(&mut a, &item, "enter");
    let shown = |a: &App| texts(a).len() + a.messages().iter().filter(|m| m.role == "user").count();
    let before = a.messages().len();
    accept(&mut a, first, "turn_id", "trn1");
    history(&mut a, 1);
    assert_eq!((texts(&a).len(), shown(&a)), (1, 2), "had {before}");
    let mut late = s["send"]["confirmation"].clone();
    late["data"]["id"] = json!("msg1");
    event(&mut a, &late, sid, 5000);
    assert_eq!(texts(&a).len(), 1, "msg1 already took its row");
    accept(&mut a, second, "turn_id", "trn2");
    assert_eq!(texts(&a).len(), 1);
    history(&mut a, 2);
    assert_eq!((texts(&a).len(), shown(&a)), (0, 2));
}
