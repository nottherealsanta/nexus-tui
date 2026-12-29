//! The waiting card and alerts (DESIGN_PLAN.md D14 and D15): card heights,
//! toast stacking, the jump pill and the toast-detail modal.

mod common;
use common::*;
use nexus_tui::app::App;
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::{Focus, Level, OverlayKind, Target};

fn joined(rows: &[String]) -> String {
    rows.join("\n")
}

fn session_app(size: (u16, u16)) -> App {
    let mut app = empty(opts(Mode::Dark, Tier::TrueColor), size);
    app.open_session(SESSION);
    app.effects.clear();
    app
}

fn send(app: &mut App, kind: &str, data: serde_json::Value) {
    let v = serde_json::json!({"id": 50, "seq": 50, "time": 1.0, "type": kind,
        "session_id": SESSION, "data": data, "cursor": "log_c915bfc9b6d826c4:50"});
    if let Ok(nexus_tui::api::Frame::Event(e)) = nexus_tui::api::Frame::from_value(kind, None, &v) {
        app.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
    }
}

fn approving(tool: &str, args: serde_json::Value, size: (u16, u16)) -> App {
    let mut app = session_app(size);
    send(
        &mut app,
        "permission.asked",
        serde_json::json!({"id": "per_9", "session_id": SESSION, "tool": tool,
            "call_id": "call_9", "args": args}),
    );
    app
}

#[test]
fn approval_takes_keyboard_focus_and_keeps_the_composer_draft() {
    let mut app = session_app((120, 36));
    typing(&mut app, "draft");
    send(
        &mut app,
        "permission.asked",
        serde_json::json!({
            "id": "per_9", "session_id": SESSION, "tool": "browser_exec",
            "call_id": "call_9", "args": {"browser": "chrome"}, "title": "Use your Chrome"
        }),
    );
    assert_eq!(app.ui.focus, Focus::Waiting);
    press(&mut app, &["y"]);
    assert!(matches!(
        app.effects.last(),
        Some(nexus_tui::app::Effect::Api(
            nexus_tui::actions::ApiCall::Reply {
                allow: true,
                scope_session: false,
                ..
            }
        ))
    ));
    assert_eq!(app.composer_ref().text(), "draft");
    let event = serde_json::json!({"id": 51, "seq": 51, "time": 2.0, "type": "permission.replied",
        "session_id": SESSION, "data": {"id": "per_9"}, "cursor": "log_c915bfc9b6d826c4:51"});
    if let Ok(nexus_tui::api::Frame::Event(e)) =
        nexus_tui::api::Frame::from_value("permission.replied", None, &event)
    {
        app.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
    }
    assert_eq!(app.ui.focus, Focus::Composer);
    assert_eq!(app.composer_ref().text(), "draft");
}

#[test]
fn approval_arrows_and_enter_work_on_arrival_and_when_reopened() {
    let mut app = approving(
        "browser_exec",
        serde_json::json!({"browser": "chrome"}),
        (120, 36),
    );
    app.open_session(SESSION);
    assert_eq!(app.ui.focus, Focus::Waiting);
    press(&mut app, &["down", "down", "enter"]);
    assert!(matches!(
        app.effects.last(),
        Some(nexus_tui::app::Effect::Api(
            nexus_tui::actions::ApiCall::Reply { allow: false, .. }
        ))
    ));
}

fn long_patch() -> serde_json::Value {
    let old: Vec<String> = (0..30).map(|n| format!("old line {n}")).collect();
    let new: Vec<String> = (0..30).map(|n| format!("new line {n}")).collect();
    serde_json::json!({"path": "src/loader.py", "old_string": old.join("\n"),
        "new_string": new.join("\n")})
}

#[test]
fn approval_card_height_is_header_table_choices_and_hint() {
    // pad, title, waiting row, blank, 1 parameter, blank, 4 choices, blank, hint, pad
    let mut app = approving("bash", serde_json::json!({"command": "ls"}), (120, 36));
    let (_, rows) = draw(&mut app, 120, 36);
    assert_eq!(app.regions.waiting.height, 13);
    let all = joined(&rows);
    assert!(all.contains("Allow bash?"), "{all}");
    assert!(all.contains("waiting on you · 0:00"), "{all}");
    assert!(all.contains("command  ls"), "{all}");
    // the heavy rail runs the card's height
    let rail = rows.iter().filter(|r| r.contains('\u{2503}')).count();
    assert_eq!(rail, 13);
    // the choice list: key chips, the selected row first
    let row = rows.iter().find(|r| r.contains("Allow once")).unwrap();
    assert!(row.contains("\u{25b8}") && row.contains(" y "), "{row}");
    assert!(joined(&rows).contains(" n  Deny"), "{all}");
}

