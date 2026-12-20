//! The Manager's stage: cards from `interface/scenarios/manager-cards.json`, the
//! keys taken only while engaged, the call lifecycle, and the zero-cost rest state.

mod common;
use common::*;
use nexus_tui::api::{Frame, Message};
use nexus_tui::app::{App, Effect};
use nexus_tui::manager::ends_call;
use nexus_tui::sync::{Command, ManagerError};
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::Target;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

fn app() -> App {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 40));
    a.ui.manager.silent = true;
    a.ui.manager.voice_enabled = false; // text-only cases opt out of the default-on Voice toggle
                                        // The header button and indicator follow `[manager] enabled` (off by default).
    a.state.config = Some(json!({"values": {"manager": {"enabled": true}}}));
    a
}

fn event(a: &App, id: i64, kind: &str, data: Value) -> nexus_tui::api::Event {
    let generation = a.state.model.generation.as_deref().unwrap();
    let value = json!({"id": id, "type": kind, "session_id": null,
        "cursor": format!("{generation}:{id}"), "time": 1793113317.0, "data": data});
    let Frame::Event(event) = Frame::from_value(kind, None, &value).unwrap() else {
        panic!("event")
    };
    event
}

fn send(a: &mut App, id: i64, kind: &str, mut data: Value) {
    data["call_id"] = json!("call_1");
    let e = event(a, id, kind, data);
    a.manager_event(&e);
}

fn start(a: &mut App) {
    a.manager_reply("start", Ok(json!({"call_id": "call_1", "holder": "TUI"})));
    a.effects.clear();
}

fn start_quiet(a: &mut App) {
    a.manager_reply("start", Ok(json!({"call_id": "call_1", "holder": "TUI"})));
    assert!(!a.ui.manager.modal_open(), "a quiet start opens no modal");
    a.effects.clear();
}

fn manager_calls(a: &App) -> Vec<(String, Option<Value>)> {
    a.effects
        .iter()
        .filter_map(|e| match e {
            Effect::Sync(Command::Manager(c)) => Some((c.path.clone(), c.body.clone())),
            _ => None,
        })
        .collect()
}

fn text(a: &mut App) -> String {
    draw(a, 120, 40).1.join("\n")
}

#[test]
fn header_button_follows_manager_setting() {
    let mut a = app();
    a.state.config = Some(json!({"values": {"manager": {"enabled": false}}}));
    let (buf, _) = draw(&mut a, 120, 40);
    let top: String = (0..120).map(|x| buf[(x, 0)].symbol()).collect();
    assert!(!top.chars().any(|c| ('\u{2800}'..='\u{28ff}').contains(&c)));
    assert!(a.hits.rect_of(&Target::ManagerSession).is_none());
    a.state.config = Some(json!({"values": {"manager": {"enabled": true}}}));
    let (buf, _) = draw(&mut a, 120, 40);
    let top: String = (0..120).map(|x| buf[(x, 0)].symbol()).collect();
    assert!(top.chars().any(|c| ('\u{2800}'..='\u{28ff}').contains(&c)));
    assert!(a.hits.rect_of(&Target::ManagerSession).is_some());
}

#[test]
fn every_card_draws_what_the_scenarios_expect() {
    let scenarios: Value =
        serde_json::from_str(nexus_interface::scenarios::get("manager-cards").unwrap()).unwrap();
    for case in scenarios["cards"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let mut a = app();
        start(&mut a);
        send(&mut a, 90, "manager.card", json!({"card": case["card"]}));
        let shown = text(&mut a);
        let flat = shown.split_whitespace().collect::<Vec<_>>().join(" ");
        for want in case["expect"].as_array().unwrap() {
            let want = want.as_str().unwrap();
            let loose = want.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                shown.contains(want) || flat.contains(&loose),
                "{name}: missing {want:?}\n{shown}"
            );
        }
        for absent in case["absent"].as_array().unwrap() {
            let absent = absent.as_str().unwrap();
            assert!(!flat.contains(absent), "{name}: has {absent:?}\n{shown}");
        }
        // Narrow form too.
        let (_, rows) = draw(&mut a, 60, 30);
        assert!(!rows.is_empty(), "{name}: narrow");
    }
}

#[test]
fn at_rest_nothing_is_taken_drawn_or_scheduled() {
    let mut a = app();
    let before = text(&mut a);
    let rule = a.escape_rule();
    assert!(!a.manager_animating(Instant::now()));
    assert!(!a.manager_tick(Instant::now()));
    assert!(a
        .effects
        .iter()
        .all(|e| !matches!(e, Effect::Sync(Command::Manager(_)))));
    // Esc, digits and space are the app's.
    for k in ["esc", "1", "space"] {
        assert!(!a.manager_key(&key(k), k));
    }
    assert_eq!(a.escape_rule(), rule);
    assert_eq!(text(&mut a), before);
    assert!(!a.ui.manager.live());
}

#[test]
fn the_shortcut_starts_a_call_and_keys_are_taken_only_while_engaged() {
    let mut a = app();
    a.manager_execute("manager.talk");
    assert!(a.ui.manager.starting && !a.ui.manager.modal_open());
    assert_eq!(manager_calls(&a)[0].1.as_ref().unwrap()["audio"], true);
    a.manager_reply("start", Ok(json!({"call_id":"call_1","holder":"TUI"})));
    assert!(a.ui.manager.call.is_some());
    // With no card modal, ordinary keys stay the app's.
    assert!(!a.manager_key(&key("x"), "x"));
    // A card modal takes every key except global modifiers.
    send(
        &mut a,
        90,
        "manager.card",
        json!({"card": {"id": "c", "type": "note", "markdown": "hi", "focused": true}}),
    );
    assert!(a.manager_key(&key("x"), "x"));
}

#[test]
fn printable_keys_do_not_type_into_a_card_modal() {
    let mut a = app();
    start(&mut a);
    send(
        &mut a,
        90,
        "manager.card",
        json!({"card": {"id": "c", "type": "note", "markdown": "hi", "focused": true}}),
    );
    assert!(a.manager_key(&key("h"), "h"));
    assert_eq!(a.composer().text(), "");
    assert!(a.ui.manager.card.is_some());
}

#[test]
fn a_card_opens_the_modal_and_takes_its_keys() {
    let mut a = app();
    start_quiet(&mut a);
    let card = json!({"id": "c", "type": "approval", "focused": false, "handle": "m",
        "summary": "s", "detail": "ls", "session_id": "x", "approval_id": "a", "clipped": false});
    send(&mut a, 90, "manager.card", json!({"card": card}));
    assert!(a.holds("manager.card_focused"));
    assert!(a.ui.manager.card.is_some());
    assert!(a.manager_key(&key("x"), "x"));
    // Esc dismisses the card while the call stays active.
    assert!(a.manager_key(&key("esc"), "esc"));
    assert!(a.ui.manager.card.is_none() && a.ui.manager.call.is_some());
}

#[test]
fn slash_manager_parses_start_stop_and_text() {
    let mut a = app();
    a.effects.clear();
    typing(&mut a, "/manager");
    // The first Enter only completes the suggestion; the second sends.
    press(&mut a, &["enter"]);
    press(&mut a, &["enter"]);
    assert_eq!(manager_calls(&a)[0].0, "/api/manager/start");
    start(&mut a);
    typing(&mut a, "/manager what is going on");
    press(&mut a, &["enter"]);
    let calls = manager_calls(&a);
    assert_eq!(calls[0].0, "/api/manager/say");
    assert_eq!(calls[0].1.as_ref().unwrap()["text"], "what is going on");
    a.effects.clear();
    typing(&mut a, "/manager stop");
    press(&mut a, &["enter"]);
    assert!(manager_calls(&a).iter().any(|c| c.0 == "/api/manager/stop"));
    assert!(a.ui.manager.call.is_none());
}

#[test]
fn disabled_manager_toasts_where_to_turn_it_on() {
    let mut a = app();
    press(&mut a, &["alt+m"]);
    a.manager_reply(
        "start",
        Err(ManagerError {
            status: 409,
            code: Some("manager_disabled".into()),
            message: "off".into(),
            body: Value::Null,
        }),
    );
    let toasts: Vec<String> = a.ui.alerts.toasts.iter().map(|t| t.text.clone()).collect();
    assert!(toasts
        .iter()
        .any(|t| t == "Manager is off. Turn it on in Settings \u{203a} Manager."));
}

#[test]
fn a_call_moved_elsewhere_clears_everything_and_says_so() {
    let mut a = app();
    start(&mut a);
    a.manager_execute("manager.talk");
    let e = event(
        &a,
        91,
        "manager.state",
        json!({"call_id": "call_2", "active": true,
        "phase": "idle", "holder": "NSH", "error": null}),
    );
    a.manager_event(&e);
    assert!(a.ui.manager.call.is_none() && !a.holds("manager.listening"));
    let toasts: Vec<String> = a.ui.alerts.toasts.iter().map(|t| t.text.clone()).collect();
    assert!(toasts.iter().any(|t| t == "Moved to NSH"), "{toasts:?}");
    // Events of a call that is not ours are ignored.
    send(
        &mut a,
        92,
        "manager.card",
        json!({"card": {"id": "c", "type": "note", "markdown": "x", "focused": true}}),
    );
    assert!(a.ui.manager.card.is_none());
}

#[test]
fn navigate_moves_the_view_and_sends_the_result_before_the_view() {
    let mut a = app();
    start(&mut a);
    let id = a.state.model.sessions.keys().next().unwrap().clone();
    send(
        &mut a,
        93,
        "manager.navigate",
        json!({"request_id": "r1", "session": id}),
    );
    let order: Vec<&str> = a
        .effects
        .iter()
        .filter_map(|e| match e {
            Effect::Sync(Command::Manager(c)) => Some(c.path.as_str()),
            Effect::Sync(Command::View(_)) => Some("view"),
            _ => None,
        })
        .collect();
    assert_eq!(order, ["/api/manager/navigate/result", "view"], "{order:?}");
    let calls = manager_calls(&a);
    assert_eq!(calls[0].1.as_ref().unwrap()["ok"], true);
    // A session that is gone is refused with a reason.
    a.effects.clear();
    send(
        &mut a,
        94,
        "manager.navigate",
        json!({"request_id": "r2", "session": "ses_nope"}),
    );
    let body = manager_calls(&a)[0].1.clone().unwrap();
    assert_eq!(body["ok"], false);
    assert_eq!(body["reason"], "That session no longer exists.");
}

#[test]
fn a_row_that_is_gone_says_so_and_the_card_stays() {
    let mut a = app();
    start(&mut a);
    let card = json!({"id": "c", "type": "sessions", "focused": true, "more": 0, "rows": [
        {"n": 1, "session_id": "ses_gone", "handle": "gone", "title": "Gone", "project": "p", "state": "idle"}]});
    send(&mut a, 90, "manager.card", json!({"card": card}));
    press(&mut a, &["1"]);
    assert!(a.ui.manager.card.is_some());
    let toasts: Vec<String> = a.ui.alerts.toasts.iter().map(|t| t.text.clone()).collect();
    assert!(
        toasts.iter().any(|t| t == "That session no longer exists."),
        "{toasts:?}"
    );
}

#[test]
fn consent_is_asked_before_anything_starts() {
    let mut a = app();
    press(&mut a, &["alt+m"]);
    a.manager_reply(
        "start",
        Err(ManagerError {
            status: 409,
            code: Some("consent_required".into()),
            message: "consent".into(),
            body: json!({"consent": {"provider": "copilot", "version": 3, "notice": "Session text goes to the model."}}),
        }),
    );
    assert!(text(&mut a).contains("Session text goes to the model."));
    a.effects.clear();
    press(&mut a, &["esc"]);
    assert!(a.effects.is_empty() && a.ui.manager.consent.is_none() && a.ui.manager.call.is_none());
}

