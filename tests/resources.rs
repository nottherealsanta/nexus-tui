//! The location strip's kernel and shell counts and their details modal.

mod common;
use common::*;

use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::Target;
use serde_json::json;

fn with_resources() -> nexus_tui::app::App {
    let mut app = empty(opts(Mode::Dark, Tier::TrueColor), (160, 50));
    app.open_session(SESSION);
    app.state.kernels = vec![json!({
        "id": "krn_1", "created_by": SESSION, "created": 9.0, "cell_count": 2,
        "busy": true, "users": [SESSION],
        "variables": [{"name": "answer", "type": "int", "repr": "42"}],
        "cells_clipped": 0
    })];
    app.state.jobs = vec![
        json!({
            "id": "job_1", "session_id": SESSION, "root": SESSION, "command": "sleep 30",
            "directory": "/work/demo", "started": 9.0, "finished": null, "duration_s": 3.0,
            "status": "running", "exit_code": null, "timeout": null,
            "output_chars": 0, "dropped_chars": 0
        }),
        json!({
            "id": "job_2", "session_id": SESSION, "root": SESSION, "command": "printf done",
            "directory": "/work/demo", "started": 5.0, "finished": 6.0, "duration_s": 1.0,
            "status": "done", "exit_code": 0, "timeout": null,
            "output_chars": 4, "dropped_chars": 0
        }),
    ];
    app
}

#[test]
fn indicators_stay_centered_when_working_starts() {
    let mut app = with_resources();
    let (_, rows) = draw(&mut app, 160, 50);
    let line = rows.iter().find(|row| row.contains("1 shell")).unwrap();
    let start = line[..line.find("kernel").unwrap()].chars().count();
    let end = line[..line.find("1 shell").unwrap()].chars().count() + "1 shell".len();
    let center = app.regions.composer.x as usize + app.regions.composer.width as usize / 2;
    assert!(((start + end) / 2).abs_diff(center) <= 1, "{line}");
    busy(&mut app);
    let (_, rows) = draw(&mut app, 160, 50);
    let line = rows.iter().find(|row| row.contains("1 shell")).unwrap();
    assert_eq!(line[..line.find("kernel").unwrap()].chars().count(), start);
}

#[test]
fn strip_counts_and_modal_list() {
    let mut app = with_resources();
    let (_, rows) = draw(&mut app, 160, 50);
    let strip = rows
        .iter()
        .find(|row| row.contains("kernel"))
        .expect("the location strip has a kernel indicator")
        .clone();
    assert!(strip.contains("1 shell"), "strip: {strip:?}");

    let chip = app
        .hits
        .rect_of(&Target::ComposerResources)
        .expect("the counts are clickable");
    click(&mut app, chip.x + chip.width / 2, chip.y);
    let (_, rows) = draw(&mut app, 160, 50);
    let shown = rows.join("\n");
    assert!(!shown.contains("Background shells ("), "{shown}");
    assert!(shown.contains("Kernels · 1"), "{shown}");
    assert!(shown.contains("krn_1"), "{shown}");
    assert!(shown.contains("answer: int = 42"), "{shown}");
    press(&mut app, &["esc"]);
    let (_, rows) = draw(&mut app, 160, 50);
    assert!(!rows.join("\n").contains("Kernels · 1"));
    let chip = app.hits.rect_of(&Target::ComposerShells).unwrap();
    click(&mut app, chip.x, chip.y);
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(app.groups().group_count() == 1, "{shown}");
    assert!(!shown.contains("Kernels · 1"), "{shown}");
    assert!(shown.contains("Shells · 1"), "{shown}");
    assert!(!shown.contains("Background shells ("), "{shown}");
    assert!(shown.contains("$ sleep 30"), "{shown}");
}

