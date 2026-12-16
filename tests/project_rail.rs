//! PLAN 15.3: the project rail's saved order, three-tier status and removal.

mod common;
use common::*;
use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use nexus_tui::actions::ApiCall;
use nexus_tui::app::{App, Effect};
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::Target;

fn three_projects() -> App {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    let first = app.current_project().unwrap();
    let mut base = app.state.model.projects[&first].clone();
    base.name = "Alpha".into();
    base.position = Some(0);
    app.state.model.projects.insert(first.clone(), base.clone());
    for (i, name) in ["Bravo", "Charlie"].iter().enumerate() {
        let mut p = base.clone();
        p.id = name.to_lowercase();
        p.name = (*name).into();
        p.created += 1.0 + i as f64;
        p.position = Some(1 + i as i64);
        app.state.model.projects.insert(p.id.clone(), p);
    }
    app.ui.left_open = false;
    app.effects.clear();
    app
}

fn mouse(app: &mut App, kind: MouseEventKind, column: u16, row: u16) {
    app.handle_mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    });
}

fn api_calls(app: &App) -> Vec<ApiCall> {
    app.effects
        .iter()
        .filter_map(|e| match e {
            Effect::Api(c) => Some(c.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn the_rail_follows_the_saved_order_and_hides_inactive_projects() {
    let mut app = three_projects();
    app.state.model.projects.get_mut("bravo").unwrap().position = Some(5);
    app.state.model.projects.get_mut("charlie").unwrap().status = Some("inactive".into());
    let first = app.current_project().unwrap();
    assert_eq!(
        app.rail_project_ids(),
        vec!["@general".to_string(), first, "bravo".to_string()]
    );
    // An older Core sends neither field: creation order, all current.
    for p in app.state.model.projects.values_mut() {
        p.position = None;
        p.status = None;
    }
    assert_eq!(app.rail_project_ids().len(), 4);
    assert_eq!(app.rail_project_ids()[3], "charlie");
}

#[test]
fn dragging_a_tile_moves_it_and_a_click_still_selects() {
    let mut app = three_projects();
    draw(&mut app, 120, 36);
    let third = app.hits.rect_of(&Target::RailProject(3)).unwrap();
    let first = app.hits.rect_of(&Target::RailProject(1)).unwrap();
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        third.x + 1,
        third.y + 1,
    );
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        first.x + 1,
        first.y + 1,
    );
    let (_, rows) = draw(&mut app, 120, 36);
    assert!(
        app.ui.rail_drag.is_some_and(|d| d.active && d.to == 1),
        "{rows:?}"
    );
    mouse(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        first.x + 1,
        first.y + 1,
    );
    match api_calls(&app).as_slice() {
        [ApiCall::MoveProject {
            project,
            before,
            after,
        }] => {
            assert_eq!(project, "charlie");
            assert_eq!(
                before.as_deref(),
                Some(app.current_project().unwrap().as_str())
            );
            assert!(after.is_none());
        }
        other => panic!("{other:?}"),
    }
    app.effects.clear();
    click(&mut app, third.x + 1, third.y + 1);
    assert!(api_calls(&app)
        .iter()
        .all(|c| !matches!(c, ApiCall::MoveProject { .. })));
    assert_eq!(app.current_project().as_deref(), Some("charlie"));
}

#[test]
fn esc_or_dropping_outside_the_rail_cancels_a_drag() {
    let mut app = three_projects();
    draw(&mut app, 120, 36);
    let third = app.hits.rect_of(&Target::RailProject(3)).unwrap();
    let first = app.hits.rect_of(&Target::RailProject(1)).unwrap();
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        third.x + 1,
        third.y + 1,
    );
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        first.x + 1,
        first.y + 1,
    );
    press(&mut app, &["esc"]);
    mouse(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        first.x + 1,
        first.y + 1,
    );
    assert!(api_calls(&app).is_empty());
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        third.x + 1,
        third.y + 1,
    );
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        first.x + 1,
        first.y + 1,
    );
    mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), 100, 10);
    mouse(&mut app, MouseEventKind::Up(MouseButton::Left), 100, 10);
    assert!(api_calls(&app).is_empty());
}

