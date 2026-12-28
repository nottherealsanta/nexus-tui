mod common;

use common::*;
use crossterm::event::{KeyModifiers, MouseEvent, MouseEventKind};
use nexus_tui::actions::{ActionDone, ApiCall, Done};
use nexus_tui::app::{App, Effect};
use nexus_tui::state::ConnectionState;
use nexus_tui::sync::SyncMsg;
use nexus_tui::theme::{Mode, Tier};

fn scenario() -> serde_json::Value {
    serde_json::from_str(nexus_interface::scenarios::get("first-prompt").unwrap()).unwrap()
}

fn sending() -> (App, ApiCall) {
    let s = scenario();
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (170, 50));
    a.ui.project = a.current_project();
    a.run_command("session.new");
    a.ui.draft.agent = Some(s["agent"].as_str().unwrap().into());
    a.ui.draft.model = Some(s["model"].as_str().unwrap().into());
    a.effects.clear();
    a.composer().set_text(s["text"].as_str().unwrap());
    press(&mut a, &["enter"]);
    let call = a
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::Api(c @ ApiCall::NewAndPrompt { .. }) => Some(c.clone()),
            _ => None,
        })
        .unwrap();
    (a, call)
}

fn created(a: &mut App, call: ApiCall) -> ApiCall {
    let mut session = a.state.model.sessions[SESSION].clone();
    session.id = "ses_instant".into();
    session.agent = "orchestrate".into();
    session.model = Some("codex/gpt-5".into());
    a.apply_done(ActionDone {
        call,
        result: Ok(Done {
            open: Some(session.id.clone()),
            session: Some(session),
            ..Done::default()
        }),
    });
    a.effects
        .iter()
        .find_map(|e| match e {
            Effect::Api(c @ ApiCall::Prompt { .. }) => Some(c.clone()),
            _ => None,
        })
        .unwrap()
}

#[test]
fn first_prompt_is_visible_before_any_network_reply_and_keeps_its_header() {
    let (mut a, call) = sending();
    let s = scenario();
    assert!(
        a.messages().is_empty(),
        "pending sends are not model context"
    );
    assert!(a.composer_ref().is_empty());
    for stage in ["creating", "created"] {
        let (buf, lines) = draw(&mut a, 170, 50);
        let text = lines.join("\n");
        assert!(text.contains("sending…"), "{stage}: {text}");
        for fact in s["expect"].as_array().unwrap() {
            assert!(text.contains(fact.as_str().unwrap()), "{stage}: {text}");
        }
        for fact in s["absent"].as_array().unwrap() {
            assert!(!text.contains(fact.as_str().unwrap()), "{stage}: {text}");
        }
        assert_eq!(a.current_agent(), "orchestrate");
        if let Ok(dir) = std::env::var("NEXUS_FIRST_PROMPT_SHOTS") {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                format!("{dir}/tui-{stage}.svg"),
                nexus_tui::svg::to_svg(&buf, "#ededed", "#0b0b0b"),
            )
            .unwrap();
        }
        if stage == "creating" {
            created(&mut a, call.clone());
        }
    }
    let pending = a.pending_first_prompt().unwrap().text.clone();
    a.state.model.selected.as_mut().unwrap().messages.push(
        serde_json::from_value(serde_json::json!({
            "id": "msg_first", "session_id": "ses_instant", "seq": 1, "role": "user",
            "parts": [{"type": "text", "text": pending}], "created": 1
        }))
        .unwrap(),
    );
    a.apply_sync(SyncMsg::Connection(ConnectionState::Live));
    assert!(
        a.pending_first_prompt().is_some(),
        "do not flash an empty header while history loads"
    );
    a.state.model.selected.as_mut().unwrap().starting = Some(serde_json::json!({}));
    a.apply_sync(SyncMsg::Connection(ConnectionState::Live));
    assert!(a.pending_first_prompt().is_none());
    assert!(a.ui.first_prompts.is_empty());
    assert_eq!(a.ui.draft, Default::default());
    assert_eq!(a.messages().len(), 1);
}