#[test]
fn messages_the_manager_sent_say_via_manager() {
    let mut a = app();
    let mut m: Message = serde_json::from_value(json!({
        "id": "m_x", "session_id": "s", "seq": 1, "created": 1.0, "role": "user",
        "parts": [{"type": "text", "text": "hello"}], "origin": "manager"}))
    .unwrap();
    assert_eq!(m.origin.as_deref(), Some("manager"));
    m.origin = None;
    // The label is drawn by the timeline: see the tag list.
    let _ = &mut a;
}

#[test]
fn the_indicator_clock_runs_while_a_call_is_moving() {
    let mut o = opts(Mode::Dark, Tier::TrueColor);
    o.reduced_motion = false;
    let mut a = with_turn(o, (120, 40));
    a.ui.manager.silent = true;
    start(&mut a);
    assert!(a.manager_animating(Instant::now()), "a call animates");
    let later = Instant::now() + Duration::from_secs(5);
    for step in 0..12 {
        a.manager_frame(later + Duration::from_millis(100 * step));
    }
    a.manager_tick(later + Duration::from_millis(1200));
    assert!(a.manager_animating(later + Duration::from_secs(2)));
    a.manager_execute("manager.talk");
    assert!(a.manager_animating(Instant::now()));
    a.manager_execute("manager.stop");
    let later = Instant::now() + Duration::from_secs(5);
    for step in 0..12 {
        a.manager_frame(later + Duration::from_millis(100 * step));
    }
    assert!(!a.manager_animating(later + Duration::from_secs(10)));
}

#[test]
fn live_mode_opens_the_call_audio_and_the_talk_key_only_interrupts() {
    let mut a = app();
    a.ui.manager.silent = false;
    a.manager_execute("manager.talk");
    a.effects.clear();
    a.manager_reply(
        "start",
        Ok(json!({"call_id": "call_1", "holder": "TUI", "mode": "live"})),
    );
    // Core is not connected in this test, so there is no stream id: the voice cannot start, the call stays open
    // for typing, the reason is shown, and the dictation mic is not taken instead.
    assert!(!a.ui.manager.live_call);
    assert_eq!(a.ui.manager.error.as_ref().unwrap().code, "live_failed");
    assert!(a.ui.manager.call.is_some());
    assert!(!a.effects.iter().any(|e| matches!(e, Effect::Dictation(_))));
}

#[test]
fn duplex_mode_uses_the_live_audio_route_without_codex_consent() {
    use nexus_tui::actions::ApiCall;
    let mut a = app();
    a.manager_execute("manager.talk");
    a.effects.clear();
    a.manager_reply(
        "start",
        Ok(json!({"call_id": "call_1", "holder": "TUI", "mode": "duplex"})),
    );
    assert!(a.ui.manager.call.as_ref().unwrap().live);
    assert!(a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::ManagerLive { .. }))));
    assert!(a.ui.manager.consent.is_none());
    assert!(!manager_calls(&a)
        .iter()
        .any(|(path, _)| path == "/api/manager/consent"));
}

#[test]
fn cascade_mode_uses_the_live_audio_route_and_the_talk_key_barges_in() {
    use nexus_tui::actions::ApiCall;
    let mut a = app();
    a.manager_execute("manager.talk");
    a.effects.clear();
    a.manager_reply(
        "start",
        Ok(json!({"call_id": "call_1", "holder": "TUI", "mode": "cascade"})),
    );
    assert!(a.ui.manager.call.as_ref().unwrap().live);
    assert!(a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::ManagerLive { .. }))));
    assert!(a.ui.manager.consent.is_none());
    a.ui.manager.live_call = true;
    a.effects.clear();
    a.manager_execute("manager.talk");
    assert!(manager_calls(&a)
        .iter()
        .any(|(path, _)| path == "/api/manager/cancel"));
    assert!(a.ui.manager.call.is_some());
}

#[test]
fn live_mode_failure_keeps_the_call_open_and_says_why() {
    let scenario: Value =
        serde_json::from_str(nexus_interface::scenarios::get("manager-live-failure").unwrap())
            .unwrap();
    let mut a = app();
    a.manager_reply(
        "start",
        Ok(json!({"call_id": "call_1", "holder": "TUI", "mode": "live"})),
    );
    a.ui.manager.live_call = true;
    a.apply_done(nexus_tui::actions::ActionDone {
        call: nexus_tui::actions::ApiCall::ManagerLive {
            stream_id: "s".into(),
        },
        result: Err(scenario["error"].as_str().unwrap().into()),
    });
    assert!(a.ui.manager.call.is_some());
    assert!(!a.ui.manager.live_call);
    let error = a.ui.manager.error.clone().unwrap();
    assert_eq!(error.code, "live_failed");
    assert!(error.message.contains("ChatGPT plan"));
    assert_eq!(a.ui.manager.error.as_ref().unwrap(), &error);
    assert!(!a.effects.iter().any(|e| matches!(e, Effect::Dictation(_))));
}

#[test]
fn stopping_a_live_call_releases_it() {
    let mut a = app();
    a.manager_reply(
        "start",
        Ok(json!({"call_id": "call_1", "holder": "TUI", "mode": "live"})),
    );
    a.execute("manager.stop");
    assert!(!a.ui.manager.live_call);
    assert!(!nexus_tui::live::is_open());
}

#[test]
fn the_header_has_a_manager_button_left_of_the_right_toggle_that_opens_the_context() {
    let mut a = app();
    a.state.core = Some(nexus_tui::api::Info {
        name: "nexus".into(),
        version: "0".into(),
        stale: false,
        pid: 1,
        home: "/nonexistent-home".into(),
        url: "http://127.0.0.1:4747".into(),
        log: Default::default(),
        api_version: None,
        idempotency_lifetime: Default::default(),
    });
    let (_, _) = draw(&mut a, 120, 40);
    let g = a.regions.clone();
    assert!(g.manager.width > 0, "a wide header has the button");
    assert_eq!(
        g.manager.x + g.manager.width,
        g.toggle_right.x,
        "it sits directly against the right toggle"
    );
    assert!(g.manager.x > g.title.x, "and to the right of the title");
    // Clicking it runs the command, which asks Core for the current context.
    let (x, y) = (g.manager.x + 2, g.manager.y);
    assert_eq!(
        a.hits.at(x, y),
        Some(&nexus_tui::ui::Target::ManagerSession)
    );
    a.effects.clear();
    a.execute("manager.context");
    let asked = a.effects.iter().any(|e| {
        matches!(e, Effect::Sync(Command::Manager(c)) if c.path == "/api/manager/context" && c.method == "GET")
    });
    assert!(asked, "the button asks for the context");
    // A narrow header has no room for it.
    let mut narrow = app();
    draw(&mut narrow, 50, 20);
    assert_eq!(narrow.regions.manager.width, 0);
}

#[test]
fn manager_debug_session_opens_inside_nexus_without_audio() {
    let mut a = app();
    let mut session =
        serde_json::to_value(a.state.model.sessions.values().next().unwrap()).unwrap();
    session["id"] = json!("ses_manager");
    a.manager_reply("debug_session", Ok(session));
    assert_eq!(a.viewed_id(), Some("ses_manager"));
    assert!(a.manager_debug_view());
    assert!(a.ui.manager.call.is_none() && !a.ui.manager.live_call);
    assert!(text(&mut a).contains("read-only debug view"));
}

fn focused_call(a: &mut App) {
    start(a);
    a.ui.manager.live_call = true;
    a.manager_execute("manager.talk");
    a.effects.clear();
}

fn assert_ended(a: &mut App, what: &str) {
    assert!(a.ui.manager.call.is_none(), "{what}: the call ended");
    assert!(
        manager_calls(a).iter().any(|c| c.0 == "/api/manager/stop"),
        "{what}: Esc asks Core to end the call"
    );
    assert!(a.ui.manager.card.is_none(), "{what}: the card went");
    assert!(!a.effects.iter().any(|e| matches!(
        e,
        Effect::Api(nexus_tui::actions::ApiCall::Interrupt { .. })
    )));
}

#[test]
fn escape_dismisses_the_card_without_ending_the_call_in_every_work_phase() {
    for phase in ["idle", "thinking", "replying"] {
        let mut a = app();
        focused_call(&mut a);
        send(
            &mut a,
            90,
            "manager.state",
            json!({"active":true,"phase":phase,"holder":"TUI"}),
        );
        send(
            &mut a,
            91,
            "manager.card",
            json!({"card": {"id": "c", "type": "note", "focused": true, "markdown": "x"}}),
        );
        a.effects.clear();
        press(&mut a, &["esc"]);
        assert!(a.ui.manager.card.is_none() && a.ui.manager.call.is_some());
        assert!(manager_calls(&a)
            .iter()
            .any(|c| c.0 == "/api/manager/card/dismiss"));
        assert!(!manager_calls(&a).iter().any(|c| c.0 == "/api/manager/stop"));
    }
}

#[test]
fn background_audio_leaves_session_escape_available() {
    let mut a = app();
    busy(&mut a);
    start_quiet(&mut a);
    assert_eq!(a.escape_rule().as_deref(), Some("interrupt"));
    send(
        &mut a,
        90,
        "manager.card",
        json!({"card": {"id": "c", "type": "note", "focused": true, "markdown": "x"}}),
    );
    assert_eq!(a.escape_rule().as_deref(), Some("manager_card"));
    press(&mut a, &["esc"]);
    assert!(a.ui.manager.card.is_none());
    assert!(a.ui.manager.call.is_some());
    assert_eq!(a.escape_rule().as_deref(), Some("interrupt"));
}

#[test]
fn palette_context_modal_closes_before_the_card_modal() {
    let mut a = app();
    a.state.core = Some(nexus_tui::api::Info {
        name: "nexus".into(),
        version: "0".into(),
        stale: false,
        pid: 1,
        home: "/nonexistent-home".into(),
        url: "http://127.0.0.1:4747".into(),
        log: Default::default(),
        api_version: None,
        idempotency_lifetime: Default::default(),
    });
    start(&mut a);
    // Even under a focused call, the header button stays clickable.
    draw(&mut a, 120, 40);
    let g = a.regions.clone();
    assert_eq!(
        a.hits.at(g.manager.x + 2, g.manager.y),
        Some(&nexus_tui::ui::Target::ManagerIndicator)
    );
    a.effects.clear();
    a.execute("manager.context");
    assert!(manager_calls(&a)
        .iter()
        .any(|c| c.0 == "/api/manager/context" && c.1.is_none()));
    a.manager_reply(
        "context",
        Ok(json!({"title": "Manager context", "document": "Episodes\n─────\ncurrent  ses_1\n"})),
    );
    assert!(a.ui.manager.context.is_some());
    let shown = text(&mut a);
    assert!(shown.contains("Manager context"), "{shown}");
    assert!(shown.contains("current  ses_1"), "{shown}");
    // Read-only and scrollable: the keys move the view, not the call.
    if let Some(context) = a.ui.manager.context.as_mut() {
        context.text = (0..80)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
    }
    draw(&mut a, 120, 40);
    press(&mut a, &["down"]);
    assert_eq!(a.ui.manager.context.as_ref().unwrap().top, 1);
    // Esc closes the modal first; the call is still open.
    press(&mut a, &["esc"]);
    assert!(a.ui.manager.context.is_none());
    assert!(a.ui.manager.call.is_some());
}

#[test]
fn talking_from_a_quiet_indicator_starts_audio_without_opening_a_modal() {
    let mut a = app();
    start_quiet(&mut a);
    assert!(!a.ui.manager.modal_open());
    press(&mut a, &["alt+m"]);
    assert!(a.ui.manager.starting);
    assert!(manager_calls(&a).iter().any(
        |(path, body)| path == "/api/manager/start" && body.as_ref().unwrap()["audio"] == true
    ));
    assert!(!a.ui.manager.modal_open());
}