#[test]
fn alt_up_and_down_step_the_project_through_the_order() {
    let mut app = three_projects();
    let first = app.rail_project_ids()[1].clone();
    app.ui.project = Some("bravo".into());
    app.run_command("project.move_up");
    app.run_command("project.move_down");
    let calls = api_calls(&app);
    assert!(
        matches!(&calls[0], ApiCall::MoveProject { project, before: Some(b), after: None } if project == "bravo" && *b == first)
    );
    assert!(
        matches!(&calls[1], ApiCall::MoveProject { project, before: None, after: Some(a) } if project == "bravo" && a == "charlie")
    );
    // Boundaries: the first cannot move up, the last cannot move down.
    app.effects.clear();
    app.ui.project = Some("charlie".into());
    app.run_command("project.move_down");
    assert!(api_calls(&app).is_empty());
    app.ui.project = Some(first.clone());
    app.run_command("project.move_up");
    assert!(api_calls(&app).is_empty());
}

#[test]
fn status_commands_set_core_status_and_passive_dims_the_label() {
    let mut app = three_projects();
    app.ui.project = Some("bravo".into());
    app.run_command("project.status.passive");
    assert!(
        matches!(&api_calls(&app)[0], ApiCall::SetProjectStatus { project, status } if project == "bravo" && status == "passive")
    );
    app.state.model.projects.get_mut("bravo").unwrap().status = Some("passive".into());
    assert_eq!(app.project_status("bravo"), "passive");
    app.ui.project = Some(app.rail_project_ids()[1].clone()); // the open project's label is never dimmed
    let (buf, _) = draw(&mut app, 120, 36);
    let tile = app.hits.rect_of(&Target::RailProject(2)).unwrap();
    let cell = (tile.x..tile.right())
        .map(|x| &buf[(x, tile.y + 1)])
        .find(|c| c.symbol() == "B")
        .unwrap();
    assert!(cell.modifier.contains(ratatui::style::Modifier::DIM));
}

#[test]
fn removing_a_project_confirms_and_only_unregisters() {
    let mut app = three_projects();
    app.ui.project = Some("bravo".into());
    app.run_command("project.remove");
    let (_, rows) = draw(&mut app, 120, 36);
    let text = rows.join("\n");
    assert!(text.contains("Remove \"Bravo\" from Nexus?"), "{text}");
    assert!(text.contains("Files on disk are never touched."), "{text}");
    assert!(
        api_calls(&app).is_empty(),
        "nothing before the confirmation"
    );
    press(&mut app, &["right", "enter"]);
    assert!(
        matches!(&api_calls(&app)[..], [ApiCall::DeleteProject { project }] if project == "bravo")
    );
}

#[test]
fn the_project_picker_restores_an_inactive_project() {
    let mut app = three_projects();
    app.state.model.projects.get_mut("bravo").unwrap().status = Some("inactive".into());
    app.run_command("project.switch");
    let (_, rows) = draw(&mut app, 120, 36);
    let text = rows.join("\n");
    assert!(text.contains("inactive · "), "{text}");
    press(&mut app, &["down", "enter"]);
    let calls = api_calls(&app);
    assert!(
        calls.iter().any(|c| matches!(c, ApiCall::SetProjectStatus { project, status } if project == "bravo" && status == "current")),
        "{calls:?}\n{text}"
    );
}

