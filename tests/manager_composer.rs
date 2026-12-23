//! The Manager episode's composer (purple "Manager" label, plain prompts only).

mod common;
use common::*;
use nexus_tui::actions::ApiCall;
use nexus_tui::app::{App, Effect};
use nexus_tui::theme::{Mode, Tier};
use serde_json::{json, Value};

fn app_with_manager(model: Option<&str>, effort: Option<&str>, archived: bool) -> App {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    let mut s = a.state.model.sessions.values().next().unwrap().clone();
    s.id = "mgr_1".into();
    s.title = "Manager episode".into();
    s.project_id = String::new();
    s.model = model.map(str::to_owned);
    s.archived = archived;
    s.extra.insert("kind".into(), "manager".into());
    s.extra
        .insert("effort".into(), effort.map_or(Value::Null, |e| json!(e)));
    a.state.model.sessions.insert(s.id.clone(), s);
    a.open_session("mgr_1");
    a.effects.clear();
    a
}

fn prompts(a: &App) -> Vec<(String, String, String)> {
    a.effects
        .iter()
        .filter_map(|e| match e {
            Effect::Api(ApiCall::Prompt {
                session,
                text,
                mode,
                ..
            }) => Some((session.clone(), text.clone(), mode.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn the_manager_composer_is_purple_and_shows_core_defaults_or_the_sessions_own() {
    let mut a = app_with_manager(None, None, false);
    let (buf, rows) = draw(&mut a, 120, 36);
    if let Some(dir) = std::env::var_os("NEXUS_SHOT_DIR") {
        let dir = std::path::Path::new(&dir);
        let (dfg, dbg) = nexus_tui::svg::page_colors(false);
        std::fs::write(dir.join("tui-manager-composer-120x36.txt"), rows.join("\n")).unwrap();
        std::fs::write(
            dir.join("tui-manager-composer-120x36.svg"),
            nexus_tui::svg::to_svg(&buf, dfg, dbg),
        )
        .unwrap();
    }
    let (y, row) = rows
        .iter()
        .enumerate()
        .find(|(_, r)| r.contains("Manager ·") && r.contains("medium"))
        .unwrap_or_else(|| panic!("selector row: {rows:#?}"));
    assert!(row.contains("gpt-6-luna"), "{row}");
    let x = row.find("Manager").unwrap();
    let x = row[..x].chars().count() as u16;
    assert_eq!(
        buf[(x, y as u16)].fg,
        a.theme.color("agent.violet").unwrap(),
        "the label uses the theme's violet"
    );
    assert!(!rows.join("\n").contains("Talk to the Manager"));
    // The session's own model and effort win.
    let mut b = app_with_manager(Some("openai/gpt-5"), Some("high"), false);
    let rows = draw(&mut b, 120, 36).1.join("\n");
    assert!(rows.contains("Manager") && rows.contains("high"), "{rows}");
    assert!(!rows.contains("medium"));
}

#[test]
fn a_manager_prompt_is_a_plain_send_to_the_session() {
    let mut a = app_with_manager(None, None, false);
    a.composer().set_text("what is running?");
    a.run_command("session.send");
    assert_eq!(
        prompts(&a),
        vec![(
            "mgr_1".to_owned(),
            "what is running?".to_owned(),
            "send".to_owned()
        )]
    );
}

#[test]
fn steer_queue_and_interrupt_are_refused_for_a_manager_session() {
    let mut a = app_with_manager(None, None, false);
    a.composer().set_text("later");
    a.run_command("composer.queue");
    assert!(prompts(&a).is_empty());
    assert_eq!(
        a.ui.alerts.toasts.last().unwrap().text,
        "Steer and queue are not available for Manager sessions"
    );
    // A busy turn would make Enter a steer: refused as well, the draft kept.
    a.state.model.sessions.get_mut("mgr_1").unwrap().status = Some("busy".into());
    a.run_command("session.send");
    assert!(prompts(&a).is_empty());
    assert_eq!(a.composer_ref().text(), "later");
}

#[test]
fn an_archived_manager_session_is_read_only() {
    let mut a = app_with_manager(None, None, true);
    let rows = draw(&mut a, 120, 36).1.join("\n");
    assert!(rows.contains("Archived Manager session"), "{rows}");
    a.composer().set_text("hello");
    a.run_command("session.send");
    assert!(a.effects.is_empty(), "{:?}", a.effects.len());
}

#[test]
fn a_leading_bang_is_plain_text_for_the_manager_not_a_shell_command() {
    let mut a = app_with_manager(None, None, false);
    a.composer().set_text("!ls -la");
    let rows = draw(&mut a, 120, 36).1.join("\n");
    assert!(
        rows.contains("Manager") && !rows.contains("Shell"),
        "{rows}"
    );
    a.run_command("session.send");
    assert!(
        !a.effects
            .iter()
            .any(|e| matches!(e, Effect::Api(ApiCall::Shell { .. }))),
        "no shell command runs"
    );
    assert_eq!(
        prompts(&a),
        vec![("mgr_1".to_owned(), "!ls -la".to_owned(), "send".to_owned())]
    );
}

#[test]
fn agent_model_and_effort_keys_do_nothing_on_a_manager_session() {
    let mut a = app_with_manager(None, None, false);
    for id in [
        "agent.change",
        "agent.cycle",
        "model.change",
        "model.effort",
        "model.effort_cycle",
    ] {
        a.run_command(id);
        a.execute(id);
        assert!(a.ui.inline_own.is_none(), "{id} opened a picker");
        assert!(a.effects.is_empty(), "{id} sent something");
    }
    press(&mut a, &["ctrl+t"]);
    assert!(a.effects.is_empty() && a.ui.inline_own.is_none());
}

#[test]
fn the_directory_line_is_hidden_for_a_manager_session_only() {
    let mut a = app_with_manager(None, None, false);
    let rows = draw(&mut a, 120, 36).1.join("\n");
    assert!(!rows.contains("/work/nexus-home/ws"), "{rows}");
    assert!(!rows.contains("No project selected"));
    // An ordinary session keeps it.
    a.open_session(SESSION);
    let rows = draw(&mut a, 120, 36).1.join("\n");
    assert!(rows.contains("/work/nexus-home/ws"), "{rows}");
}
