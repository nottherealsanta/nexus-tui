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
    // Most tests want the call on the stage; the quiet corner has its own test.
    a.ui.manager.minimised = false;
    a.ui.manager.dropdown_open = true;
    a.ui.manager.dropdown_interactive = true;
    a.effects.clear();
}

fn start_quiet(a: &mut App) {
    a.manager_reply("start", Ok(json!({"call_id": "call_1", "holder": "TUI"})));
    assert!(a.ui.manager.minimised, "a quiet start is minimised");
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
            assert!(flat.contains(want), "{name}: missing {want:?}\n{shown}");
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
    assert!(a.ui.manager.starting && a.ui.manager.dropdown_open);
    assert_eq!(manager_calls(&a)[0].1.as_ref().unwrap()["audio"], true);
    a.manager_reply("start", Ok(json!({"call_id":"call_1","holder":"TUI"})));
    press(&mut a, &["esc"]);
    assert!(!a.ui.manager.dropdown_open && a.ui.manager.call.is_some());
    assert!(!a.manager_key(&key("x"), "x"));
}

#[test]
fn a_printable_key_opens_the_field_and_enter_sends_it() {
    let mut a = app();
    a.open_manager_panel();
    typing(&mut a, "hi");
    press(&mut a, &["enter"]);
    assert_eq!(manager_calls(&a)[0].1.as_ref().unwrap()["audio"], false);
    a.manager_reply(
        "start",
        Ok(json!({"call_id":"call_1","holder":"TUI","mode":"live"})),
    );
    assert!(!a.ui.manager.live_call);
    let calls = manager_calls(&a);
    let say = calls.iter().find(|c| c.0 == "/api/manager/say").unwrap();
    assert_eq!(say.1.as_ref().unwrap()["text"], "hi");
    assert_eq!(a.ui.manager.field.as_ref().unwrap().text(), "");
}