#[test]
fn a_user_terminal_tab_adds_no_location_chip() {
    let mut app = with_resources();
    draw(&mut app, 160, 50);
    app.terminal_panel.terminals.push(
        serde_json::from_value(json!({
            "id": "t1", "name": "Shell", "workspace": "/tmp", "status": "running",
            "controller": null, "rows": 24, "cols": 80
        }))
        .unwrap(),
    );
    app.ui
        .groups
        .placements
        .push_back(nexus_tui::app::tabs::Placement::Split(
            nexus_tui::groups::Side::Down,
        ));
    app.terminal_created("t1".into());
    // The session page (and its strip) is the focused group's.
    app.execute("layout.focus_up");
    let (_, rows) = draw(&mut app, 160, 50);
    let shown = rows.join("\n");
    assert!(shown.contains("1 shell"), "{shown}");
    assert!(!shown.contains("terminal shell"), "{shown}");
    assert!(app.hits.rect_of(&Target::ComposerResources).is_some());
}

#[test]
fn background_shell_opens_the_jobs_list_without_a_kernel() {
    let mut app = with_resources();
    app.state.kernels.clear();
    let (_, rows) = draw(&mut app, 160, 50);
    assert!(rows.join("\n").contains("1 shell"));
    let chip = app.hits.rect_of(&Target::ComposerShells).unwrap();
    click(&mut app, chip.x, chip.y);
    assert!(!app.terminal_tab_focused());
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(shown.contains("Shells · 1"), "{shown}");
    assert!(!shown.contains("Background shells ("), "{shown}");
}

#[test]
fn a_running_job_and_a_user_terminal_are_counted_separately() {
    let mut app = with_resources();
    draw(&mut app, 160, 50);
    app.terminal_panel.terminals.push(
        serde_json::from_value(json!({
            "id":"t1", "name":"sleep 30", "workspace":"/tmp", "status":"running",
            "controller":null, "rows":24, "cols":80
        }))
        .unwrap(),
    );
    app.ui
        .groups
        .placements
        .push_back(nexus_tui::app::tabs::Placement::Split(
            nexus_tui::groups::Side::Down,
        ));
    app.terminal_created("t1".into());
    // The user's terminal is a tab; focus goes back to the session to click its chip.
    app.execute("layout.focus_up");
    assert_eq!(app.resource_counts().1, 1);
    let (_, rows) = draw(&mut app, 160, 50);
    let shown = rows.join("\n");
    assert!(!shown.contains("terminal shell"), "{shown}");
    assert!(shown.contains("1 shell"), "{shown}");
}

#[test]
fn no_kernel_or_shell_leaves_the_strip_unmarked() {
    let mut app = empty(opts(Mode::Dark, Tier::TrueColor), (160, 50));
    app.open_session(SESSION);
    let (_, rows) = draw(&mut app, 160, 50);
    assert!(!rows.join("\n").contains("kernel"));
    assert!(!rows.join("\n").contains("0 shell"));
    assert!(app.hits.rect_of(&Target::ComposerResources).is_none());
}

