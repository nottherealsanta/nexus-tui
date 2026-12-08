mod common;
use common::*;
use nexus_tui::theme::{Mode, Tier};

#[test]
fn manager_diagnostic_marker_fits_one_cell_before_the_message() {
    let mut a = with_turn(opts(Mode::Light, Tier::TrueColor), (120, 36));
    let event = serde_json::json!({"id": 300, "type": "permission.replied", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:300", "data": {"id": "p1", "origin": "manager", "outcome": "allowed"}});
    let nexus_tui::api::Frame::Event(e) =
        nexus_tui::api::Frame::from_value("permission.replied", None, &event).unwrap()
    else {
        panic!("event")
    };
    a.state.model.selected.as_mut().unwrap().scratch.push(e);
    let (buffer, lines) = draw(&mut a, 120, 36);
    let (y, line) = lines
        .iter()
        .enumerate()
        .find(|(_, line)| line.contains("approved via Manager"))
        .expect("diagnostic row");
    println!("{line}");
    let x = line.chars().position(|c| c == '⚠').expect("warning glyph") as u16;
    assert_eq!(buffer[(x, y as u16)].symbol(), "⚠");
    assert_eq!(Some(buffer[(x, y as u16)].fg), a.theme.fg("status.info").fg);
    assert_eq!(buffer[(x + 1, y as u16)].symbol(), " ");
    assert_eq!(buffer[(x + 2, y as u16)].symbol(), "a");
}