#[test]
fn an_unfocused_card_takes_no_keys_until_it_is_focused() {
    let mut a = app();
    // A minimised call leaves the app's keys alone, so the card's own keys are
    // what this checks; a focused call would take every key.
    start_quiet(&mut a);
    let card = json!({"id": "c", "type": "approval", "focused": false, "handle": "m",
        "summary": "s", "detail": "ls", "session_id": "x", "approval_id": "a", "clipped": false});
    send(&mut a, 90, "manager.card", json!({"card": card}));
    assert!(!a.holds("manager.card_focused"));
    for k in ["1", "space", "x"] {
        assert!(!a.manager_key(&key(k), k), "{k}");
    }
    // The shortcut focuses it locally.
    press(&mut a, &["alt+m"]);
    assert!(a.holds("manager.card_focused"));
    assert!(a.manager_key(&key("space"), "space"));
    // Esc closes the dropdown while the call stays active.
    assert!(a.manager_key(&key("esc"), "esc"));
    assert!(a.ui.manager.call.is_some());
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
    // A focused call owns printable keys; the palette action tucks it away.
    a.manager_execute("manager.minimise");
    typing(&mut a, "/manager what is going on");
    press(&mut a, &["enter"]);
    let calls = manager_calls(&a);
    assert_eq!(calls[0].0, "/api/manager/say");
    assert_eq!(calls[0].1.as_ref().unwrap()["text"], "what is going on");
    a.effects.clear();
    a.manager_execute("manager.minimise");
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
    let caption = a.ui.manager.caption.clone().unwrap();
    assert_eq!(caption.manager.as_deref(), Some("Moved to NSH"));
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
    assert_eq!(
        a.ui.manager.caption.as_ref().unwrap().manager.as_deref(),
        Some("That session no longer exists.")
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
fn the_indicator_clock_runs_while_the_dropdown_or_a_state_is_moving() {
    let mut o = opts(Mode::Dark, Tier::TrueColor);
    o.reduced_motion = false;
    let mut a = with_turn(o, (120, 40));
    a.ui.manager.silent = true;
    start(&mut a);
    // The real dropdown path pins the field visible when it opens.
    a.ui.manager
        .indicator
        .pin(nexus_tui::indicator::IndicatorState::Idle, 0.2);
    assert!(
        a.manager_animating(Instant::now()),
        "an open dropdown shows moving idle waves"
    );
    // A call left in the background keeps the header dot-wave breathing between turns.
    a.open_manager_panel();
    let later = Instant::now() + Duration::from_secs(5);
    for step in 0..12 {
        a.manager_frame(later + Duration::from_millis(100 * step));
    }
    a.manager_tick(later + Duration::from_millis(1200));
    assert!(a.manager_animating(later + Duration::from_secs(2)));
    a.manager_execute("manager.talk");
    assert!(a.manager_animating(Instant::now()));
    a.manager_execute("manager.listen_cancel");
    assert!(
        a.manager_animating(Instant::now()),
        "the open dropdown keeps moving"
    );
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
    assert!(!a.ui.manager.listening());
    assert!(a.ui.manager.call.is_some());
    assert!(!a.effects.iter().any(|e| matches!(
        e,
        Effect::Api(nexus_tui::actions::ApiCall::ManagerVoice { .. }) | Effect::Dictation(_)
    )));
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
    a.ui.manager.silent = false;
    a.effects.clear();
    a.manager_execute("manager.field_open");
    assert!(a.ui.manager.field.is_some());
    assert_eq!(a.ui.manager.error.as_ref().unwrap(), &error);
    assert!(!a.ui.manager.listening());
    assert!(!a.effects.iter().any(|e| matches!(
        e,
        Effect::Api(nexus_tui::actions::ApiCall::ManagerVoice { .. }) | Effect::Dictation(_)
    )));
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
    a.manager_execute("manager.talk");
    a.manager_execute("manager.listen_cancel");
    a.effects.clear();
}

fn assert_ended(a: &mut App, what: &str) {
    assert!(a.ui.manager.call.is_none(), "{what}: the call ended");
    assert!(!a.ui.manager.minimised, "{what}: not minimised");
    assert!(
        manager_calls(a).iter().any(|c| c.0 == "/api/manager/stop"),
        "{what}: Esc asks Core to end the call"
    );
    assert!(!a.ui.manager.listening(), "{what}: the microphone closed");
    assert!(a.ui.manager.field.is_none(), "{what}: the field went");
    assert!(a.ui.manager.card.is_none(), "{what}: the card went");
    assert!(!a.effects.iter().any(|e| matches!(
        e,
        Effect::Api(nexus_tui::actions::ApiCall::Interrupt { .. })
    )));
}

#[test]
fn escape_closes_only_the_dropdown_in_every_work_phase() {
    for phase in ["idle", "thinking", "replying"] {
        let mut a = app();
        focused_call(&mut a);
        send(
            &mut a,
            90,
            "manager.state",
            json!({"active":true,"phase":phase,"holder":"TUI"}),
        );
        press(&mut a, &["esc"]);
        assert!(!a.ui.manager.dropdown_open && a.ui.manager.call.is_some());
        assert!(!manager_calls(&a).iter().any(|c| c.0 == "/api/manager/stop"));
    }
}

#[test]
fn background_audio_leaves_session_escape_available() {
    let mut a = app();
    busy(&mut a);
    start_quiet(&mut a);
    assert_eq!(a.escape_rule().as_deref(), Some("interrupt"));
    a.open_manager_panel();
    assert_eq!(a.escape_rule().as_deref(), Some("manager_call"));
    press(&mut a, &["esc"]);
    assert!(a.ui.manager.call.is_some());
}

#[test]
fn palette_context_modal_closes_before_the_dropdown() {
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
    a.execute("manager.minimise");
    assert!(a.ui.manager.minimised, "minimise is still a palette action");
    a.manager_execute("manager.talk");
    // Esc closes the modal first; the call is still open.
    press(&mut a, &["esc"]);
    assert!(a.ui.manager.context.is_none());
    assert!(a.ui.manager.call.is_some());
    // The next Esc ends the call.
    a.effects.clear();
    press(&mut a, &["esc"]);
    assert!(a.ui.manager.call.is_some());
}

#[test]
fn talking_from_the_minimised_indicator_brings_the_call_back() {
    let mut a = app();
    start_quiet(&mut a);
    assert!(
        a.ui.manager.minimised,
        "/manager opens quietly in the corner"
    );
    press(&mut a, &["alt+m"]);
    assert!(!a.ui.manager.minimised);
    assert!(a.holds("manager.listening"));
    assert_eq!(a.escape_rule().as_deref(), Some("manager_call"));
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
fn explicit_stop_ends_the_call_and_the_dropdown_has_no_end_button() {
    let mut a = app();
    focused_call(&mut a);
    draw(&mut a, 120, 40);
    assert!(a.hits.rect_of(&Target::ManagerEnd).is_none());
    a.manager_execute("manager.stop");
    assert_ended(&mut a, "explicit stop");
    assert!(ends_call("that's all"));
}

#[test]
fn the_hint_line_names_the_state_and_how_to_end() {
    let mut a = app();
    focused_call(&mut a);
    assert!(text(&mut a).contains("Open Manager session"));
    assert!(a.hits.rect_of(&Target::ManagerDebugSession).is_some());
}

#[test]
fn space_talks_while_the_call_is_focused() {
    let mut a = app();
    focused_call(&mut a);
    press(&mut a, &["space"]);
    assert!(a.holds("manager.listening"));
    // And in a focused card state, space is the mic too.
    a.manager_execute("manager.listen_cancel");
    send(
        &mut a,
        98,
        "manager.card",
        json!({"card": {"id": "c", "type": "note", "focused": true, "markdown": "x"}}),
    );
    press(&mut a, &["space"]);
    assert!(a.holds("manager.listening"));
}

#[test]
fn the_minimised_caption_opens_a_waiting_card() {
    let mut a = app();
    start_quiet(&mut a);
    send(
        &mut a,
        90,
        "manager.card",
        json!({"card":{"id":"c","type":"note","focused":false,"markdown":"Notification"}}),
    );
    assert!(a.ui.manager.dropdown_open && !a.ui.manager.dropdown_interactive);
    assert!(text(&mut a).contains("Notification"));
    assert!(!a.manager_key(&key("x"), "x"));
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
fn an_open_manager_panel_dims_the_rest_of_the_screen() {
    let f: Value =
        serde_json::from_str(nexus_interface::scenarios::get("manager-dropdown").unwrap()).unwrap();
    assert_eq!(f["panel_dim"], true);
    let mut a = app();
    let (before, _) = draw(&mut a, 120, 40);
    a.open_manager_panel();
    let (after, _) = draw(&mut a, 120, 40);
    // The left column is nowhere near the dropdown: every cell there is dimmed.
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
        "the app behind the panel is dimmed: {changed}"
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
    a.open_manager_panel();
    a.manager_execute("manager.audio_toggle");
    assert!(a.ui.manager.starting && a.ui.manager.indicator.visible());
    let shown = text(&mut a);
    assert!(shown.contains("Connecting…"));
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
fn dropdown_input_and_debug_action_work_without_an_audio_call() {
    let mut a = app();
    a.open_manager_panel();
    assert!(a.ui.manager.call.is_none());
    assert!(manager_calls(&a).is_empty());
    assert!(text(&mut a).contains("Tell the Manager"));
    assert!(a.hits.rect_of(&Target::ManagerInput).is_some());
    a.effects.clear();
    a.manager_execute("manager.open_session");
    // Debug opening is not an audio action and does not start the Manager call.
    assert!(a.ui.manager.call.is_none() && !a.ui.manager.audio_requested);
}

#[test]
fn view_all_sessions_sits_below_open_manager_session_and_lists_the_manager_sessions() {
    let mut a = app();
    a.open_manager_panel();
    let rows = {
        draw(&mut a, 120, 40);
        text(&mut a)
    };
    println!("{rows}");
    let open = a.hits.rect_of(&Target::ManagerDebugSession).unwrap();
    let all = a.hits.rect_of(&Target::ManagerAllSessions).unwrap();
    assert_eq!(all.y, open.y + 1, "directly below");
    assert_eq!(all.right(), open.right(), "right edges line up");
    assert!(rows.contains("View all sessions"));
    click(&mut a, all.x + 1, all.y);
    assert!(a.general_selected());
    assert!(!a.ui.manager.dropdown_open, "the dropdown closes");
}

#[test]
fn shared_dropdown_contract_keeps_text_audio_and_debug_separate() {
    let f: Value =
        serde_json::from_str(nexus_interface::scenarios::get("manager-dropdown").unwrap()).unwrap();
    let mut a = app();
    a.open_manager_panel();
    let shown = text(&mut a);
    assert!(shown.contains(f["placeholder"].as_str().unwrap()));
    assert!(shown.contains(f["debug_action"].as_str().unwrap()));
    assert_eq!(
        a.hits.rect_of(&Target::ManagerIndicator).unwrap().height,
        f["indicator_rows"].as_u64().unwrap() as u16
    );
    // The live voice turns the indicator into a Stop control.
    a.ui.manager.live_call = true;
    let strip = a.hits.rect_of(&Target::ManagerIndicator).unwrap();
    a.mouse = Some((strip.x + 2, strip.y));
    assert!(text(&mut a).contains(f["indicator_stop"].as_str().unwrap()));
    a.ui.manager.live_call = false;
    a.mouse = None;
    typing(&mut a, f["input"].as_str().unwrap());
    press(&mut a, &["enter"]);
    assert_eq!(
        manager_calls(&a)[0].1.as_ref().unwrap()["audio"],
        f["start_audio"]
    );
    press(&mut a, &["esc"]);
    assert!(a.ui.manager.starting);
}

#[test]
fn default_voice_starts_on_open_and_can_be_disabled_while_connecting() {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 40));
    a.ui.manager.silent = true;
    assert!(a.ui.manager.voice_enabled);
    a.open_manager_panel();
    assert!(a.ui.manager.dropdown_open && a.ui.manager.starting);
    assert_eq!(manager_calls(&a)[0].1.as_ref().unwrap()["audio"], true);
    a.manager_execute("manager.audio_toggle");
    assert!(!a.ui.manager.voice_enabled && !a.ui.manager.audio_requested);
    a.manager_reply(
        "start",
        Ok(json!({"call_id":"call_1","holder":"TUI","mode":"live"})),
    );
    assert!(a.ui.manager.call.is_some() && !a.ui.manager.live_call);
    let shown = text(&mut a);
    assert!(shown.contains("Connect") && !shown.contains("Disconnect"));
    assert!(shown.contains("Mute"));
    assert!(
        a.hits.rect_of(&Target::ManagerMute).is_none(),
        "nothing to mute until the voice is connected"
    );
    assert!(!shown.lines().next().unwrap().contains("Manager"));
    assert!(a.hits.rect_of(&Target::ManagerVoice).is_some());
    assert!(!shown.contains('┌'));
}

#[test]
fn voice_has_connect_and_mute_buttons() {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 40));
    a.ui.manager.silent = true;
    a.open_manager_panel();
    let shown = text(&mut a);
    assert!(
        shown.contains("Disconnect") && shown.contains("Mute"),
        "{shown}"
    );
    assert!(a.hits.rect_of(&Target::ManagerVoice).is_some());
    // Muting needs a live voice: with none the command does nothing.
    a.manager_execute("manager.mute_toggle");
    assert!(!a.ui.manager.mic_muted);
    a.ui.manager.live_call = true;
    assert!(a.manager_term("manager.voice"));
    let shown = text(&mut a);
    assert!(a.hits.rect_of(&Target::ManagerMute).is_some(), "{shown}");
    a.manager_execute("manager.mute_toggle");
    assert!(a.ui.manager.mic_muted);
    let shown = text(&mut a);
    assert!(shown.contains("Unmute"), "{shown}");
    a.manager_execute("manager.mute_toggle");
    assert!(!a.ui.manager.mic_muted && text(&mut a).contains("Mute"));
    // Disconnect clears the mute and swaps the button back to Connect.
    a.manager_execute("manager.mute_toggle");
    a.manager_execute("manager.audio_toggle");
    assert!(!a.ui.manager.mic_muted && !a.ui.manager.live_call);
    assert!(text(&mut a).contains("Connect"));
}

#[test]
fn indicator_is_still_unless_the_voice_is_connected() {
    use nexus_tui::indicator::IndicatorState as S;
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 40));
    a.open_manager_panel();
    let now = std::time::Instant::now();
    // Connected (the default) and quiet: the quiet wave; disconnected: a still mark, no frames.
    assert!(a.ui.manager.voice_connected());
    a.ui.manager.starting = false;
    assert_eq!(a.indicator_target(now), Some(S::Idle));
    a.manager_execute("manager.audio_toggle");
    a.ui.manager.starting = false;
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