#[test]
fn creation_failure_restores_the_draft_and_allows_retry() {
    let (mut a, call) = sending();
    a.apply_done(ActionDone {
        call,
        result: Err("MCP startup failed".into()),
    });
    assert!(a.pending_first_prompt().is_none());
    assert_eq!(
        a.composer_ref().text(),
        scenario()["text"].as_str().unwrap()
    );
    assert_eq!(a.ui.draft.agent.as_deref(), Some("orchestrate"));
    a.effects.clear();
    press(&mut a, &["enter"]);
    assert!(a.pending_first_prompt().is_some());
}

#[test]
fn prompt_failure_after_creation_restores_into_the_created_session() {
    let (mut a, call) = sending();
    let prompt = created(&mut a, call);
    a.apply_done(ActionDone {
        call: prompt,
        result: Err("send failed".into()),
    });
    assert_eq!(a.viewed_id(), Some("ses_instant"));
    assert!(a.pending_first_prompt().is_none());
    assert_eq!(
        a.composer_ref().text(),
        scenario()["text"].as_str().unwrap()
    );
}

#[test]
fn repeated_enter_during_creation_does_not_create_another_session() {
    let (mut a, _) = sending();
    a.effects.clear();
    a.composer().set_text("another message");
    press(&mut a, &["enter"]);
    assert_eq!(a.composer_ref().text(), "another message");
    assert!(!a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::NewAndPrompt { .. }))));
}

#[test]
fn pending_first_prompt_remains_visible_at_narrow_sizes() {
    for (width, height) in [(80, 24), (120, 36), (170, 50)] {
        let (mut a, _) = sending();
        let (_, lines) = draw(&mut a, width, height);
        let text = lines.join("\n");
        assert!(!text.contains("You"), "{width}x{height}: {text}");
        assert!(
            text.contains("Make the first message instant"),
            "{width}x{height}: {text}"
        );
    }
}

/// Confirm the first message in the viewed session, as the history reply does.
fn confirmed(a: &mut App, call: ApiCall) {
    created(a, call);
    let pending = a.pending_first_prompt().unwrap().text.clone();
    a.state.model.selected.as_mut().unwrap().messages.push(
        serde_json::from_value(serde_json::json!({
            "id": "msg_first", "session_id": "ses_instant", "seq": 1, "role": "user",
            "parts": [{"type": "text", "text": pending}], "created": 1
        }))
        .unwrap(),
    );
    a.state.model.selected.as_mut().unwrap().starting = Some(serde_json::json!({}));
    a.apply_sync(SyncMsg::Connection(ConnectionState::Live));
}

/// The timeline columns of one rendered row, so chrome beside it is ignored.
fn timeline_row(lines: &[String], a: &App, y: usize) -> String {
    lines[y]
        .chars()
        .skip(a.regions.timeline.x as usize)
        .take(a.regions.timeline.width as usize)
        .collect()
}

