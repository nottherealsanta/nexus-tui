//! Plans 29–32: archive tab closure, `/archive`, `/search`, one-step
//! questions with a locked composer, queued-row actions and the worktree modal.
//!
//! Kept in its own file so the shared shell suite's pre-existing failures do
//! not hide these behaviours.

mod common;

use common::*;
use nexus_tui::actions::ApiCall;
use nexus_tui::api::Event;
use nexus_tui::app::{App, Effect};
use nexus_tui::sync::{ResyncCause, SyncMsg};
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::{Focus, OverlayKind, PaletteMode, PendingAction, Target, WorktreeCopy};

const GEN: &str = "log_c915bfc9b6d826c4";
fn scenario_source() -> &'static str {
    nexus_interface::scenarios::get("session-controls").unwrap()
}

fn app() -> App {
    with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36))
}

fn event(app: &mut App, _hint: i64, kind: &str, session: Option<&str>, data: serde_json::Value) {
    // The fixture turn ends at id 16; every new event gets a fresh id after it.
    let id = 1000 + app.state.events_applied as i64;
    app.apply_sync(SyncMsg::Event(Event {
        id,
        cursor: Some(format!("{GEN}:{id}")),
        seq: Some(id),
        time: id as f64,
        kind: kind.to_owned(),
        session_id: session.map(str::to_owned),
        data,
    }));
}

fn add_session(app: &mut App, id: &str, parent: Option<&str>, title: &str) {
    let project = app.current_project().unwrap();
    event(
        app,
        100,
        "session.created",
        Some(id),
        serde_json::json!({
            "id": id,
            "project_id": project,
            "directory": "/work/nexus-home/ws",
            "title": title,
            "agent": "build",
            "parent_id": parent,
            "status": "idle",
            "archived": false,
            "revision": 1,
            "created": 10.0,
            "updated": 10.0
        }),
    );
}

fn archive(app: &mut App, root: &str, sessions: &[&str]) {
    event(
        app,
        101,
        "session.archived",
        Some(root),
        serde_json::json!({
            "root": root,
            "sessions": sessions,
            "archived": true,
            "revisions": {}
        }),
    );
}

fn joined(rows: &[String]) -> String {
    rows.join("\n")
}

fn col_of(row: &str, needle: &str) -> u16 {
    let byte = row.find(needle).unwrap_or(0);
    row[..byte].chars().count() as u16
}

fn sent_answers(app: &App) -> Vec<serde_json::Value> {
    app.effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Api(ApiCall::Answer { answers, .. }) => {
                Some(serde_json::Value::Array(answers.clone()))
            }
            _ => None,
        })
        .collect()
}

fn ask(app: &mut App, questions: serde_json::Value) {
    event(
        app,
        110,
        "question.asked",
        Some(SESSION),
        serde_json::json!({
            "id": "qst_controls",
            "session_id": SESSION,
            "call_id": "call_controls",
            "created": 1.0,
            "questions": questions
        }),
    );
}

fn scenario_question() -> serde_json::Value {
    let scenario: serde_json::Value = serde_json::from_str(scenario_source()).unwrap();
    scenario["question"]["questions"].clone()
}

#[test]
fn child_work_keeps_finished_parent_indicators_working() {
    let scenario: serde_json::Value =
        serde_json::from_str(nexus_interface::scenarios::get("child-working-status").unwrap())
            .unwrap();
    let child = scenario["child_id"].as_str().unwrap();
    let mut app = app();
    app.theme.opts.reduced_motion = false;
    add_session(
        &mut app,
        child,
        Some(SESSION),
        scenario["child_title"].as_str().unwrap(),
    );
    event(
        &mut app,
        1,
        "session.status",
        Some(SESSION),
        scenario["parent_finished"].clone(),
    );
    event(
        &mut app,
        2,
        "session.status",
        Some(child),
        scenario["child_running"].clone(),
    );
    assert!(!app.state.model.running.contains_key(SESSION));
    assert!(app.is_busy(SESSION));
    assert_eq!(app.session_mark(SESSION), Some("running"));
    app.frame = 0;
    let (first, rows) = draw(&mut app, 120, 36);
    assert!(joined(&rows).contains("Working ·"));
    let spinner = app
        .theme
        .spinner_kind(0, nexus_tui::theme::SpinnerKind::Session);
    assert!(
        joined(&rows).matches(spinner).count() >= 2,
        "sidebar and tab: {rows:?}"
    );
    app.frame = 30;
    let (second, _) = draw(&mut app, 120, 36);
    let r = app.regions.composer;
    assert!(
        (r.x..r.right()).any(|x| first[(x, r.bottom() - 2)] != second[(x, r.bottom() - 2)]),
        "activity bar animates"
    );
    event(
        &mut app,
        3,
        "session.status",
        Some(child),
        scenario["child_finished"].clone(),
    );
    assert!(!app.is_busy(SESSION));
    assert!(!joined(&draw(&mut app, 120, 36).1).contains("Working ·"));
}

// ---- 29. Archive closes its tab, /archive, /search --------------------------------

#[test]
fn archiving_a_root_closes_its_tab_and_moves_to_the_neighbour() {
    let mut app = app();
    add_session(&mut app, "ses_b", None, "Second");
    add_session(&mut app, "ses_b_child", Some("ses_b"), "Child");
    app.open_session("ses_b");
    assert_eq!(app.tab_ids(), vec![SESSION.to_owned(), "ses_b".to_owned()]);

    archive(&mut app, "ses_b", &["ses_b", "ses_b_child"]);

    assert_eq!(app.tab_ids(), vec![SESSION.to_owned()]);
    assert_eq!(app.viewed_id(), Some(SESSION));
}

#[test]
fn archiving_a_child_leaves_its_root_tab_open() {
    let mut app = app();
    add_session(&mut app, "ses_root", None, "Root");
    add_session(&mut app, "ses_kid", Some("ses_root"), "Kid");
    app.open_session("ses_root");
    archive(&mut app, "ses_kid", &["ses_kid"]);
    assert_eq!(
        app.tab_ids(),
        vec![SESSION.to_owned(), "ses_root".to_owned()]
    );
    assert_eq!(app.viewed_id(), Some("ses_root"));
}

#[test]
fn an_archived_snapshot_also_closes_the_tab() {
    let mut app = app();
    let mut snap = snapshot();
    for session in &mut snap.sessions {
        if session.id == SESSION {
            session.archived = true;
        }
    }
    app.apply_sync(SyncMsg::Snapshot {
        snapshot: Box::new(snap),
        cause: ResyncCause::Initial,
    });
    assert!(app.tab_ids().is_empty());
    assert_eq!(app.viewed_id(), None);
}

#[test]
fn the_archive_command_closes_the_tab_when_its_event_arrives() {
    let mut app = app();
    add_session(&mut app, "ses_b", None, "Second");
    app.open_session("ses_b");
    app.effects.clear();
    app.run_command("session.archive");
    assert!(app.effects.iter().any(|effect| matches!(
        effect,
        Effect::Api(ApiCall::Archive {
            session,
            archived: true
        }) if session == "ses_b"
    )));
    archive(&mut app, "ses_b", &["ses_b"]);
    assert_eq!(app.viewed_id(), Some(SESSION));
    assert_eq!(app.tab_ids(), vec![SESSION.to_owned()]);
}

#[test]
fn archive_is_a_slash_command_in_the_shared_manifest() {
    let mut app = app();
    typing(&mut app, "/arch");
    let rows = app.completion_rows().unwrap_or_default();
    assert!(rows.iter().any(|row| row.value == "/archive"), "{rows:?}");
}

