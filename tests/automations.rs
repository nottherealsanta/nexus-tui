//! The Automations list, its details and actions, and the session list's automation-run filter (plan 56).

mod common;
use common::*;

use nexus_tui::actions::ApiCall;
use nexus_tui::app::Effect;
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::{Confirmed, OverlayKind};
use serde_json::json;

fn project_id(app: &nexus_tui::app::App) -> String {
    app.state.model.sessions[SESSION].project_id.clone()
}

fn with_automations() -> nexus_tui::app::App {
    let mut app = empty(opts(Mode::Dark, Tier::TrueColor), (140, 44));
    app.open_session(SESSION);
    app.run_command("automations.open");
    let project = project_id(&app);
    app.ui.automations = Some(vec![
        json!({
            "id": format!("{project}:triage"), "name": "triage", "scope": "project", "project_id": project,
            "path": "/work/demo/.nexus/automations/triage.md", "description": "Triage new tickets",
            "schedule": "every 30m", "agent": "build", "model": null, "run_in": "checkout", "enabled": true,
            "condition": {"kind": "mcp", "summary": "tickets/search: $.issues[*]", "mcp": "tickets/search"},
            "repeat": "new", "batch": "one", "limits": {"steps": 200, "minutes": 30, "tokens": 0},
            "paused": false, "next_due": null, "error": null, "running": false, "active": true,
            "last": {"id": "fir_1", "status": "started", "reason": null, "started": 100.0, "finished": 101.0,
                     "sessions": ["ses_run"], "trigger": "schedule"}
        }),
        json!({
            "id": format!("{project}:broken"), "name": "broken", "scope": "project", "project_id": project,
            "path": "/work/demo/.nexus/automations/broken.md", "error": "missing frontmatter (--- ... ---)",
            "paused": false, "next_due": null, "running": false, "last": null
        }),
    ]);
    app.effects.clear();
    app
}