#[test]
fn a_titled_approval_shows_its_title_and_reason_above_the_args() {
    let mut app = session_app((140, 40));
    send(
        &mut app,
        "permission.asked",
        serde_json::json!({
            "id": "per_9", "session_id": SESSION, "tool": "browser_exec",
            "call_id": "call_9",
            "args": {"reason": "find the cheapest flight", "browser": "chrome", "code": "open united.com"},
            "title": "Use your Chrome", "reason": "find the cheapest flight",
            "browser": "chrome", "grant": "browser:chrome"
        }),
    );
    let (_, rows) = draw(&mut app, 140, 40);
    let all = joined(&rows);
    assert!(all.contains("Use your Chrome"), "{all}");
    assert!(all.contains("find the cheapest flight"), "{all}");
    assert!(!all.contains("Allow browser_exec?"), "{all}");
    // The reason is the summary line above the table, and not repeated as a row.
    let reason_at = rows
        .iter()
        .position(|r| r.contains("find the cheapest flight"))
        .expect("the reason line");
    let args_at = rows
        .iter()
        .position(|r| r.contains("browser") && r.contains("chrome"))
        .expect("the browser argument row");
    assert!(reason_at < args_at, "{all}");
    assert_eq!(
        rows.iter()
            .filter(|r| r.contains("find the cheapest flight"))
            .count(),
        1,
        "{all}"
    );
}

#[test]
fn an_automation_approval_shows_action_schedule_agent_notify_and_prompt() {
    let content = "---\ndescription: Run the project's unit tests every weekday morning\ncron: \"0 9 * * 1-5\"\nagent: build\nnotify: failures\n---\nRun the unit tests for the current project and report any failures.\nInclude the failing test names and a short summary of what broke.\n";
    let mut app = approving(
        "automation",
        serde_json::json!({"action": "create", "name": "morning-tests", "content": content}),
        (120, 36),
    );
    let (_, rows) = draw(&mut app, 120, 36);
    let all = joined(&rows);
    assert!(all.contains("Allow automation?"), "{all}");
    assert!(all.contains("Create automation morning-tests"), "{all}");
    assert!(!all.contains("`morning-tests`"), "{all}");
    let line = |text: &str| {
        rows.iter()
            .find(|r| r.contains(text))
            .unwrap_or_else(|| panic!("missing {text:?} in:\n{all}"))
            .clone()
    };
    let schedule = line("Schedule");
    assert!(schedule.contains("cron 0 9 * * 1-5"), "{schedule}");
    let agent = line("Agent");
    assert!(agent.contains("build"), "{agent}");
    let notify = line("Notify");
    assert!(notify.contains("failures"), "{notify}");
    assert!(
        all.contains("Run the unit tests for the current project"),
        "{all}"
    );
    assert!(all.contains("Include the failing test names"), "{all}");
    assert!(
        !all.contains("\\n"),
        "raw JSON newline escapes remain:\n{all}"
    );
    assert!(!all.contains("\"action\""), "raw JSON args remain:\n{all}");

    let mut app = approving(
        "automation",
        serde_json::json!({"action": "delete", "name": "morning-tests"}),
        (120, 36),
    );
    let all = joined(&draw(&mut app, 120, 36).1);
    assert!(all.contains("Allow automation?"), "{all}");
    assert!(all.contains("Delete automation morning-tests"), "{all}");
    assert!(!all.contains("Schedule"), "{all}");
    assert!(!all.contains("content"), "{all}");
}

#[test]
fn a_long_parameter_value_wraps_instead_of_clipping_to_one_row() {
    // The ACP `execute` shape: one long single-line command.
    let command = "cd /private/tmp/acp-parity/ws && npm run build -- --mode production && ./scripts/verify-artifacts --fail-on-warning --output dist/report.json";
    let mut app = approving("bash", serde_json::json!({ "command": command }), (160, 48));
    let (_, rows) = draw(&mut app, 160, 48);
    let at = rows
        .iter()
        .position(|r| r.contains("command"))
        .expect("the parameter row");
    let value = rows[at..at + 3].join("\n");
    assert!(value.contains("cd /private/tmp/acp-parity/ws"), "{value}");
    assert!(value.contains("--fail-on-warning"), "{value}");
    assert!(value.contains("dist/report.json"), "{value}");
    assert!(
        !rows[at].contains("dist/report.json"),
        "the tail is on the next row, not clipped away: {}",
        rows[at]
    );
    assert!(!rows[at + 2].contains('\u{2026}'), "{value}");
}