#[test]
fn hovered_session_row_has_archive_and_menu_side_by_side() {
    let mut app = app();
    draw(&mut app, 120, 36);
    let row = app.hits.rect_of(&Target::SideRow(0)).unwrap();
    app.mouse = Some((row.x + 3, row.y));
    draw(&mut app, 120, 36);
    let archive = app
        .hits
        .rect_of(&Target::ArchiveSession(SESSION.to_owned()))
        .unwrap();
    let menu = app.hits.rect_of(&Target::SessionRowMenu(0)).unwrap();
    // `row` is the session's second line; the controls sit on the first, over the time.
    assert_eq!((archive.y, menu.y), (row.y - 1, row.y - 1), "over the time");
    assert_eq!(archive.right(), menu.x);
    click(&mut app, menu.x, menu.y);
    assert!(app
        .palette_items()
        .iter()
        .any(|item| item.label == "Archive session"));
    app.ui.overlay = None;
    draw(&mut app, 120, 36);
    click(&mut app, archive.x, archive.y);
    assert!(app.effects.iter().any(|effect| matches!(effect, Effect::Api(ApiCall::Archive { session, archived: true }) if session == SESSION)));
}

#[test]
fn row_menu_archive_refusal_keeps_the_tab_and_explains_why() {
    let mut app = app();
    draw(&mut app, 120, 36);
    let row = app.hits.rect_of(&Target::SideRow(0)).expect("session row");
    right_click(&mut app, row.x + 2, row.y);
    draw(&mut app, 120, 36);
    let index = app
        .palette_items()
        .iter()
        .position(|item| item.label == "Archive session")
        .expect("archive menu item");
    let item = app
        .hits
        .rect_of(&Target::PaletteItem(index))
        .expect("archive hit");
    click(&mut app, item.x + 1, item.y);
    let call = app
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Api(call @ ApiCall::Archive { archived: true, .. }) => Some(call.clone()),
            _ => None,
        })
        .expect("archive request");
    app.apply_done(nexus_tui::actions::ActionDone {
        call,
        result: Err("A background job is running".into()),
    });
    assert_eq!(app.viewed_id(), Some(SESSION));
    assert!(app
        .ui
        .alerts
        .toasts
        .iter()
        .any(|toast| toast.text.contains("A background job is running")));
}

#[test]
fn search_opens_the_sessions_switcher_with_a_focused_query() {
    let mut app = app();
    app.composer().set_text("/search");
    press(&mut app, &["enter"]);
    let Some(nexus_tui::ui::Overlay {
        kind: OverlayKind::Palette(p),
        ..
    }) = &app.ui.overlay
    else {
        panic!("sessions palette is not open: {:?}", app.ui.overlay);
    };
    assert_eq!(p.mode, PaletteMode::Sessions);
    assert!(p.query.text().is_empty());
    assert!(app.composer_ref().text().is_empty());

    // Typing filters immediately, with no second key or click.
    typing(&mut app, "New");
    let Some(nexus_tui::ui::Overlay {
        kind: OverlayKind::Palette(p),
        ..
    }) = &app.ui.overlay
    else {
        panic!("sessions palette closed");
    };
    assert_eq!(p.query.text(), "New");
    assert!(
        app.palette_items()
            .iter()
            .any(|item| item.label == "New session"),
        "{:?}",
        app.palette_items()
    );
}

#[test]
fn search_takes_its_argument_and_focuses_the_query() {
    let mut app = app();
    app.composer().set_text("/search migration");
    press(&mut app, &["enter"]);
    let Some(nexus_tui::ui::Overlay {
        kind: OverlayKind::Palette(p),
        ..
    }) = &app.ui.overlay
    else {
        panic!("sessions palette is not open");
    };
    assert_eq!(p.mode, PaletteMode::Sessions);
    assert_eq!(p.query.text(), "migration");
}

// ---- 30. Questions: one step, locked composer, focused free text -----------------

#[test]
fn one_single_choice_question_answers_on_a_click() {
    let mut app = app();
    ask(&mut app, scenario_question());
    assert_eq!(app.ui.focus, Focus::Waiting);
    let rows = draw(&mut app, 120, 36).1;
    let y = rows
        .iter()
        .position(|row| row.contains("Direct migration"))
        .expect("second option");
    click(&mut app, col_of(&rows[y], "Direct migration"), y as u16);
    assert_eq!(
        sent_answers(&app),
        vec![serde_json::json!([{"question_id": "approach", "selected": ["fast"], "text": null}])]
    );
}

#[test]
fn one_free_text_question_is_focused_and_sends_on_enter_without_a_review() {
    let mut app = app();
    ask(&mut app, scenario_question());
    let current = app.ask_current().unwrap();
    // Options come first (plan 47): the arrows and space work at once; typing moves into the line.
    assert!(!current.field(), "the options have focus");
    let rows = draw(&mut app, 120, 36).1;
    assert_eq!(rows.join("\n").matches("Add more details here").count(), 1);
    let y = rows
        .iter()
        .rposition(|row| row.contains("Add more details here"))
        .expect("the composer's slot is the details line");
    assert!(
        y as u16 >= app.regions.composer.y,
        "it sits in the composer's slot"
    );
    let x = app.regions.composer.x + 8;
    assert_eq!(app.hits.at(x, y as u16), Some(&Target::WaitInput));

    typing(&mut app, "second thoughts");
    assert!(app.ask_current().unwrap().field());
    press(&mut app, &["enter"]);
    assert_eq!(
        sent_answers(&app),
        vec![
            serde_json::json!([{"question_id": "approach", "selected": [], "text": "second thoughts"}])
        ]
    );
    let all = joined(&draw(&mut app, 120, 36).1);
    assert!(!all.contains("enter submit"), "{all}");
}

#[test]
fn the_draft_is_locked_and_survives_the_question() {
    let draft = "Keep this unsent draft";
    let mut app = app();
    app.composer().set_text(draft);
    app.effects.clear();
    ask(&mut app, scenario_question());
    assert_eq!(app.ui.focus, Focus::Waiting);
    let rows = draw(&mut app, 120, 36).1;
    assert!(!joined(&rows).contains("Answer the question above"));
    assert!(
        !joined(&rows).contains(draft),
        "the slot is the question while it waits"
    );

    typing(&mut app, "free answer");
    app.ui.focus = Focus::Composer;
    app.handle_paste(" plus paste");
    assert_eq!(app.composer_ref().expanded_text(), draft);
    assert_eq!(
        app.ask_current()
            .unwrap()
            .pick()
            .unwrap()
            .input
            .expanded_text(),
        "free answer plus paste"
    );
    app.run_command("composer.queue");
    app.run_command("composer.steer");
    app.run_command("composer.interrupt_send");
    assert!(sent_answers(&app).is_empty());
    app.run_command("session.send");
    assert_eq!(
        sent_answers(&app),
        vec![
            serde_json::json!([{"question_id": "approach", "selected": [], "text": "free answer plus paste"}])
        ]
    );
    assert_eq!(app.composer_ref().expanded_text(), draft);
    assert!(!app
        .effects
        .iter()
        .any(|effect| matches!(effect, Effect::Api(ApiCall::Prompt { .. }))));
    assert_eq!(app.composer_ref().expanded_text(), draft);
}

#[test]
fn a_short_terminal_keeps_question_details_in_the_composer() {
    let mut app = app();
    app.size = (120, 18);
    ask(&mut app, scenario_question());
    let all = joined(&draw(&mut app, 120, 18).1);
    assert!(nexus_tui::render::ask_docked(&app));
    assert!(all.contains("pgup/dn scroll"), "{all}");
    for _ in 0..4 {
        press(&mut app, &["pagedown"]);
    }
    let all = joined(&draw(&mut app, 120, 18).1);
    assert!(all.contains("Add more details here"), "{all}");
}