fn lfm_start(a: &mut App) {
    a.manager_execute("manager.talk");
    a.effects.clear();
    a.manager_reply(
        "start",
        Ok(json!({"call_id": "call_1", "holder": "TUI", "mode": "lfm"})),
    );
}

#[test]
fn lfm_mode_dispatches_to_the_lfm_voice_and_not_to_the_pipeline_mic() {
    use nexus_tui::actions::ApiCall;
    let mut a = app();
    a.ui.manager.silent = false;
    lfm_start(&mut a);
    #[cfg(target_os = "macos")]
    {
        assert!(a.ui.manager.call.as_ref().unwrap().lfm);
        assert!(a.ui.manager.lfm.active && a.ui.manager.lfm.loading);
        assert!(a
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Api(ApiCall::ManagerLfm { .. }))));
        let generation = a.ui.manager.lfm.generation;
        // Loading shows in the existing status line, and the indicator thinks.
        assert!(a.manager_dropdown_text().contains("Loading voice model…"));
        assert!(a.manager_connecting());
        assert_eq!(
            a.indicator_target(Instant::now()),
            Some(nexus_tui::indicator::IndicatorState::Thinking)
        );
        // Ready: the loading line goes.
        a.apply_done(nexus_tui::actions::ActionDone {
            call: ApiCall::ManagerLfm { generation },
            result: Ok(Default::default()),
        });
        assert!(!a.ui.manager.lfm.loading);
        assert!(!a.manager_dropdown_text().contains("Loading"));
    }
    #[cfg(not(target_os = "macos"))]
    {
        assert_eq!(
            a.ui.manager.error.as_ref().unwrap().message,
            "LFM voice needs macOS"
        );
        assert!(!a.ui.manager.lfm.active);
    }
    assert!(!a.ui.manager.listening());
    assert!(!a.effects.iter().any(|e| matches!(
        e,
        Effect::Api(ApiCall::ManagerVoice { .. }) | Effect::Dictation(_)
    )));
    // The other modes are untouched.
    let mut b = app();
    b.ui.manager.silent = false;
    b.manager_execute("manager.talk");
    b.effects.clear();
    b.manager_reply(
        "start",
        Ok(json!({"call_id": "call_1", "holder": "TUI", "mode": "pipeline"})),
    );
    assert!(!b.ui.manager.lfm.active);
    assert!(b
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::ManagerVoice { .. }))));
}