#[test]
fn a_parameter_value_wraps_to_three_rows_then_ends_in_an_ellipsis() {
    let command = (0..200)
        .map(|n| format!("w{n:03}"))
        .collect::<Vec<_>>()
        .join(" ");
    let mut app = approving("bash", serde_json::json!({ "command": command }), (160, 48));
    let (_, rows) = draw(&mut app, 160, 48);
    // pad, head, sub, blank, 3 value rows, blank, 4 choices, blank, hint, pad
    assert_eq!(app.regions.waiting.height, 15);
    let at = rows
        .iter()
        .position(|r| r.contains("command"))
        .expect("the parameter row");
    assert!(rows[at].contains("w000"), "{}", rows[at]);
    assert!(rows[at + 1].contains("w0"), "{}", rows[at + 1]);
    assert!(
        rows[at + 2].trim_end().ends_with('\u{2026}'),
        "{}",
        rows[at + 2]
    );
    assert!(
        !rows.iter().any(|r| r.contains("w199")),
        "the rest is clipped"
    );
}

#[test]
fn a_diff_is_capped_at_twelve_rows_and_gives_way_when_the_card_is_short() {
    let mut app = approving("edit", long_patch(), (160, 48));
    let (_, rows) = draw(&mut app, 160, 48);
    // pad, head, sub, blank, path, blank, 11 diff rows + the note, blank, 4, blank, hint, pad
    assert_eq!(app.regions.waiting.height, 26);
    let all = joined(&rows);
    assert!(all.contains("path  src/loader.py"), "{all}");
    assert!(!all.contains("old_string"), "{all}");
    assert!(all.contains("more rows"), "{all}");
    let diff_rows = rows
        .iter()
        .filter(|r| r.contains("old line") || r.contains("new line"))
        .count();
    assert!(diff_rows <= 12, "{diff_rows}");

    // at 80x24 the diff shrinks first; every choice stays
    let mut app = approving("edit", long_patch(), (80, 24));
    let (_, rows) = draw(&mut app, 80, 24);
    let all = joined(&rows);
    assert!(app.regions.waiting.height < 26);
    assert!(app.regions.timeline.height >= 3);
    for want in [
        "Allow once",
        "Allow for session",
        "Deny",
        "Deny with a note",
    ] {
        assert!(all.contains(want), "{want}: {all}");
    }
}

#[test]
fn all_four_choices_are_targets_and_the_cursor_walks_them() {
    let mut app = approving("bash", serde_json::json!({"command": "ls"}), (120, 36));
    let (_, rows) = draw(&mut app, 120, 36);
    for label in ["Allow for session", "Deny with a note"] {
        let y = rows.iter().position(|r| r.contains(label)).unwrap() as u16;
        let x = rows[y as usize].find(label).unwrap() as u16;
        assert!(
            matches!(app.hits.at(x, y), Some(Target::Wait(_))),
            "{label}"
        );
        assert!(!rows[y as usize].contains("not offered"), "{label}");
    }
    // down, down reaches Deny and enter denies
    press(&mut app, &["alt+w", "down", "down", "enter"]);
    assert!(matches!(
        app.effects.last(),
        Some(nexus_tui::app::Effect::Api(
            nexus_tui::actions::ApiCall::Reply { allow: false, .. }
        ))
    ));
}