#[test]
fn arrows_move_and_space_goes_on_as_enter() {
    let mut app = app();
    ask(
        &mut app,
        serde_json::json!([
            {"id": "db", "question": "Which database?", "multiple": false,
             "options": [{"id": "pg", "label": "PostgreSQL"}, {"id": "lite", "label": "SQLite"}]},
            {"id": "tags", "question": "Which tags?", "multiple": true,
             "options": [{"id": "a", "label": "alpha"}, {"id": "b", "label": "beta"}]}
        ]),
    );
    assert!(!app.ask_current().unwrap().field());
    press(&mut app, &["down"]);
    let c = app.ask_current().unwrap();
    assert_eq!((c.page, c.pick().unwrap().chosen.clone()), (0, vec![1]));
    let all = joined(&draw(&mut app, 120, 36).1);
    assert!(all.contains("space/enter next"), "{all}");
    // Space on a single choice goes on as Enter would: the first page moves to the second.
    press(&mut app, &["space"]);
    assert!(sent_answers(&app).is_empty());
    assert_eq!(app.ask_current().unwrap().page, 1);
    // Space on a multi-select ticks the highlight and stays.
    press(&mut app, &["space", "down", "down"]);
    assert!(
        app.ask_current().unwrap().field(),
        "down from the last option enters the line"
    );
    assert_eq!(app.ask_current().unwrap().page, 1);
    typing(&mut app, "a note ");
    assert_eq!(
        app.ask_current()
            .unwrap()
            .pick()
            .unwrap()
            .input
            .expanded_text(),
        "a note "
    );
    // Esc goes back to the options first, keeping the text; up does too.
    app.escape();
    let c = app.ask_current().unwrap();
    assert!(!c.field());
    assert_eq!(c.pick().unwrap().input.expanded_text(), "a note ");
    assert_eq!(c.pick().unwrap().chosen, vec![0]);
    press(&mut app, &["down", "down"]);
    assert!(app.ask_current().unwrap().field());
    press(&mut app, &["up"]);
    assert!(!app.ask_current().unwrap().field());
    // The last page goes to the review, which sends.
    press(&mut app, &["enter", "enter"]);
    assert_eq!(
        sent_answers(&app),
        vec![serde_json::json!([
            {"question_id": "db", "selected": ["lite"], "text": null},
            {"question_id": "tags", "selected": ["a"], "text": "a note"}
        ])]
    );
}

#[test]
fn space_sends_a_lone_single_choice_at_once() {
    let mut app = app();
    ask(&mut app, scenario_question());
    assert!(!app.ask_current().unwrap().field());
    let all = joined(&draw(&mut app, 120, 36).1);
    assert!(all.contains("space/enter send"), "{all}");
    // The highlight is enough: Space sends the second option without a review page.
    press(&mut app, &["down", "space"]);
    assert_eq!(
        sent_answers(&app),
        vec![serde_json::json!([{"question_id": "approach", "selected": ["fast"], "text": null}])]
    );
    let all = joined(&draw(&mut app, 120, 36).1);
    assert!(!all.contains("review"), "{all}");
}

#[test]
fn space_opens_the_review_on_the_last_page_and_does_not_send_there() {
    let mut app = app();
    ask(
        &mut app,
        serde_json::json!([
            {"id": "db", "question": "Which database?", "multiple": false,
             "allow_free_text": false, "options": [
                {"id": "pg", "label": "PostgreSQL"},
                {"id": "lite", "label": "SQLite"}
             ]},
            {"id": "checks", "question": "Which checks?", "multiple": false,
             "allow_free_text": false, "options": [
                {"id": "unit", "label": "Unit tests"},
                {"id": "e2e", "label": "End-to-end tests"}
             ]}
        ]),
    );
    let all = joined(&draw(&mut app, 120, 36).1);
    assert!(all.contains("space/enter next"), "{all}");
    press(&mut app, &["space"]);
    assert!(sent_answers(&app).is_empty());
    assert_eq!(app.ask_current().unwrap().page, 1);
    // The last question's Space opens the review, as Enter does.
    let all = joined(&draw(&mut app, 120, 36).1);
    assert!(all.contains("space/enter review"), "{all}");
    press(&mut app, &["space"]);
    assert!(sent_answers(&app).is_empty());
    let c = app.ask_current().unwrap();
    assert!(c.review(), "the last page's Space opens the review");
    // Space on the review is not a submit; Enter is.
    press(&mut app, &["space"]);
    assert!(sent_answers(&app).is_empty());
    press(&mut app, &["enter"]);
    assert_eq!(
        sent_answers(&app),
        vec![serde_json::json!([
            {"question_id": "db", "selected": ["pg"], "text": null},
            {"question_id": "checks", "selected": ["unit"], "text": null}
        ])]
    );
}

#[test]
fn space_ticks_a_multi_select_and_stays() {
    let mut app = app();
    ask(
        &mut app,
        serde_json::json!([{
            "id": "tags", "question": "Which tags?", "multiple": true,
            "allow_free_text": false,
            "options": [
                {"id": "a", "label": "alpha"},
                {"id": "b", "label": "beta"}
            ]
        }]),
    );
    let all = joined(&draw(&mut app, 120, 36).1);
    assert!(
        all.contains("space tick") && all.contains("enter tick"),
        "{all}"
    );
    assert!(!all.contains("space/enter"), "{all}");
    // Space ticks the highlight and stays; it never sends.
    press(&mut app, &["down", "space"]);
    let c = app.ask_current().unwrap();
    assert_eq!((c.page, c.pick().unwrap().chosen.clone()), (0, vec![1]));
    assert!(sent_answers(&app).is_empty());
    let all = joined(&draw(&mut app, 120, 36).1);
    assert!(
        all.contains("space tick") && all.contains("enter send"),
        "{all}"
    );
    // Space again unticks the same row.
    press(&mut app, &["space"]);
    assert!(app.ask_current().unwrap().pick().unwrap().chosen.is_empty());
    assert!(sent_answers(&app).is_empty());
}

#[test]
fn space_types_in_the_question_line() {
    let mut app = app();
    ask(&mut app, scenario_question());
    typing(&mut app, "x y");
    assert!(app.ask_current().unwrap().field());
    assert_eq!(
        app.ask_current()
            .unwrap()
            .pick()
            .unwrap()
            .input
            .expanded_text(),
        "x y"
    );
    assert!(sent_answers(&app).is_empty());
    let all = joined(&draw(&mut app, 120, 36).1);
    assert!(!all.contains("space/enter"), "{all}");
    press(&mut app, &["enter"]);
    assert_eq!(
        sent_answers(&app),
        vec![serde_json::json!([{"question_id": "approach", "selected": [], "text": "x y"}])]
    );
}

#[test]
fn a_digit_or_click_chooses_and_goes_on() {
    let mut app = app();
    ask(&mut app, scenario_question());
    app.ask_choose(1);
    assert_eq!(sent_answers(&app).len(), 1);
}

#[test]
fn arrows_select_a_single_choice_and_a_lone_question_has_no_review_page() {
    let mut app = app();
    ask(&mut app, scenario_question());
    // Down selects the second option, not just the highlight.
    press(&mut app, &["down"]);
    let c = app.ask_current().unwrap();
    assert_eq!((c.page, c.pick().unwrap().chosen.clone()), (0, vec![1]));
    // Right on a lone question is another arrow: it never opens a review page.
    press(&mut app, &["right"]);
    assert_eq!(app.ask_current().unwrap().page, 0);
    // Left goes back and selects the first option.
    press(&mut app, &["left"]);
    let c = app.ask_current().unwrap();
    assert_eq!((c.page, c.pick().unwrap().chosen.clone()), (0, vec![0]));
    let all = joined(&draw(&mut app, 120, 36).1);
    assert!(all.contains("\u{2022} 1 Conservative"), "{all}");
    assert!(all.contains("  2 Direct"), "{all}");
    assert!(!all.contains("[ ]"), "{all}");
    press(&mut app, &["enter"]);
    assert_eq!(
        sent_answers(&app),
        vec![serde_json::json!([{"question_id": "approach", "selected": ["safe"], "text": null}])]
    );
}

#[test]
fn one_multi_select_question_submits_once_without_a_review() {
    let mut app = app();
    ask(
        &mut app,
        serde_json::json!([{
            "id": "tags",
            "question": "Which tags?",
            "multiple": true,
            "allow_free_text": false,
            "options": [
                {"id": "a", "label": "alpha"},
                {"id": "b", "label": "beta"}
            ]
        }]),
    );
    press(&mut app, &["1", "2", "enter"]);
    assert_eq!(
        sent_answers(&app),
        vec![serde_json::json!([{"question_id": "tags", "selected": ["a", "b"], "text": null}])]
    );
    let all = joined(&draw(&mut app, 120, 36).1);
    assert!(!all.contains("enter submit"), "{all}");
}