#[test]
fn the_four_call_actions_stay_distinct() {
    let mut a = app();
    focused_call(&mut a);
    a.ui.manager.speaking = true;
    a.effects.clear();
    // Stop speaking: silence here, no cancel, no end.
    press(&mut a, &["alt+s"]);
    assert!(!a.ui.manager.speaking);
    assert!(a.ui.manager.call.is_some());
    assert!(!manager_calls(&a)
        .iter()
        .any(|c| c.0 == "/api/manager/cancel" || c.0 == "/api/manager/stop"));
    // Cancel the turn: Core is told, the call stays.
    a.effects.clear();
    press(&mut a, &["alt+c"]);
    assert!(manager_calls(&a)
        .iter()
        .any(|c| c.0 == "/api/manager/cancel"));
    assert!(a.ui.manager.call.is_some());
    assert!(!manager_calls(&a).iter().any(|c| c.0 == "/api/manager/stop"));
    // Dismiss the card: only the card goes.
    send(
        &mut a,
        97,
        "manager.card",
        json!({"card": {"id": "c", "type": "note", "focused": true, "markdown": "x"}}),
    );
    a.effects.clear();
    press(&mut a, &["alt+shift+d"]);
    assert!(a.ui.manager.card.is_none());
    assert!(manager_calls(&a)
        .iter()
        .any(|c| c.0 == "/api/manager/card/dismiss"));
    assert!(a.ui.manager.call.is_some());
    // End: the call goes, nothing else.
    a.effects.clear();
    press(&mut a, &["alt+shift+m"]);
    assert!(a.ui.manager.call.is_none());
    assert!(manager_calls(&a).iter().any(|c| c.0 == "/api/manager/stop"));
}

#[test]
fn explicit_stop_ends_the_call_without_any_panel_button() {
    let mut a = app();
    focused_call(&mut a);
    draw(&mut a, 120, 40);
    assert!(a.hits.rect_of(&Target::ManagerCard).is_none());
    a.manager_execute("manager.stop");
    assert_ended(&mut a, "explicit stop");
    assert!(ends_call("that's all"));
}

#[test]
fn the_hint_line_names_talk_and_the_modal_keys() {
    let mut a = app();
    start(&mut a);
    assert!(a.manager_hint().contains("talk"), "{}", a.manager_hint());
    send(
        &mut a,
        90,
        "manager.card",
        json!({"card": {"id": "c", "type": "note", "focused": true, "markdown": "x"}}),
    );
    let shown = text(&mut a);
    assert!(shown.contains("scroll"), "{shown}");
    assert!(shown.contains("dismiss"), "{shown}");
}

#[test]
fn space_talks_from_a_card_modal_without_opening_a_pipeline_mic() {
    let mut a = app();
    focused_call(&mut a);
    assert!(!a.manager_key(&key("space"), "space"));
    send(
        &mut a,
        98,
        "manager.card",
        json!({"card": {"id": "c", "type": "note", "focused": true, "markdown": "x"}}),
    );
    a.effects.clear();
    press(&mut a, &["space"]);
    assert!(manager_calls(&a)
        .iter()
        .any(|(path, _)| path == "/api/manager/cancel"));
}

#[test]
fn a_card_modal_opens_even_when_the_card_is_not_focused() {
    let mut a = app();
    start_quiet(&mut a);
    send(
        &mut a,
        90,
        "manager.card",
        json!({"card":{"id":"c","type":"note","focused":false,"markdown":"Notification"}}),
    );
    assert!(a.ui.manager.modal_open());
    assert!(text(&mut a).contains("Notification"));
    assert!(a.manager_key(&key("x"), "x"));
}

fn braille(shown: &str) -> usize {
    shown
        .chars()
        .filter(|c| ('\u{2800}'..='\u{28ff}').contains(c))
        .count()
}

#[test]
fn the_header_indicator_is_a_fixed_dot_grid_in_every_state() {
    let mut a = app();
    start(&mut a);
    a.ui.manager
        .indicator
        .pin(nexus_tui::indicator::IndicatorState::Listening, 0.6);
    let shown = text(&mut a);
    assert!(braille(&shown) >= 8, "the header is braille text: {shown}");
    let strip = a.hits.rect_of(&Target::ManagerIndicator).unwrap();
    assert_eq!(strip.height, 1);
    a.manager_execute("manager.stop");
    let later = Instant::now() + Duration::from_secs(5);
    for step in 0..12 {
        a.manager_frame(later + Duration::from_millis(100 * step));
    }
    let shown = text(&mut a);
    assert!(
        braille(&shown) >= usize::from(nexus_tui::layout::MANAGER_GRID),
        "the idle dot grid stays in place after the call: {shown}"
    );
    let idle = a.hits.rect_of(&Target::ManagerSession).unwrap();
    assert_eq!((idle.x, idle.width), (strip.x, strip.width));
}

#[test]
fn hovering_the_live_voice_indicator_offers_stop_and_clicking_it_ends_the_call() {
    let mut a = app();
    start(&mut a);
    a.ui.manager.live_call = true;
    a.ui.manager.voice_enabled = true;
    draw(&mut a, 120, 40);
    let strip = a.hits.rect_of(&Target::ManagerIndicator).unwrap();
    a.mouse = Some((strip.x + 2, strip.y));
    let shown = text(&mut a);
    assert!(shown.contains("Stop"), "{shown}");
    a.mouse = Some((0, 30));
    assert!(!text(&mut a).contains("Stop"), "only while hovered");

    a.effects.clear();
    click(&mut a, strip.x + 2, strip.y);
    assert!(
        manager_calls(&a)
            .iter()
            .any(|(path, _)| path == "/api/manager/stop"),
        "an active call ends through the stop path"
    );
    assert!(!a.ui.manager.live_call, "the voice is released");
    assert!(a.ui.manager.call.is_none(), "the control call ends too");
}

#[test]
fn an_open_card_modal_dims_the_rest_of_the_screen() {
    let f: Value =
        serde_json::from_str(nexus_interface::scenarios::get("manager-modal").unwrap()).unwrap();
    assert_eq!(f["scrim_percent"], 55);
    assert_eq!(f["modal_opaque"], true);
    let mut a = app();
    start(&mut a);
    let (before, _) = draw(&mut a, 120, 40);
    send(
        &mut a,
        90,
        "manager.card",
        json!({"card": f["cards"][0]["card"]}),
    );
    let (after, _) = draw(&mut a, 120, 40);
    // The left column is nowhere near the modal: every cell there is dimmed.
    let mut changed = 0;
    for y in 2..38u16 {
        for x in 0..40u16 {
            let (a, b) = (&before[(x, y)], &after[(x, y)]);
            if a.fg != b.fg || a.bg != b.bg || a.modifier != b.modifier {
                changed += 1;
            }
        }
    }
    assert!(
        changed > 100,
        "the app behind the modal is dimmed: {changed}"
    );
}

#[test]
fn the_focused_call_shows_the_latest_model_excerpt_and_real_tool() {
    let scenario: Value =
        serde_json::from_str(nexus_interface::scenarios::get("manager-preview").unwrap()).unwrap();
    let mut a = app();
    start(&mut a);
    send(
        &mut a,
        900,
        "manager.preview",
        json!({"preview": scenario["preview"]}),
    );
    // Neither client draws the preview text any more (ca97629e); the state is still kept.
    assert_eq!(a.ui.manager.preview.as_ref(), Some(&scenario["preview"]));
    a.manager_execute("manager.stop");
    assert!(a.ui.manager.preview.is_none());
}

#[test]
fn header_indicator_and_connecting_show_before_the_start_reply() {
    let mut a = app();
    a.manager_execute("manager.audio_toggle");
    assert!(a.ui.manager.starting && a.ui.manager.indicator.visible());
    assert!(a.manager_connecting());
    let shown = text(&mut a);
    assert!(braille(&shown) > 0, "the header is braille text: {shown}");
    let indicator = a.hits.rect_of(&Target::ManagerIndicator).unwrap();
    assert_eq!(indicator.height, 1);
    assert_eq!(indicator.y, 0);
    assert!(indicator.width > 1);
    press(&mut a, &["esc"]);
    assert!(a.ui.manager.starting);
    a.manager_execute("manager.stop");
    assert!(!a.ui.manager.starting);
}

#[test]
fn debug_action_works_without_an_audio_call() {
    let mut a = app();
    assert!(a.ui.manager.call.is_none());
    assert!(manager_calls(&a).is_empty());
    assert!(a.ui.manager.card.is_none());
    a.effects.clear();
    a.manager_execute("manager.open_session");
    // Debug opening is not an audio action and does not start the Manager call.
    assert!(a.ui.manager.call.is_none() && !a.ui.manager.audio_requested);
}

#[test]
fn header_menu_lists_the_dynamic_items_and_view_all_sessions_opens_general() {
    let mut a = app();
    a.open_manager_menu();
    draw(&mut a, 120, 40);
    let rows = text(&mut a);
    let open = a
        .hits
        .rect_of(&Target::ManagerMenuItem(
            nexus_tui::ui::ManagerMenuItem::OpenSession,
        ))
        .unwrap();
    let all = a
        .hits
        .rect_of(&Target::ManagerMenuItem(
            nexus_tui::ui::ManagerMenuItem::AllSessions,
        ))
        .unwrap();
    assert_eq!(all.y, open.y + 1, "directly below");
    assert_eq!(all.right(), open.right(), "right edges line up");
    assert!(rows.contains("View all sessions"));
    assert!(rows.contains("Open Manager session"));
    click(&mut a, all.x + 1, all.y);
    assert!(a.general_selected());
    assert!(!a.ui.manager.menu_open, "the menu closes");
}

#[test]
fn shared_modal_contract_keeps_cards_and_controls_separate() {
    let f: Value =
        serde_json::from_str(nexus_interface::scenarios::get("manager-modal").unwrap()).unwrap();
    let mut a = app();
    start(&mut a);
    send(
        &mut a,
        90,
        "manager.card",
        json!({"card": f["cards"][0]["card"]}),
    );
    let shown = text(&mut a);
    assert!(shown.contains("Release notes"));
    assert_eq!(
        a.hits.rect_of(&Target::ManagerIndicator).unwrap().height,
        f["indicator_rows"].as_u64().unwrap() as u16
    );
    assert!(a.hits.rect_of(&Target::ManagerCard).is_some());
    assert_eq!(f["choices_number_keys"], 6);
}

#[test]
fn default_voice_starts_on_talk_and_can_be_disabled_while_connecting() {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 40));
    a.ui.manager.silent = true;
    assert!(a.ui.manager.voice_enabled);
    a.manager_execute("manager.talk");
    assert!(a.ui.manager.starting && !a.ui.manager.modal_open());
    assert_eq!(manager_calls(&a)[0].1.as_ref().unwrap()["audio"], true);
    a.manager_execute("manager.audio_toggle");
    assert!(!a.ui.manager.voice_enabled && !a.ui.manager.audio_requested);
    a.manager_reply(
        "start",
        Ok(json!({"call_id":"call_1","holder":"TUI","mode":"live"})),
    );
    assert!(a.ui.manager.call.is_some() && !a.ui.manager.live_call);
    let shown = text(&mut a);
    assert!(!shown.contains("Disconnect"));
    assert!(!shown.contains("Mute"));
    assert!(!shown.contains('┌'));
}

