//! The Scheduled group at the top of the session sidebar.

mod common;
use common::*;

use nexus_tui::actions::ApiCall;
use nexus_tui::api::Frame;
use nexus_tui::app::{App, Effect};
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::{Confirmed, OverlayKind, Target};
use serde_json::json;

fn app() -> App {
    with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36))
}

fn record(
    app: &App,
    id: &str,
    text: &str,
    deliver_at: &str,
    project: Option<&str>,
) -> serde_json::Value {
    let project = project
        .map(str::to_owned)
        .or_else(|| app.current_project())
        .unwrap();
    json!({
        "id": id, "project": project, "project_name": "Nexus", "agent": "build",
        "model": null, "text": text, "deliver_at": deliver_at, "state": "pending",
        "dismissed": false, "error": null
    })
}

fn updated(app: &mut App, id: i64, record: serde_json::Value) {
    let generation = app.state.model.generation.clone().unwrap();
    let value = json!({
        "id": id, "type": "scheduled_send.updated", "session_id": null,
        "cursor": format!("{generation}:{id}"), "time": 1793113317.0,
        "data": {"scheduled_send": record},
    });
    let Frame::Event(event) = Frame::from_value("scheduled_send.updated", None, &value).unwrap()
    else {
        panic!("expected a global event")
    };
    app.apply_sync(nexus_tui::sync::SyncMsg::Event(event));
}

fn calls(app: &App) -> Vec<ApiCall> {
    app.effects
        .iter()
        .filter_map(|e| match e {
            Effect::Api(c) => Some(c.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn the_group_lists_this_projects_pending_sends_and_follows_events() {
    let mut app = app();
    let (_, rows) = draw(&mut app, 120, 36);
    assert!(!rows.join("\n").contains("Scheduled ("));
    let a = record(&app, "ss_a", "Ship it\nmore", "2030-01-15T09:00:00Z", None);
    let b = record(&app, "ss_b", "Second", "2030-01-15T10:00:00Z", None);
    let other = record(
        &app,
        "ss_o",
        "Elsewhere",
        "2030-01-15T11:00:00Z",
        Some("prj_other"),
    );
    for (i, r) in [a, b, other].into_iter().enumerate() {
        updated(&mut app, i as i64 + 1000, r);
    }
    let (_, rows) = draw(&mut app, 120, 36);
    let text = rows.join("\n");
    assert!(text.contains("Scheduled (2)"), "{text}");
    assert!(text.contains("◷ 2030-01-15") && !text.contains("Elsewhere"));

    let mut sent = record(&app, "ss_a", "Ship it", "2030-01-15T09:00:00Z", None);
    sent["state"] = json!("sent");
    updated(&mut app, 4000, sent);
    let (_, rows) = draw(&mut app, 120, 36);
    assert!(rows.join("\n").contains("Scheduled (1)"));
}

#[test]
fn click_opens_the_view_and_the_row_menu_sends_now_or_asks_before_cancelling() {
    let mut app = app();
    let r = record(&app, "ss_a", "Ship it", "2030-01-15T09:00:00Z", None);
    updated(&mut app, 1000, r);
    draw(&mut app, 120, 36);
    let rect = app.hits.rect_of(&Target::SidebarScheduled(0)).expect("row");

    right_click(&mut app, rect.x + 2, rect.y);
    draw(&mut app, 120, 36);
    let (_, rows) = draw(&mut app, 120, 36);
    let text = rows.join("\n");
    assert!(
        text.contains("Send now") && text.contains("Cancel"),
        "{text}"
    );
    app.effects.clear();
    press(&mut app, &["enter"]);
    assert_eq!(
        calls(&app),
        vec![ApiCall::SendScheduledNow { id: "ss_a".into() }]
    );

    draw(&mut app, 120, 36);
    right_click(&mut app, rect.x + 2, rect.y);
    assert!(app.ui.overlay.is_some(), "menu reopens");
    draw(&mut app, 120, 36);
    press(&mut app, &["down", "enter"]);
    assert!(app.ui.overlay.is_none(), "menu closed");
    let dialog = app.ui.dialog.as_ref().expect("asks first");
    assert!(matches!(
        dialog.action,
        Confirmed::CancelScheduledSend { .. }
    ));

    app.ui.dialog = None;
    draw(&mut app, 120, 36);
    click(&mut app, rect.x + 2, rect.y);
    assert!(matches!(
        app.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::Scheduled { .. })
    ));
}