#[test]
fn question_card_marks_single_and_multiple_choice_and_offers_free_text() {
    let mut app = session_app((120, 36));
    let q = serde_json::json!({"id": "qst_9", "session_id": SESSION, "call_id": "c", "created": 1.0,
        "questions": [
            {"id": "db", "question": "Which database?", "multiple": false, "allow_free_text": true,
             "options": [{"id": "pg", "label": "PostgreSQL"}, {"id": "lite", "label": "SQLite"}]},
            {"id": "x", "question": "Extras?", "multiple": true,
             "options": [{"id": "a", "label": "alpha"}]}]});
    send(&mut app, "question.asked", q);
    let (_, rows) = draw(&mut app, 120, 36);
    let all = joined(&rows);
    assert!(all.contains("Nexus asks"), "{all}");
    assert!(all.contains("question 1 of 2"), "{all}");
    assert!(all.contains("  1 PostgreSQL"), "{all}");
    assert!(!all.contains("[ ]"), "{all}");
    press(&mut app, &["down"]);
    let all = joined(&draw(&mut app, 120, 36).1);
    assert!(all.contains("• 2 SQLite"), "{all}");
    assert!(!all.contains("[•]"), "{all}");
    assert!(!all.contains("waiting on you · 0:00"), "{all}");
    // Question details use the composer placeholder, with no duplicate hint above it.
    assert_eq!(all.matches("Add more details here").count(), 1, "{all}");
    assert!(!all.contains("Answer the question above"), "{all}");
    assert!(all.contains("space/enter next"), "{all}");
    press(&mut app, &["enter"]);
    let (_, rows) = draw(&mut app, 120, 36);
    let all = joined(&rows);
    assert!(all.contains("Extras?"), "{all}");
    assert!(all.contains("[ ] 1 alpha"), "{all}");
    assert!(all.contains("Select all that apply"), "{all}");
    typing(&mut app, " ");
    assert!(joined(&draw(&mut app, 120, 36).1).contains("[x] 1 alpha"));
}

fn toast_titles(rows: &[String]) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, r)| r.contains("Toast "))
        .map(|(i, _)| i)
        .collect()
}

#[test]
fn toasts_stack_top_right_oldest_first_and_queue_behind_plus_n_more() {
    let mut app = session_app((120, 36));
    for n in 1..=5 {
        app.toast(Level::Info, format!("Toast {n}: body line {n}"));
    }
    let (_, rows) = draw(&mut app, 120, 36);
    let titles = toast_titles(&rows);
    assert_eq!(titles.len(), 3, "{}", joined(&rows));
    assert!(rows[titles[0]].contains("Toast 1") && rows[titles[2]].contains("Toast 3"));
    // under the header, in the page column's top-right corner
    let top = app.regions.timeline.y as usize;
    assert_eq!(titles[0], top);
    // title row, body row, a gap
    assert_eq!(titles[1], top + 3);
    assert!(rows[top + 1].contains("body line 1"));
    let right = app.regions.centre.right() as usize;
    let end = rows[top].find('\u{d7}').unwrap();
    assert!(nexus_tui::text::width(&rows[top][..end]) + 2 <= right);
    assert!(joined(&rows).contains("+2 more"), "{}", joined(&rows));
    // the level bar and no lifetime hairline: nothing under the stack but the tag
    assert!(rows[top].contains('\u{258c}'));
    // dismissing the first brings the queue forward
    let x = rows[top].find('\u{d7}').unwrap() as u16;
    click(
        &mut app,
        nexus_tui::text::width(&rows[top][..x as usize]) as u16,
        top as u16,
    );
    let (_, rows) = draw(&mut app, 120, 36);
    assert!(!joined(&rows).contains("Toast 1"));
    assert!(joined(&rows).contains("Toast 4"));
    assert!(joined(&rows).contains("+1 more"));
}

const LONG: &str = "provider: 429 rate limited. The request was rejected because the organization exceeded its tokens-per-minute quota for this model.\n\nThe provider returned this body:\n{\"error\": {\"type\": \"rate_limit_exceeded\"}}";

#[test]
fn a_click_on_a_toast_opens_its_full_text_and_c_copies_it() {
    let mut app = session_app((120, 36));
    app.toast(Level::Error, format!("Turn failed\n{LONG}"));
    let (_, rows) = draw(&mut app, 120, 36);
    let top = app.regions.timeline.y as usize;
    let x = rows[top].find("Turn failed").unwrap();
    let x = nexus_tui::text::width(&rows[top][..x]) as u16;
    click(&mut app, x, top as u16);
    assert!(matches!(
        app.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::AlertDetail { .. })
    ));
    let (_, rows) = draw(&mut app, 120, 36);
    let all = joined(&rows);
    assert!(all.contains("Turn failed"), "{all}");
    assert!(
        all.contains("quota for this model"),
        "wrapped, whole: {all}"
    );
    assert!(all.contains("The provider returned this body:"), "{all}");
    assert!(all.contains("c copy") && all.contains("esc close"), "{all}");
    press(&mut app, &["c"]);
    assert!(app.effects.iter().any(
        |e| matches!(e, nexus_tui::app::Effect::Copy(t) if t.contains("quota for this model"))
    ));
    press(&mut app, &["esc"]);
    assert!(app.ui.overlay.is_none());
}

