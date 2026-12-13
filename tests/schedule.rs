//! The `/schedule` modal: opening it, its form, the pending list and its keys.

mod common;
use common::*;

use nexus_tui::actions::ApiCall;
use nexus_tui::api::Frame;
use nexus_tui::app::Effect;
use nexus_tui::sync::SyncMsg;
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::{Confirmed, OverlayKind, ScheduleFocus, SchedulePreset, ScheduleUi, Target};
use serde_json::json;

fn project_id(app: &nexus_tui::app::App) -> String {
    app.state.model.sessions[SESSION].project_id.clone()
}

#[allow(dead_code)]
fn schedule(app: &nexus_tui::app::App) -> &ScheduleUi {
    match app.ui.overlay.as_ref().map(|o| &o.kind) {
        Some(OverlayKind::Schedule(schedule)) => schedule,
        other => panic!("expected the schedule modal, got {other:?}"),
    }
}

fn schedule_mut(app: &mut nexus_tui::app::App) -> &mut ScheduleUi {
    match app.ui.overlay.as_mut().map(|o| &mut o.kind) {
        Some(OverlayKind::Schedule(schedule)) => schedule,
        other => panic!("expected the schedule modal, got {other:?}"),
    }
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

fn open(app: &mut nexus_tui::app::App) {
    app.run_command("schedule.open");
}

fn global_event(
    app: &nexus_tui::app::App,
    id: i64,
    data: serde_json::Value,
) -> nexus_tui::api::Event {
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

fn record(id: &str, text: &str, deliver_at: &str) -> serde_json::Value {
    json!({
        "id": id,
        "project": project_id_of(),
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
        "error": null
    })
}

/// A stable project id for the synchronous JSON helper.
fn project_id_of() -> String {
    "prj_1a17de160d3c070dfda".into()
}

#[test]
fn slash_schedule_opens_the_modal_and_reads_the_pending_list() {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    typing(&mut app, "/schedule");
    press(&mut app, &["enter"]);
    let schedule = schedule(&app);
    assert_eq!(schedule.project, project_id(&app));
    assert!(matches!(schedule.focus, ScheduleFocus::Project));
    assert!(api_calls(&app).contains(&ApiCall::ScheduledSends));
    let (_, rows) = draw(&mut app, 120, 36);
    let text = rows.join("\n");
    assert!(text.contains("Schedule a message"), "{text}");
    assert!(text.contains("SCHEDULED"), "{text}");
    assert!(text.contains("In 1 hour"), "{text}");
}

#[test]
fn the_palette_command_opens_it_too() {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    app.execute("schedule.open");
    assert!(matches!(
        app.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::Schedule(_))
    ));
}

#[test]
fn a_two_hour_preset_sends_the_exact_post_body() {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    open(&mut app);
    {
        let schedule = schedule_mut(&mut app);
        schedule.now = 1_800_000_000;
        schedule.preset = SchedulePreset::In2Hours;
        schedule.message.set_text("Check the build\nand report");
        schedule.agent = "scout".into();
        schedule.model = "codex/gpt-6.1-terra".into();
        schedule.effort = "high".into();
    }
    app.effects.clear();
    press(&mut app, &["ctrl+enter"]);
    let body = api_calls(&app)
        .into_iter()
        .find_map(|call| match call {
            ApiCall::ScheduleSend { body } => Some(body),
            _ => None,
        })
        .expect("the schedule POST");
    assert_eq!(
        body,
        json!({
            "project": project_id(&app),
            "agent": "scout",
            "model": "codex/gpt-6.1-terra",
            "effort": "high",
            "text": "Check the build\nand report",
            "deliver_at": "2027-01-15T10:00:00Z"
        })
    );
}

#[test]
fn unset_choices_are_null_and_a_default_model_is_concrete() {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    app.ui.draft.agent = Some("draft-agent".into());
    app.ui.draft.model = Some("draft/model".into());
    app.ui.draft.effort = Some("low".into());
    let draft = app.ui.draft.clone();
    open(&mut app);
    {
        let schedule = schedule_mut(&mut app);
        schedule.now = 1_800_000_000;
        schedule.agent.clear();
        schedule.model.clear();
        schedule.effort.clear();
        schedule.message.set_text("Later");
    }
    press(&mut app, &["ctrl+enter"]);
    let body = api_calls(&app)
        .into_iter()
        .find_map(|call| match call {
            ApiCall::ScheduleSend { body } => Some(body),
            _ => None,
        })
        .expect("the schedule POST");
    assert_eq!(body["agent"], serde_json::Value::Null);
    assert_eq!(
        body["model"], "draft/model",
        "Default resolves to what a new session would use"
    );
    assert_eq!(body["effort"], serde_json::Value::Null);
    assert_eq!(app.ui.draft, draft, "the new-session draft is untouched");
}

#[test]
fn no_resolvable_default_model_blocks_scheduling() {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    app.ui.draft.model = None;
    app.state.last_model.clear();
    app.state.agents.clear();
    open(&mut app);
    {
        let schedule = schedule_mut(&mut app);
        schedule.now = 1_800_000_000;
        schedule.model.clear();
        schedule.message.set_text("Later");
    }
    press(&mut app, &["ctrl+enter"]);
    assert!(
        api_calls(&app)
            .iter()
            .all(|call| !matches!(call, ApiCall::ScheduleSend { .. })),
        "nothing is posted without a model"
    );
    assert_eq!(
        schedule(&app).error.as_deref(),
        Some("Choose a model first")
    );
    let (_, rows) = draw(&mut app, 120, 36);
    assert!(rows.join("\n").contains("Choose a model first"));
}

#[test]
fn the_form_choices_start_from_the_draft_without_mutating_it() {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    app.state.models = vec![
        json!({"ref": "codex/gpt-6.1-terra", "name": "GPT", "efforts": ["low", "high"]}),
        json!({"ref": "claude/opus", "name": "Opus", "efforts": ["low", "high"]}),
    ];
    app.ui.draft.agent = Some("draft-agent".into());
    app.ui.draft.model = Some("draft/model".into());
    app.ui.draft.effort = Some("low".into());
    open(&mut app);
    let form = schedule(&app);
    assert_eq!(form.agent, "draft-agent");
    assert_eq!(form.model, "draft/model");
    assert_eq!(form.effort, "low");
    press(&mut app, &["tab", "tab", "right"]);
    assert_ne!(schedule(&app).model, "draft/model");
    assert_eq!(app.ui.draft.model.as_deref(), Some("draft/model"));
    assert_eq!(app.ui.draft.effort.as_deref(), Some("low"));
}

#[test]
fn the_empty_list_says_nothing_scheduled() {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    open(&mut app);
    app.ui.scheduled_sends = Some(Vec::new());
    let (_, rows) = draw(&mut app, 120, 36);
    assert!(rows.join("\n").contains("Nothing scheduled."));
}

#[test]
fn a_hidden_empty_form_still_says_nothing_scheduled() {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    open(&mut app);
    app.ui.scheduled_sends = Some(Vec::new());
    schedule_mut(&mut app).show_form = false;
    let (_, rows) = draw(&mut app, 120, 36);
    let text = rows.join("\n");
    assert!(text.contains("Nothing scheduled."), "{text}");
    assert!(text.contains("n new"), "{text}");
    assert!(!text.contains("Message"), "{text}");
}

#[test]
fn pending_items_show_time_project_choices_and_the_first_line() {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    open(&mut app);
    app.ui.scheduled_sends = Some(vec![
        record("ss_1", "First line\nsecond line", "2027-01-15T09:00:00Z"),
        record("ss_2", "Another", "2027-01-16T09:00:00Z"),
    ]);
    let (_, rows) = draw(&mut app, 120, 36);
    let text = rows.join("\n");
    assert!(text.contains("x · build / codex/gpt-6.1-terra"), "{text}");
    assert!(text.contains("First line"), "{text}");
    assert!(!text.contains("second line"), "{text}");
}

#[test]
fn d_asks_before_cancelling_and_the_answer_deletes_it() {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    open(&mut app);
    app.ui.scheduled_sends = Some(vec![record("ss_1", "First line", "2027-01-15T09:00:00Z")]);
    schedule_mut(&mut app).focus = ScheduleFocus::List;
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
        "nothing is deleted before the answer"
    );
    press(&mut app, &["right", "enter"]);
    assert!(api_calls(&app).contains(&ApiCall::CancelScheduledSend { id: "ss_1".into() }));
}

