//! Schedule mode of the new-session composer (`schedule.open`): the strip, its keys, the
//! usage-reset choice and the POST body.

mod common;
use common::*;

use nexus_tui::actions::ApiCall;
use nexus_tui::app::{App, Effect};
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::{ScheduleCompose, ScheduleField, SchedulePreset};
use serde_json::json;

fn app() -> App {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    // A live client has drawn the session before the user asks to schedule.
    draw(&mut app, 120, 36);
    app
}

fn project_id(app: &App) -> String {
    app.state.model.sessions[SESSION].project_id.clone()
}

fn schedule(app: &App) -> &ScheduleCompose {
    app.ui
        .schedule
        .as_ref()
        .expect("the composer is in schedule mode")
}

fn schedule_mut(app: &mut App) -> &mut ScheduleCompose {
    app.ui
        .schedule
        .as_mut()
        .expect("the composer is in schedule mode")
}

fn open(app: &mut App) {
    app.run_command("schedule.open");
    app.effects.clear();
}

fn api_calls(app: &App) -> Vec<ApiCall> {
    app.effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Api(call) => Some(call.clone()),
            _ => None,
        })
        .collect()
}

/// The next local `hour:minute` after `now`, computed with libc's own local time handling rather
/// than the schedule code under test.
fn next_local_time(now: i64, hour: i32, minute: i32) -> i64 {
    let now_t = now as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    assert!(!unsafe { libc::localtime_r(&now_t, &mut tm) }.is_null());
    tm.tm_hour = hour;
    tm.tm_min = minute;
    tm.tm_sec = 0;
    tm.tm_isdst = -1;
    let mut at = unsafe { libc::mktime(&mut tm) };
    if at <= now_t {
        tm.tm_mday += 1;
        tm.tm_isdst = -1;
        at = unsafe { libc::mktime(&mut tm) };
    }
    at as i64
}

fn schedule_body(app: &App) -> serde_json::Value {
    api_calls(app)
        .into_iter()
        .find_map(|call| match call {
            ApiCall::ScheduleSend { body } => Some(body),
            _ => None,
        })
        .expect("the scheduled-send POST")
}

/// Epoch seconds for an RFC3339 timestamp with a numeric offset, so tests do not depend on the
/// machine's timezone.
fn parse_rfc3339(text: &str) -> i64 {
    let (date, rest) = text.split_once('T').unwrap();
    let (time, offset) = if let Some(time) = rest.strip_suffix('Z') {
        (time, 0i64)
    } else {
        let index = rest.rfind(['+', '-']).unwrap();
        let (time, offset) = rest.split_at(index);
        let sign = &offset[..1];
        let (hours, minutes) = offset[1..].split_once(':').unwrap();
        let minutes = hours.parse::<i64>().unwrap() * 60 + minutes.parse::<i64>().unwrap();
        (time, if sign == "-" { -minutes } else { minutes })
    };
    let mut date = date.split('-');
    let year: i64 = date.next().unwrap().parse().unwrap();
    let month: i64 = date.next().unwrap().parse().unwrap();
    let day: i64 = date.next().unwrap().parse().unwrap();
    let mut time = time.split(':');
    let hour: i64 = time.next().unwrap().parse().unwrap();
    let minute: i64 = time.next().unwrap().parse().unwrap();
    let second: i64 = time.next().unwrap_or("0").parse().unwrap();
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400 + hour * 3_600 + minute * 60 + second - offset * 60
}

