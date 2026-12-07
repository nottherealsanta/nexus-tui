mod common;

use common::*;
use nexus_tui::actions::{ActionDone, ApiCall, Done};
use nexus_tui::app::Effect;
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::{Focus, Target};
use std::time::{Duration, Instant};

#[test]
fn sidebar_search_debounces_and_rejects_stale_hits() {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    let mut other = app.state.model.sessions[SESSION].clone();
    other.id = "other-project-hit".into();
    other.project_id = "other-project".into();
    app.state.model.sessions.insert(other.id.clone(), other);
    app.ui.focus = Focus::Sidebar;
    press(&mut app, &["/"]);
    assert!(app.ui.sidebar_filter_focused);
    draw(&mut app, 120, 36);
    assert!(app.hits.rect_of(&Target::SidebarFilter).is_some());
    press(&mut app, &["n", "e"]);
    app.effects.clear();
    app.tick(Instant::now() + Duration::from_millis(50));
    assert!(!app
        .effects
        .iter()
        .any(|effect| matches!(effect, Effect::Api(ApiCall::SidebarSearch { .. }))));
    app.tick(Instant::now() + Duration::from_millis(200));
    let old = app
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Api(call @ ApiCall::SidebarSearch { .. }) => Some(call.clone()),
            _ => None,
        })
        .expect("debounced search");
    press(&mut app, &["e", "d", "l", "e"]);
    app.apply_done(ActionDone {
        call: old,
        result: Ok(Done {
            search: Some(serde_json::json!({"hits":[{"session_id":SESSION,"snippet":"old"}]})),
            ..Done::default()
        }),
    });
    assert!(app.ui.sidebar_hits.is_none());
    app.effects.clear();
    app.tick(Instant::now() + Duration::from_millis(200));
    let current = app
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Api(call @ ApiCall::SidebarSearch { .. }) => Some(call.clone()),
            _ => None,
        })
        .expect("new search");
    app.apply_done(ActionDone { call: current, result: Ok(Done {
        search: Some(serde_json::json!({"hits":[{"session_id":SESSION,"snippet":"a [needle] here"},{"session_id":"other-project-hit","snippet":"elsewhere"}]})),
        ..Done::default()
    }) });
    assert!(app.side_entries().iter().any(|row| row.id == SESSION));
    assert!(!app
        .side_entries()
        .iter()
        .any(|row| row.id == "other-project-hit"));
    assert_eq!(app.sidebar_snippet(SESSION), Some("a [needle] here"));
    let (_, rows) = draw(&mut app, 120, 36);
    let snippet_row = rows
        .iter()
        .position(|row| row.contains("· a needle here"))
        .expect("snippet rendered");
    let title = &app.state.model.sessions[SESSION].title;
    assert!(
        snippet_row > 0 && rows[snippet_row - 1].contains(title),
        "{rows:?}"
    );
    app.ui.scope_all = true;
    assert!(app
        .side_entries()
        .iter()
        .any(|row| row.id == "other-project-hit"));
}