#[test]
fn enter_on_the_list_sends_now() {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    open(&mut app);
    app.ui.scheduled_sends = Some(vec![record("ss_1", "First line", "2027-01-15T09:00:00Z")]);
    schedule_mut(&mut app).focus = ScheduleFocus::List;
    app.effects.clear();
    press(&mut app, &["enter"]);
    assert!(api_calls(&app).contains(&ApiCall::SendScheduledNow { id: "ss_1".into() }));
}

#[test]
fn a_wire_event_keeps_the_open_list_current() {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    open(&mut app);
    app.ui.scheduled_sends = Some(vec![record("ss_1", "First line", "2027-01-15T09:00:00Z")]);
    let event = global_event(
        &app,
        90,
        json!({"scheduled_send": record("ss_2", "Fresh", "2027-01-15T08:30:00Z")}),
    );
    app.apply_sync(SyncMsg::Event(event));
    let entries = app.ui.scheduled_sends.as_deref().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["id"], "ss_2", "sorted by deliver_at");

    let event = global_event(
        &app,
        91,
        json!({"scheduled_send": {
            "id": "ss_1", "state": "sent", "deliver_at": "2027-01-15T09:00:00Z",
            "text": "First line", "project": project_id_of(), "session_id": "ses_new"
        }}),
    );
    app.apply_sync(SyncMsg::Event(event));
    let entries = app.ui.scheduled_sends.as_deref().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["id"], "ss_2");
}