#[test]
fn enter_ticks_a_multi_select_before_it_sends() {
    let mut app = app();
    ask(
        &mut app,
        serde_json::json!([{
            "id": "tags", "question": "Which tags?", "multiple": true,
            "allow_free_text": false,
            "options": [
                {"id": "a", "label": "alpha"},
                {"id": "b", "label": "beta"}
            ]
        }]),
    );
    press(&mut app, &["down"]);
    let all = joined(&draw(&mut app, 120, 36).1);
    assert!(all.contains("Select all that apply"), "{all}");
    assert!(all.contains("enter tick"), "{all}");
    // Enter with nothing ticked ticks the highlight and stays; it does not error.
    press(&mut app, &["enter"]);
    let c = app.ask_current().unwrap();
    assert_eq!((c.page, c.pick().unwrap().chosen.clone()), (0, vec![1]));
    assert!(sent_answers(&app).is_empty());
    let all = joined(&draw(&mut app, 120, 36).1);
    assert!(all.contains("1 ticked"), "{all}");
    assert!(all.contains("enter send"), "{all}");
    // The next Enter sends.
    press(&mut app, &["enter"]);
    assert_eq!(
        sent_answers(&app),
        vec![serde_json::json!([{"question_id": "tags", "selected": ["b"], "text": null}])]
    );
}

#[test]
fn two_questions_keep_the_step_through_and_review_flow() {
    let mut app = app();
    ask(
        &mut app,
        serde_json::json!([
            {"id": "db", "question": "Which database?", "multiple": false,
             "allow_free_text": false, "options": [
                {"id": "pg", "label": "PostgreSQL"},
                {"id": "lite", "label": "SQLite"}
             ]},
            {"id": "notes", "question": "Anything else?"}
        ]),
    );
    press(&mut app, &["enter"]);
    assert!(sent_answers(&app).is_empty());
    typing(&mut app, "a note");
    press(&mut app, &["enter"]);
    assert!(sent_answers(&app).is_empty());
    let all = joined(&draw(&mut app, 120, 36).1);
    assert!(
        all.contains("1. Which database?") && all.contains("enter submit"),
        "{all}"
    );
    press(&mut app, &["enter"]);
    assert_eq!(
        sent_answers(&app),
        vec![serde_json::json!([
            {"question_id": "db", "selected": ["pg"], "text": null},
            {"question_id": "notes", "selected": [], "text": "a note"}
        ])]
    );
}

#[test]
fn question_details_survive_back_navigation_and_send_advances() {
    let mut app = app();
    let composer_draft = "Keep normal draft";
    app.composer().set_text(composer_draft);
    ask(
        &mut app,
        serde_json::json!([
            {"id": "first", "question": "First?"},
            {"id": "second", "question": "Second?"}
        ]),
    );
    typing(&mut app, "first details");
    app.run_command("session.send");
    assert_eq!(app.ask_current().unwrap().page, 1);
    typing(&mut app, "second details");
    press(&mut app, &["alt+left"]);
    assert_eq!(app.ask_current().unwrap().page, 0);
    assert_eq!(
        app.ask_current()
            .unwrap()
            .pick()
            .unwrap()
            .input
            .expanded_text(),
        "first details"
    );
    assert_eq!(app.composer_ref().expanded_text(), composer_draft);
    press(&mut app, &["alt+right"]);
    assert_eq!(app.ask_current().unwrap().page, 1);
    assert_eq!(
        app.ask_current()
            .unwrap()
            .pick()
            .unwrap()
            .input
            .expanded_text(),
        "second details"
    );
}

#[test]
fn a_question_in_another_session_does_not_lock_the_composer() {
    let mut app = app();
    add_session(&mut app, "ses_other", None, "Other");
    event(
        &mut app,
        111,
        "question.asked",
        Some("ses_other"),
        serde_json::json!({
            "id": "qst_other",
            "session_id": "ses_other",
            "call_id": "c",
            "created": 1.0,
            "questions": scenario_question()
        }),
    );
    assert!(!app.question_pending());
    typing(&mut app, "my own draft");
    assert_eq!(app.composer_ref().expanded_text(), "my own draft");
}

#[test]
fn answering_restores_the_composer_and_its_draft() {
    let draft = "Keep this unsent draft";
    let mut app = app();
    app.composer().set_text(draft);
    ask(&mut app, scenario_question());
    typing(&mut app, "answer");
    press(&mut app, &["enter"]);
    assert!(!sent_answers(&app).is_empty());
    event(
        &mut app,
        112,
        "question.replied",
        Some(SESSION),
        serde_json::json!({"id": "qst_controls", "answers": []}),
    );
    assert!(!app.question_pending());
    assert_eq!(app.ui.focus, Focus::Composer);
    assert_eq!(app.composer_ref().expanded_text(), draft);
    typing(&mut app, "!");
    assert_eq!(app.composer_ref().expanded_text(), format!("{draft}!"));
}

#[test]
fn switching_sessions_keeps_the_draft_and_returns_to_the_question() {
    let draft = "Draft for the first session";
    let mut app = app();
    app.composer().set_text(draft);
    ask(&mut app, scenario_question());
    add_session(&mut app, "ses_b", None, "Second");
    app.open_session("ses_b");
    assert_eq!(app.ui.focus, Focus::Composer);
    typing(&mut app, "second session draft");
    assert_eq!(app.composer_ref().expanded_text(), "second session draft");

    app.open_session(SESSION);
    assert_eq!(app.ui.focus, Focus::Waiting);
    assert_eq!(app.composer_ref().expanded_text(), draft);
    assert!(app.question_pending());
}

// ---- 31. Queued rows: edit, up, down, remove -------------------------------------

fn pending_app() -> App {
    let mut app = app();
    app.state.inputs.insert(
        SESSION.into(),
        serde_json::json!({"held": false, "inputs": [
            {"id": "q1", "mode": "queue", "parts": [{"type": "text", "text": "First queued message"}]},
            {"id": "q2", "mode": "queue", "parts": [{"type": "text", "text": "Second queued message"}]},
            {"id": "q3", "mode": "queue", "parts": [{"type": "text", "text": "Third queued message"}]},
            {"id": "s1", "mode": "steer", "parts": [{"type": "text", "text": "Pending steer message"}]}
        ]}),
    );
    app.effects.clear();
    app.ui.focus = Focus::Composer;
    app.ui.pending_selected = None;
    app
}

fn hover_row(app: &mut App, text: &str) -> usize {
    let rows = draw(app, 120, 36).1;
    let y = rows
        .iter()
        .position(|row| row.contains(text))
        .unwrap_or_else(|| panic!("{text} is not on screen: {rows:#?}"));
    let x = app.regions.composer.x + 6;
    app.mouse = Some((x, y as u16));
    draw(app, 120, 36);
    y
}

fn action_rect(app: &App, index: usize, action: PendingAction) -> Option<ratatui::layout::Rect> {
    app.hits.rect_of(&Target::PendingAction(index, action))
}

fn input_call(app: &App) -> Option<&ApiCall> {
    app.effects.iter().find_map(|effect| match effect {
        Effect::Api(call @ ApiCall::Input { .. }) => Some(call),
        _ => None,
    })
}

#[test]
fn queue_rows_offer_promotion_and_steer_rows_offer_edit() {
    let mut app = pending_app();
    hover_row(&mut app, "Second queued message");
    let edit = action_rect(&app, 1, PendingAction::Edit).expect("edit");
    let up = action_rect(&app, 1, PendingAction::Up).expect("up");
    let down = action_rect(&app, 1, PendingAction::Down).expect("down");
    let promote = action_rect(&app, 1, PendingAction::Steer).expect("promote");
    let remove = action_rect(&app, 1, PendingAction::Remove).expect("remove");
    assert!(edit.x < up.x && up.x < down.x && down.x < promote.x && promote.x < remove.x);

    app.ui.pending_selected = Some(3);
    hover_row(&mut app, "Pending steer message");
    assert!(action_rect(&app, 3, PendingAction::Edit).is_some());
    assert!(action_rect(&app, 3, PendingAction::Remove).is_some());
    for action in [PendingAction::Up, PendingAction::Down, PendingAction::Steer] {
        assert!(action_rect(&app, 3, action).is_none());
    }
    let edit = action_rect(&app, 3, PendingAction::Edit).unwrap();
    let interrupt = action_rect(&app, 3, PendingAction::Interrupt).expect("interrupt");
    let remove = action_rect(&app, 3, PendingAction::Remove).unwrap();
    assert!(edit.x < interrupt.x && interrupt.x < remove.x);
    assert!(action_rect(&app, 1, PendingAction::Interrupt).is_none());
}

