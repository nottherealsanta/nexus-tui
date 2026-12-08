mod common;
use common::*;
use nexus_tui::theme::{Mode, Tier};

fn error_event(id: u64) -> nexus_tui::api::Event {
    let event = serde_json::json!({"id": id, "type": "session.error", "session_id": SESSION,
        "cursor": format!("log_c915bfc9b6d826c4:{id}"),
        "data": {"kind": "interrupted", "message": "interrupted by the user"}});
    let nexus_tui::api::Frame::Event(e) =
        nexus_tui::api::Frame::from_value("session.error", None, &event).unwrap()
    else {
        panic!("event")
    };
    e
}

#[test]
fn live_interrupt_shows_in_timeline_only() {
    let mut a = with_turn(opts(Mode::Light, Tier::TrueColor), (120, 36));
    a.state
        .model
        .selected
        .as_mut()
        .unwrap()
        .scratch
        .push(error_event(301));
    let (buffer, lines) = draw(&mut a, 120, 36);
    let hits: Vec<_> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.to_lowercase().contains("interrupted"))
        .collect();
    assert_eq!(hits.len(), 1, "{hits:?}");
    let (y, line) = hits[0];
    assert!(line.contains("Interrupted by the user"), "{line}");
    let x = line.chars().position(|c| c == '⚠').expect("warning glyph") as u16;
    assert_eq!(
        Some(buffer[(x, y as u16)].fg),
        a.theme.fg("status.warning").fg
    );
    assert!(
        !line.contains("/continue") || !line.contains("Interrupted"),
        "{line}"
    );
    assert!(y < 25, "in the timeline, not the strip above the composer");
}

#[test]
fn reload_shows_the_interrupt_in_the_timeline() {
    let mut a = with_turn(opts(Mode::Light, Tier::TrueColor), (120, 36));
    let view = a.state.model.selected.as_mut().unwrap();
    view.scratch.clear();
    view.turns.push(
        serde_json::from_value(serde_json::json!({"id": "trn_1", "status": "interrupted",
            "start_seq": 0, "error": {"kind": "interrupted", "message": "interrupted by the user"}}))
        .unwrap(),
    );
    let (_, lines) = draw(&mut a, 120, 36);
    let hits: Vec<_> = lines
        .iter()
        .filter(|l| l.contains("Interrupted by the user"))
        .collect();
    assert_eq!(hits.len(), 1, "{lines:#?}");
    assert!(hits[0].contains('⚠'));
    assert!(
        lines.iter().all(|l| !l.contains("! Interrupted")),
        "no strip"
    );
}