#[test]
fn a_400_keeps_the_form_and_shows_the_error_inline() {
    use nexus_tui::actions::ActionDone;
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    open(&mut app);
    schedule_mut(&mut app).message.set_text("Later");
    let call = ApiCall::ScheduleSend {
        body: json!({"project": project_id(&app)}),
    };
    app.apply_done(ActionDone {
        call,
        result: Err("HTTP 400: deliver_at is in the past".into()),
    });
    assert!(matches!(
        app.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::Schedule(_))
    ));
    assert_eq!(
        schedule(&app).error.as_deref(),
        Some("deliver_at is in the past")
    );
    let (_, rows) = draw(&mut app, 120, 36);
    assert!(rows.join("\n").contains("deliver_at is in the past"));
}

#[test]
fn a_finished_schedule_hides_the_form_and_keeps_the_list() {
    use nexus_tui::actions::{ActionDone, Done};
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    open(&mut app);
    schedule_mut(&mut app).now = 1_800_000_000;
    schedule_mut(&mut app).preset = SchedulePreset::In1Hour;
    schedule_mut(&mut app).model = "codex/gpt-6.1-terra".into();
    schedule_mut(&mut app).message.set_text("Later");
    press(&mut app, &["ctrl+enter"]);
    let call = api_calls(&app)
        .into_iter()
        .find(|call| matches!(call, ApiCall::ScheduleSend { .. }))
        .unwrap();
    app.apply_done(ActionDone {
        call,
        result: Ok(Done {
            scheduled_send: Some(json!({
                "scheduled_send": record("ss_1", "Later", "2027-01-15T09:00:00Z")
            })),
            ..Done::default()
        }),
    });
    assert!(matches!(
        app.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::Schedule(_))
    ));
    let form = schedule(&app);
    assert!(!form.show_form, "the form is hidden");
    assert_eq!(form.focus, ScheduleFocus::List);
    assert_eq!(app.ui.scheduled_sends.as_ref().unwrap().len(), 1);
    assert_eq!(app.ui.scheduled_sends.as_ref().unwrap()[0]["id"], "ss_1");
    assert!(app
        .ui
        .alerts
        .toasts
        .iter()
        .any(|toast| toast.text.starts_with("Scheduled for ")));
    let (_, rows) = draw(&mut app, 120, 36);
    assert!(rows.join("\n").contains("n new"));
}

#[test]
fn n_brings_a_fresh_form_back_with_the_list_intact() {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    open(&mut app);
    app.ui.scheduled_sends = Some(vec![record("ss_1", "First", "2027-01-15T09:00:00Z")]);
    {
        let form = schedule_mut(&mut app);
        form.show_form = false;
        form.message.set_text("Old text");
        form.focus = ScheduleFocus::List;
    }
    let (_, rows) = draw(&mut app, 120, 36);
    assert!(rows.join("\n").contains("n new"));
    press(&mut app, &["n"]);
    let form = schedule(&app);
    assert!(form.show_form);
    assert_eq!(form.focus, ScheduleFocus::Project);
    assert!(form.message.is_empty());
    assert_eq!(app.ui.scheduled_sends.as_ref().unwrap().len(), 1);
}

#[test]
fn selectors_show_chevrons_and_the_footer_hints_arrow_keys() {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    app.state.agents = vec![json!({"name": "build", "mode": "all", "source": "builtin"})];
    app.ui.draft.agent = Some("build".into());
    open(&mut app);
    schedule_mut(&mut app).focus = ScheduleFocus::Agent;
    let (_, rows) = draw(&mut app, 120, 36);
    let text = rows.join("\n");
    assert!(text.contains("build ‹ ›"), "{text}");
    assert!(text.contains("←/→ change"), "{text}");
}

#[test]
fn clicking_a_pending_row_selects_it() {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (140, 44));
    open(&mut app);
    app.ui.scheduled_sends = Some(vec![
        record("ss_1", "First", "2027-01-15T09:00:00Z"),
        record("ss_2", "Second", "2027-01-16T09:00:00Z"),
    ]);
    schedule_mut(&mut app).selected = 0;
    draw(&mut app, 140, 44);
    let row = app
        .hits
        .rect_of(&Target::ScheduleEntry(1))
        .expect("the second pending row");
    click(&mut app, row.x + 4, row.y);
    assert_eq!(schedule(&app).selected, 1);
    assert_eq!(schedule(&app).focus, ScheduleFocus::List);
}