#[test]
fn steer_and_interrupt_run_from_their_button_and_key() {
    for (index, id, label, action, key, verb) in [
        (
            1,
            "q2",
            "Second queued message",
            PendingAction::Steer,
            "s",
            "steer",
        ),
        (
            3,
            "s1",
            "Pending steer message",
            PendingAction::Interrupt,
            "i",
            "interrupt",
        ),
    ] {
        let sent = |app: &App| {
            matches!(
                input_call(app),
                Some(ApiCall::Input { id: got, action, .. }) if got == id && action == verb
            )
        };
        let mut app = pending_app();
        hover_row(&mut app, label);
        let button = action_rect(&app, index, action).unwrap();
        click(&mut app, button.x, button.y);
        assert!(sent(&app), "{verb} button");

        let mut app = pending_app();
        app.ui.pending_selected = Some(index);
        press(&mut app, &[key]);
        assert!(sent(&app), "{key} key");
        assert_eq!(app.composer_ref().text(), "");
    }
    // `i` stays ordinary typing on a queued row.
    let mut app = pending_app();
    app.ui.pending_selected = Some(1);
    press(&mut app, &["i"]);
    assert!(input_call(&app).is_none());
    assert_eq!(app.composer_ref().text(), "i");
}

#[test]
fn up_and_down_are_bounded_within_the_queued_group() {
    let mut app = pending_app();
    hover_row(&mut app, "First queued message");
    assert!(action_rect(&app, 0, PendingAction::Up).is_none());
    assert!(action_rect(&app, 0, PendingAction::Down).is_some());

    hover_row(&mut app, "Third queued message");
    assert!(action_rect(&app, 2, PendingAction::Up).is_some());
    assert!(action_rect(&app, 2, PendingAction::Down).is_none());
}

#[test]
fn clicking_each_queued_action_runs_the_matching_key_action() {
    // Edit restores the row to the composer (the same call as Enter).
    let mut app = pending_app();
    hover_row(&mut app, "Second queued message");
    let edit = action_rect(&app, 1, PendingAction::Edit).unwrap();
    click(&mut app, edit.x, edit.y);
    assert!(
        input_call(&app).is_none(),
        "Edit sends nothing until it is saved"
    );
    assert_eq!(app.composer_ref().text(), "Second queued message");
    assert_eq!(
        app.ui.editing_input,
        Some((SESSION.to_owned(), "q2".to_owned()))
    );

    // Remove still asks first.
    let mut app = pending_app();
    hover_row(&mut app, "Second queued message");
    let remove = action_rect(&app, 1, PendingAction::Remove).unwrap();
    click(&mut app, remove.x, remove.y);
    assert!(input_call(&app).is_none());
    assert_eq!(
        app.ui.dialog.as_ref().map(|dialog| dialog.title.as_str()),
        Some("Remove pending input")
    );
    press(&mut app, &["right", "enter"]);
    assert!(matches!(
        input_call(&app),
        Some(ApiCall::Input { id, action, parts, .. })
            if id == "q2" && action == "delete" && parts.is_empty()
    ));

    // Up swaps with the previous queued row only.
    let mut app = pending_app();
    hover_row(&mut app, "Second queued message");
    let up = action_rect(&app, 1, PendingAction::Up).unwrap();
    click(&mut app, up.x, up.y);
    assert!(matches!(
        input_call(&app),
        Some(ApiCall::Input { id, action, before, .. })
            if id == "q2" && action == "move" && before.as_deref() == Some("q1")
    ));

    // Down swaps with the next queued row only.
    let mut app = pending_app();
    hover_row(&mut app, "Second queued message");
    let down = action_rect(&app, 1, PendingAction::Down).unwrap();
    click(&mut app, down.x, down.y);
    assert!(matches!(
        input_call(&app),
        Some(ApiCall::Input { id, action, before, .. })
            if id == "q3" && action == "move" && before.as_deref() == Some("q2")
    ));
}

// ---- 32. Worktree icon, tooltip and copyable modal --------------------------------

/// The shared scenario's linked worktree, for screenshots paired with NSH.
fn scenario_worktree(app: &mut App) {
    let scenario: serde_json::Value = serde_json::from_str(scenario_source()).unwrap();
    let directory = scenario["directory"].as_str().unwrap();
    app.state.model.sessions.get_mut(SESSION).unwrap().directory = directory.to_owned();
    app.state.worktrees.insert(
        SESSION.into(),
        serde_json::json!({
            "main": scenario["worktree_info"]["main_path"],
            "session_directory": directory,
            "worktrees": scenario["worktrees"]
        }),
    );
}

fn linked_worktree(app: &mut App) {
    app.state.worktrees.insert(
        SESSION.into(),
        serde_json::json!({
            "repository": "/work/nexus-home",
            "main": "/work/nexus-home",
            "session_directory": "/work/nexus-home/ws",
            "worktrees": [
                {"path": "/work/nexus-home", "branch": "main", "main": true},
                {"path": "/work/nexus-home/ws", "branch": "feature/session-controls", "main": false}
            ]
        }),
    );
}

#[test]
fn the_worktree_icon_has_a_tooltip_and_opens_the_compact_modal() {
    let mut app = app();
    linked_worktree(&mut app);
    assert_eq!(app.term("session.linked_worktree"), Some(true));
    draw(&mut app, 160, 50);
    let icon = app
        .hits
        .rect_of(&Target::ComposerWorktreeInfo)
        .expect("worktree icon hit target");
    app.mouse = Some((icon.x, icon.y));
    let all = joined(&draw(&mut app, 160, 50).1);
    assert!(all.contains("Worktree session"), "{all}");

    click(&mut app, icon.x, icon.y);
    let Some(nexus_tui::ui::Overlay {
        kind: OverlayKind::WorktreeInfo(info),
        ..
    }) = &app.ui.overlay
    else {
        panic!("worktree modal is not open");
    };
    assert_eq!(info.path, "/work/nexus-home/ws");
    assert_eq!(info.branch, "feature/session-controls");
    assert_eq!(info.main, "/work/nexus-home");

    let all = joined(&draw(&mut app, 160, 50).1);
    for text in [
        "This session is in a worktree.",
        "Worktree path",
        "Branch",
        "Main checkout",
        "/work/nexus-home/ws",
        "feature/session-controls",
        "/work/nexus-home",
        "esc close",
    ] {
        assert!(all.contains(text), "missing {text}: {all}");
    }
    assert!(!all.contains("Manage"), "{all}");
}

#[test]
fn the_location_line_puts_the_worktree_icon_before_the_path() {
    for w in [160, 100, 70, 45] {
        let mut app = app();
        linked_worktree(&mut app);
        let rows = draw(&mut app, w, 40).1;
        let rect = |t| app.hits.rect_of(&t);
        let icon = rect(Target::ComposerWorktreeInfo).expect("icon");
        if let Some(path) = rect(Target::ComposerDirectory) {
            assert_eq!(path.x, icon.right() + 1, "{w}");
            if let Some(branch) = rect(Target::ComposerWorktree) {
                assert_eq!(branch.x, path.right(), "{w}");
            }
        }
        let line = &rows[usize::from(icon.y)];
        assert!(!line.contains('⌥'), "{w}: {line}");
        if w == 160 {
            assert!(line.contains("ws  feature/session-controls"), "{line}");
        }
    }

    // A main checkout has no icon and no gap: the path starts where the icon would.
    let mut linked = app();
    linked_worktree(&mut linked);
    draw(&mut linked, 160, 40);
    let start = linked
        .hits
        .rect_of(&Target::ComposerWorktreeInfo)
        .unwrap()
        .x;
    let mut main = app();
    linked_worktree(&mut main);
    main.state.worktrees.get_mut(SESSION).unwrap()["worktrees"][1]["main"] = true.into();
    draw(&mut main, 160, 40);
    assert!(main.hits.rect_of(&Target::ComposerWorktreeInfo).is_none());
    let path = main.hits.rect_of(&Target::ComposerDirectory).unwrap();
    assert_eq!(path.x, start);
}