#[test]
fn slash_schedule_opens_the_new_session_composer_and_shows_the_strip() {
    let mut app = app();
    app.ui.draft.model = Some("codex/gpt-6.1-terra".into());
    app.run_command("schedule.open");
    assert!(
        app.viewed_id().is_none(),
        "the new-session composer is open"
    );
    let schedule = schedule(&app);
    assert_eq!(schedule.project, app.current_project().unwrap());
    assert_eq!(schedule.preset, SchedulePreset::In1Hour);
    assert!(!schedule.focused);
    assert!(api_calls(&app).contains(&ApiCall::UsagePreview));

    let (_, rows) = draw(&mut app, 120, 36);
    let text = rows.join("\n");
    assert!(text.contains("Schedule"), "{text}");
    assert!(text.contains("Project ‹ x ›"), "{text}");
    assert!(text.contains("Send at: ‹ In 1 hour ›"), "{text}");
    assert!(text.contains("enter schedule"), "{text}");
    assert!(!text.contains('◷'), "{text}");
}

#[test]
fn the_palette_command_opens_it_too() {
    let mut app = app();
    app.execute("schedule.open");
    assert!(app.ui.schedule.is_some());
}

#[test]
fn the_composer_has_no_clock_button() {
    let mut app = app();
    app.run_command("session.new");
    draw(&mut app, 120, 36);
    let (_, rows) = draw(&mut app, 120, 36);
    assert!(!rows.join("\n").contains('◷'));
}

#[test]
fn a_two_hour_preset_sends_the_exact_post_body() {
    let mut app = app();
    open(&mut app);
    app.ui.draft.agent = Some("scout".into());
    app.ui.draft.model = Some("codex/gpt-6.1-terra".into());
    app.ui.draft.effort = Some("high".into());
    app.composer().set_text("Check the build\nand report");
    {
        let schedule = schedule_mut(&mut app);
        schedule.now = 1_800_000_000;
        schedule.preset = SchedulePreset::In2Hours;
    }
    app.effects.clear();
    press(&mut app, &["enter"]);
    let body = schedule_body(&app);
    assert_eq!(
        body,
        json!({
            "project": project_id(&app),
            "agent": "scout",
            "model": "codex/gpt-6.1-terra",
            "effort": "high",
            "text": "Check the build\nand report",
            "deliver_at": body["deliver_at"],
        })
    );
    let at = parse_rfc3339(body["deliver_at"].as_str().unwrap());
    assert_eq!(at, 1_800_000_000 + 7_200);
}

#[test]
fn unset_draft_choices_are_null_and_the_model_is_concrete() {
    let mut app = app();
    open(&mut app);
    app.ui.draft.agent = None;
    app.ui.draft.effort = None;
    app.ui.draft.model = Some("draft/model".into());
    app.composer().set_text("Later");
    app.effects.clear();
    press(&mut app, &["enter"]);
    let body = schedule_body(&app);
    assert_eq!(body["agent"], serde_json::Value::Null);
    assert_eq!(body["effort"], serde_json::Value::Null);
    assert_eq!(body["model"], "draft/model");
}