#[test]
fn the_first_message_lands_below_one_row_of_gap() {
    let (mut a, call) = sending();
    confirmed(&mut a, call);
    let (_, lines) = draw(&mut a, 120, 36);
    let first =
        a.ui.timeline_blocks
            .iter()
            .find(|b| b.kind == nexus_tui::timeline::BlockKind::Turn)
            .expect("the first turn block")
            .start;
    let anchor = first.saturating_sub(nexus_tui::app::ANCHOR_GAP);
    assert!(a.ui.scroll.follow, "follow keeps the anchor live");
    assert_eq!(
        a.ui.timeline_total.saturating_sub(a.ui.timeline_height),
        anchor,
        "following means the anchored row is the top"
    );
    assert_eq!(a.timeline_top(), anchor);
    let top = a.regions.timeline.y as usize;
    assert!(
        timeline_row(&lines, &a, top).trim().is_empty(),
        "the gap row above the band is blank: {:?}",
        timeline_row(&lines, &a, top)
    );
    let row = lines
        .iter()
        .position(|l| l.contains("Make the first message instant"))
        .expect("the first message is on screen");
    // Gap row, then the band's one-row pad, then the text.
    assert_eq!(row, top + 2, "the message sits just under the gap");
    let text = lines.join("\n");
    assert!(
        !text.contains("System prompt"),
        "context header is above:\n{text}"
    );

    // A short reply keeps the message at the anchor: the spacer still fills the viewport.
    a.state.model.selected.as_mut().unwrap().messages.push(
        serde_json::from_value(serde_json::json!({
            "id": "msg_reply", "session_id": "ses_instant", "seq": 2, "role": "assistant",
            "parts": [{"type": "text", "text": "A short reply.\n"}], "created": 2
        }))
        .unwrap(),
    );
    a.timeline_revision
        .set(a.timeline_revision.get().wrapping_add(1));
    let (_, short) = draw(&mut a, 120, 36);
    assert!(a.ui.scroll.follow);
    assert_eq!(a.timeline_top(), anchor);
    assert!(short
        .iter()
        .any(|l| l.contains("Make the first message instant")));

    // Once the reply is taller than the viewport, follow returns to the tail.
    a.state.model.selected.as_mut().unwrap().messages.push(
        serde_json::from_value(serde_json::json!({
            "id": "msg_long", "session_id": "ses_instant", "seq": 3, "role": "assistant",
            "parts": [{"type": "text", "text": "Reply\n\n".repeat(100)}], "created": 3
        }))
        .unwrap(),
    );
    a.timeline_revision
        .set(a.timeline_revision.get().wrapping_add(1));
    let (_, _) = draw(&mut a, 120, 36);
    assert!(a.ui.scroll.follow);
    assert!(
        a.timeline_top() > anchor,
        "the tail follows once the reply fills the viewport"
    );

    // Scrolling up reaches the context header above the message.
    a.scroll_timeline(-(a.ui.timeline_total as isize));
    let (_, up) = draw(&mut a, 120, 36);
    assert!(!a.ui.scroll.follow);
    assert!(up.iter().any(|l| l.contains("System prompt")));
}

#[test]
fn the_first_message_scroll_eases_in() {
    let (mut a, call) = sending();
    a.theme.opts.reduced_motion = false;
    let start = a.clock;
    confirmed(&mut a, call);
    assert!(a.ui.anchor_scroll.is_some(), "the scroll is animated");
    let (_, first_lines) = draw(&mut a, 120, 36);
    let first =
        a.ui.timeline_blocks
            .iter()
            .find(|b| b.kind == nexus_tui::timeline::BlockKind::Turn)
            .expect("the first turn block")
            .start;
    let anchor = first.saturating_sub(nexus_tui::app::ANCHOR_GAP);
    let top = a.regions.timeline.y as usize;
    let text_row = |lines: &[String]| {
        lines
            .iter()
            .position(|l| l.contains("Make the first message instant"))
            .expect("the first message is on screen")
    };
    // At t=0 the view still shows the old top; the target is the follow bottom.
    assert_eq!(a.timeline_top(), anchor);
    assert_eq!(text_row(&first_lines), top + first + 1);

    a.clock = start + nexus_tui::app::ANCHOR_SCROLL / 2;
    let (_, mid_lines) = draw(&mut a, 120, 36);
    let mid = text_row(&mid_lines);
    assert!(
        mid > top + 2 && mid < top + first + 1,
        "the scroll is between the old top and the anchor: row {mid}"
    );

    a.clock = start + nexus_tui::app::ANCHOR_SCROLL;
    let (_, end_lines) = draw(&mut a, 120, 36);
    assert_eq!(text_row(&end_lines), top + 2, "the animation lands");
    a.tick(a.clock);
    assert!(a.ui.anchor_scroll.is_none(), "a finished scroll stops");
}

#[test]
fn opening_an_old_session_still_follows_the_tail() {
    let (mut a, call) = sending();
    confirmed(&mut a, call);
    // A session opened later (its first prompt was not sent from this view).
    a.ui.prompt_anchors.remove("ses_instant");
    draw(&mut a, 120, 36);
    let width = a.regions.timeline.width.saturating_sub(2) as usize;
    let content = a.timeline_for(width).lines.len();
    assert_eq!(
        a.ui.timeline_total, content,
        "no trailing spacer for an opened session"
    );
    assert_eq!(a.ui.scroll.top, 0, "a short session shows from the top");
}