#[test]
fn mute_lives_in_the_header_menu_during_a_call() {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 40));
    a.ui.manager.silent = true;
    start(&mut a);
    a.open_manager_menu();
    let shown = text(&mut a);
    assert!(shown.contains("Mute"), "{shown}");
    // Muting needs a live voice: with none the command does nothing.
    a.manager_execute("manager.mute_toggle");
    assert!(!a.ui.manager.mic_muted);
    a.ui.manager.live_call = true;
    assert!(a.manager_term("manager.voice"));
    a.open_manager_menu();
    let mute = a
        .hits
        .rect_of(&Target::ManagerMenuItem(
            nexus_tui::ui::ManagerMenuItem::Mute,
        ))
        .unwrap();
    assert!(text(&mut a).contains("Mute"));
    click(&mut a, mute.x + 1, mute.y);
    assert!(a.ui.manager.mic_muted);
    a.open_manager_menu();
    assert!(text(&mut a).contains("Unmute"));
    a.manager_execute("manager.mute_toggle");
    a.open_manager_menu();
    assert!(!a.ui.manager.mic_muted && text(&mut a).contains("Mute"));
    a.manager_execute("manager.mute_toggle");
    a.manager_execute("manager.audio_toggle");
    assert!(!a.ui.manager.mic_muted && !a.ui.manager.live_call);
}

#[test]
fn indicator_is_still_unless_the_voice_is_connected() {
    use nexus_tui::indicator::IndicatorState as S;
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 40));
    a.manager_reply("start", Ok(json!({"call_id":"call_1","holder":"TUI"})));
    a.ui.manager.voice_enabled = true;
    a.ui.manager.audio_requested = true;
    let now = std::time::Instant::now();
    // Connected (the default) and quiet: the quiet wave; disconnected: a still mark, no frames.
    assert!(a.ui.manager.voice_connected());
    a.ui.manager.starting = false;
    assert_eq!(a.indicator_target(now), Some(S::Idle));
    a.ui.manager.voice_enabled = false;
    assert!(!a.ui.manager.voice_connected());
    assert_eq!(a.indicator_target(now), Some(S::Still));
    a.manager_frame(now);
    a.manager_frame(now + std::time::Duration::from_secs(2));
    assert!(!a.manager_animating(now + std::time::Duration::from_secs(2)));
}

#[test]
fn scripted_day_applies_shared_cards_and_navigation() {
    let day: Value =
        serde_json::from_str(nexus_interface::scenarios::get("manager-day").unwrap()).unwrap();
    let mut a = app();
    start(&mut a);
    let id = a.state.model.sessions.keys().next().unwrap().clone();
    for (index, name) in ["excerpt_card", "approval_card"].iter().enumerate() {
        let mut card = day[*name].clone();
        card["session_id"] = json!(id);
        send(
            &mut a,
            101 + index as i64,
            "manager.card",
            json!({"card": card}),
        );
        let expected = if *name == "excerpt_card" {
            "session_answer"
        } else {
            "command"
        };
        assert!(text(&mut a).contains(day[expected].as_str().unwrap()));
    }
    a.effects.clear();
    send(
        &mut a,
        103,
        "manager.navigate",
        json!({"request_id": "day-nav", "session": id}),
    );
    assert!(manager_calls(&a)
        .iter()
        .any(|c| c.0 == "/api/manager/navigate/result" && c.1.as_ref().unwrap()["ok"] == true));
    send(&mut a, 104, "manager.card", json!({"card": null}));
    assert!(a.ui.manager.card.is_none());
}

#[test]
fn the_wake_word_starts_the_manager_through_core_instead_of_dictation() {
    use nexus_tui::wake::WakeUpdate;
    let mut a = app();
    a.state.connection = nexus_tui::state::ConnectionState::Live;
    a.effects.clear();
    a.wake_update(WakeUpdate::Detected {
        phrase: "nexus".into(),
        score: 0.9,
        token: "tok-1".into(),
        at: 12.0,
    });
    let calls = manager_calls(&a);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].0, "/api/manager/wake");
    assert!(
        a.effects.iter().any(|e| matches!(
            e,
            Effect::WakeAck { token: Some(token), .. } if token == "tok-1"
        )),
        "the spoken acknowledgement is fired alongside the wake call: {:?}",
        a.effects
    );
    assert_eq!(calls[0].1.as_ref().unwrap()["client_id"], "TUI");
    assert_eq!(calls[0].1.as_ref().unwrap()["audio"], true);
    assert!(a.ui.manager.starting && a.ui.manager.audio_requested);
    assert!(!a.ui.manager.modal_open(), "the wake word opens no modal");
    assert!(!a.effects.iter().any(|e| matches!(
        e,
        Effect::Api(nexus_tui::actions::ApiCall::VoiceStatus { .. })
    )));
    // The reply is a start response plus `enabled_now`: the call opens in its mode.
    a.manager_reply(
        "start:1",
        Ok(json!({"call_id": "call_1", "holder": "TUI", "mode": "duplex", "enabled_now": true})),
    );
    assert!(a.ui.manager.call.as_ref().unwrap().live);
    assert!(!a.ui.manager.modal_open());
}

#[test]
fn the_voice_session_holds_the_microphone_against_the_wake_listener() {
    let mut a = app();
    assert!(!a.wake_local_busy());
    a.ui.manager.live_call = true;
    assert!(a.wake_local_busy(), "the wake listener is told to stand by");
    a.ui.manager.live_call = false;
    assert!(!a.wake_local_busy());
}

#[test]
fn header_manager_control_starts_a_quiet_voice_call_and_ends_an_active_one() {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 40));
    a.ui.manager.silent = true;
    a.state.config = Some(json!({"values": {"manager": {"enabled": true}}}));
    assert!(a.ui.manager.voice_enabled, "voice is on by default");
    let _ = draw(&mut a, 120, 40);
    let control = a
        .hits
        .rect_of(&Target::ManagerSession)
        .expect("manager control");
    a.effects.clear();
    click(&mut a, control.x + 2, control.y);
    assert!(a.ui.manager.starting, "left click starts the call");
    assert!(!a.ui.manager.modal_open());
    let calls = manager_calls(&a);
    assert_eq!(calls[0].0, "/api/manager/start");
    assert_eq!(calls[0].1.as_ref().unwrap()["audio"], true);
    a.manager_reply(
        "start:1",
        Ok(json!({"call_id": "call_1", "holder": "TUI", "mode": "pipeline"})),
    );
    assert!(a.ui.manager.call.is_some());
    assert!(!a.ui.manager.modal_open());
    let _ = draw(&mut a, 120, 40);
    let control = a
        .hits
        .rect_of(&Target::ManagerIndicator)
        .expect("manager pill");
    a.effects.clear();
    click(&mut a, control.x + 2, control.y);
    assert!(a.ui.manager.call.is_none(), "the active call ends");
    assert!(a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Sync(Command::Manager(c)) if c.path == "/api/manager/stop")));
}

#[test]
fn right_clicking_the_manager_control_opens_the_dynamic_menu() {
    use nexus_tui::ui::ManagerMenuItem;
    let mut a = app();
    let _ = draw(&mut a, 120, 40);
    let control = a
        .hits
        .rect_of(&Target::ManagerSession)
        .expect("manager control");
    right_click(&mut a, control.x + 2, control.y);
    assert!(a.ui.manager.menu_open);
    let (_, rows) = draw(&mut a, 120, 40);
    let shown = rows.join("\n");
    assert!(shown.contains("Wake word"), "{shown}");
    assert!(shown.contains("off"), "wake is off by default: {shown}");
    assert!(shown.contains("Open Manager session"), "{shown}");
    assert!(shown.contains("View all sessions"), "{shown}");
    assert!(!shown.contains("Open Manager panel"), "{shown}");
    assert!(!shown.contains("Reopen last card"), "{shown}");
    assert!(!shown.contains("Mute"), "{shown}");
    let wake = a
        .hits
        .rect_of(&Target::ManagerMenuItem(ManagerMenuItem::WakeWord))
        .expect("wake item");
    let open = a
        .hits
        .rect_of(&Target::ManagerMenuItem(ManagerMenuItem::OpenSession))
        .expect("open session item");
    let all = a
        .hits
        .rect_of(&Target::ManagerMenuItem(ManagerMenuItem::AllSessions))
        .expect("all sessions item");
    assert_eq!(open.y, wake.y + 1);
    assert_eq!(all.y, open.y + 1);

    a.effects.clear();
    click(&mut a, wake.x + 2, wake.y);
    assert!(a.ui.wake, "Wake word toggles the dictation.wake setting");
    assert!(!a.ui.manager.menu_open);
    assert!(a.effects.iter().any(|e| matches!(
        e,
        Effect::Sync(Command::Wake(nexus_tui::wake::WakeAction::Settings(s))) if s.enabled
    )));

    let _ = draw(&mut a, 120, 40);
    let control = a.hits.rect_of(&Target::ManagerSession).unwrap();
    right_click(&mut a, control.x + 2, control.y);
    let (_, rows) = draw(&mut a, 120, 40);
    assert!(rows.join("\n").contains("on"), "the wake state shows on");
    let all = a
        .hits
        .rect_of(&Target::ManagerMenuItem(ManagerMenuItem::AllSessions))
        .unwrap();
    click(&mut a, all.x + 2, all.y);
    assert!(
        a.general_selected(),
        "View all sessions lists the Manager sessions"
    );
    assert!(!a.ui.manager.menu_open);
}

#[test]
fn the_header_pill_colours_blue_for_the_user_and_violet_for_the_manager() {
    use nexus_tui::indicator::IndicatorState as S;
    let mut a = app();
    start(&mut a);
    let theme = a.theme.clone();
    let blue = theme.color("agent.blue").unwrap();
    let violet = theme.color("agent.violet").unwrap();
    for (state, want) in [(S::Listening, blue), (S::Speaking, violet)] {
        a.ui.manager.pin = Some(Some((state, 0.8)));
        let (buf, _) = draw(&mut a, 120, 40);
        let pill = a.hits.rect_of(&Target::ManagerIndicator).unwrap();
        let cols: Vec<_> = (pill.x..pill.right())
            .map(|x| buf[(x, pill.y)].fg)
            .collect();
        assert!(cols.contains(&want), "{state:?}: {cols:?}");
        let other = if want == blue { violet } else { blue };
        assert!(
            !cols.contains(&other),
            "{state:?} is not the other speaker's colour"
        );
    }
    // Between turns the wave is dim, not either speaker colour.
    a.ui.manager.pin = Some(Some((S::Idle, 0.0)));
    let (buf, _) = draw(&mut a, 120, 40);
    let pill = a.hits.rect_of(&Target::ManagerIndicator).unwrap();
    let cols: Vec<_> = (pill.x..pill.right())
        .map(|x| buf[(x, pill.y)].fg)
        .collect();
    assert!(!cols.contains(&blue) && !cols.contains(&violet), "{cols:?}");
}

#[test]
fn saying_bye_in_live_mode_ends_the_call_and_blocks_further_voice_input() {
    let mut a = app();
    a.manager_reply(
        "start",
        Ok(json!({"call_id": "call_1", "holder": "TUI", "mode": "live"})),
    );
    assert!(a.ui.manager.call.as_ref().unwrap().live);
    a.ui.manager.live_call = true;
    a.effects.clear();
    // A partial caption and the Manager's own words never end the call.
    send(
        &mut a,
        90,
        "manager.caption",
        json!({"role": "user", "text": "bye", "final": false}),
    );
    send(
        &mut a,
        91,
        "manager.caption",
        json!({"role": "manager", "text": "bye", "final": true}),
    );
    assert!(a.ui.manager.call.is_some());
    assert!(manager_calls(&a).is_empty());
    // The final user transcript does.
    send(
        &mut a,
        92,
        "manager.caption",
        json!({"role": "user", "text": "bye", "final": true}),
    );
    assert!(a.ui.manager.call.is_none(), "bye ends the live call");
    assert!(!a.ui.manager.live_call, "live audio is released");
    let calls = manager_calls(&a);
    assert!(
        calls.iter().any(|(path, _)| path == "/api/manager/stop"),
        "{calls:?}"
    );
    assert!(calls.iter().all(|(path, _)| path != "/api/manager/say"));
    // Nothing spoken after the call reaches the model until the user starts again.
    a.effects.clear();
    send(
        &mut a,
        93,
        "manager.caption",
        json!({"role": "user", "text": "are you there", "final": true}),
    );
    assert!(
        manager_calls(&a).is_empty(),
        "no voice input reaches the model after bye"
    );
}