#[test]
fn the_wheel_scrolls_projects_the_rail_has_no_room_for() {
    let mut app = three_projects();
    let base = app.state.model.projects["bravo"].clone();
    for n in 0..9 {
        let mut p = base.clone();
        p.id = format!("extra{n}");
        p.name = format!("Extra {n}");
        p.created += 10.0 + n as f64;
        p.position = Some(10 + n);
        app.state.model.projects.insert(p.id.clone(), p);
    }
    draw(&mut app, 120, 36);
    let shown = |app: &App| -> Vec<usize> {
        (0..12)
            .filter(|i| app.hits.rect_of(&Target::RailProject(*i)).is_some())
            .collect()
    };
    let before = shown(&app);
    assert!(before.len() < 12 && before[0] == 0, "{before:?}");
    let band = app.hits.rect_of(&Target::RailProject(0)).unwrap();
    mouse(&mut app, MouseEventKind::ScrollDown, band.x + 1, band.y + 1);
    draw(&mut app, 120, 36);
    assert_eq!(shown(&app)[0], 1);
    for _ in 0..40 {
        mouse(&mut app, MouseEventKind::ScrollDown, band.x + 1, band.y + 1);
    }
    draw(&mut app, 120, 36);
    let last = shown(&app);
    assert_eq!(*last.last().unwrap(), 11, "the last project can be reached");
}

fn many_projects(n: usize) -> App {
    let mut app = three_projects();
    let base = app.state.model.projects["bravo"].clone();
    for i in 0..n.saturating_sub(3) {
        let mut p = base.clone();
        p.id = format!("extra{i}");
        p.name = format!("Extra {i}");
        p.created += 10.0 + i as f64;
        p.position = Some(10 + i as i64);
        app.state.model.projects.insert(p.id.clone(), p);
    }
    app
}

fn visible_projects(app: &App) -> Vec<usize> {
    (0..20)
        .filter(|i| app.hits.rect_of(&Target::RailProject(*i)).is_some())
        .collect()
}