fn first_turn_start(a: &App) -> usize {
    a.ui.timeline_blocks
        .iter()
        .find(|b| b.kind == nexus_tui::timeline::BlockKind::Turn)
        .expect("the first turn block")
        .start
}

fn push_reply(a: &mut App, id: &str, seq: i64, text: String) {
    a.state.model.selected.as_mut().unwrap().messages.push(
        serde_json::from_value(serde_json::json!({
            "id": id, "session_id": SESSION, "seq": seq, "role": "assistant",
            "parts": [{"type": "text", "text": text}], "created": seq
        }))
        .unwrap(),
    );
    a.timeline_revision
        .set(a.timeline_revision.get().wrapping_add(1));
}

#[test]
fn first_prompt_anchor_survives_switching_sessions() {
    let (mut a, call) = sending();
    confirmed(&mut a, call);
    draw(&mut a, 120, 36);
    let anchor = first_turn_start(&a).saturating_sub(nexus_tui::app::ANCHOR_GAP);
    let total = a.ui.timeline_total;
    assert!(a.ui.scroll.follow);
    assert_eq!(a.timeline_top(), anchor);

    a.open_session(SESSION);
    draw(&mut a, 120, 36);
    assert!(
        a.ui.prompt_anchors.contains_key("ses_instant"),
        "the anchor stays with its session"
    );

    a.open_session("ses_instant");
    let (_, lines) = draw(&mut a, 120, 36);
    assert!(a.ui.scroll.follow, "the anchor is still following");
    assert_eq!(a.timeline_top(), anchor, "the anchored row is restored");
    assert_eq!(
        a.ui.timeline_total, total,
        "the spacer is restored from this session's layout"
    );
    assert!(lines
        .iter()
        .any(|l| l.contains("Make the first message instant")));

    let session = a.viewed_id().unwrap().to_owned();
    push_reply(&mut a, "msg_long_switch", 9, "Reply\n\n".repeat(100));
    draw(&mut a, 120, 36);
    assert!(
        !a.ui.prompt_anchors.contains_key(&session),
        "a long reply releases the anchor"
    );

    a.open_session(SESSION);
    draw(&mut a, 120, 36);
    a.open_session(&session);
    draw(&mut a, 120, 36);
    let width = a.regions.timeline.width.saturating_sub(2) as usize;
    let content = a.timeline_for(width).lines.len();
    assert_eq!(
        a.ui.timeline_total, content,
        "a released anchor adds no spacer when returning"
    );
}

#[test]
fn a_later_send_at_the_bottom_anchors_its_message() {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    draw(&mut a, 120, 36);
    assert!(a.ui.scroll.follow);
    let ordinal = a.messages().iter().filter(|m| m.role == "user").count();
    a.effects.clear();
    a.composer().set_text("a later prompt");
    press(&mut a, &["enter"]);
    let anchor =
        a.ui.prompt_anchors
            .get(SESSION)
            .expect("the send is anchored")
            .clone();
    assert_eq!(anchor.user_ordinal, ordinal);

    // Core confirms the send: the optimistic row becomes the model's message.
    a.ui.pending_messages.get_mut(SESSION).unwrap().clear();
    a.ui.pending_turns.clear();
    a.state.model.selected.as_mut().unwrap().messages.push(
        serde_json::from_value(serde_json::json!({
            "id": "msg_later", "session_id": SESSION, "seq": 9, "role": "user",
            "parts": [{"type": "text", "text": "a later prompt"}], "created": 9
        }))
        .unwrap(),
    );
    a.timeline_revision
        .set(a.timeline_revision.get().wrapping_add(1));
    let (_, rows) = draw(&mut a, 120, 36);
    let width = a.regions.timeline.width.saturating_sub(2) as usize;
    let timeline = a.timeline_for(width);
    let row = timeline
        .user_rows
        .iter()
        .find(|(id, _)| id == "msg_later")
        .expect("the confirmed message is on the timeline")
        .1;
    let expected = row.saturating_sub(nexus_tui::app::ANCHOR_GAP);
    assert_eq!(a.timeline_top(), expected);
    assert!(a.ui.scroll.follow);
    assert!(
        a.ui.timeline_total > timeline.lines.len(),
        "the anchor still holds with the confirmed row"
    );
    assert!(rows.iter().any(|l| l.contains("a later prompt")));

    push_reply(&mut a, "msg_later_long", 10, "Reply\n\n".repeat(100));
    draw(&mut a, 120, 36);
    assert!(
        a.timeline_top() > expected,
        "a long reply returns to the tail"
    );
    assert!(
        !a.ui.prompt_anchors.contains_key(SESSION),
        "the anchor is released once the reply fills the viewport"
    );
}