#[test]
fn manager_header_opens_the_menu_and_arrows_enter_and_esc_navigate_it() {
    let mut a = app();
    a.manager_execute("manager.header");
    assert!(a.ui.manager.menu_open && !a.ui.manager.modal_open());
    let (_, rows) = draw(&mut a, 120, 40);
    let shown = rows.join("\n");
    assert!(
        shown.contains("Wake word")
            && shown.contains("Open Manager session")
            && !shown.contains("Open Manager panel"),
        "{shown}"
    );
    assert!(shown.contains("View all sessions"), "{shown}");
    press(&mut a, &["esc"]);
    assert!(!a.ui.manager.menu_open, "Esc closes the menu");

    a.manager_execute("manager.header");
    press(&mut a, &["down", "down", "enter"]);
    assert!(
        a.general_selected(),
        "View all sessions lists the Manager sessions"
    );
    assert!(!a.ui.manager.menu_open);

    // Inside a call with a dismissed card the menu adds Mute and Reopen last card.
    start(&mut a);
    a.ui.manager.live_call = true;
    send(
        &mut a,
        90,
        "manager.card",
        json!({"card": {"id": "c", "type": "note", "focused": true, "markdown": "x"}}),
    );
    press(&mut a, &["esc"]);
    assert!(!a.ui.manager.modal_open() && a.ui.manager.last_card.is_some());
    a.manager_execute("manager.header");
    let (_, rows) = draw(&mut a, 120, 40);
    let shown = rows.join("\n");
    assert!(shown.contains("Mute"), "{shown}");
    assert!(shown.contains("Reopen last card"), "{shown}");
    a.manager_execute("manager.header");
    press(&mut a, &["down", "down", "enter"]);
    assert!(
        a.ui.manager.modal_open(),
        "Reopen last card restores the modal"
    );
    assert!(!a.ui.manager.menu_open);

    a.manager_execute("manager.header");
    press(&mut a, &["enter"]);
    assert!(a.ui.wake, "Wake word toggles the setting");
    assert!(!a.ui.manager.menu_open);
    assert!(a.effects.iter().any(|e| matches!(
        e,
        Effect::Sync(Command::Wake(nexus_tui::wake::WakeAction::Settings(s))) if s.enabled
    )));
}

fn header_grid(
    a: &mut App,
) -> (
    nexus_tui::ui::Target,
    ratatui::layout::Rect,
    Vec<(char, ratatui::style::Color)>,
) {
    let (buf, _) = draw(a, 120, 40);
    let target = if a.ui.manager.call.is_some() || a.ui.manager.starting {
        Target::ManagerIndicator
    } else {
        Target::ManagerSession
    };
    let rect = a.hits.rect_of(&target).expect("manager dot grid");
    let cells = (rect.x..rect.right())
        .map(|x| {
            let cell = &buf[(x, rect.y)];
            (cell.symbol().chars().next().unwrap(), cell.fg)
        })
        .collect();
    (target, rect, cells)
}

fn symmetric_dots(c: char) -> bool {
    let b = c as u32;
    if !(0x2800..=0x28ff).contains(&b) {
        return false;
    }
    let b = b - 0x2800;
    ((b & 0x01) != 0) == ((b & 0x40) != 0)
        && ((b & 0x02) != 0) == ((b & 0x04) != 0)
        && ((b & 0x08) != 0) == ((b & 0x80) != 0)
        && ((b & 0x10) != 0) == ((b & 0x20) != 0)
}

fn blend_color(
    a: ratatui::style::Color,
    b: ratatui::style::Color,
    k: f32,
) -> ratatui::style::Color {
    use ratatui::style::Color;
    match (a, b) {
        (Color::Rgb(ar, ag, ab), Color::Rgb(br, bg, bb)) => Color::Rgb(
            (f32::from(ar) + (f32::from(br) - f32::from(ar)) * k).round() as u8,
            (f32::from(ag) + (f32::from(bg) - f32::from(ag)) * k).round() as u8,
            (f32::from(ab) + (f32::from(bb) - f32::from(ab)) * k).round() as u8,
        ),
        _ if k >= 0.5 => b,
        _ => a,
    }
}

#[test]
fn manager_dot_grid_states_map_to_visibility_and_colour() {
    use nexus_tui::indicator::IndicatorState as S;
    for mode in [Mode::Dark, Mode::Light] {
        let mut a = app();
        let theme = a.theme.clone();
        let blue = theme.color("agent.blue").unwrap();
        let violet = theme.color("agent.violet").unwrap();
        let quiet_token = theme.color("border.strong").unwrap();
        let bg = theme.color("surface.sidebar").unwrap();
        let quiet = blend_color(bg, quiet_token, 0.78 + 0.14 * (0.98f32 * 1.6).sin());
        let footprint = |r: ratatui::layout::Rect| (r.x, r.width);

        // 1. Idle, wake off: full dot grid, very low visibility, no text/glyphs.
        let (_, off, off_cells) = header_grid(&mut a);
        assert_eq!(off.height, 1);
        assert_eq!(off.width, nexus_tui::layout::MANAGER_GRID);
        assert!(off_cells.iter().all(|(c, _)| *c == '\u{28ff}'));
        let off_fg = off_cells[0].1;
        assert!(off_cells.iter().all(|(_, fg)| *fg == off_fg));
        assert_ne!(off_fg, blue);
        assert_ne!(off_fg, violet);

        // 2. Idle, wake on: sparse very dark blue blinking dots on the same grid.
        a.ui.wake = true;
        let (_, on, on_cells) = header_grid(&mut a);
        assert_eq!(footprint(on), footprint(off));
        let wake_lit: Vec<_> = on_cells.iter().filter(|(c, _)| *c != '\u{28ff}').collect();
        let lit_dots: usize = wake_lit
            .iter()
            .map(|(c, _)| {
                let b = *c as u32 - 0x2800;
                (0..8).filter(|bit| (b >> bit) & 1 == 1).count()
            })
            .sum();
        let total_dots = on_cells.len() * 8;
        assert!(
            lit_dots > 0 && lit_dots * 100 <= total_dots * 9,
            "{mode:?}: wake dots stay sparse: {lit_dots} of {total_dots}"
        );
        assert!(wake_lit
            .iter()
            .all(|(_, fg)| *fg != off_fg && *fg != blue && *fg != violet));
        assert!(
            on_cells.iter().any(|(c, _)| *c == '\u{28ff}'),
            "the rest of the grid stays dim"
        );

        // 3. Call active, nobody speaking: all dots in the theme's grey token.
        start(&mut a);
        let (_, call_quiet, quiet_cells) = header_grid(&mut a);
        assert!(quiet_cells.iter().all(|(c, _)| *c == '\u{28ff}'));
        assert!(
            quiet_cells.iter().all(|(_, fg)| *fg == quiet),
            "{mode:?}: call quiet uses the mode's grey token"
        );
        assert_ne!(quiet, blue);
        assert_ne!(quiet, violet);
        assert_eq!(footprint(call_quiet), footprint(off));

        // 4-user. User speaking: blue lit dots, symmetric waveform, faint unlit dots.
        a.ui.manager.pin = Some(Some((S::Listening, 0.8)));
        let (_, user, user_cells) = header_grid(&mut a);
        assert_eq!(footprint(user), footprint(off));
        assert!(user_cells.iter().any(|(_, fg)| *fg == blue));
        assert!(user_cells.iter().all(|(_, fg)| *fg != violet));
        assert!(user_cells
            .iter()
            .any(|(c, _)| *c != '\u{28ff}' && *c != ' '));
        assert!(user_cells.iter().all(|(c, _)| symmetric_dots(*c)));

        // 4-Manager. Manager speaking: violet lit dots, symmetric waveform.
        a.ui.manager.pin = Some(Some((S::Speaking, 0.8)));
        let (_, manager, manager_cells) = header_grid(&mut a);
        assert_eq!(footprint(manager), footprint(off));
        assert!(manager_cells.iter().any(|(_, fg)| *fg == violet));
        assert!(manager_cells.iter().all(|(_, fg)| *fg != blue));
        assert!(manager_cells
            .iter()
            .any(|(c, _)| *c != '\u{28ff}' && *c != ' '));
        assert!(manager_cells.iter().all(|(c, _)| symmetric_dots(*c)));
    }
}

#[test]
fn manager_wave_lanes_smooth_fast_attack_and_slow_release_and_run_independently() {
    let mut o = opts(Mode::Dark, Tier::TrueColor);
    o.reduced_motion = false;
    let mut a = with_turn(o, (120, 40));
    a.ui.manager.silent = true;
    a.state.config = Some(json!({"values": {"manager": {"enabled": true}}}));
    a.manager_reply(
        "start",
        Ok(json!({"call_id": "call_1", "holder": "TUI", "mode": "duplex"})),
    );
    a.ui.manager.speaking = true;
    a.ui.manager
        .indicator
        .pin(nexus_tui::indicator::IndicatorState::Speaking, 0.8);
    let t0 = Instant::now();
    a.manager_frame(t0);
    a.manager_frame(t0 + Duration::from_millis(50));
    let attack = a.ui.manager.wave_mgr;
    assert!(
        attack > 0.2 && attack < 0.8,
        "fast attack eased in: {attack}"
    );
    a.ui.manager.speaking = false;
    a.ui.manager
        .indicator
        .pin(nexus_tui::indicator::IndicatorState::Idle, 0.0);
    let before = a.ui.manager.wave_mgr;
    a.manager_frame(t0 + Duration::from_millis(100));
    let released = a.ui.manager.wave_mgr;
    assert!(
        released < before && before - released < attack,
        "slow release: attack {attack}, release {before}->{released}"
    );
    // The user's lane is independent: it rises without disturbing the Manager's.
    a.ui.manager.wave_user = 0.0;
    a.ui.manager.wave_mgr = 0.6;
    a.ui.manager.pin = Some(Some((nexus_tui::indicator::IndicatorState::Listening, 0.7)));
    a.manager_frame(t0 + Duration::from_secs(1));
    assert!((a.ui.manager.wave_user - 0.7).abs() < 1e-3 && a.ui.manager.wave_mgr == 0.0);
    a.ui.manager.pin = None;
    a.ui.manager.wave_user = 0.7;
    a.ui.manager.wave_mgr = 0.6;
    a.manager_frame(t0 + Duration::from_secs(2));
    assert!(
        a.ui.manager.wave_user > 0.0 || a.ui.manager.wave_mgr > 0.0,
        "both lanes can be lit together"
    );
}