#[test]
fn the_modal_copies_the_worktree_path_with_a_toast() {
    let mut app = app();
    linked_worktree(&mut app);
    draw(&mut app, 160, 50);
    let icon = app.hits.rect_of(&Target::ComposerWorktreeInfo).unwrap();
    click(&mut app, icon.x, icon.y);
    app.effects.clear();
    draw(&mut app, 160, 50);
    let copy = app
        .hits
        .rect_of(&Target::WorktreeCopy(WorktreeCopy::Path))
        .expect("copy target");
    click(&mut app, copy.x, copy.y);
    assert!(app
        .effects
        .iter()
        .any(|effect| matches!(effect, Effect::Copy(path) if path == "/work/nexus-home/ws")));
    assert!(app
        .ui
        .alerts
        .toasts
        .iter()
        .any(|toast| toast.text == "Copied"));

    for (which, value) in [
        (WorktreeCopy::Branch, "feature/session-controls"),
        (WorktreeCopy::Main, "/work/nexus-home"),
    ] {
        draw(&mut app, 160, 50);
        let copy = app
            .hits
            .rect_of(&Target::WorktreeCopy(which))
            .unwrap_or_else(|| panic!("{which:?} copy target"));
        click(&mut app, copy.x, copy.y);
        assert!(app
            .effects
            .iter()
            .any(|effect| matches!(effect, Effect::Copy(text) if text == value)));
    }
}

#[test]
fn the_worktree_predicate_is_false_without_a_listing() {
    let mut app = app();
    assert_eq!(app.term("session.linked_worktree"), Some(false));
    linked_worktree(&mut app);
    assert_eq!(app.term("session.linked_worktree"), Some(true));
    assert_eq!(app.term("session.in_worktree"), Some(true));
}

#[test]
fn screenshots() {
    let Ok(dir) = std::env::var("NEXUS_SESSION_CONTROLS_SHOTS") else {
        return;
    };
    let shot = |name: &str, app: &mut App, size: (u16, u16)| {
        draw(app, size.0, size.1);
        let buf = nexus_tui::render::render_buffer(app, size.0, size.1);
        let (fg, bg) = nexus_tui::svg::page_colors(false);
        std::fs::write(
            format!("{dir}/{name}.svg"),
            nexus_tui::svg::to_svg(&buf, fg, bg),
        )
        .unwrap();
    };

    let mut pending = pending_app();
    busy(&mut pending);
    pending.composer().set_text("next thought");
    pending.ui.pending_selected = Some(3);
    hover_row(&mut pending, "Second queued message");
    shot("tui-pending-120x36-dark", &mut pending, (120, 36));

    let mut light = with_turn(opts(Mode::Light, Tier::TrueColor), (120, 36));
    light.state.inputs = pending_app().state.inputs.clone();
    busy(&mut light);
    light.composer().set_text("next thought");
    light.ui.pending_selected = Some(3);
    hover_row(&mut light, "Second queued message");
    {
        draw(&mut light, 120, 36);
        let buf = nexus_tui::render::render_buffer(&mut light, 120, 36);
        let (fg, bg) = nexus_tui::svg::page_colors(true);
        std::fs::write(
            format!("{dir}/tui-pending-120x36-light.svg"),
            nexus_tui::svg::to_svg(&buf, fg, bg),
        )
        .unwrap();
    }

    let mut question = app();
    scenario_worktree(&mut question);
    let scenario: serde_json::Value = serde_json::from_str(scenario_source()).unwrap();
    question
        .composer()
        .set_text(scenario["draft"].as_str().unwrap());
    ask(&mut question, scenario_question());
    press(&mut question, &["down"]);
    shot("tui-question-single-120x36-dark", &mut question, (120, 36));

    let mut multi = app();
    ask(
        &mut multi,
        serde_json::json!([{
            "id": "tags",
            "question": "Which checks should run before the release?",
            "multiple": true,
            "allow_free_text": false,
            "options": [
                {"id": "unit", "label": "Unit tests", "preview": "The fast suite that runs on every save."},
                {"id": "e2e", "label": "End-to-end tests", "preview": "The slower browser and terminal suites."},
                {"id": "perf", "label": "Performance benchmark"}
            ]
        }]),
    );
    press(&mut multi, &["space", "down"]);
    shot("tui-question-multi-120x36-dark", &mut multi, (120, 36));

    let mut queued = pending_app();
    scenario_worktree(&mut queued);
    hover_row(&mut queued, "Second queued message");
    shot("tui-queued-actions-120x36-dark", &mut queued, (120, 36));

    let mut held = pending_app();
    scenario_worktree(&mut held);
    held.state.inputs.get_mut(SESSION).unwrap()["held"] = true.into();
    held.ui.pending_selected = Some(2);
    shot("tui-queue-held-selected-120x36-dark", &mut held, (120, 36));

    let mut tooltip = app();
    scenario_worktree(&mut tooltip);
    draw(&mut tooltip, 120, 36);
    let icon = tooltip.hits.rect_of(&Target::ComposerWorktreeInfo).unwrap();
    tooltip.mouse = Some((icon.x, icon.y));
    shot("tui-worktree-tooltip-120x36-dark", &mut tooltip, (120, 36));

    let mut worktree = app();
    scenario_worktree(&mut worktree);
    draw(&mut worktree, 120, 36);
    let icon = worktree
        .hits
        .rect_of(&Target::ComposerWorktreeInfo)
        .unwrap();
    click(&mut worktree, icon.x, icon.y);
    shot("tui-worktree-modal-120x36-dark", &mut worktree, (120, 36));
}

#[test]
fn selected_held_queue_explains_and_sends_next() {
    let mut app = pending_app();
    app.state.inputs.get_mut(SESSION).unwrap()["held"] = true.into();
    app.ui.pending_selected = Some(2);
    let rows = draw(&mut app, 200, 40).1.join("\n");
    assert!(rows.contains("n send next"), "{rows}");
    press(&mut app, &["n"]);
    assert!(app
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::Input { action, .. }) if action == "next")));
    app.effects.clear();
    draw(&mut app, 200, 40);
    let button = app
        .hits
        .rect_of(&Target::PendingNext)
        .expect("held queue button");
    click(&mut app, button.x, button.y);
    assert!(app
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::Input { action, .. }) if action == "next")));
    app.effects.clear();
    ask(&mut app, scenario_question());
    draw(&mut app, 200, 40);
    assert!(app.hits.rect_of(&Target::PendingNext).is_none());
}

#[test]
fn the_project_fallback_accepts_a_linked_sibling_checkout() {
    let mut app = app();
    app.state.model.sessions.get_mut(SESSION).unwrap().directory = "/work/demo-feature".into();
    app.state.worktrees.clear();
    let project = app.current_project().unwrap();
    app.state.project_worktrees.insert(
        project,
        serde_json::json!({
            "project_directory": "/work/demo",
            "worktrees": [
                {"path": "/work/demo", "branch": "main", "main": true},
                {"path": "/work/demo-feature", "branch": "feature/session-controls", "main": false}
            ]
        }),
    );
    assert_eq!(app.term("session.linked_worktree"), Some(true));
    let info = app
        .worktree_info()
        .expect("project listing supplies the worktree");
    assert_eq!(info.path, "/work/demo-feature");
    assert_eq!(info.branch, "feature/session-controls");
    assert_eq!(info.main, "/work/demo");
}

#[test]
fn a_stale_session_listing_is_rejected() {
    let mut app = app();
    app.state.worktrees.insert(
        SESSION.into(),
        serde_json::json!({
            "main": "/work/nexus-home",
            "session_directory": "/work/elsewhere",
            "worktrees": [
                {"path": "/work/nexus-home", "branch": "main", "main": true},
                {"path": "/work/nexus-home/ws", "branch": "stale", "main": false}
            ]
        }),
    );
    assert_eq!(app.term("session.linked_worktree"), Some(false));
    assert!(app.worktree_info().is_none());
}