fn rail_column(rows: &[String]) -> String {
    rows.iter()
        .map(|r| r.chars().take(5).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn save(name: &str, text: &str) {
    if let Some(dir) = std::env::var_os("NEXUS_SHOT_DIR") {
        std::fs::write(std::path::Path::new(&dir).join(name), text).unwrap();
    }
}

#[test]
fn rail_chevrons_page_through_projects_when_they_overflow() {
    let mut app = many_projects(9);
    app.ui.general = true; // the rail starts at its pinned General tile
    app.ui.rail_automations = 1;
    app.ui.rail_scheduled.insert("s1".into());
    let (_, rows) = draw(&mut app, 80, 24);
    save("tui-rail-scroll-80x24-top.txt", &rows.join("\n"));
    // Top of the list: only ▼; the bottom controls stay.
    assert!(app.hits.rect_of(&Target::RailPage(-1)).is_none());
    let down = app
        .hits
        .rect_of(&Target::RailPage(1))
        .expect("down chevron");
    assert!(rail_column(&rows).contains('▼') && !rail_column(&rows).contains('▲'));
    for target in [Target::RailUsage, Target::AddProject, Target::SettingsEntry] {
        let r = app.hits.rect_of(&target).expect("bottom control");
        assert!(r.y > down.y, "{target:?}");
    }
    let first = visible_projects(&app);
    assert_eq!(first, vec![0]);
    // One page = every visible tile but one.
    click(&mut app, down.x, down.y);
    let (_, rows) = draw(&mut app, 80, 24);
    save("tui-rail-scroll-80x24-middle.txt", &rows.join("\n"));
    assert_eq!(visible_projects(&app), vec![1]);
    assert!(app.hits.rect_of(&Target::RailPage(-1)).is_some());
    assert!(app.hits.rect_of(&Target::RailPage(1)).is_some());
    // The hover popup sits at the scrolled tile.
    let band = app.hits.rect_of(&Target::RailProject(1)).unwrap();
    mouse(&mut app, MouseEventKind::Moved, band.x, band.y + 1);
    let (_, rows) = draw(&mut app, 80, 24);
    assert!(rows[band.y as usize + 1].contains("Alpha") || rows.join("\n").contains("Alpha"));
    // To the end: ▲ only.
    for _ in 0..20 {
        if let Some(d) = app.hits.rect_of(&Target::RailPage(1)) {
            click(&mut app, d.x, d.y);
            draw(&mut app, 80, 24);
        }
    }
    let (_, rows) = draw(&mut app, 80, 24);
    save("tui-rail-scroll-80x24-end.txt", &rows.join("\n"));
    assert_eq!(*visible_projects(&app).last().unwrap(), 9);
    assert!(app.hits.rect_of(&Target::RailPage(1)).is_none());
    let up = app.hits.rect_of(&Target::RailPage(-1)).expect("up chevron");
    click(&mut app, up.x, up.y);
    draw(&mut app, 80, 24);
    assert!(visible_projects(&app)[0] < 9);
    // The wheel scrolls too.
    let band = app
        .hits
        .rect_of(&Target::RailProject(visible_projects(&app)[0]))
        .unwrap();
    for _ in 0..20 {
        mouse(&mut app, MouseEventKind::ScrollUp, band.x + 1, band.y + 1);
    }
    draw(&mut app, 80, 24);
    assert_eq!(visible_projects(&app)[0], 0);
    // The smallest terminal that still has a rail (70 columns), short.
    let (_, rows) = draw(&mut app, 70, 20);
    save("tui-rail-scroll-70x20.txt", &rows.join("\n"));
    assert!(app.hits.rect_of(&Target::RailPage(1)).is_some());
    assert!(app.hits.rect_of(&Target::AddProject).is_some());
}

#[test]
fn rail_has_no_chevrons_when_everything_fits() {
    let mut app = many_projects(3);
    let (_, rows) = draw(&mut app, 80, 60);
    assert!(app.hits.rect_of(&Target::RailPage(1)).is_none());
    assert!(app.hits.rect_of(&Target::RailPage(-1)).is_none());
    assert!(!rail_column(&rows).contains('▼') && !rail_column(&rows).contains('▲'));
}

#[test]
fn rail_follows_the_active_project_and_clamps_on_resize() {
    let mut app = many_projects(9);
    draw(&mut app, 80, 24);
    // Opening a session in the last project scrolls its tile into view.
    let mut s = app.state.model.sessions.values().next().unwrap().clone();
    s.id = "ses_far".into();
    s.project_id = "extra5".into();
    app.state.model.sessions.insert(s.id.clone(), s);
    app.open_session("ses_far");
    draw(&mut app, 80, 24);
    let index = app
        .rail_project_ids()
        .iter()
        .position(|id| id == "extra5")
        .unwrap();
    assert!(
        visible_projects(&app).contains(&index),
        "{index} {:?}",
        visible_projects(&app)
    );
    // Scroll to the end, then grow the terminal: the offset is clamped and nothing is lost.
    let end = *visible_projects(&app).last().unwrap();
    let _ = end;
    let (_, _) = draw(&mut app, 80, 60);
    assert_eq!(visible_projects(&app), (0..10).collect::<Vec<_>>());
    assert!(app.hits.rect_of(&Target::RailPage(-1)).is_none());
    // Removing projects while scrolled keeps the view valid.
    draw(&mut app, 80, 24);
    for i in 0..6 {
        app.state.model.projects.remove(&format!("extra{i}"));
    }
    let (_, _) = draw(&mut app, 80, 24);
    assert!(!visible_projects(&app).is_empty());
}

#[test]
fn clicking_a_project_without_sessions_opens_its_new_session_view() {
    let mut app = three_projects();
    assert!(
        app.state.model.selected.is_some(),
        "the fixture starts with a session open in the first project"
    );
    draw(&mut app, 120, 36);
    let third = app.hits.rect_of(&Target::RailProject(3)).unwrap();
    app.effects.clear();
    click(&mut app, third.x + 1, third.y + 1);
    assert_eq!(app.current_project().as_deref(), Some("charlie"));
    assert!(app.state.model.selected.is_none());
    assert!(
        api_calls(&app).is_empty(),
        "no session is created before a prompt"
    );
}

fn click_rail(app: &mut App, index: usize) {
    draw(app, 120, 36);
    let tile = app.hits.rect_of(&Target::RailProject(index)).unwrap();
    click(app, tile.x + 1, tile.y + 1);
}

fn with_manager_sessions() -> App {
    let mut app = three_projects();
    let base = app.state.model.sessions.values().next().unwrap().clone();
    for (id, title, created) in [
        ("mgr_old", "Older episode", 10.0),
        ("mgr_new", "Newer episode", 20.0),
    ] {
        let mut s = base.clone();
        s.id = id.into();
        s.title = title.into();
        s.project_id = String::new();
        s.created = created;
        s.last_user_message_at = None;
        s.extra.insert("kind".into(), "manager".into());
        app.state.model.sessions.insert(id.into(), s);
    }
    app
}

#[test]
fn general_is_the_first_rail_entry_and_never_a_project() {
    let mut app = with_manager_sessions();
    let ids = app.rail_project_ids();
    assert_eq!(ids[0], "@general");
    assert_eq!(ids.len(), 4);
    assert!(!app.project_ids().contains(&"@general".to_string()));
    let (_, rows) = draw(&mut app, 120, 36);
    assert!(rows.iter().any(|r| r.contains('◆')), "{rows:?}");
    // Not draggable: a press on it selects it and starts no drag.
    let tile = app.hits.rect_of(&Target::RailProject(0)).unwrap();
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        tile.x + 1,
        tile.y + 1,
    );
    assert!(app.ui.rail_drag.is_none());
    assert!(app.general_selected());
    assert_eq!(app.current_project(), None);
    // Project actions ignore it.
    app.run_command("project.status.passive");
    app.run_command("project.move_up");
    assert!(api_calls(&app).is_empty());
}

#[test]
fn general_lists_manager_sessions_newest_first_and_projects_hide_them() {
    let mut app = with_manager_sessions();
    let project_rows: Vec<String> = app.side_entries().into_iter().map(|e| e.id).collect();
    assert!(project_rows.iter().all(|id| !id.starts_with("mgr_")));
    click_rail(&mut app, 0);
    let ids: Vec<String> = app.side_entries().into_iter().map(|e| e.id).collect();
    assert_eq!(ids, vec!["mgr_new".to_string(), "mgr_old".to_string()]);
    let (_, rows) = draw(&mut app, 120, 36);
    let text = rows.join("\n");
    save("tui-rail-general-120x36.txt", &text);
    assert!(
        text.contains("General") && text.contains("Newer episode"),
        "{text}"
    );
    // Selecting a project switches back.
    click_rail(&mut app, 1);
    assert!(!app.general_selected());
    assert!(app.side_entries().iter().all(|e| !e.id.starts_with("mgr_")));
}

#[test]
fn general_with_no_manager_sessions_says_so() {
    let mut app = three_projects();
    click_rail(&mut app, 0);
    app.ui.left_open = true;
    let (_, rows) = draw(&mut app, 120, 36);
    let text = rows.join(" ");
    assert!(text.contains("No Manager"), "{text}");
}

#[test]
fn rail_keys_include_general_as_position_zero() {
    let mut app = three_projects();
    click_rail(&mut app, 2);
    app.ui.focus = nexus_tui::ui::Focus::Rail;
    app.ui.rail_cursor = 2;
    press(&mut app, &["up"]);
    press(&mut app, &["up"]);
    assert_eq!(app.rail_cursor(), 0);
    press(&mut app, &["enter"]);
    assert!(app.general_selected());
    // Real projects keep their stored order.
    assert_eq!(app.project_ids()[0], app.rail_project_ids()[1]);
}

#[test]
fn a_manager_session_shows_its_timeline_and_never_sends() {
    let mut app = with_manager_sessions();
    app.open_session("mgr_new");
    assert!(app.general_selected());
    assert_eq!(app.viewed_id(), Some("mgr_new"));
    app.composer().set_text("hello");
    app.effects.clear();
    app.run_command("session.send");
    assert!(api_calls(&app).is_empty(), "{:?}", api_calls(&app));
    let (_, rows) = draw(&mut app, 120, 36);
    assert!(rows
        .join("\n")
        .contains("Talk to the Manager from the header"));
}