#[test]
fn enter_on_a_focused_toast_opens_the_same_detail_and_the_drawer_does_too() {
    let mut app = session_app((120, 36));
    app.toast(Level::Warning, format!("Slow provider\n{LONG}"));
    draw(&mut app, 120, 36);
    app.ui.focus = Focus::Alert;
    press(&mut app, &["enter"]);
    let Some(OverlayKind::AlertDetail { id, .. }) = app.ui.overlay.as_ref().map(|o| o.kind.clone())
    else {
        panic!("enter opens the detail");
    };
    let all = joined(&draw(&mut app, 120, 36).1);
    assert!(
        all.contains("Slow provider") && all.contains("quota for this model"),
        "{all}"
    );
    press(&mut app, &["esc"]);
    assert!(app.ui.overlay.is_none());
    // the notifications drawer opens the same detail for an entry; Esc goes back
    app.execute("notifications.open");
    press(&mut app, &["enter"]);
    assert!(matches!(
        app.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::AlertDetail { id: got, back: Some(0), .. }) if *got == id
    ));
    press(&mut app, &["esc"]);
    assert!(matches!(
        app.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::Notifications { .. })
    ));
}

#[test]
fn a_long_alert_scrolls_in_its_detail() {
    let mut app = session_app((120, 36));
    let text: Vec<String> = (0..80).map(|n| format!("detail line {n}")).collect();
    app.toast(Level::Info, format!("Many lines\n{}", text.join("\n")));
    draw(&mut app, 120, 36);
    app.ui.focus = Focus::Alert;
    press(&mut app, &["enter"]);
    let first = joined(&draw(&mut app, 120, 36).1);
    assert!(first.contains("detail line 0") && !first.contains("detail line 79"));
    press(
        &mut app,
        &[
            "pagedown", "pagedown", "pagedown", "pagedown", "pagedown", "pagedown", "pagedown",
            "pagedown", "pagedown", "pagedown", "pagedown", "pagedown",
        ],
    );
    let later = joined(&draw(&mut app, 120, 36).1);
    assert!(later.contains("detail line 79"), "{later}");
}

fn add_message(a: &mut App, n: i64) {
    let v = serde_json::json!({"id": 1000 + n, "type": "message.added", "session_id": SESSION,
        "cursor": format!("log_c915bfc9b6d826c4:{}", 1000 + n),
        "data": {"id": format!("msg_long_{n}"), "session_id": SESSION, "seq": 100 + n,
                 "created": 1793113500.0 + n as f64,
                 "role": "assistant", "parts": [{"type": "text", "text": format!("paragraph {n}")}]}});
    if let Ok(nexus_tui::api::Frame::Event(e)) =
        nexus_tui::api::Frame::from_value("message.added", None, &v)
    {
        a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
    }
}

#[test]
fn the_jump_pill_sits_on_the_row_above_the_composer_card_at_80x24() {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (80, 24));
    for n in 0..60 {
        add_message(&mut app, n);
    }
    let (_, rows) = draw(&mut app, 80, 24);
    assert!(!joined(&rows).contains("new"), "following: no pill");
    app.ui.focus = Focus::Timeline;
    app.scroll_timeline(-10);
    let (_, rows) = draw(&mut app, 80, 24);
    let pill = app.hits.rect_of(&Target::JumpLatest).expect("pill");
    let composer = app.regions.composer;
    assert_eq!(pill.y, composer.y, "the row above the card");
    assert!(
        pill.y >= app.regions.timeline.bottom(),
        "never over the timeline"
    );
    // right-aligned with the card's edge, two cells in from the column's
    assert_eq!(pill.right(), composer.right() - 2);
    let row = &rows[pill.y as usize];
    assert!(row.contains("new") && row.contains("end"), "{row}");
    assert!(row.contains('\u{2193}'), "{row}");
    // the card follows directly: its top padding row (no `▄` edge since the
    // padding revision, nexus-tui README), then the input
    // Project-rail controls may share this screen row; only the composer must be blank.
    let padding: String = rows[pill.y as usize + 1]
        .chars()
        .skip(composer.x as usize)
        .take(composer.width as usize)
        .collect();
    assert!(padding.trim().is_empty(), "{rows:?}");
    assert!(!padding.contains('\u{2584}'));
    assert!(
        rows[pill.y as usize + 2].contains("Type a message"),
        "{rows:?}"
    );
    // a click jumps and follows again
    click(&mut app, pill.x + 1, pill.y);
    assert!(app.ui.scroll.follow);
}