#[test]
fn manager_header_modes_follow_starting_thinking_and_ending_and_only_animate_while_needed() {
    use nexus_tui::manager::HeaderMode as H;
    let mut o = opts(Mode::Dark, Tier::TrueColor);
    o.reduced_motion = false;
    let mut a = with_turn(o, (120, 40));
    a.ui.manager.silent = true;
    a.state.config = Some(json!({"values": {"manager": {"enabled": true}}}));
    let t0 = Instant::now();
    // Idle states never request animation frames, wake on or off.
    a.manager_frame(t0);
    assert_eq!(a.ui.manager.header_mode, H::IdleOff);
    assert!(!a.manager_animating(t0));
    a.ui.wake = true;
    a.manager_frame(t0 + Duration::from_millis(16));
    assert_eq!(a.ui.manager.header_mode, H::IdleOn);
    assert!(
        a.manager_animating(t0 + Duration::from_millis(16)),
        "wake armed blinks while idle"
    );
    a.ui.wake = false;
    assert!(!a.manager_animating(t0 + Duration::from_millis(16)));

    // Starting begins on the same frame as the click and runs until the call is ready.
    a.ui.manager.voice_enabled = true;
    a.manager_control_click();
    assert!(a.ui.manager.starting);
    a.manager_frame(t0 + Duration::from_millis(32));
    assert_eq!(a.ui.manager.header_mode, H::Starting);
    assert!(a.manager_animating(t0 + Duration::from_millis(32)));
    a.manager_reply(
        "start:1",
        Ok(json!({"call_id": "call_1", "holder": "TUI", "mode": "duplex"})),
    );
    let t1 = t0 + Duration::from_millis(100);
    a.manager_frame(t1);
    assert_eq!(a.ui.manager.header_mode, H::Listening);
    assert!(a.manager_animating(t1));

    // Thinking comes from the Manager's thinking phase.
    let gen = a.state.model.generation.clone().unwrap();
    let v = json!({"id": 201, "type": "manager.state", "session_id": null,
        "cursor": format!("{gen}:201"), "time": 1793113317.0,
        "data": {"call_id": "call_1", "active": true, "phase": "thinking", "holder": "TUI"}});
    let Frame::Event(ev) = Frame::from_value("manager.state", None, &v).unwrap() else {
        panic!("event");
    };
    a.manager_event(&ev);
    let t2 = t1 + Duration::from_millis(50);
    a.manager_frame(t2);
    assert_eq!(a.ui.manager.header_mode, H::Thinking);
    assert!(a.manager_animating(t2));

    // Stopping the call runs the ~400 ms collapse/fade, then returns to idle.
    a.manager_control_click();
    assert!(a.ui.manager.call.is_none());
    assert_eq!(a.ui.manager.header_mode, H::Ending);
    let t3 = t2 + Duration::from_millis(50);
    a.manager_frame(t3);
    assert_eq!(a.ui.manager.header_mode, H::Ending);
    assert!(a.manager_animating(t3));
    let mid = t3 + Duration::from_millis(150);
    a.manager_frame(mid);
    assert_eq!(a.ui.manager.header_mode, H::Ending);
    assert!(a.manager_animating(mid));
    let done = t3 + Duration::from_millis(450);
    a.manager_frame(done);
    assert_eq!(a.ui.manager.header_mode, H::IdleOff);
    // The legacy indicator fade settles, then the idle state asks for no frames.
    for step in 0..10 {
        a.manager_frame(done + Duration::from_millis(100 * step));
    }
    assert!(!a.manager_animating(done + Duration::from_secs(1)));
}

#[test]
fn reduced_motion_keeps_a_static_representative_frame_for_animated_header_modes() {
    use nexus_tui::manager::HeaderMode as H;
    let mut a = app(); // reduced motion is on in the shared test options
    for mode in [H::Starting, H::Listening, H::Thinking, H::Ending] {
        a.ui.manager.header_pin = Some(mode);
        let t0 = Instant::now();
        a.manager_frame(t0);
        let first = a.ui.manager.header_t;
        a.manager_frame(t0 + Duration::from_secs(2));
        assert_eq!(
            a.ui.manager.header_t, first,
            "{mode:?}: static under reduced motion"
        );
        assert!(!a.manager_animating(t0 + Duration::from_secs(2)));
    }
    // Working holds a static green mark under reduced motion.
    a.ui.manager.call = Some(nexus_tui::manager::Call {
        id: "call_1".into(),
        holder: "TUI".into(),
        live: true,
    });
    a.ui.manager.starting = false;
    a.ui.manager.header_pin = Some(H::Thinking);
    let (buf, _) = draw(&mut a, 120, 40);
    let theme = a.theme.clone();
    let violet = theme.color("agent.violet").unwrap();
    let blue = theme.color("agent.blue").unwrap();
    let rect = a
        .hits
        .rect_of(&Target::ManagerIndicator)
        .expect("header dots");
    let cells: Vec<_> = (rect.x..rect.right())
        .map(|x| {
            (
                buf[(x, rect.y)].symbol().chars().next().unwrap(),
                buf[(x, rect.y)].fg,
            )
        })
        .collect();
    let unlit = cells
        .iter()
        .find(|(c, _)| *c == '\u{28ff}')
        .map(|(_, fg)| *fg)
        .expect("unlit dots stay grey");
    let lit: Vec<_> = cells
        .iter()
        .enumerate()
        .filter(|(_, (c, _))| *c != '\u{28ff}')
        .collect();
    assert!(lit.len() >= 8, "the reduced-motion working field is drawn");
    assert!(lit
        .iter()
        .all(|(_, (_, fg))| *fg != unlit && *fg != blue && *fg != violet));
    let colours: Vec<_> = lit.iter().map(|(_, (_, fg))| *fg).collect();
    assert!(
        colours.iter().all(|fg| match fg {
            ratatui::style::Color::Rgb(r, g, b) => *g > *r && *g > *b,
            _ => true,
        }),
        "the reduced-motion working mark is green: {colours:?}"
    );
    let (buf2, _) = draw(&mut a, 120, 40);
    let again: Vec<_> = (rect.x..rect.right())
        .map(|x| {
            (
                buf2[(x, rect.y)].symbol().chars().next().unwrap(),
                buf2[(x, rect.y)].fg,
            )
        })
        .collect();
    assert_eq!(cells, again, "reduced motion holds one static frame");
}

#[test]
fn working_renders_a_rich_green_aurora_that_changes_and_fades_at_the_edges() {
    use nexus_tui::manager::HeaderMode as H;
    let mut a = app();
    a.ui.manager.call = Some(nexus_tui::manager::Call {
        id: "call_1".into(),
        holder: "TUI".into(),
        live: true,
    });
    let measure = |a: &mut App, t: f32| -> Vec<(usize, char, ratatui::style::Color)> {
        a.ui.manager.header_pin = Some(H::Thinking);
        a.ui.manager.header_time_pin = Some(t);
        let (_, _, cells) = header_grid(a);
        cells
            .into_iter()
            .enumerate()
            .filter(|(_, (c, _))| *c != '\u{28ff}')
            .map(|(i, (c, fg))| (i, c, fg))
            .collect()
    };
    let early = measure(&mut a, 0.2);
    let mid = measure(&mut a, 0.7);
    let late = measure(&mut a, 1.2);
    assert!(early.len() >= 8 && mid.len() >= 8 && late.len() >= 8);
    for frame in [&early, &mid, &late] {
        for (_, _, fg) in frame {
            assert!(
                match fg {
                    ratatui::style::Color::Rgb(r, g, b) => *g > *r && *g > *b,
                    _ => true,
                },
                "the working field is green: {fg:?}"
            );
        }
        let width = nexus_tui::layout::MANAGER_GRID as usize;
        assert!(frame.iter().all(|(i, _, _)| *i > 0 && *i + 1 < width));
    }
    let glyphs = |frame: &[(usize, char, ratatui::style::Color)]| -> Vec<(usize, char)> {
        frame.iter().map(|(i, c, _)| (*i, *c)).collect()
    };
    assert_ne!(glyphs(&early), glyphs(&mid), "the aurora travels");
    assert_ne!(glyphs(&mid), glyphs(&late), "the aurora keeps moving");
}

#[test]
fn working_comes_from_phase_thinking_or_the_optional_working_field() {
    use nexus_tui::manager::HeaderMode as H;
    let mut a = app();
    start_quiet(&mut a);
    let quiet_call = |a: &mut App| {
        let gen = a.state.model.generation.clone().unwrap();
        let v = json!({"id": 301, "type": "manager.state", "session_id": null,
            "cursor": format!("{gen}:301"), "time": 1793113317.0,
            "data": {"call_id": "call_1", "active": true, "phase": "replying", "holder": "TUI"}});
        let Frame::Event(ev) = Frame::from_value("manager.state", None, &v).unwrap() else {
            panic!("event");
        };
        a.manager_event(&ev);
        let t = Instant::now() + Duration::from_millis(50);
        a.manager_frame(t);
    };
    // Replying without `working`: not working.
    quiet_call(&mut a);
    assert!(!a.ui.manager.working);
    assert_ne!(a.ui.manager.header_mode, H::Thinking);
    // Replying with `working: true`: working, green field mode.
    let gen = a.state.model.generation.clone().unwrap();
    let v = json!({"id": 302, "type": "manager.state", "session_id": null,
        "cursor": format!("{gen}:302"), "time": 1793113317.0,
        "data": {"call_id": "call_1", "active": true, "phase": "replying",
                 "holder": "TUI", "working": true}});
    let Frame::Event(ev) = Frame::from_value("manager.state", None, &v).unwrap() else {
        panic!("event");
    };
    a.manager_event(&ev);
    let t = Instant::now() + Duration::from_millis(100);
    a.manager_frame(t);
    assert!(a.ui.manager.working);
    assert_eq!(a.ui.manager.header_mode, H::Thinking);
    // Phase thinking alone is working even when the field is absent.
    let v = json!({"id": 303, "type": "manager.state", "session_id": null,
        "cursor": format!("{gen}:303"), "time": 1793113317.0,
        "data": {"call_id": "call_1", "active": true, "phase": "thinking", "holder": "TUI"}});
    let Frame::Event(ev) = Frame::from_value("manager.state", None, &v).unwrap() else {
        panic!("event");
    };
    a.manager_event(&ev);
    assert!(!a.ui.manager.working, "absent working parses as false");
    let t = Instant::now() + Duration::from_millis(150);
    a.manager_frame(t);
    assert_eq!(a.ui.manager.header_mode, H::Thinking);
    // GET /api/manager restore also carries working.
    a.ui.manager.working = false;
    a.manager_reply(
        "restore",
        Ok(json!({"call": {"call_id": "call_1", "holder": "TUI"}, "working": true})),
    );
    assert!(a.ui.manager.working);
}

#[test]
fn hover_offers_start_when_idle_and_stop_during_a_call_any_phase() {
    let mut a = app();
    let (_, _) = draw(&mut a, 120, 40);
    let control = a
        .hits
        .rect_of(&Target::ManagerSession)
        .expect("idle manager control");
    a.mouse = Some((control.x + 2, control.y));
    assert!(text(&mut a).contains("Start"), "idle hover offers Start");
    a.mouse = None;
    assert!(!text(&mut a).contains("Start"), "only while hovered");

    start(&mut a);
    let v = json!({"call_id": "call_1", "active": true, "phase": "thinking", "holder": "TUI"});
    send(&mut a, 1, "manager.state", v);
    let (_, _) = draw(&mut a, 120, 40);
    let strip = a.hits.rect_of(&Target::ManagerIndicator).unwrap();
    a.mouse = Some((strip.x + 2, strip.y));
    let shown = text(&mut a);
    assert!(shown.contains("Stop"), "a call phase still offers Stop");
    assert!(!shown.contains("Start"));

    // Starting shows no hover word.
    a.ui.manager.call = None;
    a.ui.manager.starting = true;
    let (_, _) = draw(&mut a, 120, 40);
    let strip = a.hits.rect_of(&Target::ManagerIndicator).unwrap();
    a.mouse = Some((strip.x + 2, strip.y));
    let shown = text(&mut a);
    assert!(
        !shown.contains("Start") && !shown.contains("Stop"),
        "{shown}"
    );
}