#[test]
fn an_anchored_message_returns_to_its_row_after_scrolling_and_a_short_reply() {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    a.theme.opts.reduced_motion = false;
    push_reply(&mut a, "msg_history", 19, "History\n\n".repeat(100));
    draw(&mut a, 120, 36);
    assert!(a.ui.scroll.follow);
    assert!(
        a.ui.timeline_total > a.ui.timeline_height,
        "the earlier history makes the timeline scrollable"
    );

    let ordinal = a.messages().iter().filter(|m| m.role == "user").count();
    a.effects.clear();
    a.composer().set_text("the anchored return prompt");
    press(&mut a, &["enter"]);
    let anchor =
        a.ui.prompt_anchors
            .get(SESSION)
            .expect("the send is anchored")
            .clone();
    assert_eq!(anchor.user_ordinal, ordinal);

    // Core confirms the send: the optimistic row becomes the model's message.
    a.ui.pending_messages.get_mut(SESSION).unwrap().clear();
    a.ui.pending_turns.clear();
    a.state.model.selected.as_mut().unwrap().messages.push(
        serde_json::from_value(serde_json::json!({
            "id": "msg_anchored_return", "session_id": SESSION, "seq": 20, "role": "user",
            "parts": [{"type": "text", "text": "the anchored return prompt"}], "created": 20
        }))
        .unwrap(),
    );
    a.timeline_revision
        .set(a.timeline_revision.get().wrapping_add(1));
    let start = a.clock;
    draw(&mut a, 120, 36);
    a.clock = start + nexus_tui::app::ANCHOR_SCROLL;
    a.tick(a.clock);
    assert!(
        a.ui.anchor_scroll.is_none(),
        "the anchor scroll has finished"
    );

    let message_row = |lines: &[String]| {
        lines
            .iter()
            .position(|l| l.contains("the anchored return prompt"))
    };
    let (_, lines) = draw(&mut a, 120, 36);
    let recorded = message_row(&lines).expect("the sent message is on screen");
    assert!(a.ui.scroll.follow);
    assert_eq!(
        recorded,
        a.regions.timeline.y as usize + 2,
        "the sent message is anchored at the top"
    );
    let anchored_top = a.timeline_top();

    let area = a.regions.timeline;
    let (wheel_x, wheel_y) = (area.x + area.width / 2, area.y + area.height / 2);
    let wheel = |a: &mut App, kind| {
        a.handle_mouse(MouseEvent {
            kind,
            column: wheel_x,
            row: wheel_y,
            modifiers: KeyModifiers::NONE,
        });
    };

    // Scroll up with real input, then back past the end with the wheel.
    wheel(&mut a, MouseEventKind::ScrollUp);
    let (_, up) = draw(&mut a, 120, 36);
    assert!(!a.ui.scroll.follow, "the wheel detaches from the end");
    assert!(a.timeline_top() < anchored_top, "the view moved up");
    assert_ne!(message_row(&up), Some(recorded), "the message moved");
    for _ in 0..4 {
        wheel(&mut a, MouseEventKind::ScrollDown);
    }
    let (_, back) = draw(&mut a, 120, 36);
    assert!(a.ui.scroll.follow, "scrolling past the end follows again");
    assert_eq!(a.timeline_top(), anchored_top);
    assert_eq!(
        message_row(&back),
        Some(recorded),
        "the anchored message is at the recorded row after the wheel"
    );

    // The same round trip through PageUp and PageDown.
    press(&mut a, &["pageup"]);
    let (_, paged_up) = draw(&mut a, 120, 36);
    assert!(!a.ui.scroll.follow, "PageUp detaches from the end");
    assert!(a.timeline_top() < anchored_top, "the view moved up");
    assert_ne!(message_row(&paged_up), Some(recorded), "the message moved");
    press(&mut a, &["pagedown", "pagedown"]);
    let (_, paged_back) = draw(&mut a, 120, 36);
    assert!(a.ui.scroll.follow, "PageDown past the end follows again");
    assert_eq!(a.timeline_top(), anchored_top);
    assert_eq!(
        message_row(&paged_back),
        Some(recorded),
        "the anchored message is at the recorded row after PageDown"
    );

    // A short reply streaming in while scrolled up keeps the reader in place;
    // returning to the end restores the same anchored row.
    wheel(&mut a, MouseEventKind::ScrollUp);
    let (_, scrolled_up) = draw(&mut a, 120, 36);
    assert!(!a.ui.scroll.follow);
    assert_ne!(
        message_row(&scrolled_up),
        Some(recorded),
        "the message moved"
    );
    let scrolled_top = a.timeline_top();
    push_reply(&mut a, "msg_short_reply", 21, "A short reply.\n".into());
    let (_, streamed) = draw(&mut a, 120, 36);
    assert!(
        !a.ui.scroll.follow,
        "a short reply does not yank a scrolled-up reader"
    );
    assert_eq!(
        a.timeline_top(),
        scrolled_top,
        "the viewport stays put while the reply streams"
    );
    assert_ne!(
        message_row(&streamed),
        Some(recorded),
        "the message is still moved while scrolled up"
    );
    for _ in 0..4 {
        wheel(&mut a, MouseEventKind::ScrollDown);
    }
    let (_, returned) = draw(&mut a, 120, 36);
    assert!(a.ui.scroll.follow);
    assert_eq!(a.timeline_top(), anchored_top);
    assert_eq!(
        message_row(&returned),
        Some(recorded),
        "the anchored message returns to the recorded row after a short reply"
    );
    assert!(
        returned.iter().any(|l| l.contains("A short reply.")),
        "the short reply is on screen below the anchored message"
    );
    assert!(a.ui.prompt_anchors.contains_key(SESSION));
}