#[test]
fn a_banner_is_one_row_at_the_top_of_the_page_above_the_timeline() {
    use nexus_tui::state::ConnectionState as C;
    let mut app = session_app((120, 36));
    let before = {
        draw(&mut app, 120, 36);
        app.regions.timeline
    };
    app.apply_sync(nexus_tui::sync::SyncMsg::Connection(C::Offline {
        reason: "refused".into(),
    }));
    let (_, rows) = draw(&mut app, 120, 36);
    let banner = app.regions.banner;
    assert_eq!(banner.height, 1);
    // The page starts under the group's strip row.
    assert_eq!(
        banner.y,
        app.regions.centre.y + 1 + app.regions.heading.height
    );
    assert_eq!(
        app.regions.timeline.y,
        before.y + 1,
        "it pushes the timeline down"
    );
    assert!(
        rows[banner.y as usize].contains("not reachable"),
        "{rows:?}"
    );
}

#[test]
fn the_card_counts_how_long_it_has_waited_on_you() {
    use std::time::Duration;
    let mut app = approving("bash", serde_json::json!({"command": "ls"}), (120, 36));
    let t0 = std::time::Instant::now();
    app.tick(t0);
    assert!(
        !app.tick(t0 + Duration::from_millis(400)),
        "no visible change inside a second"
    );
    assert!(
        app.tick(t0 + Duration::from_secs(42)),
        "the clock text changed"
    );
    let all = joined(&draw(&mut app, 120, 36).1);
    assert!(all.contains("waiting on you · 0:42"), "{all}");
}

/// Writes colour SVGs of the cards and alerts for visual review:
/// `I8_SHOTS=/some/dir cargo test --test alerts -- --ignored shots`.
/// No Core has a pending approval in the seeded harness, so these frames come
/// from fixtures.
#[test]
#[ignore]
fn shots() {
    let Ok(dir) = std::env::var("I8_SHOTS") else {
        return;
    };
    let write = |name: &str, app: &mut App, size: (u16, u16), light: bool| {
        draw(app, size.0, size.1);
        let buf = nexus_tui::render::render_buffer(app, size.0, size.1);
        let (fg, bg) = nexus_tui::svg::page_colors(light);
        std::fs::write(
            format!("{dir}/{name}.svg"),
            nexus_tui::svg::to_svg(&buf, fg, bg),
        )
        .unwrap();
    };
    for (mode, light) in [(Mode::Dark, false), (Mode::Light, true)] {
        let tag = if light { "light" } else { "dark" };
        let mk = |size| {
            let mut a = empty(opts(mode, Tier::TrueColor), size);
            a.open_session(SESSION);
            a
        };
        let perm = |a: &mut App, tool: &str, args: serde_json::Value| {
            send(
                a,
                "permission.asked",
                serde_json::json!({"id": "per_9", "session_id": SESSION, "tool": tool,
                    "call_id": "call_9", "args": args}),
            );
        };
        for size in [(120, 36), (80, 24)] {
            let mut a = mk(size);
            perm(
                &mut a,
                "bash",
                serde_json::json!({"command": "pytest tests/test_loader.py -q --maxfail=1", "cwd": "~/repos/nexus-demo"}),
            );
            a.tick(std::time::Instant::now());
            a.ui.focus = Focus::Waiting;
            write(
                &format!("approval-{}x{}-{tag}", size.0, size.1),
                &mut a,
                size,
                light,
            );
            let mut a = mk(size);
            let content = "---\ndescription: Run the project's unit tests every weekday morning\ncron: \"0 9 * * 1-5\"\nagent: build\nnotify: failures\n---\nRun the unit tests for the current project and report any failures.\nInclude the failing test names and a short summary of what broke.\n";
            perm(
                &mut a,
                "automation",
                serde_json::json!({"action": "create", "name": "morning-tests", "content": content}),
            );
            a.tick(std::time::Instant::now());
            a.ui.focus = Focus::Waiting;
            write(
                &format!("approval-automation-{}x{}-{tag}", size.0, size.1),
                &mut a,
                size,
                light,
            );
            let mut a = mk(size);
            perm(&mut a, "edit", long_patch());
            a.ui.focus = Focus::Waiting;
            write(
                &format!("approval-diff-{}x{}-{tag}", size.0, size.1),
                &mut a,
                size,
                light,
            );
        }
        let mut a = mk((120, 36));
        let q = serde_json::json!({"id": "qst_9", "session_id": SESSION, "call_id": "c", "created": 1.0,
            "questions": [{"id": "db", "question": "How should the loader detect a changed manifest?", "multiple": false, "allow_free_text": true,
             "options": [{"id": "a", "label": "Compare the file's mtime"}, {"id": "b", "label": "Hash the contents on every call"}, {"id": "c", "label": "Never; clear the cache on restart"}]},
             {"id": "x", "question": "Which extras?", "multiple": true,
             "options": [{"id": "a", "label": "A regression test"}]}]});
        send(&mut a, "question.asked", q);
        a.ui.focus = Focus::Waiting;
        write(&format!("question-120x36-{tag}"), &mut a, (120, 36), light);

        let mut a = with_turn(opts(mode, Tier::TrueColor), (120, 36));
        a.toast(Level::Error, format!("Turn failed\n{LONG}"));
        a.toast(Level::Success, "Copied session id\nses_1a1c9f40e5a19");
        a.toast(Level::Info, "Core updated\nNexus Core 0.10.3 is running");
        a.toast(Level::Warning, "Detail: high");
        a.toast(Level::Info, "Another one");
        write(&format!("toasts-120x36-{tag}"), &mut a, (120, 36), light);
        let mut b = with_turn(opts(mode, Tier::TrueColor), (120, 36));
        b.toast(Level::Error, format!("Turn failed\n{LONG}"));
        draw(&mut b, 120, 36);
        b.ui.focus = Focus::Alert;
        press(&mut b, &["enter"]);
        write(
            &format!("toast-detail-120x36-{tag}"),
            &mut b,
            (120, 36),
            light,
        );

        let mut p = with_turn(opts(mode, Tier::TrueColor), (120, 36));
        for n in 0..60 {
            add_message(&mut p, n);
        }
        draw(&mut p, 120, 36);
        p.ui.focus = Focus::Timeline;
        p.scroll_timeline(-10);
        write(&format!("jump-120x36-{tag}"), &mut p, (120, 36), light);
    }
}