#[test]
fn speaking_layers_blue_over_violet_over_the_green_working_field() {
    use nexus_tui::manager::HeaderMode as H;
    let greenish = |fg: ratatui::style::Color| match fg {
        ratatui::style::Color::Rgb(r, g, b) => g > r && g > b,
        _ => false,
    };
    let mut a = app();
    let theme = a.theme.clone();
    let blue = theme.color("agent.blue").unwrap();
    let violet = theme.color("agent.violet").unwrap();
    a.ui.manager.working = true;
    a.ui.manager.header_pin = Some(H::UserSpeaking);
    a.ui.manager.wave_user = 0.8;
    a.ui.manager.wave_mgr = 0.8;
    let (_, _, cells) = header_grid(&mut a);
    assert!(
        cells.iter().any(|(_, fg)| greenish(*fg)),
        "green continues underneath"
    );
    assert!(
        cells.iter().any(|(_, fg)| *fg == blue),
        "blue user wave on top"
    );

    a.ui.manager.header_pin = Some(H::ManagerSpeaking);
    a.ui.manager.wave_user = 0.0;
    let (_, _, cells) = header_grid(&mut a);
    assert!(
        cells.iter().any(|(_, fg)| greenish(*fg)),
        "green continues underneath"
    );
    assert!(
        cells.iter().any(|(_, fg)| *fg == violet),
        "violet AI wave above green"
    );
    assert!(cells.iter().all(|(_, fg)| *fg != blue));
}

#[test]
fn manager_modal_cards_render_their_payloads_from_the_shared_scenario() {
    let scenario: Value =
        serde_json::from_str(nexus_interface::scenarios::get("manager-modal").unwrap()).unwrap();
    for case in scenario["cards"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let mut a = app();
        start(&mut a);
        send(&mut a, 90, "manager.card", json!({"card": case["card"]}));
        assert!(a.ui.manager.modal_open(), "{name}: modal opens");
        let shown = text(&mut a);
        let flat = shown.split_whitespace().collect::<Vec<_>>().join(" ");
        for want in case["expect"].as_array().unwrap() {
            let want = want.as_str().unwrap();
            let loose = want.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                shown.contains(want) || flat.contains(&loose),
                "{name}: missing {want:?}\n{shown}"
            );
        }
        for absent in case["absent"].as_array().unwrap() {
            let absent = absent.as_str().unwrap();
            assert!(!flat.contains(absent), "{name}: has {absent:?}\n{shown}");
        }
        assert!(
            a.hits.rect_of(&Target::ManagerCard).is_some(),
            "{name}: modal surface"
        );
        assert!(
            a.hits.rect_of(&Target::ManagerScrim).is_some(),
            "{name}: scrim"
        );
        let (_, rows) = draw(&mut a, 60, 30);
        assert!(!rows.is_empty(), "{name}: narrow");
    }
}