#[test]
fn a_later_send_while_scrolled_up_does_not_anchor() {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    push_reply(&mut a, "msg_tall", 9, "Reply\n\n".repeat(100));
    draw(&mut a, 120, 36);
    assert!(a.ui.scroll.follow);
    a.scroll_timeline(-10);
    let top = a.ui.scroll.top;
    assert!(!a.ui.scroll.follow);
    assert!(!a.timeline_near_bottom());

    a.composer().set_text("detached prompt");
    a.effects.clear();
    press(&mut a, &["enter"]);
    assert!(
        !a.ui.prompt_anchors.contains_key(SESSION),
        "a detached reader is not yanked to a new message"
    );
    let (_, rows) = draw(&mut a, 120, 36);
    assert!(!a.ui.scroll.follow);
    assert_eq!(a.ui.scroll.top, top, "the viewport stays where it was");
    assert!(
        !rows.iter().any(|l| l.contains("detached prompt")),
        "the optimistic row is below the detached viewport"
    );
}

#[test]
fn setting_off_disables_first_and_later_anchors() {
    let (mut a, call) = sending();
    a.set_anchor_prompt(false);
    confirmed(&mut a, call);
    draw(&mut a, 120, 36);
    assert!(!a.ui.prompt_anchors.contains_key("ses_instant"));
    let width = a.regions.timeline.width.saturating_sub(2) as usize;
    let content = a.timeline_for(width).lines.len();
    assert_eq!(
        a.ui.timeline_total, content,
        "no spacer, and no anchor animation"
    );
    assert!(a.ui.anchor_scroll.is_none());

    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    a.set_anchor_prompt(false);
    draw(&mut a, 120, 36);
    a.composer().set_text("no anchor please");
    a.effects.clear();
    press(&mut a, &["enter"]);
    assert!(!a.ui.prompt_anchors.contains_key(SESSION));
    draw(&mut a, 120, 36);
    let width = a.regions.timeline.width.saturating_sub(2) as usize;
    let content = a.timeline_for(width).lines.len();
    assert_eq!(
        a.ui.timeline_total, content,
        "no spacer for a later send with the setting off"
    );
}