#[test]
fn archiving_removes_tabs_stored_for_a_background_project() {
    let mut app = app();
    let mut background = app.state.model.sessions[SESSION].clone();
    background.id = "ses_background".into();
    background.project_id = "prj_background".into();
    background.title = "Background".into();
    app.state
        .model
        .sessions
        .insert(background.id.clone(), background);
    app.ui.tabs.push("ses_background".into());
    archive(&mut app, "ses_background", &["ses_background"]);
    assert!(
        !app.ui.tabs.iter().any(|id| id == "ses_background"),
        "{:?}",
        app.ui.tabs
    );
    assert_eq!(app.tab_ids(), vec![SESSION.to_owned()]);
}

#[test]
fn a_multi_root_archive_never_opens_another_archived_tab() {
    let mut app = app();
    add_session(&mut app, "ses_b", None, "Second");
    add_session(&mut app, "ses_c", None, "Third");
    app.open_session("ses_b");
    app.open_session("ses_c");
    app.open_session(SESSION);
    archive(&mut app, SESSION, &[SESSION, "ses_b", "ses_c"]);
    assert!(app.ui.tabs.is_empty(), "{:?}", app.ui.tabs);
    assert_eq!(app.viewed_id(), None);
}

#[test]
fn the_next_tab_skips_an_archived_neighbour() {
    let mut app = app();
    add_session(&mut app, "ses_b", None, "Second");
    add_session(&mut app, "ses_c", None, "Third");
    app.open_session("ses_b");
    app.open_session("ses_c");
    app.open_session(SESSION);
    archive(&mut app, SESSION, &[SESSION, "ses_b"]);
    assert_eq!(app.viewed_id(), Some("ses_c"));
    assert_eq!(app.tab_ids(), vec!["ses_c".to_owned()]);
}

#[test]
fn a_long_worktree_path_wraps_and_scrolls_to_its_end() {
    let mut app = app();
    let long = format!(
        "/work/nexus-home/{}final-tail",
        "very-long-worktree-component/".repeat(24)
    );
    app.state.model.sessions.get_mut(SESSION).unwrap().directory = long.clone();
    app.state.worktrees.insert(
        SESSION.into(),
        serde_json::json!({
            "main": "/work/nexus-home",
            "session_directory": long,
            "worktrees": [
                {"path": "/work/nexus-home", "branch": "main", "main": true},
                {"path": long, "branch": "feature/session-controls", "main": false}
            ]
        }),
    );
    app.run_command("session.worktree_info");
    let rows = draw(&mut app, 80, 24).1;
    let all = joined(&rows);
    assert!(all.contains("scroll"), "{all}");
    let modal = app.hits.rect_of(&Target::Swallow).expect("modal body");
    let modal_rows = |app: &mut App| {
        draw(app, 80, 24).1[modal.y as usize..(modal.y + modal.height) as usize].join("\n")
    };
    assert!(
        !modal_rows(&mut app).contains("final-tail"),
        "the tail starts below the first page"
    );
    for _ in 0..20 {
        press(&mut app, &["pagedown"]);
    }
    assert!(
        modal_rows(&mut app).contains("final-tail"),
        "Page Down reaches the end of the full worktree path"
    );
    app.effects.clear();
    press(&mut app, &["enter"]);
    assert!(app.effects.iter().any(|effect| matches!(
        effect, Effect::Copy(path) if path == &long
    )));
}

#[test]
fn an_approval_in_front_keeps_the_composer_for_a_deny_note() {
    let mut app = app();
    event(
        &mut app,
        120,
        "permission.asked",
        Some(SESSION),
        serde_json::json!({
            "id": "per_controls",
            "session_id": SESSION,
            "tool": "bash",
            "call_id": "call_controls",
            "args": {"command": "rm -rf build"}
        }),
    );
    // A question waits behind the approval; the approval card is in view.
    ask(&mut app, scenario_question());
    assert!(!app.question_pending());
    let all = joined(&draw(&mut app, 120, 36).1);
    assert!(all.contains("Type a message"), "{all}");
    let composer = app.hits.rect_of(&Target::Composer).unwrap();
    click(&mut app, composer.x + 1, composer.y);
    typing(&mut app, "do not remove the build cache");
    assert_eq!(
        app.composer_ref().expanded_text(),
        "do not remove the build cache"
    );
    press(&mut app, &["alt+w", "d"]);
    assert!(app.effects.iter().any(|effect| matches!(
        effect,
        Effect::Api(ApiCall::Reply {
            allow: false,
            note: Some(note),
            ..
        }) if note == "do not remove the build cache"
    )));
}

#[test]
fn queued_edit_is_blocked_while_a_question_is_visible() {
    let mut app = pending_app();
    ask(&mut app, scenario_question());
    app.effects.clear();
    hover_row(&mut app, "Second queued message");
    let edit = action_rect(&app, 1, PendingAction::Edit).expect("edit icon");
    click(&mut app, edit.x, edit.y);
    assert!(input_call(&app).is_none(), "no queued input may be removed");
    assert!(app.composer_ref().expanded_text().is_empty());
    assert!(app
        .ui
        .alerts
        .toasts
        .iter()
        .any(|toast| toast.text == "Answer the question above"));

    // The pending-input release key would send the queued turn; it is not a send.
    app.state.inputs.insert(
        SESSION.into(),
        serde_json::json!({"held": true, "inputs": [
            {"id": "q1", "mode": "queue", "parts": [{"type": "text", "text": "First queued message"}]}
        ]}),
    );
    app.ui.focus = Focus::Composer;
    press(&mut app, &["n"]);
    assert!(!app.effects.iter().any(|effect| matches!(
        effect,
        Effect::Api(ApiCall::Input { action, .. }) if action == "next"
    )));
}

#[test]
fn an_archived_tab_opened_on_purpose_survives_a_later_snapshot() {
    let mut app = app();
    app.state.model.sessions.get_mut(SESSION).unwrap().archived = true;
    let mut snap = snapshot();
    for session in &mut snap.sessions {
        if session.id == SESSION {
            session.archived = true;
        }
    }
    app.apply_sync(SyncMsg::Snapshot {
        snapshot: Box::new(snap),
        cause: ResyncCause::Initial,
    });
    assert_eq!(app.tab_ids(), vec![SESSION.to_owned()]);
    assert_eq!(app.viewed_id(), Some(SESSION));
}

#[test]
fn an_unrelated_archive_event_keeps_a_reopened_archived_tab() {
    let mut app = app();
    add_session(&mut app, "ses_archived", None, "Archived tab");
    app.state
        .model
        .sessions
        .get_mut("ses_archived")
        .unwrap()
        .archived = true;
    app.open_session("ses_archived");
    add_session(&mut app, "ses_c", None, "Third");
    app.open_session(SESSION);
    archive(&mut app, "ses_c", &["ses_c"]);
    assert_eq!(
        app.tab_ids(),
        vec![SESSION.to_owned(), "ses_archived".to_owned()]
    );
    assert_eq!(app.viewed_id(), Some(SESSION));
}

#[test]
fn a_successful_answer_creates_no_notification() {
    let mut app = app();
    ask(
        &mut app,
        serde_json::json!([{
            "id": "text", "question": "Release note?", "options": [],
            "multiple": false, "allow_free_text": true
        }]),
    );
    typing(&mut app, "My answer");
    press(&mut app, &["enter"]);
    let call = app
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Api(call @ ApiCall::Answer { .. }) => Some(call.clone()),
            _ => None,
        })
        .expect("answer POST");
    let history = app.ui.alerts.history.len();
    let toasts = app.ui.alerts.toasts.len();
    app.apply_done(nexus_tui::actions::ActionDone {
        call,
        result: Ok(nexus_tui::actions::Done::default()),
    });
    assert_eq!(app.ui.alerts.history.len(), history);
    assert_eq!(app.ui.alerts.toasts.len(), toasts);
}