#[test]
fn stale_core_banner_offers_restart_and_asks_before_interrupting_turns() {
    use nexus_tui::actions::ApiCall;
    use nexus_tui::api::{Compat, Info};
    use nexus_tui::app::Effect;
    use nexus_tui::sync::SyncMsg;
    use ratatui::style::Modifier;

    let mut app = session_app((120, 36));
    app.apply_sync(SyncMsg::Handshake {
        info: Info {
            stale: true,
            ..Default::default()
        },
        compat: Compat::Compatible,
    });
    let (buf, rows) = draw(&mut app, 120, 36);
    let banner = app.regions.banner;
    assert_eq!(banner.height, 1);
    let row = &rows[banner.y as usize];
    let notice = "Nexus Core update ready";
    let start = (0..banner.right())
        .find(|x| {
            x + notice.len() as u16 <= banner.right()
                && (0..notice.len() as u16)
                    .all(|i| buf[(x + i, banner.y)].symbol() == &notice[i as usize..i as usize + 1])
        })
        .expect("full notice");
    // The whole message carries the warning colour and weight, not just its first four words.
    let styled = &buf[(start, banner.y)];
    assert!(styled.modifier.contains(Modifier::BOLD), "{row:?}");
    for x in start..start + notice.len() as u16 {
        assert_eq!(buf[(x, banner.y)].fg, styled.fg, "column {x}: {row:?}");
        assert!(
            buf[(x, banner.y)].modifier.contains(Modifier::BOLD),
            "column {x}: {row:?}"
        );
    }
    assert!(row.contains("Restart"), "{rows:?}");

    app.run_command("app.restart_core");
    assert!(matches!(
        app.effects.last(),
        Some(Effect::Api(ApiCall::RestartCore { force: false }))
    ));

    // A running turn is never interrupted without the confirmation.
    app.effects.clear();
    app.state
        .model
        .running
        .insert("ses_other".into(), "trn_running".into());
    app.run_command("app.restart_core");
    assert!(app.effects.is_empty(), "nothing is sent before the answer");
    let dialog = app.ui.dialog.as_ref().expect("restart asks first");
    assert_eq!(dialog.title, "Restart Core");
    assert!(
        dialog.body.join(" ").contains("interrupts 1 running turn"),
        "{:?}",
        dialog.body
    );
    assert_eq!(dialog.button, 0, "Cancel is the default selection");
    press(&mut app, &["right", "enter"]);
    let call = match app.effects.last() {
        Some(Effect::Api(call @ ApiCall::RestartCore { force: true })) => call.clone(),
        other => panic!("expected RestartCore {{ force: true }}, got {other:?}"),
    };
    app.apply_done(nexus_tui::actions::ActionDone {
        call,
        result: Ok(nexus_tui::actions::Done::default()),
    });
    assert!(app.ui.dialog.is_none());

    // A fresh Core clears the notice.
    app.apply_sync(SyncMsg::CoreStale { stale: false });
    let (_, rows) = draw(&mut app, 120, 36);
    assert!(!joined(&rows).contains("Nexus Core update ready"));
}