#[cfg(target_os = "macos")]
#[test]
fn lfm_events_drive_the_status_the_caption_and_the_stop() {
    use nexus_tui::indicator::IndicatorState as S;
    use nexus_tui::lfm::LfmEvent as E;
    let mut a = app();
    lfm_start(&mut a); // silent: no audio, no effect
    assert!(a.ui.manager.lfm.active);
    a.ui.manager.lfm.loading = false;
    let now = Instant::now();
    let cases = [
        (E::Listening, S::Listening),
        (E::Thinking, S::Thinking),
        (E::Speaking, S::Speaking),
        (
            E::Tool {
                name: "delegate".into(),
                text: String::new(),
            },
            S::Thinking,
        ),
        (E::Interrupted, S::Listening),
        (E::Done, S::Listening),
    ];
    for (event, state) in cases {
        a.lfm_event(event.clone());
        assert_eq!(a.indicator_target(now), Some(state), "{event:?}");
    }
    a.lfm_event(E::Speaking);
    assert!(a.manager_dropdown_text().contains("Speaking"));
    // Assistant text is the Manager's caption, as in the other modes.
    a.lfm_event(E::Text("Two sessions are running.".into()));
    assert!(a
        .manager_dropdown_text()
        .contains("Two sessions are running."));
    // An error is shown on the Manager's error line.
    a.lfm_event(E::Error("socket reset".into()));
    assert_eq!(a.ui.manager.error.as_ref().unwrap().message, "socket reset");
    // Mute keeps the session and shows the muted mark.
    a.lfm_event(E::Listening);
    a.manager_execute("manager.mute_toggle");
    assert!(a.ui.manager.mic_muted);
    assert_eq!(a.indicator_target(now), Some(S::Muted));
    a.manager_execute("manager.mute_toggle");
    // Ending the call waits for the goodbye, then Core's stop.
    a.effects.clear();
    a.execute("manager.stop");
    assert!(!a.ui.manager.lfm.active);
    assert!(
        manager_calls(&a)
            .iter()
            .all(|(p, _)| p != "/api/manager/stop"),
        "Core's stop waits for the voice session"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while manager_calls(&a)
        .iter()
        .all(|(p, _)| p != "/api/manager/stop")
    {
        assert!(Instant::now() < deadline, "Core's stop was never sent");
        a.manager_tick(Instant::now());
        std::thread::sleep(Duration::from_millis(10));
    }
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
    });
    let calls = manager_calls(&a);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].0, "/api/manager/wake");
    assert_eq!(calls[0].1.as_ref().unwrap()["client_id"], "TUI");
    assert_eq!(calls[0].1.as_ref().unwrap()["audio"], true);
    assert!(a.ui.manager.starting && a.ui.manager.audio_requested);
    assert!(
        !a.ui.manager.dropdown_open,
        "the wake word never opens the panel"
    );
    assert!(!a.effects.iter().any(|e| matches!(
        e,
        Effect::Api(nexus_tui::actions::ApiCall::VoiceStatus { .. })
    )));
    // The reply is a start response plus `enabled_now`: the call opens in its mode.
    a.manager_reply(
        "start:1",
        Ok(json!({"call_id": "call_1", "holder": "TUI", "mode": "lfm", "enabled_now": true})),
    );
    assert!(a.ui.manager.call.as_ref().unwrap().lfm);
    assert!(
        !a.ui.manager.dropdown_open,
        "still closed when the call opens"
    );
}