fn stops(app: &nexus_tui::app::App) -> Vec<String> {
    use nexus_tui::actions::ApiCall;
    use nexus_tui::app::Effect;
    app.effects
        .iter()
        .filter_map(|e| match e {
            Effect::Api(ApiCall::StopJob { id }) => Some(id.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_running_shell_can_be_stopped_from_the_modal() {
    let mut app = with_resources();
    draw(&mut app, 160, 50);
    let chip = app.hits.rect_of(&Target::ComposerShells).unwrap();
    click(&mut app, chip.x, chip.y);
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(shown.contains("[stop]"), "{shown}");
    assert!(shown.contains("s stop"), "{shown}");
    // Only the running shell has a stop action.
    assert!(app
        .hits
        .rect_of(&Target::ResourceStop("job_1".into()))
        .is_some());
    assert!(app
        .hits
        .rect_of(&Target::ResourceStop("job_2".into()))
        .is_none());
    // `s` on a finished shell does nothing; on the running one it stops it.
    press(&mut app, &["down"]);
    press(&mut app, &["s"]);
    assert!(stops(&app).is_empty());
    press(&mut app, &["up"]);
    press(&mut app, &["s"]);
    assert_eq!(stops(&app), vec!["job_1".to_owned()]);
    app.effects.clear();
    draw(&mut app, 160, 50);
    let stop = app
        .hits
        .rect_of(&Target::ResourceStop("job_1".into()))
        .unwrap();
    click(&mut app, stop.x + 1, stop.y);
    assert_eq!(stops(&app), vec!["job_1".to_owned()]);
}

#[test]
fn kernels_and_shells_open_their_details_inline() {
    let mut app = with_resources();
    draw(&mut app, 160, 50);
    app.execute("session.resources");
    let shown = draw(&mut app, 160, 50).1.join("\n");
    // The shared list: name and facts, then one cut-off description line.
    assert!(shown.contains("▸ krn_1 · busy · 2 cells"), "{shown}");
    assert!(shown.contains("answer: int = 42"), "{shown}");
    assert!(shown.contains("▸ job_1 · running"), "{shown}");
    assert!(shown.contains("$ sleep 30"), "{shown}");
    assert!(shown.contains("enter details"), "{shown}");
    assert!(!shown.contains("Session:"), "{shown}");
    // Kernels come first; the arrows run over both.
    press(&mut app, &["down", "enter"]);
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(shown.contains("▾ job_1"), "{shown}");
    assert!(shown.contains("Session: "), "{shown}");
    assert!(shown.contains("Directory: /work/demo"), "{shown}");
    assert!(shown.contains("Output: 0 chars"), "{shown}");
    // `s` stops the selected shell, Enter closes its details.
    press(&mut app, &["s"]);
    assert_eq!(stops(&app), vec!["job_1".to_owned()]);
    press(&mut app, &["enter"]);
    assert!(!draw(&mut app, 160, 50).1.join("\n").contains("Session: "));
    // A click on the kernel opens it.
    let row = app
        .hits
        .rect_of(&Target::ResourceEntry(0))
        .expect("the kernel row is clickable");
    click(&mut app, row.x + 2, row.y);
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(shown.contains("▾ krn_1"), "{shown}");
    assert!(shown.contains("Created by"), "{shown}");
}

const PNG_1X1: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

fn with_tabs() -> nexus_tui::app::App {
    let mut app = with_resources();
    app.state.browser_tabs = vec![
        json!({"id": "tab_1", "session": SESSION, "title": "LinkedIn", "url": "https://www.linkedin.com/feed/", "mode": "chrome"}),
        json!({"id": "tab_2", "session": SESSION, "title": "", "url": "https://example.com/", "mode": "own"}),
        json!({"id": "tab_x", "session": "ses_other_tree", "title": "Elsewhere", "url": "https://elsewhere.test/", "mode": "own"}),
    ];
    app
}

fn tab_calls(app: &nexus_tui::app::App) -> Vec<String> {
    use nexus_tui::actions::ApiCall;
    use nexus_tui::app::Effect;
    app.effects
        .iter()
        .filter_map(|e| match e {
            Effect::Api(ApiCall::CloseBrowserTab { id }) => Some(format!("close {id}")),
            Effect::Api(ApiCall::FrontBrowserTab { id }) => Some(format!("front {id}")),
            _ => None,
        })
        .collect()
}

fn previews(app: &nexus_tui::app::App) -> Vec<String> {
    use nexus_tui::app::Effect;
    use nexus_tui::sync::Command;
    app.effects
        .iter()
        .filter_map(|e| match e {
            Effect::Sync(Command::TabPreview(id)) => Some(id.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn the_strip_counts_this_trees_browser_tabs_and_opens_the_filtered_modal() {
    let mut app = with_tabs();
    let (_, rows) = draw(&mut app, 160, 50);
    let strip = rows.iter().find(|row| row.contains("kernel")).unwrap();
    assert!(strip.contains("2 tabs"), "{strip:?}");
    assert!(
        strip.find("1 shell").unwrap() < strip.find("2 tabs").unwrap(),
        "tabs follow the shell count: {strip:?}"
    );
    let chip = app
        .hits
        .rect_of(&Target::ComposerBrowserTabs)
        .expect("clickable");
    click(&mut app, chip.x + 1, chip.y);
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(shown.contains("Browser tabs · 2"), "{shown}");
    assert!(!shown.contains("Browser tabs (2)"), "{shown}");
    assert!(shown.contains("LinkedIn"), "{shown}");
    assert!(shown.contains("https://www.linkedin.com/feed/"), "{shown}");
    // A tab with no title shows its URL; another tree's tab and the kernels are not listed.
    assert!(shown.contains("https://example.com/"), "{shown}");
    assert!(!shown.contains("Elsewhere"), "{shown}");
    assert!(!shown.contains("Kernels (1)"), "{shown}");
    press(&mut app, &["esc"]);
    app.state.browser_tabs.clear();
    let (_, rows) = draw(&mut app, 160, 50);
    assert!(!rows.join("\n").contains(" tab"), "no tabs, no indicator");
    assert!(app.hits.rect_of(&Target::ComposerBrowserTabs).is_none());
}

#[test]
fn the_all_modal_lists_browser_tabs_after_kernels_and_shells() {
    let mut app = with_tabs();
    app.execute("session.resources");
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(
        shown.contains("Kernels, shells and browser tabs"),
        "{shown}"
    );
    let (k, s, t) = (
        shown.find("Kernels (1)").unwrap(),
        shown.find("Background shells").unwrap(),
        shown.find("Browser tabs (2)").unwrap(),
    );
    assert!(k < s && s < t, "{shown}");
    assert!(shown.contains("x close tab"), "{shown}");
    assert!(shown.contains("f front"), "{shown}");
}

#[test]
fn browser_tabs_close_and_front_by_key_and_click() {
    let mut app = with_tabs();
    app.execute("session.resources");
    draw(&mut app, 160, 50);
    // Entries run kernel, 2 shells, then the tabs.
    press(&mut app, &["down", "down", "down"]);
    app.effects.clear();
    press(&mut app, &["f"]);
    assert_eq!(tab_calls(&app), vec!["front tab_1".to_owned()]);
    app.effects.clear();
    press(&mut app, &["x"]);
    assert_eq!(tab_calls(&app), vec!["close tab_1".to_owned()]);
    app.effects.clear();
    // `s` still stops shells only; on a tab it does nothing.
    press(&mut app, &["s"]);
    assert!(stops(&app).is_empty());
    draw(&mut app, 160, 50);
    let close = app
        .hits
        .rect_of(&Target::ResourceTabClose("tab_2".into()))
        .unwrap();
    click(&mut app, close.x + 1, close.y);
    assert_eq!(tab_calls(&app), vec!["close tab_2".to_owned()]);
    app.effects.clear();
    let front = app
        .hits
        .rect_of(&Target::ResourceTabFront("tab_2".into()))
        .unwrap();
    click(&mut app, front.x + 1, front.y);
    assert_eq!(tab_calls(&app), vec!["front tab_2".to_owned()]);
}

#[test]
fn a_refused_bring_to_front_shows_cores_message() {
    use nexus_tui::actions::{ActionDone, ApiCall};
    let mut app = with_tabs();
    app.execute("session.resources");
    app.apply_done(ActionDone {
        call: ApiCall::FrontBrowserTab { id: "tab_2".into() },
        result: Err("the browser is hidden; turn on Show browser window".into()),
    });
    assert!(app.ui.alerts.toasts.iter().any(|t| t
        .text
        .contains("the browser is hidden; turn on Show browser window")));
}

#[test]
fn an_expanded_tab_previews_its_screenshot_and_refreshes_only_while_open() {
    use std::time::{Duration, Instant};
    let mut app = with_tabs();
    app.execute("session.resources");
    draw(&mut app, 160, 50);
    press(&mut app, &["down", "down", "down"]);
    app.effects.clear();
    // Collapsed: no preview is requested.
    let t0 = Instant::now();
    app.tick(t0);
    assert!(previews(&app).is_empty());
    press(&mut app, &["enter"]);
    assert_eq!(
        previews(&app),
        vec!["tab_1".to_owned()],
        "opening asks at once"
    );
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(
        shown.contains("URL: https://www.linkedin.com/feed/"),
        "{shown}"
    );
    assert!(shown.contains("Browser: your Chrome"), "{shown}");
    assert!(shown.contains("preview: loading"), "{shown}");
    // Every ~2 s while expanded.
    app.effects.clear();
    app.tick(t0 + Duration::from_millis(500));
    assert!(previews(&app).is_empty());
    app.tick(t0 + Duration::from_secs(3));
    assert_eq!(previews(&app), vec!["tab_1".to_owned()]);
    // The screenshot arrives and is drawn; a failure shows its reason.
    app.apply_sync(nexus_tui::sync::SyncMsg::TabPreview {
        id: "tab_1".into(),
        data: Ok(PNG_1X1.into()),
    });
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(!shown.contains("preview: loading"), "{shown}");
    app.apply_sync(nexus_tui::sync::SyncMsg::TabPreview {
        id: "tab_1".into(),
        data: Err("the browser is not running".into()),
    });
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(
        shown.contains("preview unavailable: the browser is not running"),
        "{shown}"
    );
    // Collapsing stops it, and so does closing the modal.
    press(&mut app, &["enter"]);
    app.effects.clear();
    app.tick(t0 + Duration::from_secs(10));
    assert!(previews(&app).is_empty());
    press(&mut app, &["enter"]);
    press(&mut app, &["esc"]);
    app.effects.clear();
    app.tick(t0 + Duration::from_secs(20));
    assert!(previews(&app).is_empty());
}

#[test]
fn the_strip_counts_child_sessions_and_the_list_opens_one() {
    let mut app = with_resources();
    let mut child = app.state.model.sessions[SESSION].clone();
    child.id = "ses_child".into();
    child.parent_id = Some(SESSION.into());
    child.title = "Scout the repo".into();
    child.agent = "scout".into();
    child.status = Some("busy".into());
    app.state.model.sessions.insert(child.id.clone(), child);
    let mut done = app.state.model.sessions[SESSION].clone();
    done.id = "ses_done".into();
    done.parent_id = Some(SESSION.into());
    done.title = "Finished scan".into();
    done.agent = "quick".into();
    done.status = Some("done".into());
    app.state.model.sessions.insert(done.id.clone(), done);
    let (_, rows) = draw(&mut app, 160, 50);
    let strip = rows.iter().find(|row| row.contains("kernel")).unwrap();
    assert!(strip.contains("1/2 subagents"), "{strip:?}");
    let chip = app
        .hits
        .rect_of(&Target::ComposerSubagents)
        .expect("clickable");
    click(&mut app, chip.x + 1, chip.y);
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(shown.contains("Subagents · 1/2"), "{shown}");
    assert!(
        shown.contains("Scout the repo") && shown.contains("Finished scan"),
        "{shown}"
    );
    assert!(!shown.contains("parent session"), "{shown}");
    assert!(shown.contains("scout"), "{shown}");
    assert!(!shown.contains("Kernels (1)"), "{shown}");
    // No parent/back row: selection starts on the first child.
    press(&mut app, &["enter"]);
    assert_eq!(app.viewed_id(), Some("ses_child"));
    // The chip counts the whole tree, so it stays on a child view; opening it returns to the tree.
    let (_, rows) = draw(&mut app, 160, 50);
    assert!(rows.join("\n").contains("Scout the repo"));
    assert!(app.hits.rect_of(&Target::ComposerSubagents).is_some());
    app.execute("session.subagents");
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(shown.contains("Subagents · 1/2"), "{shown}");
    assert!(!shown.contains("parent session"), "{shown}");
}

#[test]
fn the_subagents_chip_and_header_show_zero_working() {
    let mut app = with_resources();
    for id in ["ses_one", "ses_two"] {
        let mut child = app.state.model.sessions[SESSION].clone();
        child.id = id.into();
        child.parent_id = Some(SESSION.into());
        child.title = format!("Child {id}");
        child.agent = "scout".into();
        child.status = Some("done".into());
        app.state.model.sessions.insert(child.id.clone(), child);
    }
    let (_, rows) = draw(&mut app, 160, 50);
    let strip = rows.iter().find(|row| row.contains("kernel")).unwrap();
    assert!(strip.contains("0/2 subagents"), "{strip:?}");
    let chip = app
        .hits
        .rect_of(&Target::ComposerSubagents)
        .expect("clickable");
    click(&mut app, chip.x + 1, chip.y);
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(shown.contains("Subagents · 0/2"), "{shown}");
    assert!(!shown.contains("parent session"), "{shown}");
}

#[test]
fn a_chip_opens_a_popup_anchored_above_the_location_line() {
    // Wide screen: the popup's left edge aligns with the clicked chip's x.
    let mut app = with_tabs();
    draw(&mut app, 160, 50);
    let chip = app.hits.rect_of(&Target::ComposerShells).unwrap();
    click(&mut app, chip.x, chip.y);
    let (_, rows) = draw(&mut app, 160, 50);
    let title_row = rows
        .iter()
        .position(|row| row.contains("Shells · 1 · 1 done"))
        .expect("the popup title is in the border");
    let bottom_row = rows
        .iter()
        .position(|row| row.contains('╰'))
        .expect("the popup has a bottom border");
    assert_eq!(bottom_row as u16 + 1, chip.y, "popup sits above the chip");
    assert!(title_row < bottom_row, "{title_row} {bottom_row}");
    let left = rows[title_row].chars().position(|c| c == '╭').unwrap() as u16;
    assert_eq!(left, chip.x, "popup left aligns with the clicked chip");
    let shown = rows.join("\n");
    assert!(
        !shown.contains("Background shells ("),
        "no inner heading in the popup"
    );
    assert!(!shown.contains("Kernels (1)"), "filtered to shells");

    // 120 columns: the full-width popup end-aligns to the chip's right edge.
    let mut app = with_tabs();
    draw(&mut app, 120, 36);
    for target in [Target::ComposerShells, Target::ComposerBrowserTabs] {
        let chip = app.hits.rect_of(&target).unwrap();
        click(&mut app, chip.x, chip.y);
        let (_, rows) = draw(&mut app, 120, 36);
        let title = match target {
            Target::ComposerShells => "Shells · 1",
            _ => "Browser tabs · 2",
        };
        let title_row = rows
            .iter()
            .position(|row| row.contains(title))
            .expect("the popup title is in the border");
        let right = rows[title_row].chars().position(|c| c == '╮').unwrap() as u16;
        let left = rows[title_row].chars().position(|c| c == '╭').unwrap() as u16;
        assert_eq!(right - left + 1, 70, "popup keeps its full width");
        assert!(
            right == chip.x + chip.width - 1 || left == 0,
            "popup right aligns with the chip or is clamped at the screen edge: popup {left}..{right}, chip {:?}",
            chip
        );
        press(&mut app, &["esc"]);
        draw(&mut app, 120, 36);
    }
}

#[test]
fn clicking_the_same_chip_closes_it_and_another_switches_kind() {
    let mut app = with_tabs();
    draw(&mut app, 160, 50);
    let shells = app.hits.rect_of(&Target::ComposerShells).unwrap();
    click(&mut app, shells.x, shells.y);
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(shown.contains("Shells · 1"), "{shown}");
    let shells = app.hits.rect_of(&Target::ComposerShells).unwrap();
    click(&mut app, shells.x, shells.y);
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(
        !shown.contains("Shells · 1"),
        "clicking the same chip closes it: {shown}"
    );
    let tabs = app.hits.rect_of(&Target::ComposerBrowserTabs).unwrap();
    click(&mut app, tabs.x, tabs.y);
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(shown.contains("Browser tabs · 2"), "{shown}");
    let kernels = app.hits.rect_of(&Target::ComposerResources).unwrap();
    click(&mut app, kernels.x, kernels.y);
    let (_, rows) = draw(&mut app, 160, 50);
    let shown = rows.join("\n");
    assert!(shown.contains("Kernels · 1"), "{shown}");
    assert!(!shown.contains("Browser tabs · 2"), "{shown}");
    let title = rows.iter().position(|r| r.contains("Kernels · 1")).unwrap();
    let chip = app.hits.rect_of(&Target::ComposerResources).unwrap();
    let left = rows[title].chars().position(|c| c == '╭').unwrap() as u16;
    assert!(left <= chip.x && chip.x - left < 64);
    click(&mut app, 2, 2);
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(
        !shown.contains("Kernels · 1"),
        "outside click closes the popup: {shown}"
    );
}

#[test]
fn session_resources_stays_centered() {
    let mut app = with_tabs();
    app.execute("session.resources");
    let (_, rows) = draw(&mut app, 160, 50);
    let row = rows
        .iter()
        .position(|r| r.contains("Kernels, shells and browser tabs"))
        .unwrap();
    let x = rows[row].chars().position(|c| c == 'K').unwrap();
    // Centred MODAL_LARGE (88 wide) on 160: x = 36, content starts at x + 2.
    assert_eq!(x, 38, "{}", rows[row]);
    assert!(!rows[row].contains('╭'));
}

fn kernel_fetches(app: &nexus_tui::app::App) -> Vec<String> {
    use nexus_tui::app::Effect;
    use nexus_tui::sync::Command;
    app.effects
        .iter()
        .filter_map(|e| match e {
            Effect::Sync(Command::KernelDetails(id)) => Some(id.clone()),
            _ => None,
        })
        .collect()
}

fn kernel_deletes(app: &nexus_tui::app::App) -> Vec<String> {
    use nexus_tui::actions::ApiCall;
    use nexus_tui::app::Effect;
    app.effects
        .iter()
        .filter_map(|e| match e {
            Effect::Api(ApiCall::DeleteKernel { id }) => Some(id.clone()),
            _ => None,
        })
        .collect()
}

fn wall_ago(secs: f64) -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
        - secs
}

fn kernel_data() -> serde_json::Value {
    json!({
        "id": "krn_1", "created_by": SESSION, "users": [SESSION], "busy": true,
        "cell_count": 5, "cells_clipped": 1, "created": 9.0, "last_used": 500.0,
        "last_used_at": wall_ago(120.0),
        "variables": [
            {"name": "answer", "type": "int", "repr": "42"},
            {"name": "score", "type": "float", "repr": "0.5"}
        ],
        "cells": [
            {"number": 4, "session_id": SESSION, "code": "score = 0.5\nprint(score)", "started": 9.0, "duration_s": 1.25, "calls": []},
            {"number": 5, "session_id": SESSION, "code": "1/0", "started": 10.0, "duration_s": 0.02, "error": "ZeroDivisionError: division by zero\nline two", "calls": []}
        ]
    })
}

#[test]
fn clicking_a_kernel_opens_and_fetches_its_details_once() {
    let mut app = with_resources();
    draw(&mut app, 160, 50);
    app.execute("session.resources");
    draw(&mut app, 160, 50);
    assert!(
        kernel_fetches(&app).is_empty(),
        "nothing fetched before opening"
    );
    press(&mut app, &["enter"]);
    assert_eq!(kernel_fetches(&app), vec!["krn_1".to_owned()]);
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(shown.contains("Recent cells: Loading…"), "{shown}");
    assert!(shown.contains("[delete]"), "{shown}");
    // The detail arrives: variables and the newest retained cells, first line of code only.
    app.effects.clear();
    app.apply_sync(nexus_tui::sync::SyncMsg::KernelDetails {
        id: "krn_1".into(),
        data: Ok(kernel_data()),
    });
    let shown = draw(&mut app, 160, 50).1.join("\n");
    for expected in [
        "Kernel krn_1 · busy",
        "Created: ",
        "Last used: 2m",
        "Created by: ",
        "Also used by: No other sessions",
        "Variables:",
        "answer: int = 42",
        "score: float = 0.5",
        "Cells: 5 · 1 earlier cell not retained",
        "Recent cells:",
        "In [4] ok 1.2s",
        "score = 0.5",
        "In [5] error 0.0s",
        "1/0",
        "ZeroDivisionError: division by zero",
    ] {
        assert!(shown.contains(expected), "missing {expected:?}: {shown}");
    }
    assert!(
        !shown.contains("print(score)"),
        "only the first code line: {shown}"
    );
    assert!(
        !shown.contains("line two"),
        "only the first error line: {shown}"
    );
    // Closing and reopening uses the cached detail.
    press(&mut app, &["enter"]);
    app.effects.clear();
    press(&mut app, &["enter"]);
    assert!(
        kernel_fetches(&app).is_empty(),
        "cached kernel is not fetched again"
    );
    // A kernel without the wall-clock field says so rather than inventing a time.
    let mut old = kernel_data();
    old.as_object_mut().unwrap().remove("last_used_at");
    app.apply_sync(nexus_tui::sync::SyncMsg::KernelDetails {
        id: "krn_1".into(),
        data: Ok(old),
    });
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(shown.contains("Last used: Not reported"), "{shown}");
    // A failed read names the error instead of loading forever.
    app.apply_sync(nexus_tui::sync::SyncMsg::KernelDetails {
        id: "krn_1".into(),
        data: Err("Core is restarting".into()),
    });
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(
        shown.contains("Could not read the kernel: Core is restarting"),
        "{shown}"
    );
    // A kernel that leaves the live list loses its cached details.
    app.apply_sync(nexus_tui::sync::SyncMsg::Resources {
        kernels: Ok(vec![
            json!({"id": "krn_2", "created_by": SESSION, "created": 9.0, "cell_count": 0}),
        ]),
        jobs: Ok(vec![]),
        tabs: Ok(vec![]),
    });
    assert!(!app.state.kernel_details.contains_key("krn_1"));
}

#[test]
fn the_single_kernel_chip_opens_its_details_and_caches_them() {
    let mut app = with_resources();
    draw(&mut app, 160, 50);
    let chip = app.hits.rect_of(&Target::ComposerResources).unwrap();
    click(&mut app, chip.x, chip.y);
    assert_eq!(kernel_fetches(&app), vec!["krn_1".to_owned()]);
    app.effects.clear();
    app.apply_sync(nexus_tui::sync::SyncMsg::KernelDetails {
        id: "krn_1".into(),
        data: Ok(kernel_data()),
    });
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(shown.contains("Kernels · 1"), "{shown}");
    assert!(
        shown.contains("[delete]") && shown.contains("d delete kernel"),
        "{shown}"
    );
    assert!(shown.contains("In [4] ok 1.2s"), "{shown}");
    // Closing and reopening the chip keeps the fetched details.
    let chip = app.hits.rect_of(&Target::ComposerResources).unwrap();
    click(&mut app, chip.x, chip.y);
    draw(&mut app, 160, 50);
    app.effects.clear();
    let chip = app.hits.rect_of(&Target::ComposerResources).unwrap();
    click(&mut app, chip.x, chip.y);
    assert!(kernel_fetches(&app).is_empty(), "{:?}", app.effects);
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(shown.contains("In [4] ok 1.2s"), "{shown}");
}

#[test]
fn deleting_a_kernel_confirms_first_then_calls_core() {
    use nexus_tui::ui::Confirmed;
    let mut app = with_resources();
    draw(&mut app, 160, 50);
    app.execute("session.resources");
    draw(&mut app, 160, 50);
    press(&mut app, &["enter"]);
    app.effects.clear();
    press(&mut app, &["d"]);
    assert!(matches!(
        app.ui.dialog.as_ref().map(|d| &d.action),
        Some(Confirmed::DeleteKernel(id)) if id == "krn_1"
    ));
    assert_eq!(
        app.ui.dialog.as_ref().unwrap().button,
        0,
        "Cancel is the default"
    );
    assert!(
        kernel_deletes(&app).is_empty(),
        "nothing deleted before the answer"
    );
    press(&mut app, &["enter"]);
    assert!(app.ui.dialog.is_none());
    assert!(kernel_deletes(&app).is_empty());
    // The inline `[delete]` action asks the same question; choosing Delete confirms it.
    draw(&mut app, 160, 50);
    let delete = app
        .hits
        .rect_of(&Target::ResourceKernelDelete("krn_1".into()))
        .expect("the open kernel offers [delete]");
    click(&mut app, delete.x + 1, delete.y);
    assert!(matches!(
        app.ui.dialog.as_ref().map(|d| &d.action),
        Some(Confirmed::DeleteKernel(id)) if id == "krn_1"
    ));
    press(&mut app, &["right", "enter"]);
    assert_eq!(kernel_deletes(&app), vec!["krn_1".to_owned()]);
    assert!(app.ui.dialog.is_none());
}