#[test]
fn a_failed_answer_keeps_the_answer_and_allows_one_retry() {
    let mut app = app();
    ask(
        &mut app,
        serde_json::json!([{
            "id": "text", "question": "Release note?", "options": [],
            "multiple": false, "allow_free_text": true
        }]),
    );
    typing(&mut app, "Preserve this answer");
    press(&mut app, &["enter"]);
    let call = app
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Api(call @ ApiCall::Answer { .. }) => Some(call.clone()),
            _ => None,
        })
        .expect("answer POST");
    let before = sent_answers(&app);
    app.apply_done(nexus_tui::actions::ActionDone {
        call,
        result: Err("Temporary answer failure".into()),
    });
    assert!(app
        .ui
        .alerts
        .history
        .iter()
        .any(|alert| alert.text.contains("Temporary answer failure")));
    assert!(!app.ask_current().unwrap().sent);
    press(&mut app, &["enter"]);
    let after = sent_answers(&app);
    assert_eq!(after.len(), before.len() + 1);
    assert_eq!(after.last(), before.last());
    press(&mut app, &["enter"]);
    assert_eq!(sent_answers(&app).len(), after.len());
}

#[test]
fn enter_on_a_multiline_steer_restores_every_line() {
    let mut app = pending_app();
    app.state.inputs.insert(
        SESSION.into(),
        serde_json::json!({"held": false, "inputs": [
            {"id": "s1", "mode": "steer", "parts": [{"type": "text", "text": "one\ntwo\n\nfour"}]}
        ]}),
    );
    app.ui.pending_selected = Some(0);
    press(&mut app, &["enter"]);
    assert!(
        input_call(&app).is_none(),
        "Enter edits in place; nothing is removed"
    );
    assert_eq!(app.composer_ref().text(), "one\ntwo\n\nfour");
    assert_eq!(
        app.ui.editing_input,
        Some((SESSION.to_owned(), "s1".to_owned()))
    );
}

// ---- Plan 90, slice 1: composer control ---------------------------------------------

fn start_edit(app: &mut App, row_text: &str, index: usize) {
    hover_row(app, row_text);
    let edit = action_rect(app, index, PendingAction::Edit).expect("edit");
    click(app, edit.x, edit.y);
    app.effects.clear();
}

#[test]
fn saving_an_edit_patches_the_same_input_and_never_sends_a_new_message() {
    let mut app = pending_app();
    start_edit(&mut app, "Pending steer message", 3);
    assert_eq!(app.composer_ref().text(), "Pending steer message");
    typing(&mut app, " now");
    press(&mut app, &["enter"]);
    assert!(app
        .effects
        .iter()
        .all(|e| !matches!(e, Effect::Api(ApiCall::Prompt { .. }))));
    assert!(matches!(
        input_call(&app),
        Some(ApiCall::Input { id, action, parts, .. })
            if id == "s1" && action == "edit" && parts[0]["text"] == "Pending steer message now"
    ));
    // Core keeps the mode and attachments: only `text` goes in the PATCH (see actions.rs).
    let done = nexus_tui::actions::ActionDone {
        call: input_call(&app).cloned().unwrap(),
        result: Ok(nexus_tui::actions::Done::default()),
    };
    app.apply_done(done);
    assert!(app.ui.editing_input.is_none());
    assert_eq!(app.composer_ref().text(), "");
}

#[test]
fn esc_cancels_an_edit_without_touching_the_input() {
    let mut app = pending_app();
    start_edit(&mut app, "Second queued message", 1);
    press(&mut app, &["esc"]);
    assert!(app.ui.editing_input.is_none());
    assert_eq!(app.composer_ref().text(), "");
    assert!(input_call(&app).is_none());
    assert_eq!(app.pending_inputs().len(), 4);
}

#[test]
fn an_input_dispatched_during_an_edit_keeps_the_text_as_an_unsent_draft_and_is_never_resent() {
    // The list changes under the edit (Core delivered it).
    let mut app = pending_app();
    start_edit(&mut app, "Pending steer message", 3);
    typing(&mut app, " plus");
    app.apply_sync(SyncMsg::Inputs {
        session: SESSION.into(),
        data: serde_json::json!({"held": false, "inputs": [
            {"id": "q1", "mode": "queue", "parts": [{"type": "text", "text": "First queued message"}]}
        ]}),
    });
    assert!(app.ui.editing_input.is_none());
    assert_eq!(app.composer_ref().text(), "Pending steer message plus");
    assert!(
        app.effects.iter().all(|e| !matches!(e, Effect::Api(_))),
        "nothing was resent"
    );
    let (_, rows) = draw(&mut app, 120, 36);
    assert!(rows.iter().any(|r| r.contains("already sent")), "{rows:#?}");

    // The PATCH itself is refused (409/404): same outcome.
    let mut app = pending_app();
    start_edit(&mut app, "Pending steer message", 3);
    press(&mut app, &["enter"]);
    let call = input_call(&app).cloned().unwrap();
    app.effects.clear();
    app.apply_done(nexus_tui::actions::ActionDone {
        call,
        result: Ok(nexus_tui::actions::Done {
            input_dispatched: true,
            ..Default::default()
        }),
    });
    assert!(app.ui.editing_input.is_none());
    assert_eq!(app.composer_ref().text(), "Pending steer message");
    assert!(app.effects.iter().all(|e| !matches!(
        e,
        Effect::Api(ApiCall::Prompt { .. } | ApiCall::Input { .. })
    )));
}

#[test]
fn draft_and_focus_survive_streaming_status_and_reconnect() {
    let mut app = pending_app();
    typing(&mut app, "half typed");
    press(&mut app, &["left", "left"]);
    let before = (app.composer_ref().text(), app.ui.focus);
    assert_eq!(before.1, Focus::Composer);
    busy(&mut app);
    event(
        &mut app,
        0,
        "message.delta",
        Some(SESSION),
        serde_json::json!({"text": "streaming"}),
    );
    event(
        &mut app,
        0,
        "session.status",
        Some(SESSION),
        serde_json::json!({"status": "busy"}),
    );
    app.apply_sync(SyncMsg::Connection(
        nexus_tui::state::ConnectionState::Reconnecting {
            attempt: 1,
            retry_in: std::time::Duration::from_millis(500),
            reason: "x".into(),
        },
    ));
    app.apply_sync(SyncMsg::Connection(nexus_tui::state::ConnectionState::Live));
    draw(&mut app, 120, 36);
    assert_eq!((app.composer_ref().text(), app.ui.focus), before);
    typing(&mut app, "!");
    assert_eq!(
        app.composer_ref().text(),
        "half typ!ed",
        "the caret stayed where the user left it"
    );
}

#[test]
fn cancelling_the_inline_picker_keeps_the_draft_and_composer_focus_but_not_another_surface() {
    let mut app = pending_app();
    typing(&mut app, "draft");
    press(&mut app, &["ctrl+m"]);
    assert!(app.inline_list().is_some());
    press(&mut app, &["esc"]);
    assert!(app.inline_list().is_none());
    assert_eq!(
        app.ui.focus,
        Focus::Composer,
        "focus stays on the composer after cancel"
    );
    assert_eq!(app.composer_ref().text(), "draft");

    // A deliberate move to another surface while the list is open is never pulled back.
    press(&mut app, &["ctrl+m"]);
    app.ui.focus = Focus::Sidebar;
    assert!(
        app.inline_list().is_none(),
        "the list only lives with composer focus"
    );
    event(
        &mut app,
        0,
        "message.delta",
        Some(SESSION),
        serde_json::json!({"text": "more"}),
    );
    draw(&mut app, 120, 36);
    assert_eq!(
        app.ui.focus,
        Focus::Sidebar,
        "background updates do not pull focus back to the composer"
    );
}

#[test]
fn an_empty_session_list_is_blank_unless_showing_archived() {
    for (general, projects) in [(false, true), (false, false), (true, true)] {
        for archived in [false, true] {
            let mut app = app();
            app.state.model.sessions.clear();
            if !projects {
                app.state.model.projects.clear();
            }
            app.ui.general = general;
            app.ui.show_archived = archived;
            let text = draw(&mut app, 120, 36).1.join("\n");
            assert!(!text.contains("sessions yet"), "{text}");
            assert!(!text.contains("No sessions"), "{text}");
            assert_eq!(text.contains("No archived sessions"), archived, "{text}");
            assert!(app.hits.rect_of(&Target::ArchivedFilter).is_some());
        }
    }
}