fn api_calls(app: &nexus_tui::app::App) -> Vec<ApiCall> {
    app.effects
        .iter()
        .filter_map(|e| match e {
            Effect::Api(call) => Some(call.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn list_shows_schedule_last_result_and_errors() {
    let mut app = with_automations();
    let (_, rows) = draw(&mut app, 140, 44);
    let text = rows.join("\n");
    assert!(text.contains("Automations · This project"), "{text}");
    assert!(text.contains("triage"));
    assert!(text.contains("every 30m"));
    assert!(text.contains("last started"));
    assert!(text.contains("missing frontmatter"));
    assert!(text.contains("a all projects · esc close"), "{text}");
    assert!(!text.contains("e edit"));
}

#[test]
fn details_show_condition_results_and_the_model_check() {
    let mut app = with_automations();
    let id = format!("{}:triage", project_id(&app));
    app.ui.automation_details.insert(
        id,
        json!({"firings": [
            {"id": "fir_2", "status": "started", "reason": null, "started": 200.0, "trigger": "manual",
             "sessions": ["ses_run"],
             "data": {"matched": 3, "new": 1, "matches": [{"key": "PROJ-1"}],
                      "check": {"model": "copilot/luna", "input": "Is a ticket assigned?", "answer": "{\"pass\": true}"}}},
            {"id": "fir_1", "status": "skipped", "reason": "nothing new since the last run", "started": 100.0,
             "trigger": "schedule", "sessions": [], "data": {"matched": 2, "new": 0}}
        ]}),
    );
    press(&mut app, &["enter"]);
    let (_, rows) = draw(&mut app, 140, 44);
    let text = rows.join("\n");
    assert!(text.contains("Condition: tickets/search"), "{text}");
    assert!(text.contains("3 matched · 1 new: PROJ-1"), "{text}");
    assert!(text.contains("2 matched · 0 new"), "{text}");
    assert!(text.contains("(run now)"), "{text}");
    assert!(
        text.contains("Last plain-words check by copilot/luna:"),
        "{text}"
    );
    assert!(text.contains("Is a ticket assigned?"), "{text}");
    assert!(text.contains("e edit · d delete · esc close"), "{text}");
}

#[test]
fn space_pauses_r_runs_and_d_asks_before_deleting() {
    let mut app = with_automations();
    let id = format!("{}:triage", project_id(&app));
    press(&mut app, &["space"]);
    press(&mut app, &["r"]);
    let calls = api_calls(&app);
    assert!(calls.iter().any(|c| matches!(c, ApiCall::AutomationAction { id: i, action } if *i == id && action == "pause")));
    assert!(calls.iter().any(
        |c| matches!(c, ApiCall::AutomationAction { id: i, action } if *i == id && action == "run")
    ));
    app.effects.clear();
    press(&mut app, &["d"]);
    assert!(matches!(
        app.ui.dialog.as_ref().map(|d| &d.action),
        Some(Confirmed::DeleteAutomation { id: i }) if *i == id
    ));
    assert!(
        api_calls(&app).is_empty(),
        "nothing is deleted before the answer"
    );
    assert_eq!(
        app.ui.dialog.as_ref().unwrap().button,
        0,
        "Cancel is the default selection"
    );
    press(&mut app, &["right", "enter"]);
    assert!(api_calls(&app)
        .iter()
        .any(|c| matches!(c, ApiCall::AutomationAction { id: i, action } if *i == id && action == "delete")));
    assert!(matches!(
        app.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::Automations { .. })
    ));
}

#[test]
fn a_broken_file_is_not_paused_or_run() {
    let mut app = with_automations();
    press(&mut app, &["down", "space", "r"]);
    assert!(api_calls(&app)
        .iter()
        .all(|c| !matches!(c, ApiCall::AutomationAction { .. })));
}

#[test]
fn a_switches_to_all_projects() {
    let mut app = with_automations();
    press(&mut app, &["a"]);
    assert!(api_calls(&app)
        .iter()
        .any(|c| matches!(c, ApiCall::Automations { project: None })));
    let (_, rows) = draw(&mut app, 140, 44);
    assert!(rows.join("\n").contains("Automations · All projects"));
}

#[test]
fn finished_automation_runs_leave_the_session_list_until_shown() {
    let mut app = empty(opts(Mode::Dark, Tier::TrueColor), (140, 44));
    let mut run = app.state.model.sessions[SESSION].clone();
    run.id = "ses_run".into();
    run.title = "Automation run".into();
    run.launched_by = "automation".into();
    app.state.model.sessions.insert(run.id.clone(), run);
    let listed = |app: &nexus_tui::app::App| app.side_entries().iter().any(|e| e.id == "ses_run");
    assert!(!listed(&app));
    app.run_command("sessions.automation_filter");
    assert!(listed(&app));
    app.run_command("sessions.automation_filter");
    assert!(!listed(&app));
}

fn notified(app: &mut nexus_tui::app::App, id: u64, session: Option<&str>) {
    use nexus_tui::api::Frame;
    use nexus_tui::sync::SyncMsg;
    let value = json!({"id": id, "type": "automation.notified", "session_id": null,
        "cursor": format!("log_c915bfc9b6d826c4:{id}"), "data": {
        "id": "prj:triage", "name": "triage", "firing_id": "fir_1", "session": session, "source": "agent",
        "level": "warning", "title": "triage", "message": "Two tickets need you.", "created": 1.0
    }});
    if let Ok(Frame::Event(event)) = Frame::from_value("automation.notified", None, &value) {
        app.apply_sync(SyncMsg::Event(event));
    } else {
        panic!("not an event");
    }
}

#[test]
fn an_automation_notification_is_a_notice_that_opens_its_run() {
    use nexus_tui::app::Sound;
    let mut app = empty(opts(Mode::Dark, Tier::TrueColor), (140, 44));
    app.ui.sound = true;
    app.effects.clear();
    notified(&mut app, 900, Some(SESSION));
    let notice = &app.ui.alerts.history[0];
    assert_eq!(notice.text, "triage\nTwo tickets need you.");
    assert_eq!(notice.session.as_deref(), Some(SESSION));
    assert!(app.effects.contains(&Effect::Notify(
        "Nexus: triage: Two tickets need you.".into()
    )));
    assert!(app.effects.contains(&Effect::Sound(Sound::Input)));
    // Enter on the notice's detail goes to the run.
    let id = notice.id;
    app.open_alert_detail(id, None);
    press(&mut app, &["enter"]);
    assert_eq!(app.viewed_id(), Some(SESSION));
    // While the run is in view, no terminal notification; the notice is still kept.
    app.effects.clear();
    notified(&mut app, 901, Some(SESSION));
    assert!(!app.effects.iter().any(|e| matches!(e, Effect::Notify(_))));
    // The repeat refreshes the one entry and counts it.
    assert_eq!(app.ui.alerts.history.len(), 1);
    assert_eq!(app.ui.alerts.history[0].count, 2);
}

#[test]
fn a_general_agents_routine_only_leaves_a_notice() {
    let mut app = empty(opts(Mode::Dark, Tier::TrueColor), (140, 44));
    app.ui.sound = true;
    let mut run = app.state.model.sessions[SESSION].clone();
    run.id = "ses_routine".into();
    run.extra.insert("kind".into(), json!("manager"));
    app.state.model.sessions.insert(run.id.clone(), run);
    app.effects.clear();
    notified(&mut app, 900, Some("ses_routine"));
    assert_eq!(app.ui.alerts.history.len(), 1);
    assert!(!app
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Notify(_) | Effect::Sound(_))));
}