#[test]
fn core_update_banner_names_service_action_and_consequence() {
    use nexus_tui::sync::SyncMsg;
    let mut app = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    app.apply_sync(SyncMsg::Connection(nexus_tui::state::ConnectionState::Live));
    app.state.stale = true;
    let banners = app.banners();
    let b = banners
        .iter()
        .find(|b| b.text.starts_with("Nexus Core update ready"))
        .expect("core update banner");
    assert!(b.text.contains("Nexus Core update ready"));
    assert!(b.text.contains(
        "Nexus Core is running older code than is on disk. Restart Core to load it; \
         running turns are interrupted and are not resumed automatically."
    ));
    assert_eq!(
        b.action
            .as_ref()
            .map(|(_, label, cmd)| (label.as_str(), cmd.as_str())),
        Some(("Restart Core", "app.restart_core"))
    );
}

#[test]
fn badge_counts_unread_drawer_entries_and_mark_all_read_keeps_history() {
    use nexus_tui::ui::OverlayKind;
    let mut app = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    app.toast(Level::Info, "one");
    app.toast(Level::Info, "two");
    assert_eq!(app.ui.alerts.unread(), app.ui.alerts.history.len());
    assert_eq!(app.ui.alerts.unread(), 2);
    app.run_command("notifications.open");
    assert!(matches!(
        app.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::Notifications { .. })
    ));
    assert_eq!(app.ui.alerts.unread(), 2);
    assert_eq!(app.ui.alerts.history.len(), 2);
    app.run_command("notifications.mark_all_read");
    assert_eq!(app.ui.alerts.unread(), 0);
    assert_eq!(app.ui.alerts.history.len(), 2);
    // Again with nothing unread: no toast about it.
    app.run_command("notifications.mark_all_read");
    assert_eq!(app.ui.alerts.unread(), 0);
    assert_eq!(app.ui.alerts.history.len(), 2);
}

#[test]
fn reconnect_and_resync_do_not_repeat_notices_or_move_focus() {
    use nexus_tui::state::ConnectionState;
    use nexus_tui::sync::{ResyncCause, SyncMsg};
    let mut app = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    app.ui.focus = Focus::Sidebar;
    app.toast(Level::Info, "one");
    let before = (
        app.ui.focus,
        app.ui.alerts.toasts.len(),
        app.ui.alerts.history.len(),
    );
    for _ in 0..2 {
        app.apply_sync(SyncMsg::Connection(ConnectionState::Reconnecting {
            attempt: 1,
            retry_in: std::time::Duration::from_secs(1),
            reason: "x".into(),
        }));
        app.apply_sync(SyncMsg::Connection(ConnectionState::Live));
        app.apply_sync(SyncMsg::Snapshot {
            snapshot: Box::new(snapshot()),
            cause: ResyncCause::DaemonRestarted,
        });
        app.apply_sync(SyncMsg::Snapshot {
            snapshot: Box::new(snapshot()),
            cause: ResyncCause::Cursor("x".into()),
        });
    }
    assert_eq!(
        (
            app.ui.focus,
            app.ui.alerts.toasts.len(),
            app.ui.alerts.history.len(),
        ),
        before
    );
    let banners = app.banners();
    assert_eq!(
        banners
            .iter()
            .filter(|b| b.text.contains("Core restarted") || b.text.contains("Resynced"))
            .count(),
        2,
        "one restart banner and one resync banner"
    );
}