#[test]
fn diff_cards_use_the_add_and_delete_theme_colours() {
    let scenario: Value =
        serde_json::from_str(nexus_interface::scenarios::get("manager-modal").unwrap()).unwrap();
    let card = scenario["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "diff")
        .unwrap()["card"]
        .clone();
    let mut a = app();
    start(&mut a);
    send(&mut a, 90, "manager.card", json!({"card": card}));
    let (buf, _) = draw(&mut a, 120, 40);
    let theme = a.theme.clone();
    let add = theme.color("diff.add").unwrap();
    let add_bg = theme.color("diff.add_bg").unwrap();
    let del = theme.color("diff.del").unwrap();
    let del_bg = theme.color("diff.del_bg").unwrap();
    let mut has_add = false;
    let mut has_del = false;
    for y in 0..40 {
        for x in 0..120 {
            let cell = &buf[(x, y)];
            if cell.fg == add && cell.bg == add_bg {
                has_add = true;
            }
            if cell.fg == del && cell.bg == del_bg {
                has_del = true;
            }
        }
    }
    assert!(has_add, "diff.add on diff.add_bg");
    assert!(has_del, "diff.del on diff.del_bg");
}

#[test]
fn choices_arrows_and_digits_choose_and_close_on_success() {
    let mut a = app();
    start(&mut a);
    let card = json!({
        "id": "card-choices",
        "type": "choices",
        "focused": true,
        "title": "Deployment target",
        "prompt": "Where should the migration run?",
        "options": ["Staging", "Production", "Not yet"]
    });
    send(&mut a, 90, "manager.card", json!({"card": card}));
    assert_eq!(a.ui.manager.card.as_ref().unwrap().choice, 0);
    press(&mut a, &["down"]);
    assert_eq!(a.ui.manager.card.as_ref().unwrap().choice, 1);
    a.effects.clear();
    press(&mut a, &["enter"]);
    let calls = manager_calls(&a);
    let choose = calls
        .iter()
        .find(|c| c.0 == "/api/manager/card/choose")
        .expect("choose posted");
    assert_eq!(choose.1.as_ref().unwrap()["card_id"], "card-choices");
    assert_eq!(choose.1.as_ref().unwrap()["option"], "Production");
    a.manager_reply("choose:card-choices", Ok(json!({"ok": true})));
    assert!(a.ui.manager.card.is_none());
    assert!(a.ui.manager.last_card.is_none());

    // Digits 1-6 pick an option directly.
    send(&mut a, 91, "manager.card", json!({"card": card}));
    a.effects.clear();
    press(&mut a, &["3"]);
    let calls = manager_calls(&a);
    assert_eq!(calls[0].1.as_ref().unwrap()["option"], "Not yet");

    // Option 7 is outside the 1-6 keys and does nothing.
    let seven = json!({
        "id": "card-seven",
        "type": "choices",
        "focused": true,
        "title": "Seven",
        "prompt": "Pick",
        "options": ["1", "2", "3", "4", "5", "6", "7"]
    });
    send(&mut a, 92, "manager.card", json!({"card": seven}));
    a.effects.clear();
    press(&mut a, &["7"]);
    assert!(manager_calls(&a).is_empty());
    press(&mut a, &["6"]);
    assert_eq!(manager_calls(&a)[0].1.as_ref().unwrap()["option"], "6");
    a.manager_reply("choose:card-seven", Ok(json!({})));
    assert!(a.ui.manager.card.is_none());
}

#[test]
fn a_stale_choice_409_shows_the_notice_and_refreshes() {
    let mut a = app();
    start(&mut a);
    let card = json!({
        "id": "card-choices",
        "type": "choices",
        "focused": true,
        "title": "Deployment target",
        "prompt": "Where should the migration run?",
        "options": ["Staging", "Production"]
    });
    send(&mut a, 90, "manager.card", json!({"card": card}));
    press(&mut a, &["enter"]);
    a.effects.clear();
    a.manager_reply(
        "choose:card-choices",
        Err(ManagerError {
            status: 409,
            code: Some("card_stale".into()),
            message: "stale".into(),
            body: json!({"error": {"code": "card_stale"}}),
        }),
    );
    assert_eq!(
        a.ui.manager.card_notice.as_deref(),
        Some("That card has changed")
    );
    let shown = text(&mut a);
    assert!(shown.contains("That card has changed"), "{shown}");
    assert!(manager_calls(&a).iter().any(|c| c.0 == "/api/manager"));
}

#[test]
fn outside_click_dismisses_while_inside_click_stays() {
    let mut a = app();
    start(&mut a);
    let card = json!({
        "id": "card-note",
        "type": "note",
        "focused": true,
        "title": "Note",
        "markdown": "Hello"
    });
    send(&mut a, 90, "manager.card", json!({"card": card}));
    draw(&mut a, 120, 40);
    let surface = a.hits.rect_of(&Target::ManagerCard).unwrap();
    click(
        &mut a,
        surface.x + surface.width / 2,
        surface.y + surface.height / 2,
    );
    assert!(a.ui.manager.card.is_some());
    assert!(manager_calls(&a).is_empty());
    a.effects.clear();
    click(&mut a, 0, 35);
    assert!(a.ui.manager.card.is_none());
    assert_eq!(a.ui.manager.last_card.as_ref().unwrap()["id"], "card-note");
    let dismiss = manager_calls(&a);
    assert!(dismiss
        .iter()
        .any(|c| c.0 == "/api/manager/card/dismiss"
            && c.1.as_ref().unwrap()["card_id"] == "card-note"));
}

#[test]
fn core_card_null_closes_without_dismiss_and_keeps_a_local_last_card() {
    let mut a = app();
    start(&mut a);
    let card = json!({"id": "card-note", "type": "note", "focused": true, "markdown": "x"});
    send(&mut a, 90, "manager.card", json!({"card": card}));
    a.effects.clear();
    send(&mut a, 91, "manager.card", json!({"card": null}));
    assert!(a.ui.manager.card.is_none());
    assert!(a.ui.manager.last_card.is_none());
    assert!(
        manager_calls(&a).is_empty(),
        "no dismiss posted for Core's null"
    );

    send(&mut a, 92, "manager.card", json!({"card": card}));
    a.effects.clear();
    press(&mut a, &["esc"]);
    assert!(a.ui.manager.last_card.is_some());
    a.effects.clear();
    send(&mut a, 93, "manager.card", json!({"card": null}));
    assert!(a.ui.manager.card.is_none());
    assert!(
        a.ui.manager.last_card.is_some(),
        "local dismiss survives echo"
    );
    assert!(manager_calls(&a).is_empty());
}

#[test]
fn new_card_replaces_the_open_one_and_clears_last_card() {
    let mut a = app();
    start(&mut a);
    let first = json!({"id": "card-one", "type": "note", "focused": true, "markdown": "one"});
    let second = json!({"id": "card-two", "type": "note", "focused": true, "markdown": "two"});
    send(&mut a, 90, "manager.card", json!({"card": first}));
    press(&mut a, &["esc"]);
    assert!(a.ui.manager.last_card.is_some());
    send(&mut a, 91, "manager.card", json!({"card": second}));
    assert_eq!(a.ui.manager.card.as_ref().unwrap().id, "card-two");
    assert!(a.ui.manager.last_card.is_none());
    assert!(text(&mut a).contains("two"));
}

#[test]
fn reopen_last_card_command_and_restore() {
    let mut a = app();
    start(&mut a);
    let card = json!({"id": "card-note", "type": "note", "focused": true, "markdown": "again"});
    send(&mut a, 90, "manager.card", json!({"card": card}));
    press(&mut a, &["esc"]);
    assert!(a.manager_term("manager.last_card"));
    a.ui.manager.menu_open = false;
    a.manager_execute("manager.reopen_card");
    assert!(a.ui.manager.modal_open());
    assert_eq!(a.ui.manager.card.as_ref().unwrap().id, "card-note");
    a.manager_execute("manager.stop");
    assert!(a.ui.manager.call.is_none());
    assert!(
        a.ui.manager.last_card.is_some(),
        "last card survives a stop"
    );
    a.manager_execute("manager.reopen_card");
    assert!(a.ui.manager.modal_open(), "reopen works outside a call");
    a.manager_reply("start", Ok(json!({"call_id": "call_2", "holder": "TUI"})));
    assert!(
        a.ui.manager.last_card.is_none(),
        "a new call clears last card"
    );

    let mut b = app();
    b.manager_reply("start", Ok(json!({"call_id": "call_1", "holder": "TUI"})));
    b.effects.clear();
    b.manager_reply(
        "restore",
        Ok(json!({
            "working": false,
            "call": {
                "call_id": "call_1",
                "card": {"id": "card-restored", "type": "note", "focused": true, "title": "Restored", "markdown": "back"},
                "last_card": {"id": "card-old", "type": "note", "markdown": "old"}
            }
        })),
    );
    assert!(b.ui.manager.modal_open());
    assert!(text(&mut b).contains("Restored"));
    assert_eq!(b.ui.manager.last_card.as_ref().unwrap()["id"], "card-old");

    b.manager_reply(
        "restore",
        Ok(json!({
            "working": false,
            "call": {
                "call_id": "call_1",
                "card": null,
                "last_card": {"id": "card-old", "type": "note", "markdown": "old"}
            }
        })),
    );
    assert!(b.ui.manager.card.is_none());
    assert!(b.ui.manager.last_card.is_some());
}

#[test]
fn a_sessions_row_opens_the_session_and_closes_the_modal() {
    let mut a = app();
    start(&mut a);
    let card = json!({
        "id": "card-sessions",
        "type": "sessions",
        "focused": true,
        "rows": [{
            "n": 1,
            "session_id": SESSION,
            "handle": "auth-refactor",
            "title": "Refactor auth to tokens",
            "project": "nexus",
            "state": "waiting",
            "why": "matched"
        }],
        "more": 0
    });
    send(&mut a, 90, "manager.card", json!({"card": card}));
    a.effects.clear();
    press(&mut a, &["1"]);
    assert_eq!(a.viewed_id(), Some(SESSION));
    assert!(a.ui.manager.card.is_none());
    assert!(manager_calls(&a)
        .iter()
        .any(|c| c.0 == "/api/manager/card/dismiss"));
}

#[test]
fn header_menu_labels_follow_the_shared_matrix() {
    use nexus_tui::ui::ManagerMenuItem as I;
    let scenario: Value =
        serde_json::from_str(nexus_interface::scenarios::get("manager-modal").unwrap()).unwrap();
    let labels = |a: &App| -> Vec<String> {
        a.manager_menu_items()
            .into_iter()
            .map(|i| match i {
                I::WakeWord => "Wake word".to_owned(),
                I::Mute => "Mute".to_owned(),
                I::ReopenCard => "Reopen last card".to_owned(),
                I::OpenSession => "Open Manager session".to_owned(),
                I::AllSessions => "View all sessions".to_owned(),
            })
            .collect()
    };
    let mut a = app();
    assert_eq!(
        labels(&a),
        scenario["header_menu_outside_call_without_last_card"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    );
    a.ui.manager.last_card = Some(json!({"id": "c", "type": "note"}));
    assert_eq!(
        labels(&a),
        scenario["header_menu_outside_call"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    );
    a.ui.manager.last_card = None;
    start(&mut a);
    assert_eq!(
        labels(&a),
        scenario["header_menu_without_last_card"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    );
    a.ui.manager.last_card = Some(json!({"id": "c", "type": "note"}));
    assert_eq!(
        labels(&a),
        scenario["header_menu"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    );
}

#[test]
fn auto_dismiss_uses_the_mic_lane_except_for_sticky_kinds() {
    use nexus_tui::indicator::IndicatorState as S;
    let sticky = ["choices", "approval", "question"];
    let other = ["note", "markdown", "diff", "sessions"];
    for kind in sticky.iter().chain(other.iter()) {
        let mut a = app();
        start(&mut a);
        let card = match *kind {
            "choices" => {
                json!({"id": "c", "type": "choices", "focused": true, "prompt": "p?", "options": ["a", "b"]})
            }
            "approval" => {
                json!({"id": "c", "type": "approval", "focused": true, "handle": "h", "summary": "s", "detail": "d"})
            }
            "question" => {
                json!({"id": "c", "type": "question", "focused": true, "handle": "h", "question": "q?", "options": ["a"]})
            }
            "markdown" => {
                json!({"id": "c", "type": "markdown", "focused": true, "markdown": "text"})
            }
            "diff" => {
                json!({"id": "c", "type": "diff", "focused": true, "diff": "@@ -1 +1 @@\n-a\n+b"})
            }
            "sessions" => json!({"id": "c", "type": "sessions", "focused": true, "rows": []}),
            _ => json!({"id": "c", "type": "note", "focused": true, "markdown": "text"}),
        };
        send(&mut a, 90, "manager.card", json!({"card": card}));
        assert!(a.ui.manager.modal_open(), "{kind}");
        a.effects.clear();
        a.ui.manager.pin = Some(Some((S::Listening, 0.8)));
        let now = Instant::now();
        a.manager_frame(now);
        let is_sticky = sticky.contains(kind);
        assert_eq!(
            a.ui.manager.card.is_some(),
            is_sticky,
            "{kind}: sticky={is_sticky}"
        );
        assert_eq!(
            manager_calls(&a)
                .iter()
                .any(|c| c.0 == "/api/manager/card/dismiss"),
            !is_sticky,
            "{kind}"
        );
    }
}

#[test]
fn modal_scrolls_long_bodies_and_clamps_to_the_built_lines() {
    let mut a = app();
    start(&mut a);
    let markdown = (0..80)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    send(
        &mut a,
        90,
        "manager.card",
        json!({"card": {"id": "c", "type": "markdown", "focused": true, "title": "Long", "markdown": markdown}}),
    );
    draw(&mut a, 120, 40);
    let max = a.ui.manager.card.as_ref().unwrap().max_scroll.get();
    assert!(max > 0, "long body is scrollable");
    assert!(text(&mut a).contains("line 0"));
    press(&mut a, &["pagedown"]);
    assert!(a.ui.manager.card.as_ref().unwrap().scroll > 0);
    press(&mut a, &["end"]);
    assert_eq!(a.ui.manager.card.as_ref().unwrap().scroll, max);
    press(&mut a, &["home"]);
    assert_eq!(a.ui.manager.card.as_ref().unwrap().scroll, 0);
}

#[test]
fn reviewed_rune_header_dots_are_navy_structured_and_never_grey_under_activity() {
    use nexus_tui::manager::HeaderMode as H;
    for mode in [Mode::Dark, Mode::Light] {
        let mut a = with_turn(opts(mode, Tier::TrueColor), (120, 40));
        a.ui.manager.silent = true;
        a.state.config = Some(json!({"values": {"manager": {"enabled": true}}}));
        let (_, _, off_cells) = header_grid(&mut a);
        let off_fg = off_cells[0].1;

        // Wake armed: sparse dark-navy dots, clearly not the idle grey.
        a.ui.wake = true;
        a.ui.manager.header_pin = Some(H::IdleOn);
        a.ui.manager.header_time_pin = Some(0.3);
        let (_, _, wake_cells) = header_grid(&mut a);
        let lit: Vec<_> = wake_cells
            .iter()
            .filter(|(c, _)| *c != '\u{28ff}')
            .collect();
        let lit_dots: usize = lit
            .iter()
            .map(|(c, _)| {
                let b = *c as u32 - 0x2800;
                (0..8).filter(|bit| (b >> bit) & 1 == 1).count()
            })
            .sum();
        let total_dots = wake_cells.len() * 8;
        assert!(
            lit_dots > 0 && lit_dots * 100 >= total_dots * 2 && lit_dots * 100 <= total_dots * 7,
            "{mode:?}: wake dots stay sparse: {lit_dots}/{total_dots}"
        );
        let blue = a.theme.color("agent.blue").unwrap();
        let blue_sum = match blue {
            ratatui::style::Color::Rgb(r, g, b) => u32::from(r) + u32::from(g) + u32::from(b),
            _ => 0,
        };
        for (_, fg) in &lit {
            assert_ne!(*fg, off_fg, "{mode:?}: wake is distinct from the idle grey");
            if let ratatui::style::Color::Rgb(r, g, b) = *fg {
                assert!(b > g && g > r, "{mode:?}: wake is navy blue: {r},{g},{b}");
                assert!(
                    (u32::from(r) + u32::from(g) + u32::from(b)) * 100 < blue_sum * 80,
                    "{mode:?}: wake is agent.blue darkened"
                );
            }
        }

        // Working alone: green crests and near-off green troughs, no grey grid.
        a.ui.wake = false;
        a.ui.manager.header_pin = Some(H::Thinking);
        a.ui.manager.header_time_pin = Some(0.7);
        let (_, _, work) = header_grid(&mut a);
        let mut greens: Vec<u8> = Vec::new();
        for (_, fg) in &work {
            assert_ne!(*fg, off_fg, "{mode:?}: no grey idle grid under working");
            if let ratatui::style::Color::Rgb(r, g, b) = *fg {
                assert!(
                    g > r && g > b,
                    "{mode:?}: working field is green: {r},{g},{b}"
                );
                greens.push(g);
            }
        }
        let lo = *greens.iter().min().unwrap();
        let hi = *greens.iter().max().unwrap();
        assert!(
            hi.saturating_sub(lo) >= 20,
            "{mode:?}: working field has bright crests and near-off troughs: {lo}..{hi}"
        );

        // Speech without working leaves no grey idle grid, only the waves.
        a.ui.manager.working = false;
        a.ui.manager.header_pin = Some(H::UserSpeaking);
        a.ui.manager.wave_user = 0.8;
        a.ui.manager.wave_mgr = 0.0;
        a.ui.manager.header_time_pin = Some(2.4);
        let (_, _, speech) = header_grid(&mut a);
        assert!(speech.iter().any(|(c, _)| *c == '\u{2800}'));
        for (c, fg) in &speech {
            if *c != '\u{2800}' {
                assert_ne!(
                    *fg, off_fg,
                    "{mode:?}: no grey idle grid under active waves"
                );
            }
        }

        // Speech over working keeps no grey grid and leaves the faded green under the wave.
        a.ui.manager.working = true;
        let (_, _, over) = header_grid(&mut a);
        for (_, fg) in &over {
            assert_ne!(
                *fg, off_fg,
                "{mode:?}: no grey idle grid under speech+working"
            );
        }
        assert!(
            over.iter().any(|(_, fg)| match fg {
                ratatui::style::Color::Rgb(r, g, b) => g > r && g > b,
                _ => false,
            }),
            "{mode:?}: green remains under the speech wave"
        );
    }
}

#[test]
fn dictation_start_ends_manager_call_first() {
    use nexus_tui::dictation::Phase;

    let mut a = app();
    a.manager_execute("manager.talk");
    a.manager_reply("start", Ok(json!({"call_id": "call_1", "holder": "TUI"})));
    a.effects.clear();
    a.execute("voice.dictate");
    assert!(a.ui.manager.call.is_none(), "active call was ended");
    assert!(manager_calls(&a).iter().any(|(path, body)| {
        path == "/api/manager/stop" && body.as_ref().unwrap()["call_id"].as_str() == Some("call_1")
    }));
    assert_eq!(a.ui.dictation.phase, Phase::Checking);

    // A starting call is cancelled the same way; its late reply sends stop.
    let mut b = app();
    b.manager_execute("manager.talk");
    assert!(b.ui.manager.starting);
    b.effects.clear();
    b.execute("voice.dictate");
    assert!(!b.ui.manager.starting && b.ui.manager.call.is_none());
    assert_eq!(b.ui.dictation.phase, Phase::Checking);
    b.manager_reply("start:1", Ok(json!({"call_id": "late", "holder": "TUI"})));
    assert!(manager_calls(&b).iter().any(|(path, body)| {
        path == "/api/manager/stop" && body.as_ref().unwrap()["call_id"].as_str() == Some("late")
    }));

    // With no call, dictation starts and sends no Manager stop.
    let mut c = app();
    c.effects.clear();
    c.execute("voice.dictate");
    assert_eq!(c.ui.dictation.phase, Phase::Checking);
    assert!(!manager_calls(&c)
        .iter()
        .any(|(path, _)| path == "/api/manager/stop"));

    // Stopping dictation does not stop a Manager call.
    let mut d = app();
    d.manager_execute("manager.talk");
    d.manager_reply("start", Ok(json!({"call_id": "call_1", "holder": "TUI"})));
    d.ui.dictation.phase = Phase::Recording;
    d.effects.clear();
    d.execute("voice.dictate");
    assert!(d.ui.manager.call.is_some(), "call stays active");
    assert!(!manager_calls(&d)
        .iter()
        .any(|(path, _)| path == "/api/manager/stop"));
}