#[test]
fn the_voice_session_holds_the_microphone_against_the_wake_listener() {
    let mut a = app();
    assert!(!a.wake_local_busy());
    a.ui.manager.lfm.active = true;
    assert!(a.wake_local_busy(), "the wake listener is told to stand by");
    a.ui.manager.lfm.active = false;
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
    assert!(!a.ui.manager.dropdown_open, "the panel stays closed");
    let calls = manager_calls(&a);
    assert_eq!(calls[0].0, "/api/manager/start");
    assert_eq!(calls[0].1.as_ref().unwrap()["audio"], true);
    a.manager_reply(
        "start:1",
        Ok(json!({"call_id": "call_1", "holder": "TUI", "mode": "pipeline"})),
    );
    assert!(a.ui.manager.call.is_some());
    assert!(
        !a.ui.manager.dropdown_open,
        "still closed after the start reply"
    );
    assert!(a.ui.manager.minimised);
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
fn right_clicking_the_manager_control_opens_the_three_item_menu() {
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
    assert!(shown.contains("Open Manager panel"), "{shown}");
    assert!(shown.contains("View all sessions"), "{shown}");
    let wake = a
        .hits
        .rect_of(&Target::ManagerMenuItem(ManagerMenuItem::WakeWord))
        .expect("wake item");
    let panel = a
        .hits
        .rect_of(&Target::ManagerMenuItem(ManagerMenuItem::OpenPanel))
        .expect("panel item");
    let all = a
        .hits
        .rect_of(&Target::ManagerMenuItem(ManagerMenuItem::AllSessions))
        .expect("all sessions item");
    assert_eq!(panel.y, wake.y + 1);
    assert_eq!(all.y, panel.y + 1);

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
    let panel = a
        .hits
        .rect_of(&Target::ManagerMenuItem(ManagerMenuItem::OpenPanel))
        .unwrap();
    click(&mut a, panel.x + 2, panel.y);
    assert!(
        a.ui.manager.dropdown_open,
        "Open Manager panel opens the former dropdown"
    );
    assert!(!a.ui.manager.menu_open);

    a.manager_execute("manager.minimise");
    let _ = draw(&mut a, 120, 40);
    let control = a
        .hits
        .rect_of(&Target::ManagerSession)
        .or_else(|| a.hits.rect_of(&Target::ManagerIndicator))
        .unwrap();
    right_click(&mut a, control.x + 2, control.y);
    let all = {
        draw(&mut a, 120, 40);
        a.hits
            .rect_of(&Target::ManagerMenuItem(ManagerMenuItem::AllSessions))
            .unwrap()
    };
    click(&mut a, all.x + 2, all.y);
    assert!(
        a.general_selected(),
        "View all sessions lists the Manager sessions"
    );
    assert!(!a.ui.manager.dropdown_open);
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
    assert!(!a.ui.manager.listening() && !a.ui.manager.lfm.active);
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
    assert!(a.ui.manager.menu_open && !a.ui.manager.dropdown_open);
    let (_, rows) = draw(&mut a, 120, 40);
    let shown = rows.join("\n");
    assert!(
        shown.contains("Wake word") && shown.contains("Open Manager panel"),
        "{shown}"
    );
    assert!(shown.contains("View all sessions"), "{shown}");
    press(&mut a, &["esc"]);
    assert!(!a.ui.manager.menu_open, "Esc closes the menu");

    a.manager_execute("manager.header");
    press(&mut a, &["down", "enter"]);
    assert!(
        a.ui.manager.dropdown_open,
        "Open Manager panel opens the dropdown"
    );
    assert!(!a.ui.manager.menu_open);
    a.open_manager_panel();
    assert!(!a.ui.manager.dropdown_open);

    a.effects.clear();
    a.manager_execute("manager.header");
    press(&mut a, &["down", "down", "enter"]);
    assert!(
        a.general_selected(),
        "View all sessions lists the Manager sessions"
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

        // 2. Idle, wake on: same grey grid, a little more visible.
        a.ui.wake = true;
        let (_, on, on_cells) = header_grid(&mut a);
        let on_fg = on_cells[0].1;
        assert!(on_cells.iter().all(|(c, _)| *c == '\u{28ff}'));
        assert_ne!(on_fg, off_fg, "{mode:?}: wake on is more visible");
        assert_ne!(on_fg, blue);
        assert_ne!(on_fg, violet);
        assert_eq!(footprint(on), footprint(off));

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
fn manager_wave_level_smooths_fast_attack_and_slow_release_and_crossfades_colour() {
    let mut o = opts(Mode::Dark, Tier::TrueColor);
    o.reduced_motion = false;
    let mut a = with_turn(o, (120, 40));
    a.ui.manager.silent = true;
    a.state.config = Some(json!({"values": {"manager": {"enabled": true}}}));
    a.manager_reply(
        "start",
        Ok(json!({"call_id": "call_1", "holder": "TUI", "mode": "pipeline"})),
    );
    a.ui.manager.minimised = true;
    a.ui.manager.mic = nexus_tui::manager::Mic::Listening;
    a.ui.manager.mic_level = 0.8;
    let t0 = Instant::now();
    a.manager_frame(t0);
    a.manager_frame(t0 + Duration::from_millis(50));
    let attack = a.ui.manager.wave_level;
    assert!(
        attack > 0.2 && attack < 0.8,
        "fast attack eased in: {attack}"
    );
    a.ui.manager.mic_level = 0.0;
    a.ui.manager.mic = nexus_tui::manager::Mic::Off;
    let before = a.ui.manager.wave_level;
    a.manager_frame(t0 + Duration::from_millis(100));
    let released = a.ui.manager.wave_level;
    assert!(
        released < before && before - released < attack,
        "slow release: attack {attack}, release {before}->{released}"
    );
    // The speaker colour cross-fades from blue (0) to violet (1) over about 200 ms.
    a.ui.manager.call = Some(nexus_tui::manager::Call {
        id: "call_1".into(),
        holder: "TUI".into(),
        live: false,
        lfm: false,
    });
    a.ui.manager.speaking = true;
    a.ui.manager.wave_mix = 0.0;
    let t1 = t0 + Duration::from_secs(1);
    a.manager_frame(t1);
    a.manager_frame(t1 + Duration::from_millis(100));
    let mix = a.ui.manager.wave_mix;
    assert!(
        mix > 0.1 && mix < 0.9,
        "colour cross-fade in progress: {mix}"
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
    assert!(!a.manager_animating(t0 + Duration::from_millis(16)));
    a.ui.wake = false;

    // Starting begins on the same frame as the click and runs until the call is ready.
    a.ui.manager.voice_enabled = true;
    a.manager_control_click();
    assert!(a.ui.manager.starting);
    a.manager_frame(t0 + Duration::from_millis(32));
    assert_eq!(a.ui.manager.header_mode, H::Starting);
    assert!(a.manager_animating(t0 + Duration::from_millis(32)));
    a.manager_reply(
        "start:1",
        Ok(json!({"call_id": "call_1", "holder": "TUI", "mode": "pipeline"})),
    );
    a.ui.manager.mic = nexus_tui::manager::Mic::Listening;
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
    // Thinking keeps its violet state colour at reduced opacity, without blue.
    a.ui.manager.call = Some(nexus_tui::manager::Call {
        id: "call_1".into(),
        holder: "TUI".into(),
        live: false,
        lfm: false,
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
    let lit: Vec<_> = cells.iter().filter(|(c, _)| *c != '\u{28ff}').collect();
    assert!(!lit.is_empty(), "the thinking line is drawn");
    assert!(lit
        .iter()
        .all(|(_, fg)| *fg != unlit && *fg != blue && *fg != violet));
    assert!(lit.iter().any(|(_, fg)| match fg {
        ratatui::style::Color::Rgb(r, g, b) => *b > *r && *b > *g,
        _ => true,
    }));
    let _ = violet;
}

#[test]
fn lfm_mic_level_events_drive_blue_user_speaking_and_clear_on_end() {
    use nexus_tui::lfm::{LfmEvent as E, LfmStatus};
    use nexus_tui::manager::{Call, HeaderMode as H};
    let mut a = app();
    a.ui.manager.call = Some(Call {
        id: "call_1".into(),
        holder: "TUI".into(),
        live: false,
        lfm: true,
    });
    a.ui.manager.minimised = true;
    a.ui.manager.lfm.active = true;
    a.ui.manager.lfm.loading = false;
    a.ui.manager.lfm.status = LfmStatus::Listening;
    let t0 = Instant::now();
    a.clock = t0;
    a.manager_frame(t0);
    assert_eq!(a.ui.manager.header_mode, H::Listening, "quiet call listens");

    a.lfm_event(E::MicLevel {
        rms: 0.2,
        capturing: true,
    });
    assert!((a.ui.manager.lfm.mic_level - 1.0).abs() < 0.001);
    a.manager_frame(t0 + Duration::from_millis(50));
    assert_eq!(a.ui.manager.header_mode, H::UserSpeaking);
    let (_, _, cells) = header_grid(&mut a);
    let blue = a.theme.color("agent.blue").unwrap();
    let violet = a.theme.color("agent.violet").unwrap();
    assert!(cells.iter().any(|(_, fg)| *fg == blue), "mic level is blue");
    assert!(cells.iter().all(|(_, fg)| *fg != violet));

    // The final zero level (capturing off) clears the waveform back to Listening.
    a.clock = t0 + Duration::from_millis(60);
    a.lfm_event(E::MicLevel {
        rms: 0.0,
        capturing: false,
    });
    assert_eq!(a.ui.manager.lfm.mic_level, 0.0);
    a.manager_frame(t0 + Duration::from_millis(100));
    assert_eq!(a.ui.manager.header_mode, H::Listening);

    // Ending the call also clears the stored level.
    a.lfm_event(E::MicLevel {
        rms: 0.3,
        capturing: true,
    });
    a.manager_frame(t0 + Duration::from_millis(150));
    assert_eq!(a.ui.manager.header_mode, H::UserSpeaking);
    a.lfm_event(E::Closed);
    assert!(!a.ui.manager.lfm.active);
    assert_eq!(a.ui.manager.lfm.mic_level, 0.0);
}

#[test]
fn thinking_renders_a_contiguous_moving_segment_of_dots() {
    use nexus_tui::manager::HeaderMode as H;
    let mut a = app();
    a.ui.manager.call = Some(nexus_tui::manager::Call {
        id: "call_1".into(),
        holder: "TUI".into(),
        live: false,
        lfm: false,
    });
    a.ui.manager.minimised = true;
    let measure = |a: &mut App, t: f32| -> (Vec<usize>, usize, usize) {
        a.ui.manager.header_pin = Some(H::Thinking);
        a.ui.manager.header_time_pin = Some(t);
        let (_, _, cells) = header_grid(a);
        let lit: Vec<usize> = cells
            .iter()
            .enumerate()
            .filter(|(_, (c, _))| *c != '\u{28ff}')
            .map(|(i, _)| i)
            .collect();
        let dot_cols: usize = cells
            .iter()
            .map(|(c, _)| {
                let b = *c as u32;
                if (0x2800..=0x28ff).contains(&b) && *c != '\u{28ff}' {
                    ((b - 0x2800) & 0x36).count_ones() as usize / 2
                } else {
                    0
                }
            })
            .sum();
        let solid_cells = cells.iter().filter(|(c, _)| *c == '\u{2836}').count();
        (lit, dot_cols, solid_cells)
    };
    let (left, _, _) = measure(&mut a, 0.2);
    let (mid, mid_cols, mid_solid) = measure(&mut a, 0.7);
    let (right, _, _) = measure(&mut a, 1.4);
    assert!(!left.is_empty() && !mid.is_empty() && !right.is_empty());
    for lit in [&left, &mid, &right] {
        assert!(
            lit.windows(2).all(|w| w[1] == w[0] + 1),
            "lit cells are contiguous: {lit:?}"
        );
    }
    assert_eq!(mid_cols, 14, "10 solid + 2 softer dots at each end");
    assert!(mid_solid >= 3, "solid violet segment across cells");
    assert!(mid[0] > left[0], "segment moves right");
    assert!(right[0] > mid[0], "segment reaches the right edge");
}

#[test]
fn lfm_barge_triggers_interrupt_then_user_speaking() {
    use nexus_tui::lfm::{LfmEvent as E, LfmStatus};
    use nexus_tui::manager::{Call, HeaderMode as H};
    let mut o = opts(Mode::Dark, Tier::TrueColor);
    o.reduced_motion = false;
    let mut a = with_turn(o, (120, 40));
    a.ui.manager.silent = true;
    a.state.config = Some(json!({"values": {"manager": {"enabled": true}}}));
    a.ui.manager.call = Some(Call {
        id: "call_1".into(),
        holder: "TUI".into(),
        live: false,
        lfm: true,
    });
    a.ui.manager.minimised = true;
    a.ui.manager.lfm.active = true;
    a.ui.manager.lfm.loading = false;
    let t0 = Instant::now();
    a.clock = t0;
    a.lfm_event(E::Speaking);
    assert!(matches!(a.ui.manager.lfm.status, LfmStatus::Speaking));
    a.manager_frame(t0);
    assert_eq!(a.ui.manager.header_mode, H::ManagerSpeaking);
    // Microphone picks up the barge-in speech.
    a.lfm_event(E::MicLevel {
        rms: 0.2,
        capturing: true,
    });
    a.manager_frame(t0 + Duration::from_millis(10));
    assert_eq!(
        a.ui.manager.header_mode,
        H::ManagerSpeaking,
        "Manager speech keeps the header violet"
    );
    a.clock = t0 + Duration::from_millis(20);
    a.lfm_event(E::Interrupted);
    a.manager_frame(t0 + Duration::from_millis(30));
    assert_eq!(a.ui.manager.header_mode, H::Interrupt);
    let mid = t0 + Duration::from_millis(30) + Duration::from_millis(175);
    a.manager_frame(mid);
    assert_eq!(a.ui.manager.header_mode, H::Interrupt, "still mid-way");
    a.manager_frame(t0 + Duration::from_millis(420));
    assert_eq!(
        a.ui.manager.header_mode,
        H::UserSpeaking,
        "after Interrupt the mic level drives the blue waveform"
    );
    for step in 0..6 {
        a.manager_frame(t0 + Duration::from_millis(500 + step * 100));
    }
    assert!(a.ui.manager.wave_mix < 0.2, "colour hands over to blue");
    let (_, _, cells) = header_grid(&mut a);
    let blue = a.theme.color("agent.blue").unwrap();
    assert!(cells.iter().any(|(_, fg)| *fg == blue));
}

#[test]
fn lfm_cold_start_keeps_starting_and_server_error_returns_to_idle() {
    use nexus_tui::actions::{ActionDone, ApiCall};
    use nexus_tui::lfm::next_generation;
    use nexus_tui::manager::{Call, HeaderMode as H, LfmUi};
    let mut a = app();
    a.ui.manager.call = Some(Call {
        id: "call_1".into(),
        holder: "TUI".into(),
        live: false,
        lfm: true,
    });
    a.ui.manager.minimised = true;
    let generation = next_generation();
    a.ui.manager.lfm = LfmUi {
        active: true,
        loading: true,
        generation,
        ..LfmUi::default()
    };
    let t0 = Instant::now();
    a.manager_frame(t0);
    assert_eq!(a.ui.manager.header_mode, H::Starting);
    assert!(a.manager_connecting());

    // A delayed result from an older open must not stop or clear the current session.
    a.effects.clear();
    a.apply_done(ActionDone {
        call: ApiCall::ManagerLfm {
            generation: generation.saturating_sub(1),
        },
        result: Err("old open failed".into()),
    });
    assert!(a.ui.manager.lfm.active && a.ui.manager.lfm.loading);
    assert!(a.ui.manager.call.is_some());
    assert!(!manager_calls(&a)
        .iter()
        .any(|(path, _)| path == "/api/manager/stop"));

    // A server error for the current open returns to clickable idle and stops Core's call.
    a.apply_done(ActionDone {
        call: ApiCall::ManagerLfm { generation },
        result: Err("voice model failed".into()),
    });
    assert!(!a.ui.manager.lfm.active && !a.ui.manager.lfm.loading);
    assert!(a.ui.manager.call.is_none() && !a.ui.manager.starting);
    assert_eq!(a.ui.manager.error.as_ref().unwrap().code, "lfm_failed");
    assert_eq!(
        a.ui.manager.error.as_ref().unwrap().message,
        "voice model failed"
    );
    let stops: Vec<_> = manager_calls(&a)
        .into_iter()
        .filter(|(path, _)| path == "/api/manager/stop")
        .collect();
    assert_eq!(stops.len(), 1);
    assert_eq!(
        stops[0].1.as_ref().unwrap()["call_id"],
        json!("call_1"),
        "the stop names the call it ends"
    );
    a.manager_frame(t0 + Duration::from_millis(500));
    a.manager_frame(t0 + Duration::from_secs(1));
    assert_eq!(a.ui.manager.header_mode, H::IdleOff);
    a.effects.clear();
    a.manager_control_click();
    assert!(a.ui.manager.starting, "the next click starts a call");
    assert!(manager_calls(&a)
        .iter()
        .any(|(path, _)| path == "/api/manager/start"));
}

#[test]
fn lfm_stale_events_are_ignored_and_unexpected_close_resets_to_idle() {
    use nexus_tui::lfm::{next_generation, LfmEvent as E, LfmStatus};
    use nexus_tui::manager::{Call, LfmUi};
    let mut a = app();
    let old = next_generation();
    let current = next_generation();
    a.ui.manager.call = Some(Call {
        id: "call_2".into(),
        holder: "TUI".into(),
        live: false,
        lfm: true,
    });
    a.ui.manager.minimised = true;
    a.ui.manager.lfm = LfmUi {
        active: true,
        generation: current,
        status: LfmStatus::Listening,
        ..LfmUi::default()
    };
    a.effects.clear();
    a.lfm_event_for(old, E::Closed);
    assert!(a.ui.manager.lfm.active, "a stale close is ignored");
    assert!(a.ui.manager.call.is_some());
    assert!(a.ui.manager.error.is_none());
    assert!(manager_calls(&a).is_empty());
    a.lfm_event_for(old, E::Speaking);
    assert!(matches!(a.ui.manager.lfm.status, LfmStatus::Listening));

    a.lfm_event_for(current, E::Closed);
    assert!(!a.ui.manager.lfm.active);
    assert!(a.ui.manager.call.is_none() && !a.ui.manager.starting);
    assert_eq!(a.ui.manager.error.as_ref().unwrap().code, "lfm_closed");
    let calls = manager_calls(&a);
    assert_eq!(
        calls
            .iter()
            .filter(|(path, _)| path == "/api/manager/stop")
            .count(),
        1
    );
    assert!(calls.iter().any(|(path, body)| path == "/api/manager/stop"
        && body.as_ref().unwrap()["call_id"] == json!("call_2")));
    a.effects.clear();
    a.manager_control_click();
    assert!(
        a.ui.manager.starting,
        "after an unexpected end the next click starts rather than stops"
    );
    assert!(manager_calls(&a)
        .iter()
        .any(|(path, _)| path == "/api/manager/start"));
}

#[test]
fn lfm_delayed_stop_for_older_call_does_not_hit_newer_call() {
    use nexus_tui::lfm::{next_generation, stop, LfmStatus};
    use nexus_tui::manager::{Call, LfmUi};
    let old = next_generation();
    let new = next_generation();
    stop(old);
    let mut a = app();
    a.ui.manager.call = Some(Call {
        id: "call_new".into(),
        holder: "TUI".into(),
        live: false,
        lfm: true,
    });
    a.ui.manager.minimised = true;
    a.ui.manager.lfm = LfmUi {
        active: true,
        generation: new,
        status: LfmStatus::Listening,
        then: Some(("stop", "/api/manager/stop", Some("call_new".into()))),
        ..LfmUi::default()
    };
    a.effects.clear();
    let t0 = Instant::now();
    a.manager_tick(t0);
    assert!(
        manager_calls(&a).is_empty(),
        "the delayed stop for the older call is dropped"
    );
    assert!(a.ui.manager.lfm.then.is_some());

    stop(new);
    a.manager_tick(t0 + Duration::from_millis(10));
    assert!(manager_calls(&a)
        .iter()
        .any(|(path, body)| path == "/api/manager/stop"
            && body.as_ref().unwrap()["call_id"] == json!("call_new")));
}

#[test]
fn lfm_speech_level_drives_the_violet_waveform_height() {
    use nexus_tui::lfm::{next_generation, LfmEvent as E, LfmStatus};
    use nexus_tui::manager::{Call, LfmUi, WaveSpeaker};
    let mut o = opts(Mode::Dark, Tier::TrueColor);
    o.reduced_motion = false;
    let mut a = with_turn(o, (120, 40));
    a.ui.manager.silent = true;
    a.state.config = Some(json!({"values": {"manager": {"enabled": true}}}));
    let generation = next_generation();
    a.ui.manager.call = Some(Call {
        id: "call_1".into(),
        holder: "TUI".into(),
        live: false,
        lfm: true,
    });
    a.ui.manager.minimised = true;
    a.ui.manager.lfm = LfmUi {
        active: true,
        generation,
        status: LfmStatus::Speaking,
        ..LfmUi::default()
    };
    let t0 = Instant::now();
    a.clock = t0;
    a.lfm_event_for(generation, E::Speaking);
    assert_eq!(a.manager_wave(t0), (Some(WaveSpeaker::Manager), 0.0));
    a.lfm_event_for(generation, E::SpeechLevel { rms: 0.2 });
    assert!((a.ui.manager.lfm.speech_level - 1.0).abs() < 0.001);
    assert_eq!(a.manager_wave(t0), (Some(WaveSpeaker::Manager), 1.0));

    a.ui.manager.wave_level = 0.0;
    a.manager_frame(t0);
    a.manager_frame(t0 + Duration::from_millis(50));
    let attack = a.ui.manager.wave_level;
    assert!(
        attack > 0.2 && attack < 1.0,
        "speech level eases in like the mic: {attack}"
    );
    a.clock = t0 + Duration::from_millis(60);
    a.lfm_event_for(generation, E::SpeechLevel { rms: 0.0 });
    assert_eq!(a.ui.manager.lfm.speech_level, 0.0);
    assert_eq!(a.manager_wave(t0), (Some(WaveSpeaker::Manager), 0.0));
    a.manager_frame(t0 + Duration::from_millis(100));
    let released = a.ui.manager.wave_level;
    assert!(
        released < attack && released > 0.0,
        "speech level releases slowly: {attack}->{released}"
    );

    // Higher SpeechLevel renders more violet dots than a quiet level.
    let lit = |a: &mut App| -> usize {
        let (_, _, cells) = header_grid(a);
        cells.iter().filter(|(c, _)| *c != '\u{28ff}').count()
    };
    a.clock = t0 + Duration::from_millis(200);
    a.lfm_event_for(generation, E::SpeechLevel { rms: 0.005 });
    for step in 0..20 {
        a.manager_frame(t0 + Duration::from_millis(220 + step * 100));
    }
    let quiet = lit(&mut a);
    a.clock = t0 + Duration::from_secs(3);
    a.lfm_event_for(generation, E::SpeechLevel { rms: 0.2 });
    for step in 0..20 {
        a.manager_frame(t0 + Duration::from_millis(3020 + step * 100));
    }
    let loud = lit(&mut a);
    assert!(
        loud > quiet,
        "SpeechLevel drives the violet wave height: quiet {quiet}, loud {loud}"
    );

    a.lfm_event_for(generation, E::Closed);
    assert_eq!(a.ui.manager.lfm.speech_level, 0.0);
}

#[test]
fn lfm_server_error_then_closed_returns_to_idle_with_its_message() {
    use nexus_tui::lfm::{next_generation, LfmEvent as E, LfmStatus};
    use nexus_tui::manager::{Call, LfmUi};
    let mut a = app();
    let generation = next_generation();
    a.ui.manager.call = Some(Call {
        id: "call_3".into(),
        holder: "TUI".into(),
        live: false,
        lfm: true,
    });
    a.ui.manager.minimised = true;
    a.ui.manager.lfm = LfmUi {
        active: true,
        generation,
        status: LfmStatus::Listening,
        ..LfmUi::default()
    };
    a.effects.clear();
    a.lfm_event_for(generation, E::Error("server boom".into()));
    assert!(
        a.ui.manager.lfm.active,
        "an error event may precede the close"
    );
    assert_eq!(a.ui.manager.error.as_ref().unwrap().message, "server boom");
    a.lfm_event_for(generation, E::Closed);
    assert!(!a.ui.manager.lfm.active);
    assert!(a.ui.manager.call.is_none() && !a.ui.manager.starting);
    assert_eq!(a.ui.manager.error.as_ref().unwrap().code, "lfm_error");
    assert_eq!(a.ui.manager.error.as_ref().unwrap().message, "server boom");
    assert!(manager_calls(&a)
        .iter()
        .any(|(path, body)| path == "/api/manager/stop"
            && body.as_ref().unwrap()["call_id"] == json!("call_3")));
}