#[test]
fn without_a_concrete_model_the_strip_asks_for_one_and_enter_posts_nothing() {
    let mut app = app();
    open(&mut app);
    app.ui.draft.model = None;
    app.state.last_model.clear();
    app.state.agents.clear();
    app.composer().set_text("Later");
    app.effects.clear();
    press(&mut app, &["enter"]);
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
fn alt_up_focuses_the_strip_and_esc_returns_then_leaves_keeping_the_text() {
    let mut app = app();
    open(&mut app);
    app.composer().set_text("Later");
    press(&mut app, &["alt+up"]);
    assert!(schedule(&app).focused);
    press(&mut app, &["tab"]);
    assert_eq!(schedule(&app).field, ScheduleField::SendAt);
    press(&mut app, &["esc"]);
    assert!(app.ui.schedule.is_some(), "esc in the strip keeps the mode");
    assert!(!schedule(&app).focused);
    press(&mut app, &["esc"]);
    assert!(
        app.ui.schedule.is_none(),
        "esc in the composer leaves the mode"
    );
    assert_eq!(app.composer().text(), "Later", "the text is kept");
}

#[test]
fn the_strip_changes_project_and_preset_with_left_and_right() {
    let mut app = app();
    let original = project_id(&app);
    let mut other = app.state.model.projects[&original].clone();
    other.id = "prj_other".into();
    other.name = "Other".into();
    other.position = Some(99);
    app.state.model.projects.insert(other.id.clone(), other);
    open(&mut app);
    press(&mut app, &["alt+up"]);
    assert_eq!(schedule(&app).field, ScheduleField::Project);
    press(&mut app, &["right"]);
    assert_eq!(schedule(&app).project, "prj_other");
    assert_eq!(
        app.current_project().unwrap(),
        original,
        "the strip project is strip-local"
    );
    press(&mut app, &["tab", "right"]);
    assert_eq!(schedule(&app).preset, SchedulePreset::In2Hours);
    let (_, rows) = draw(&mut app, 120, 36);
    assert!(rows.join("\n").contains("Project ‹ Other ›"));
}

#[test]
fn the_strip_hint_names_the_strip_keys() {
    let mut app = app();
    open(&mut app);
    press(&mut app, &["alt+up"]);
    let (_, rows) = draw(&mut app, 120, 36);
    let text = rows.join("\n");
    assert!(text.contains("←/→ change"), "{text}");
    assert!(text.contains("esc back"), "{text}");
}

#[test]
fn the_usage_reset_choice_names_the_provider_and_delivers_60s_after_the_reset() {
    let mut app = app();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    app.ui.usage_snapshot = Some(json!({
        "fetched": now,
        "providers": [{
            "id": "claude",
            "label": "Claude",
            "windows": [
                {"label": "Weekly", "used_percent": 100.0, "resets_at": now + 7_200.0},
                {"label": "5h", "used_percent": 40.0, "resets_at": now + 1_800.0},
            ],
        }],
    }));
    open(&mut app);
    app.ui.draft.model = Some("claude/opus".into());
    let reset = (now + 1_800.0) as u64;
    let full = (now + 7_200.0) as u64;
    schedule_mut(&mut app).preset = SchedulePreset::UsageReset;
    app.composer().set_text("Later");
    let (_, rows) = draw(&mut app, 120, 36);
    let text = rows.join("\n");
    assert!(text.contains("When Claude usage resets"), "{text}");

    app.effects.clear();
    press(&mut app, &["enter"]);
    let body = schedule_body(&app);
    let at = parse_rfc3339(body["deliver_at"].as_str().unwrap());
    let expected = (full.max(reset) + 60) as i64;
    assert!(
        (at - expected).abs() <= 2,
        "{at} should be 60 s after the latest full window ({expected})"
    );
}

#[test]
fn the_usage_reset_choice_is_hidden_without_a_model_or_a_future_reset() {
    let mut app = app();
    open(&mut app);
    app.ui.draft.model = Some("claude/opus".into());
    app.ui.usage_snapshot = Some(json!({
        "fetched": 1.0,
        "providers": [{
            "id": "claude",
            "label": "Claude",
            "windows": [{"label": "Weekly", "used_percent": 100.0, "resets_at": 1.0}],
        }],
    }));
    schedule_mut(&mut app).preset = SchedulePreset::UsageReset;
    app.composer().set_text("Later");
    app.effects.clear();
    press(&mut app, &["enter"]);
    assert!(
        api_calls(&app)
            .iter()
            .all(|call| !matches!(call, ApiCall::ScheduleSend { .. })),
        "nothing is posted when no reset time is known"
    );
    assert_eq!(schedule(&app).error.as_deref(), Some("No usage reset time"));
}

#[test]
fn a_custom_time_is_typed_and_used() {
    let mut app = app();
    open(&mut app);
    app.ui.draft.model = Some("codex/gpt-6.1-terra".into());
    app.composer().set_text("Later");
    {
        let schedule = schedule_mut(&mut app);
        schedule.now = 1_800_000_000;
        schedule.preset = SchedulePreset::Custom;
        schedule.field = ScheduleField::Custom;
    }
    press(&mut app, &["alt+up"]);
    typing(&mut app, "20:00");
    app.effects.clear();
    press(&mut app, &["enter", "enter"]);
    let body = schedule_body(&app);
    let at = parse_rfc3339(body["deliver_at"].as_str().unwrap());
    let now = 1_800_000_000;
    assert!(at > now && at <= now + 86_400);
    assert_eq!(at, next_local_time(now, 20, 0));
}

#[test]
fn a_400_shows_in_the_strip_and_keeps_the_text() {
    use nexus_tui::actions::ActionDone;
    let mut app = app();
    open(&mut app);
    app.ui.draft.model = Some("codex/gpt-6.1-terra".into());
    app.composer().set_text("Later");
    let call = ApiCall::ScheduleSend {
        body: json!({"project": project_id(&app)}),
    };
    app.apply_done(ActionDone {
        call,
        result: Err("HTTP 400: deliver_at is in the past".into()),
    });
    assert!(app.ui.schedule.is_some());
    assert_eq!(
        schedule(&app).error.as_deref(),
        Some("deliver_at is in the past")
    );
    assert_eq!(app.composer().text(), "Later");
    let (_, rows) = draw(&mut app, 120, 36);
    let text = rows.join("\n");
    assert!(text.contains("deliver_at is in the past"), "{text}");
}

#[test]
fn a_finished_schedule_clears_the_composer_and_leaves_schedule_mode() {
    use nexus_tui::actions::{ActionDone, Done};
    let mut app = app();
    open(&mut app);
    app.ui.draft.model = Some("codex/gpt-6.1-terra".into());
    app.composer().set_text("Later");
    press(&mut app, &["enter"]);
    let call = api_calls(&app)
        .into_iter()
        .find(|call| matches!(call, ApiCall::ScheduleSend { .. }))
        .unwrap();
    app.apply_done(ActionDone {
        call,
        result: Ok(Done {
            scheduled_send: Some(json!({
                "scheduled_send": {
                    "id": "ss_1", "project": project_id(&app), "project_name": "x",
                    "agent": "build", "model": "codex/gpt-6.1-terra", "effort": null,
                    "text": "Later", "deliver_at": "2027-01-15T09:00:00Z",
                    "created_at": "2027-01-15T08:00:00Z", "state": "pending",
                    "session_id": null, "sent_at": null, "late": false, "error": null,
                    "dismissed": false
                }
            })),
            ..Done::default()
        }),
    });
    assert!(app.ui.schedule.is_none());
    assert!(app.composer().is_empty());
    assert!(app
        .ui
        .alerts
        .toasts
        .iter()
        .any(|toast| toast.text.starts_with("Scheduled for ")));
}

#[test]
fn a_draft_with_a_paste_is_refused_as_text_only() {
    let mut app = app();
    open(&mut app);
    app.ui.draft.model = Some("codex/gpt-6.1-terra".into());
    app.composer().paste(&"long pasted line\n".repeat(200));
    assert!(!app.composer().pastes().is_empty());
    app.effects.clear();
    press(&mut app, &["enter"]);
    assert!(
        api_calls(&app)
            .iter()
            .all(|call| !matches!(call, ApiCall::ScheduleSend { .. })),
        "pastes are not scheduled"
    );
    assert_eq!(
        schedule(&app).error.as_deref(),
        Some("Scheduled messages are text only")
    );
    let (_, rows) = draw(&mut app, 120, 36);
    let text = rows.join("\n");
    assert!(text.contains("Scheduled messages are text only"), "{text}");
}

#[test]
fn leaving_the_new_session_screen_ends_schedule_mode() {
    let mut app = app();
    open(&mut app);
    assert!(app.ui.schedule.is_some());
    app.open_session(SESSION);
    assert!(app.ui.schedule.is_none());
}
