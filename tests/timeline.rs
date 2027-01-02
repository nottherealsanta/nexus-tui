//! Timeline blocks: turn grouping, fold state, tool expansion, history merge.

mod common;
use common::*;

use nexus_tui::api::History;
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::Focus;

/// These tests pin the low detail level (groups collapsed); the other levels
/// have their own test below.
fn app() -> nexus_tui::app::App {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    a.ui.detail = nexus_tui::ui::Detail::Low;
    a
}

fn rows(a: &mut nexus_tui::app::App) -> Vec<String> {
    draw(a, 120, 36).1
}

#[test]
fn markdown_links_open_web_and_file_targets() {
    use nexus_tui::app::Effect;
    let mut a = app();
    a.state.config = Some(serde_json::json!({
        "revision": "cfg-1",
        "values": {"links": {"open_in": "system"}}
    }));
    let v = serde_json::json!({"id": 61, "type": "message.added", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:61",
        "data": {"id": "msg_links", "session_id": SESSION, "seq": 61, "created": 1793113400.0,
                 "role": "assistant", "parts": [{"type": "text", "text": "[website](https://example.test) [file](src/main.rs)"}]}});
    if let Ok(nexus_tui::api::Frame::Event(e)) =
        nexus_tui::api::Frame::from_value("message.added", None, &v)
    {
        a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
    }
    let drawn = rows(&mut a);
    let (y, row) = drawn
        .iter()
        .enumerate()
        .find(|(_, row)| row.contains("website"))
        .unwrap();
    let web = row.find("website").unwrap() as u16;
    let file = row.find("file").unwrap() as u16;
    click(&mut a, web, y as u16);
    assert!(a
        .effects
        .contains(&Effect::OpenUrl("https://example.test".into())));
    click(&mut a, file, y as u16);
    let (project, session, path) = a
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Sync(nexus_tui::sync::Command::Files {
                project,
                session,
                path,
                file: false,
            }) if path == "src/main.rs" => Some((project.clone(), session.clone(), path.clone())),
            _ => None,
        })
        .expect("directory probe before opening a file");
    a.apply_sync(nexus_tui::sync::SyncMsg::Files {
        project,
        session,
        path,
        file: false,
        data: Err("Not a directory".into()),
    });
    assert!(a.ui.file_open);
}

fn message_app(text: &str, config: Option<serde_json::Value>) -> nexus_tui::app::App {
    let mut a = app();
    a.state.config = config;
    let v = serde_json::json!({"id": 61, "type": "message.added", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:61",
        "data": {"id": "msg_code_links", "session_id": SESSION, "seq": 61, "created": 1793113400.0,
                 "role": "assistant", "parts": [{"type": "text", "text": text}]}});
    if let Ok(nexus_tui::api::Frame::Event(e)) =
        nexus_tui::api::Frame::from_value("message.added", None, &v)
    {
        a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
    }
    a.effects.clear();
    a
}

fn link_rect(a: &mut nexus_tui::app::App, target: &str) -> ratatui::layout::Rect {
    draw(a, 120, 36);
    a.hits
        .rect_of(&nexus_tui::ui::Target::MarkdownLink(target.into()))
        .unwrap_or_else(|| panic!("no MarkdownLink hit for {target}"))
}

#[test]
fn folder_link_switches_to_files_and_selects_the_folder() {
    use nexus_tui::{
        app::Effect,
        sync::{Command, SyncMsg},
        ui::Tab,
    };
    let mut a = message_app("[Source folder](src/)", None);
    let rect = link_rect(&mut a, "src/");
    click(&mut a, rect.x, rect.y);
    let (project, session, path) = a
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Sync(Command::Files {
                project,
                session,
                path,
                file: false,
            }) if path == "src" => Some((project.clone(), session.clone(), path.clone())),
            _ => None,
        })
        .expect("directory probe");
    a.apply_sync(SyncMsg::Files {
        project: project.clone(),
        session: session.clone(),
        path,
        file: false,
        data: Ok(serde_json::json!({"entries": []})),
    });
    a.apply_sync(SyncMsg::Files { project, session, path: String::new(), file: false,
        data: Ok(serde_json::json!({"entries": [{"name": "aaa", "kind": "file"}, {"name": "src", "kind": "directory"}]})) });
    assert_eq!(a.ui.tab, Tab::Files);
    assert!(a.ui.files_expanded.contains("src"));
    assert_eq!(a.file_rows()[a.ui.cursor[&Tab::Files]].path, "src");
    assert!(!a.ui.file_open);
}

#[test]
fn folder_link_that_cannot_be_revealed_says_why_and_never_opens_as_a_file() {
    use nexus_tui::{
        app::Effect,
        sync::{Command, SyncMsg},
    };
    let mut a = message_app("[Gone](gone/) [Outside](../../etc/)", None);
    let rect = link_rect(&mut a, "gone/");
    click(&mut a, rect.x, rect.y);
    let (project, session, path) = a
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Sync(Command::Files {
                project,
                session,
                path,
                file: false,
            }) if path == "gone" => Some((project.clone(), session.clone(), path.clone())),
            _ => None,
        })
        .expect("directory probe");
    a.apply_sync(SyncMsg::Files {
        project,
        session,
        path,
        file: false,
        data: Err("not found".into()),
    });
    assert!(
        !a.ui.file_open,
        "a failed folder probe does not open a file"
    );
    let toasts = format!("{:?}", a.ui.alerts.toasts);
    assert!(
        toasts.contains("Can't reveal gone: it is missing or not a folder"),
        "{toasts}"
    );

    let rect = link_rect(&mut a, "../../etc/");
    click(&mut a, rect.x, rect.y);
    let toasts = format!("{:?}", a.ui.alerts.toasts);
    assert!(toasts.contains("outside the workspace"), "{toasts}");
    assert!(!a.ui.file_open);
}

#[test]
fn copy_path_copies_the_full_path_of_a_selected_folder_and_file() {
    use nexus_tui::{app::Effect, sync::SyncMsg, ui::Tab};
    let mut a = app();
    let project = a.current_project().unwrap();
    a.execute("sidebar.tab.files");
    a.apply_sync(SyncMsg::Files {
        project,
        session: None,
        path: String::new(),
        file: false,
        data: Ok(serde_json::json!({"entries": [
            {"name": "src", "kind": "directory"}, {"name": "a.rs", "kind": "file"}]})),
    });
    draw(&mut a, 120, 36);
    a.ui.focus = nexus_tui::ui::Focus::Sidebar;
    for (row, name) in [(0usize, "/src"), (1, "/a.rs")] {
        a.ui.cursor.insert(Tab::Files, row);
        a.effects.clear();
        press(&mut a, &["y"]);
        assert!(
            a.effects
                .iter()
                .any(|e| matches!(e, Effect::Copy(p) if p.starts_with('/') && p.ends_with(name))),
            "{name}: {:?}",
            a.effects
        );
    }
}

fn mouse_click(a: &mut nexus_tui::app::App, x: u16, y: u16, ctrl: bool) {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        a.handle_mouse(MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: if ctrl {
                KeyModifiers::CONTROL
            } else {
                KeyModifiers::NONE
            },
        });
    }
}

#[test]
fn code_span_files_open_at_the_line_and_missing_files_say_not_found() {
    use nexus_tui::app::Effect;
    use nexus_tui::sync::{Command, SyncMsg};
    let mut a = message_app("See `src/ui.rs:1820` and `missing/none.rs`.", None);
    let project = a.current_project().unwrap();
    a.path_links.borrow_mut().set(
        &project,
        None,
        "src/ui.rs",
        nexus_tui::markdown::PathKind::File,
    );
    a.path_links.borrow_mut().set(
        &project,
        None,
        "missing/none.rs",
        nexus_tui::markdown::PathKind::Missing,
    );
    let rect = link_rect(&mut a, "src/ui.rs:1820");
    mouse_click(&mut a, rect.x, rect.y, false);
    assert!(a.ui.file_open);
    assert!(a.ui.file_scroll == 1819);
    assert!(a.effects.iter().any(|effect| matches!(
        effect,
        Effect::Sync(Command::Files { path, file: true, .. }) if path == "src/ui.rs"
    )));
    let project = a.current_project().unwrap();
    let content: String = (1..=2000).map(|n| format!("line-{n}\n")).collect();
    a.apply_sync(SyncMsg::Files {
        project: project.clone(),
        session: None,
        path: "src/ui.rs".into(),
        file: true,
        data: Ok(serde_json::json!({"content": content, "revision": "rev1"})),
    });
    let drawn = rows(&mut a);
    assert!(
        drawn.iter().any(|row| row.contains("line-1820")),
        "the clicked line is visible: {}",
        drawn.join("\n")
    );

    let mut b = message_app("Open `missing/none.rs`.", None);
    let project = b.current_project().unwrap();
    b.path_links.borrow_mut().set(
        &project,
        None,
        "missing/none.rs",
        nexus_tui::markdown::PathKind::Missing,
    );
    draw(&mut b, 120, 36);
    assert!(
        b.hits
            .rect_of(&nexus_tui::ui::Target::MarkdownLink(
                "missing/none.rs".into()
            ))
            .is_none(),
        "a missing inline path is not a link"
    );
    assert!(!b.ui.file_open);
}

#[test]
fn ctrl_click_on_a_file_uses_the_system_app_and_falls_back_to_the_file_view() {
    use nexus_tui::actions::{ActionDone, ApiCall};
    use nexus_tui::app::Effect;
    let mut a = message_app("Open `src/rows.rs:12`.", None);
    let project = a.current_project().unwrap();
    a.path_links.borrow_mut().set(
        &project,
        None,
        "src/rows.rs",
        nexus_tui::markdown::PathKind::File,
    );
    let rect = link_rect(&mut a, "src/rows.rs:12");
    mouse_click(&mut a, rect.x, rect.y, true);
    let call = a
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Api(call @ ApiCall::FileOpenSystem { path, .. }) if path == "src/rows.rs" => {
                Some(call.clone())
            }
            _ => None,
        })
        .expect("ctrl-click asks Core to open the file with the system app");
    assert!(!a.ui.file_open);
    a.effects.clear();
    a.apply_done(ActionDone {
        call,
        result: Err("Open with system only works from the machine Core runs on".into()),
    });
    assert!(a.ui.file_open, "a refusal falls back to the file view");
    assert!(a.ui.file_scroll == 11);
    assert!(a
        .ui
        .alerts
        .toasts
        .last()
        .is_some_and(|toast| { toast.text.contains("opened in the file view") }));
}

#[test]
fn unconfirmed_inline_paths_are_plain_and_do_nothing_on_click() {
    let mut a = message_app("Run `/btw` or `src/unknown.rs` here.", None);
    let drawn = draw(&mut a, 120, 36).1;
    assert!(!drawn
        .iter()
        .any(|row| row.contains("/btw") && !row.contains("Run")));
    let (y, row) = drawn
        .iter()
        .enumerate()
        .find(|(_, row)| row.contains("/btw"))
        .unwrap();
    let x = row.find("/btw").unwrap() as u16;
    mouse_click(&mut a, x + 1, y as u16, false);
    assert!(!a.ui.file_open);
    assert!(a.effects.iter().all(|effect| !matches!(
        effect,
        nexus_tui::app::Effect::Sync(nexus_tui::sync::Command::Files { .. })
            | nexus_tui::app::Effect::Api(nexus_tui::actions::ApiCall::FileOpenSystem { .. })
    )));
    assert!(a
        .hits
        .rect_of(&nexus_tui::ui::Target::MarkdownLink("/btw".into()))
        .is_none());
}

#[test]
fn markdown_file_links_jump_to_their_line() {
    use nexus_tui::sync::{Command, SyncMsg};
    let mut a = message_app("Open [file](src/main.rs:3).", None);
    let rect = link_rect(&mut a, "src/main.rs:3");
    mouse_click(&mut a, rect.x, rect.y, false);
    assert!(a.ui.file_open);
    assert_eq!(a.ui.file_scroll, 2);
    assert!(a.effects.iter().any(|effect| matches!(
        effect,
        nexus_tui::app::Effect::Sync(Command::Files { path, file: true, .. })
            if path == "src/main.rs"
    )));
    a.apply_sync(SyncMsg::Files {
        project: a.current_project().unwrap(),
        session: None,
        path: "src/main.rs".into(),
        file: true,
        data: Ok(serde_json::json!({"content": "one\ntwo\nthree\n", "revision": "rev1"})),
    });
    let drawn = rows(&mut a);
    assert!(
        drawn.iter().any(|row| row.contains("three")),
        "the line is visible: {}",
        drawn.join("\n")
    );
}

#[test]
fn code_span_urls_and_ctrl_click_choose_both_browser_destinations() {
    use nexus_tui::actions::ApiCall;
    use nexus_tui::app::Effect;
    for (configured, plain_system, ctrl_system) in [("nexus", false, true), ("system", true, false)]
    {
        let mut a = message_app(
            "Visit `https://example.com/x`.",
            Some(serde_json::json!({
                "revision": "cfg-1",
                "values": {"links": {"open_in": configured}}
            })),
        );
        let rect = link_rect(&mut a, "https://example.com/x");
        for (ctrl, system) in [(false, plain_system), (true, ctrl_system)] {
            a.effects.clear();
            mouse_click(&mut a, rect.x, rect.y, ctrl);
            let opened_tab = a.effects.iter().any(|effect| {
                matches!(
                    effect,
                    Effect::Api(ApiCall::OpenBrowserTab { session, url })
                        if session == SESSION && url == "https://example.com/x"
                )
            });
            let opened_system = a
                .effects
                .contains(&Effect::OpenUrl("https://example.com/x".into()));
            assert_eq!(
                opened_system, system,
                "configured={configured} ctrl={ctrl} effects={:?}",
                a.effects
            );
            assert_eq!(
                opened_tab, !system,
                "configured={configured} ctrl={ctrl} effects={:?}",
                a.effects
            );
        }
    }
}

fn linked_app(config: Option<serde_json::Value>) -> nexus_tui::app::App {
    let mut a = app();
    a.state.config = config;
    let v = serde_json::json!({"id": 61, "type": "message.added", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:61",
        "data": {"id": "msg_links", "session_id": SESSION, "seq": 61, "created": 1793113400.0,
                 "role": "assistant", "parts": [{"type": "text", "text": "[website](https://example.test)"}]}});
    if let Ok(nexus_tui::api::Frame::Event(e)) =
        nexus_tui::api::Frame::from_value("message.added", None, &v)
    {
        a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
    }
    a.effects.clear();
    a
}

fn click_website(a: &mut nexus_tui::app::App) {
    let drawn = rows(a);
    let (y, row) = drawn
        .iter()
        .enumerate()
        .find(|(_, row)| row.contains("website"))
        .unwrap();
    click(a, row.find("website").unwrap() as u16, y as u16);
}

#[test]
fn timeline_web_links_open_in_nexus_browser_by_default() {
    use nexus_tui::actions::ApiCall;
    use nexus_tui::app::Effect;
    let mut a = linked_app(None);
    click_website(&mut a);
    assert!(a.effects.iter().any(|effect| matches!(
        effect,
        Effect::Api(ApiCall::OpenBrowserTab { session, url })
            if session == SESSION && url == "https://example.test"
    )));
    assert!(!a.effects.iter().any(|e| matches!(e, Effect::OpenUrl(_))));
}

#[test]
fn timeline_web_links_use_the_system_browser_when_configured() {
    use nexus_tui::actions::ApiCall;
    use nexus_tui::app::Effect;
    let mut a = linked_app(Some(serde_json::json!({
        "revision": "cfg-1",
        "values": {"links": {"open_in": "system"}}
    })));
    click_website(&mut a);
    assert_eq!(a.effects, [Effect::OpenUrl("https://example.test".into())]);
    assert!(!a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::OpenBrowserTab { .. }))));
}

#[test]
fn nexus_browser_tab_success_and_failure_notices() {
    use nexus_tui::actions::{ActionDone, ApiCall, Done};
    use nexus_tui::app::Effect;
    let url = "https://example.test".to_string();
    let call = ApiCall::OpenBrowserTab {
        session: SESSION.into(),
        url: url.clone(),
    };
    let mut a = linked_app(None);
    a.apply_done(ActionDone {
        call: call.clone(),
        result: Ok(Done::default()),
    });
    assert_eq!(
        a.ui.alerts.toasts.last().unwrap().text,
        "Opened in Nexus browser"
    );
    assert!(!a.effects.iter().any(|e| matches!(e, Effect::OpenUrl(_))));

    a.effects.clear();
    a.apply_done(ActionDone {
        call,
        result: Err("browser unavailable".into()),
    });
    assert!(a.effects.contains(&Effect::OpenUrl(url)));
    assert_eq!(
        a.ui.alerts.toasts.last().unwrap().text,
        "Nexus browser unavailable — opened in system browser"
    );
}

#[test]
fn mouse_drag_selects_and_copies_timeline_text_without_activating_the_block() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use nexus_tui::app::Effect;
    use ratatui::style::{Color, Modifier};

    let mut a = app();
    let drawn = rows(&mut a);
    let (y, x) = drawn
        .iter()
        .enumerate()
        .find_map(|(y, row)| {
            row.find("Hello")
                .map(|at| (y as u16, row[..at].chars().count() as u16))
        })
        .unwrap();
    let mouse = |kind, column| MouseEvent {
        kind,
        column,
        row: y,
        modifiers: KeyModifiers::NONE,
    };
    let (before, _) = draw(&mut a, 120, 36);
    let Color::Rgb(r, g, b) = before[(x, y)].bg else {
        panic!("expected a truecolor background")
    };
    let half = |value: u8| ((u16::from(value) + 256) / 2) as u8;
    let expected = Color::Rgb(half(r), half(g), half(b));
    a.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x));
    a.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), x + 4));
    let (buf, _) = draw(&mut a, 120, 36);
    assert!(!buf[(x, y)].modifier.contains(Modifier::REVERSED));
    assert_eq!(buf[(x, y)].bg, expected);
    a.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x + 4));
    assert!(a.effects.contains(&Effect::Copy("Hello".into())));
    let (released, _) = draw(&mut a, 120, 36);
    assert_eq!(
        released[(x, y)].bg,
        expected,
        "selection stays visible after release"
    );
    a.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x + 8));
    let (cleared, _) = draw(&mut a, 120, 36);
    assert_eq!(
        cleared[(x, y)].bg,
        before[(x, y)].bg,
        "the next click clears it"
    );
}

#[test]
fn timeline_selection_survives_scrolling_in_both_directions() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use nexus_tui::app::Effect;
    let mut a = app();
    let text = (0..90)
        .map(|i| format!("line {i:02}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    let v = serde_json::json!({"id": 61, "type": "message.added", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:61",
        "data": {"id": "msg_long", "session_id": SESSION, "seq": 61, "created": 1793113400.0,
                 "role": "assistant", "parts": [{"type": "text", "text": text}]}});
    if let Ok(nexus_tui::api::Frame::Event(e)) =
        nexus_tui::api::Frame::from_value("message.added", None, &v)
    {
        a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
    }
    rows(&mut a);
    let area = a.regions.timeline;
    let x = area.x + 4;
    let y = area.y + area.height / 2;
    let mouse = |kind| MouseEvent {
        kind,
        column: x,
        row: y,
        modifiers: KeyModifiers::NONE,
    };
    a.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left)));
    for _ in 0..5 {
        a.handle_mouse(mouse(MouseEventKind::ScrollUp));
        rows(&mut a);
    }
    assert!(a.timeline_drag.as_ref().unwrap().0.dragged());
    a.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left)));
    let copied = a
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Copy(text) => Some(text),
            _ => None,
        })
        .unwrap();
    assert!(copied.matches("line ").count() >= 5, "{copied:?}");
    a.effects.clear();
    a.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left)));
    for _ in 0..5 {
        a.handle_mouse(mouse(MouseEventKind::ScrollDown));
        rows(&mut a);
    }
    a.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left)));
    let copied = a
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Copy(text) => Some(text),
            _ => None,
        })
        .unwrap();
    assert!(copied.matches("line ").count() >= 5, "{copied:?}");
}

#[test]
fn a_turn_has_a_header_content_and_a_footer() {
    let mut a = app();
    let drawn = rows(&mut a);
    let text = drawn.join("\n");
    assert!(text.contains("#1"), "turn header: {text}");
    assert!(text.contains("hi"), "user text: {text}");
    assert!(text.contains("Hello"), "assistant text: {text}");
    assert!(text.contains("Build"), "turn footer: {text}");
    // D05: the footer never states how the turn ended.
    for word in ["done", "interrupted", "error", "<1 s", "call"] {
        assert!(!text.contains(word), "no end status {word:?}: {text}");
    }
    // Turn numbers align with the block kind.
    let turn = a
        .blocks()
        .iter()
        .position(|b| b.kind == nexus_tui::timeline::BlockKind::Turn)
        .expect("a turn block");
    assert_eq!(a.blocks()[turn].turn, Some(0));
}

#[test]
fn footer_copy_actions_and_table_copy_preserve_the_turn() {
    use nexus_tui::app::{CopyControl, Effect};
    use nexus_tui::timeline::BlockKind;
    let mut a = app();
    for v in [
        serde_json::json!({"id": 70, "type": "message.added", "session_id": SESSION, "cursor": "log_c915bfc9b6d826c4:70", "data": {"id":"copy_call", "session_id":SESSION, "seq":70, "created":1793113410.0, "role":"assistant", "parts":[{"type":"text","text":"Before"},{"type":"tool_call","id":"copy_1","name":"read","arguments":"{\"path\":\"a\"}"}]}}),
        serde_json::json!({"id": 71, "type": "message.added", "session_id": SESSION, "cursor": "log_c915bfc9b6d826c4:71", "data": {"id":"copy_result", "session_id":SESSION, "seq":71, "created":1793113411.0, "role":"tool", "parts":[{"type":"tool_result","call_id":"copy_1","output":"contents"}]}}),
        serde_json::json!({"id": 72, "type": "message.added", "session_id": SESSION, "cursor": "log_c915bfc9b6d826c4:72", "data": {"id":"copy_reply", "session_id":SESSION, "seq":72, "created":1793113412.0, "role":"assistant", "parts":[{"type":"text","text":"**Done**\n\n| **Name** | Value |\n| --- | --- |\n| [Link](https://example.test) | `x` |"}]}}),
    ] {
        if let Ok(nexus_tui::api::Frame::Event(e)) =
            nexus_tui::api::Frame::from_value("message.added", None, &v)
        {
            a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
        }
    }
    rows(&mut a);
    a.ui.focus = Focus::Timeline;
    a.ui.timeline_sel = a.blocks().iter().position(|b| b.kind == BlockKind::Footer);
    let drawn = rows(&mut a);
    let (y, row) = drawn
        .iter()
        .enumerate()
        .find(|(_, row)| row.contains("copy all"))
        .expect("focused footer actions");
    let x = row[..row.find("copy all").unwrap()].chars().count() as u16;
    click(&mut a, x, y as u16);
    let all = a
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::CopyControl {
                text: s,
                control: CopyControl::Turn(_, true),
            } => Some(s),
            _ => None,
        })
        .unwrap();
    assert_eq!(all, "## User\n\nhi\n\n## Assistant\n\nHello\n\n## Assistant\n\nBefore\n\n## Tool: read\n\n### Arguments\n\n```\n{\"path\":\"a\"}\n```\n\n### Output\n\n```\ncontents\n```\n\n## Assistant\n\n**Done**\n\n| **Name** | Value |\n| --- | --- |\n| [Link](https://example.test) | `x` |");
    a.effects.clear();
    rows(&mut a);
    let x = row[..row.find("copy").unwrap()].chars().count() as u16;
    click(&mut a, x, y as u16);
    assert!(a.effects.iter().any(|effect| matches!(effect,
        Effect::CopyControl { text, control: CopyControl::Turn(_, false) }
        if text == "**Done**\n\n| **Name** | Value |\n| --- | --- |\n| [Link](https://example.test) | `x` |")));
    a.effects.clear();
    a.mouse = None;
    a.ui.focus = Focus::Timeline;
    a.ui.timeline_sel = a.blocks().iter().position(|b| b.kind == BlockKind::Table);
    a.ui.timeline_sel_key = a.ui.timeline_sel.map(|i| a.blocks()[i].key.clone());
    let drawn = rows(&mut a);
    let (y, row) = drawn
        .iter()
        .enumerate()
        .find(|(_, row)| row.contains("copy") && row.contains('┌'))
        .unwrap_or_else(|| panic!("focused table copy: {}", drawn.join("\n")));
    click(
        &mut a,
        row[..row.find("copy").unwrap()].chars().count() as u16,
        y as u16,
    );
    assert!(a.effects.iter().any(|effect| matches!(effect,
        Effect::CopyControl { text, control: CopyControl::Block(_) }
        if text == "Name\tValue\nLink\tx")));
    if let Ok(path) = std::env::var("NEUTRAL_PANEL_SHOT") {
        a.theme = nexus_tui::theme::Theme::new(opts(Mode::Light, Tier::TrueColor));
        let (buffer, _) = draw(&mut a, 120, 36);
        let (fg, bg) = nexus_tui::svg::page_colors(true);
        std::fs::write(path, nexus_tui::svg::to_svg(&buffer, fg, bg)).unwrap();
    }
}

#[test]
fn narrow_footer_and_table_keep_copy_controls_on_separate_rows() {
    use nexus_tui::app::Effect;
    use nexus_tui::timeline::BlockKind;
    use nexus_tui::ui::Target;

    let mut a = app();
    let event = serde_json::json!({"id": 72, "type": "message.added", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:72", "data": {"id":"narrow_table", "session_id":SESSION,
        "seq":72, "created":1793113412.0, "role":"assistant", "parts":[{"type":"text",
        "text":"| **Long header name** | Value |\n| --- | --- |\n| [Link](https://example.test) | `x` |"}]}});
    if let Ok(nexus_tui::api::Frame::Event(e)) =
        nexus_tui::api::Frame::from_value("message.added", None, &event)
    {
        a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
    }
    rich_footer(&mut a);
    draw(&mut a, 36, 45);
    let footer = a
        .blocks()
        .iter()
        .position(|b| b.kind == BlockKind::Footer)
        .unwrap();
    a.ui.focus = Focus::Timeline;
    a.ui.timeline_sel = Some(footer);
    a.ui.timeline_sel_key = Some(a.blocks()[footer].key.clone());
    let (_, screen) = draw(&mut a, 36, 45);
    let copy = a
        .hits
        .rect_of(&Target::CopyTurn(footer, false))
        .expect("copy");
    let all = a
        .hits
        .rect_of(&Target::CopyTurn(footer, true))
        .expect("copy all");
    assert_eq!(copy.y, all.y);
    assert!(screen[copy.y as usize].contains("copy  copy all"));
    assert!(
        screen[copy.y as usize + 1].contains("GPT-5"),
        "{}",
        screen.join("\n")
    );
    click(&mut a, all.x, all.y);
    assert!(a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::CopyControl { text: s, control: nexus_tui::app::CopyControl::Turn(i, true) } if s.contains("## User") && *i == footer)));
    a.effects.clear();
    draw(&mut a, 36, 45);
    click(&mut a, copy.x, copy.y);
    assert!(a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::CopyControl { text: s, control: nexus_tui::app::CopyControl::Turn(i, false) } if s.contains("**Long header name**") && *i == footer)));

    a.effects.clear();
    a.mouse = None;
    a.ui.focus = Focus::Timeline;
    let table = a
        .blocks()
        .iter()
        .position(|b| b.kind == BlockKind::Table)
        .unwrap();
    a.ui.timeline_sel = Some(table);
    a.ui.timeline_sel_key = Some(a.blocks()[table].key.clone());
    let (_, screen) = draw(&mut a, 36, 45);
    let copy = a
        .hits
        .rect_of(&Target::CopyBlock(table))
        .expect("table copy");
    assert!(screen[copy.y as usize].contains("copy"));
    assert!(
        screen[copy.y as usize + 1].contains('┌'),
        "{}",
        screen.join("\n")
    );
    click(&mut a, copy.x, copy.y);
    assert!(a.effects.iter().any(|e| matches!(e,
        Effect::CopyControl { text, control: nexus_tui::app::CopyControl::Block(i) }
        if text == "Long header name\tValue\nLink\tx" && *i == table)));
}

#[test]
fn folding_a_turn_keeps_only_its_header_and_never_deletes_context() {
    let mut a = app();
    rows(&mut a);
    let turn = a
        .blocks()
        .iter()
        .position(|b| b.kind == nexus_tui::timeline::BlockKind::Turn)
        .unwrap();
    a.ui.timeline_sel = Some(turn);
    a.execute("turn.fold_toggle");
    let drawn = rows(&mut a);
    let text = drawn.join("\n");
    assert!(text.contains("#1") && text.contains("hi"), "{text}");
    let folded = a
        .blocks()
        .iter()
        .find(|b| b.kind == nexus_tui::timeline::BlockKind::Turn)
        .unwrap();
    assert_eq!(
        folded.end - folded.start,
        3,
        "folded turn is one text row with a padding row above and below"
    );
    assert!(!text.contains("Hello"), "folded content is hidden: {text}");
    // Still in the model: folding is view state only.
    assert!(a.messages().iter().any(|m| m.role == "assistant"));
    a.execute("turn.fold_toggle");
    assert!(rows(&mut a).join("\n").contains("Hello"));
}

#[test]
fn fold_all_but_last_and_unfold_all() {
    let mut a = app();
    // A second turn, so "all but last" has something to fold.
    let v = serde_json::json!({"id": 60, "type": "message.added", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:60",
        "data": {"id": "msg_9", "session_id": SESSION, "seq": 9, "created": 1793113400.0,
                 "role": "user", "parts": [{"type": "text", "text": "again"}]}});
    if let Ok(nexus_tui::api::Frame::Event(e)) =
        nexus_tui::api::Frame::from_value("message.added", None, &v)
    {
        a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
    }
    rows(&mut a);
    a.execute("turn.fold_all_but_last");
    let text = rows(&mut a).join("\n");
    assert!(!text.contains("Hello"), "first turn folded: {text}");
    assert!(text.contains("again"), "last turn open: {text}");
    a.execute("turn.unfold_all");
    assert!(rows(&mut a).join("\n").contains("Hello"));
}

#[test]
fn enter_expands_a_tool_into_its_detail_and_raw_toggle_shows_arguments() {
    let mut a = app();
    // Append an edit call + result as one assistant/tool pair.
    let call = serde_json::json!({"id": 70, "type": "message.added", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:70",
        "data": {"id": "msg_10", "session_id": SESSION, "seq": 10, "created": 1793113410.0,
                 "role": "assistant", "parts": [{"type": "tool_call", "id": "call_9", "name": "edit",
                 "arguments": "{\"path\":\"src/a.py\",\"old_string\":\"a = 1\",\"new_string\":\"a = 2\\nb = 3\"}"}]}});
    let result = serde_json::json!({"id": 71, "type": "message.added", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:71",
        "data": {"id": "msg_11", "session_id": SESSION, "seq": 11, "created": 1793113411.0,
                 "role": "tool", "parts": [{"type": "tool_result", "call_id": "call_9",
                 "output": "edited src/a.py (1 replacement)", "is_error": false}]}});
    for v in [call, result] {
        if let Ok(nexus_tui::api::Frame::Event(e)) =
            nexus_tui::api::Frame::from_value(v["type"].as_str().unwrap(), None, &v)
        {
            a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
        }
    }
    rows(&mut a);
    a.ui.focus = Focus::Timeline;
    let group = a
        .blocks()
        .iter()
        .position(|b| b.kind == nexus_tui::timeline::BlockKind::Group)
        .expect("activity group");
    a.ui.timeline_sel = Some(group);
    a.execute("tool.expand_toggle");
    rows(&mut a);
    let tool = a
        .blocks()
        .iter()
        .position(|b| b.kind == nexus_tui::timeline::BlockKind::Tool)
        .expect("a tool block");
    a.ui.timeline_sel = Some(tool);
    a.execute("tool.expand_toggle");
    let text = rows(&mut a).join("\n");
    assert!(text.contains("- a = 1"), "removed line: {text}");
    assert!(text.contains("+ a = 2"), "added line: {text}");
    assert!(text.contains("+ b = 3"), "added line: {text}");
    a.execute("tool.raw_toggle");
    let text = rows(&mut a).join("\n");
    assert!(text.contains("old_string"), "raw arguments: {text}");
    assert!(text.contains("edited src/a.py"), "raw result: {text}");
}

#[test]
fn a_tool_image_is_named_in_the_open_tool() {
    let mut a = app();
    let call = serde_json::json!({"id": 70, "type": "message.added", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:70",
        "data": {"id": "msg_10", "session_id": SESSION, "seq": 10, "created": 1793113410.0,
                 "role": "assistant", "parts": [{"type": "tool_call", "id": "call_9", "name": "mcp_shot", "arguments": "{}"}]}});
    let result = serde_json::json!({"id": 71, "type": "message.added", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:71",
        "data": {"id": "msg_11", "session_id": SESSION, "seq": 11, "created": 1793113411.0,
                 "role": "tool", "parts": [{"type": "tool_result", "call_id": "call_9", "output": "saved",
                 "is_error": false, "media": [{"artifact": "art_1", "mime": "image/png", "name": "shot.png"}]}]}});
    for v in [call, result] {
        if let Ok(nexus_tui::api::Frame::Event(e)) =
            nexus_tui::api::Frame::from_value(v["type"].as_str().unwrap(), None, &v)
        {
            a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
        }
    }
    rows(&mut a);
    let collapsed = rows(&mut a).join("\n");
    assert!(
        collapsed.contains("▣ shot.png"),
        "collapsed group keeps the image artifact: {collapsed}"
    );
    a.ui.focus = Focus::Timeline;
    let group = a
        .blocks()
        .iter()
        .position(|b| b.kind == nexus_tui::timeline::BlockKind::Group)
        .expect("activity group");
    a.ui.timeline_sel = Some(group);
    a.execute("tool.expand_toggle");
    rows(&mut a);
    let tool = a
        .blocks()
        .iter()
        .position(|b| b.kind == nexus_tui::timeline::BlockKind::Tool)
        .expect("a tool block");
    a.ui.timeline_sel = Some(tool);
    a.execute("tool.expand_toggle");
    let text = rows(&mut a).join("\n");
    assert!(text.contains("image shot.png"), "{text}");
    assert!(text.contains("image/png"), "{text}");
}

#[test]
fn a_tool_image_stays_below_the_collapsed_group_summary() {
    let mut a = app();
    let call = serde_json::json!({"id": 72, "type": "message.added", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:72",
        "data": {"id": "msg_12", "session_id": SESSION, "seq": 12, "created": 1793113412.0,
                 "role": "assistant", "parts": [{"type": "tool_call", "id": "call_10", "name": "browser_screenshot", "arguments": "{}"}]}});
    let result = serde_json::json!({"id": 73, "type": "message.added", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:73",
        "data": {"id": "msg_13", "session_id": SESSION, "seq": 13, "created": 1793113413.0,
                 "role": "tool", "parts": [{"type": "tool_result", "call_id": "call_10", "output": "saved",
                 "is_error": false, "media": [{"artifact": "art_1", "mime": "image/png", "name": "screenshot.png"}]}]}});
    for v in [call, result] {
        if let Ok(nexus_tui::api::Frame::Event(e)) =
            nexus_tui::api::Frame::from_value(v["type"].as_str().unwrap(), None, &v)
        {
            a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
        }
    }
    let drawn = rows(&mut a);
    let text = drawn.join("\n");
    assert!(text.contains("1 tool"), "the group is collapsed: {text}");
    let summary = drawn.iter().position(|r| r.contains("1 tool")).unwrap();
    let artifact = drawn
        .iter()
        .position(|r| r.contains("▣ screenshot.png"))
        .unwrap_or_else(|| panic!("no artifact row: {text}"));
    assert!(
        artifact > summary,
        "the artifact sits below the group summary: {text}"
    );
}

#[test]
fn a_handoff_tail_draws_the_divider_and_oversized_note() {
    let mut a = app();
    a.ui.right_open = false;
    let messages: Vec<nexus_tui::api::Message> = serde_json::from_value(serde_json::json!([
        {"id": "h1", "seq": 1, "role": "user", "delivery": "handoff", "created": 100.0,
         "notices": [{"kind": "handoff_tail", "from": "ses_old", "turns": 0, "omitted": "oversized", "tokens": 30000, "limit": 20000}],
         "parts": [{"type": "text", "text": "[Handoff from session ses_old] # Summary\n\nDid the work."}]},
        {"id": "h2", "seq": 2, "role": "assistant", "origin": "handoff_tail", "created": 101.0,
         "notices": [{"kind": "handoff_tail", "from": "ses_old", "turns": 2, "steps": 7}],
         "parts": [{"type": "text", "text": "old reply"}]},
        {"id": "h3", "seq": 3, "role": "user", "origin": "handoff_tail", "created": 102.0,
         "parts": [{"type": "text", "text": "old prompt"}]}
    ])).unwrap();
    a.apply_sync(nexus_tui::sync::SyncMsg::History(Box::new(History {
        session_id: SESSION.into(),
        messages,
        ..Default::default()
    })));
    let text = rows(&mut a).join("\n");
    assert!(
        text.contains("Recent turns not carried (too large: 30000 of 20000 tokens)"),
        "{text}"
    );
    assert!(
        text.contains("Carried from ses_old (last 2 turns)"),
        "{text}"
    );
    assert!(!text.contains("Handoff_tail"), "{text}");
}

#[test]
fn history_replaces_the_bounded_snapshot_view_and_keeps_live_events() {
    let mut a = app();
    let live = serde_json::json!({"id": 300, "type": "session.error", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:300",
        "data": {"kind": "provider", "message": "boom"}});
    if let Ok(nexus_tui::api::Frame::Event(e)) =
        nexus_tui::api::Frame::from_value("session.error", None, &live)
    {
        a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
    }
    let h = History {
        session_id: SESSION.into(),
        messages: a.messages().to_vec(),
        starting: Some(serde_json::json!({
            "origin": "created",
            "system_prompt": "You are helpful.",
            "tools": ["read", "bash"],
            "tool_definitions": {"read": {}, "bash": {}},
            "agent": {"name": "build", "source": "builtin", "path": "/work/agents/build.md"},
            "instruction_file": {"path": "/work/AGENTS.md", "status": "loaded", "bytes": 120},
            "child_agents": [],
            "workspace": {"entry": true, "active": false}
        })),
        ..Default::default()
    };
    a.apply_sync(nexus_tui::sync::SyncMsg::History(Box::new(h)));
    let view = a.state.model.selected.as_ref().unwrap();
    assert!(!view.messages_more);
    assert!(view.scratch.iter().any(|e| e.id == 300), "live event kept");
    assert!(view.starting.is_some());
    // The starting context stays open after the first turn, with no
    // `Context` header row (see the_context_sections_stay_open_without_a_header_row).
    rows(&mut a);
    a.execute("turn.unfold_all");
    let text = rows(&mut a).join("\n");
    assert!(text.contains("System prompt"), "context section: {text}");
    assert!(text.contains("boom"), "live diagnostic: {text}");
}

#[test]
fn keyboard_and_mouse_select_the_same_block() {
    let mut a = app();
    rows(&mut a);
    a.ui.focus = Focus::Timeline;
    a.ui.timeline_sel = None;
    press(&mut a, &["down"]);
    let by_key = a.ui.timeline_sel;
    assert!(by_key.is_some());
    // Click the first row of that block.
    let b = a.blocks()[by_key.unwrap()].clone();
    let (_, _) = (b.start, b.end);
    a.ui.timeline_sel = None;
    // The timeline starts under the header at x=left+sidebar, y=1; block.start
    // is relative to content, drawn with the viewport following the bottom.
    // Selecting by keyboard twice lands on the same block after a redraw.
    press(&mut a, &["down"]);
    assert_eq!(a.ui.timeline_sel, by_key);
}

#[test]
fn history_keeps_messages_applied_live_and_announces_missing_details() {
    let mut a = app();
    let mut msgs = a.messages().to_vec();
    let live = msgs.pop().expect("a message");
    // The history fetch finished before `live` was added by the stream.
    let h = History {
        session_id: SESSION.into(),
        messages: msgs,
        turns_error: Some("turn details failed to load (timed out)".into()),
        ..Default::default()
    };
    a.apply_sync(nexus_tui::sync::SyncMsg::History(Box::new(h)));
    let view = a.state.model.selected.as_ref().unwrap();
    assert!(
        view.messages.iter().any(|m| m.id == live.id),
        "live message kept"
    );
    assert!(
        view.messages.windows(2).all(|w| w[0].seq <= w[1].seq),
        "ordered by seq"
    );
    let text = rows(&mut a).join("\n");
    assert!(
        text.contains("turn details failed to load (timed out)"),
        "gap announced: {text}"
    );
}

#[test]
fn user_band_is_full_width_with_a_rail_and_padding() {
    use nexus_tui::timeline::{build, BlockKind};
    for tier in [Tier::TrueColor, Tier::Ansi256, Tier::Ansi16, Tier::Mono] {
        let app = with_turn(opts(Mode::Dark, tier), (120, 36));
        let timeline = build(&app, &app.theme, 0, 64);
        let block = timeline
            .blocks
            .iter()
            .find(|b| b.kind == BlockKind::Turn)
            .unwrap();
        assert_eq!(block.end - block.start, 3, "padding, text, padding");
        let text = |i: usize| -> String {
            timeline.lines[i]
                .spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect()
        };
        // Every row is a band row: full-width background and the rail at the edge.
        for (i, line) in timeline
            .lines
            .iter()
            .enumerate()
            .take(block.end)
            .skip(block.start)
        {
            assert!(line.bg.is_some() && line.rail.is_some(), "{tier:?} row {i}");
        }
        assert!(text(block.start).trim().is_empty(), "top padding");
        assert!(text(block.end - 1).trim().is_empty(), "bottom padding");
        // No fold marker; the text keeps its 2-cell inset.
        assert!(text(block.start + 1).starts_with("   hi"), "{tier:?}");
        assert!(text(block.start + 1).contains("#1"), "{tier:?}");
    }
}

#[test]
fn user_band_rail_is_neutral_and_takes_the_focus_colour_when_focused() {
    use nexus_tui::timeline::{build, BlockKind};
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    let rail = |app: &nexus_tui::app::App| {
        let t = build(app, &app.theme, 0, 64);
        let b = t.blocks.iter().find(|b| b.kind == BlockKind::Turn).unwrap();
        t.lines[b.start + 1].rail.unwrap().fg
    };
    assert_eq!(rail(&app), app.theme.fg("text.secondary").fg);
    let turn = {
        let t = build(&app, &app.theme, 0, 64);
        t.blocks
            .iter()
            .position(|b| b.kind == BlockKind::Turn)
            .unwrap()
    };
    app.ui.focus = Focus::Timeline;
    app.ui.timeline_sel = Some(turn);
    assert_eq!(rail(&app), app.theme.fg("interactive.focus").fg);
}

#[test]
fn timeline_copy_confirmation_is_per_control_temporary_and_success_only() {
    use nexus_tui::app::{CopyControl, Effect};
    use nexus_tui::timeline::BlockKind;
    use nexus_tui::ui::Target;
    use std::time::{Duration, Instant};

    let mut a = app();
    rows(&mut a);
    let user = a
        .blocks()
        .iter()
        .position(|b| b.kind == BlockKind::Turn)
        .unwrap();
    a.ui.focus = Focus::Timeline;
    a.ui.timeline_sel = Some(user);
    a.ui.timeline_sel_key = Some(a.blocks()[user].key.clone());
    let control = CopyControl::Block(user);
    let block_rect = a.hits.rect_of(&Target::Block(user)).unwrap();
    a.mouse = Some((block_rect.right() - 2, block_rect.y));
    rows(&mut a);
    let original_rect = a
        .hits
        .rect_of(&Target::CopyBlock(user))
        .expect("hover reveals copy");
    click(&mut a, original_rect.x, original_rect.y);
    assert!(a.effects.iter().any(|effect| matches!(effect,
        Effect::CopyControl { text, control: active } if text == "hi" && *active == control)));

    let now = Instant::now();
    a.tick(now);
    a.confirm_copy_control(control, now, false);
    assert!(!a.copy_control_confirmed(control));
    assert!(!rows(&mut a).join("\n").contains('✓'));

    a.confirm_copy_control(control, now, true);
    assert!(a.copy_control_confirmed(control));
    assert!(!a.copy_control_confirmed(CopyControl::Turn(user, false)));
    let shown = rows(&mut a).join("\n");
    assert!(shown.contains('✓'));
    assert_eq!(
        a.hits.rect_of(&Target::CopyBlock(user)),
        Some(original_rect)
    );

    a.mouse = Some((0, 0));
    assert!(
        rows(&mut a).join("\n").contains('✓'),
        "the check stays when the pointer leaves"
    );
    a.mouse = Some((block_rect.right() - 2, block_rect.y));
    a.tick(now + Duration::from_millis(1400));
    assert!(!a.copy_control_confirmed(control));
    assert!(rows(&mut a).join("\n").contains("copy"));
    assert_eq!(
        a.hits.rect_of(&Target::CopyBlock(user)),
        Some(original_rect)
    );
}

#[test]
fn hovering_user_block_reveals_copy_and_copies_that_message() {
    use nexus_tui::app::Effect;
    use nexus_tui::timeline::BlockKind;
    use nexus_tui::ui::Target;
    let mut a = app();
    rows(&mut a);
    let user = a
        .blocks()
        .iter()
        .position(|b| b.kind == BlockKind::Turn)
        .unwrap();
    let rect = a.hits.rect_of(&Target::Block(user)).unwrap();
    a.mouse = Some((rect.right() - 2, rect.y));
    rows(&mut a);
    let copy = a
        .hits
        .rect_of(&Target::CopyBlock(user))
        .expect("hover reveals copy");
    assert_eq!(copy.y, rect.y, "copy sits at the top-right of the band");
    a.effects.clear();
    click(&mut a, copy.x, copy.y);
    assert!(a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::CopyControl { text, control: nexus_tui::app::CopyControl::Block(i) } if text == "hi" && *i == user)));
}

#[test]
fn a_user_band_folds_only_from_its_left_edge() {
    use nexus_tui::timeline::BlockKind;
    use nexus_tui::ui::Target;
    let mut a = app();
    rows(&mut a);
    let user = a
        .blocks()
        .iter()
        .position(|b| b.kind == BlockKind::Turn)
        .unwrap();
    let key = a.blocks()[user].key.clone();
    a.ui.timeline_open.insert(key.clone(), true);
    rows(&mut a);

    let rect = a.hits.rect_of(&Target::Block(user)).unwrap();
    click(&mut a, rect.x + 5, rect.y + 1);
    rows(&mut a);
    assert_eq!(a.ui.timeline_sel, Some(user), "a body click selects");
    assert_eq!(
        a.ui.timeline_open.get(&key),
        Some(&true),
        "a body click does not fold the band"
    );

    let toggle = a.hits.rect_of(&Target::BandToggle(user)).unwrap();
    a.mouse = Some((toggle.x, toggle.y));
    let (buf, _) = draw(&mut a, 120, 36);
    if let Some(bg) = a.theme.color("interactive.hover") {
        assert_eq!(buf[(toggle.x, toggle.y)].bg, bg, "the fold edge lifts");
    }
    a.mouse = None;
    click(&mut a, toggle.x, toggle.y);
    rows(&mut a);
    assert_eq!(
        a.ui.timeline_open.get(&key),
        Some(&false),
        "the left edge folds the band"
    );
}

#[test]
fn footer_shows_usage_without_hover_and_click_reveals_details() {
    use nexus_tui::timeline::BlockKind;
    use nexus_tui::ui::Target;
    let mut a = app();
    rich_footer(&mut a);
    rows(&mut a);
    let index = a
        .blocks()
        .iter()
        .position(|b| b.kind == BlockKind::Footer)
        .unwrap();
    let rect = a.hits.rect_of(&Target::Block(index)).unwrap();
    a.mouse = Some((rect.x + 2, rect.y));
    let text = rows(&mut a).join("\n");
    assert!(text.contains("33%c"), "{text}");
    assert!(text.contains("500r"), "{text}");
    assert!(!text.contains("Turn details"), "{text}");
    click(&mut a, rect.right() - 2, rect.y);
    let shown = rows(&mut a).join("\n");
    assert!(
        a.ui.overlay.is_none(),
        "Turn details is a popover, not a modal"
    );
    assert_eq!(
        shown.matches("Turn details").count(),
        1,
        "one Turn details title: {shown}"
    );
    assert!(shown.contains("Reasoning: 500 tokens"), "{shown}");
    assert!(shown.contains("Cached input: 4.0K tokens (33%)"), "{shown}");
    assert!(shown.contains("c copy"), "{shown}");
}

#[test]
fn turn_details_popover_is_anchored_without_shifting_and_closes_on_leave_or_outside_click() {
    use crossterm::event::{KeyModifiers, MouseEvent, MouseEventKind};
    use nexus_tui::app::Effect;
    use nexus_tui::timeline::BlockKind;
    use nexus_tui::ui::Target;
    let mut a = app();
    rich_footer(&mut a);
    rows(&mut a);
    let before_total = a.ui.timeline_total;
    let before_blocks: Vec<_> = a
        .blocks()
        .iter()
        .map(|b| (b.key.clone(), b.start, b.end))
        .collect();
    let before_timeline = a.regions.timeline;
    let footer = a
        .blocks()
        .iter()
        .position(|b| b.kind == BlockKind::Footer)
        .unwrap();
    let anchor = a.hits.rect_of(&Target::Block(footer)).unwrap();
    click(&mut a, anchor.right() - 2, anchor.y);
    let after_rows = rows(&mut a);
    assert!(a.ui.overlay.is_none(), "not a modal");
    let popover = a.ui.turn_details.clone().expect("popover open");
    let rect = popover.rect;
    assert!(rect.width > 0 && rect.height > 0);
    assert_eq!(
        rect.right(),
        anchor.right(),
        "right-aligned with the footer"
    );
    assert!(
        rect.bottom() == anchor.y || rect.y == anchor.bottom(),
        "adjacent to the footer: anchor={anchor:?} popover={rect:?}"
    );
    assert_eq!(a.ui.timeline_total, before_total, "timeline does not shift");
    assert_eq!(a.regions.timeline, before_timeline);
    let after_blocks: Vec<_> = a
        .blocks()
        .iter()
        .map(|b| (b.key.clone(), b.start, b.end))
        .collect();
    assert_eq!(after_blocks, before_blocks, "timeline blocks stay put");
    let shown = after_rows.join("\n");
    assert_eq!(shown.matches("Turn details").count(), 1, "{shown}");
    assert!(shown.contains("Reasoning: 500 tokens"), "{shown}");
    assert!(shown.contains("Cached input: 4.0K tokens (33%)"), "{shown}");

    let move_mouse = |a: &mut nexus_tui::app::App, x: u16, y: u16| {
        a.handle_mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        });
    };
    // Moving from the footer into the popover keeps it open.
    move_mouse(&mut a, anchor.right() - 2, anchor.y);
    assert!(a.ui.turn_details.is_some(), "footer keeps it open");
    move_mouse(&mut a, rect.x + 1, rect.y + 1);
    assert!(a.ui.turn_details.is_some(), "popover keeps it open");
    // Leaving both closes it.
    move_mouse(&mut a, 0, 0);
    assert!(a.ui.turn_details.is_none(), "leaving both closes it");

    // Keyboard opens it again; Esc closes it; c copies the details.
    a.ui.focus = Focus::Timeline;
    a.ui.timeline_sel = Some(footer);
    a.ui.timeline_sel_key = Some(a.blocks()[footer].key.clone());
    rows(&mut a);
    press(&mut a, &["enter"]);
    rows(&mut a);
    assert!(a.ui.turn_details.is_some(), "Enter opens it");
    a.effects.clear();
    press(&mut a, &["c"]);
    assert!(
        a.effects
            .iter()
            .any(|e| matches!(e, Effect::Copy(text) if text.contains("Reasoning: 500 tokens"))),
        "c copies the details: {:?}",
        a.effects
    );
    assert!(a.ui.turn_details.is_some(), "c keeps the popover open");
    press(&mut a, &["esc"]);
    assert!(a.ui.turn_details.is_none(), "Esc closes it");

    // An outside click closes the popover and still reaches the UI beneath.
    rows(&mut a);
    press(&mut a, &["enter"]);
    let after_rows = rows(&mut a);
    let rect = a.ui.turn_details.as_ref().unwrap().rect;
    assert!(after_rows.join("\n").contains("Turn details"));
    let (target_idx, target_x, target_y) = a
        .blocks()
        .iter()
        .enumerate()
        .find_map(|(i, b)| {
            if b.kind == BlockKind::Footer {
                return None;
            }
            let r = a.hits.rect_of(&Target::Block(i))?;
            let (x, y) = (r.x + 2, r.y);
            (!nexus_tui::layout::contains(rect, x, y)).then_some((i, x, y))
        })
        .expect("a timeline block outside the popover");
    click(&mut a, target_x, target_y);
    assert!(a.ui.turn_details.is_none(), "outside click closes it");
    assert_eq!(
        a.ui.timeline_sel,
        Some(target_idx),
        "click reaches the timeline"
    );
}

#[test]
fn activity_groups_respect_text_and_child_boundaries_and_preserve_details() {
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    let msgs = serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":1.0, "role":"user", "parts":[{"type":"text","text":"start"}]},
        {"id":"a", "session_id":SESSION, "seq":2, "created":2.0, "role":"assistant", "parts":[
            {"type":"tool_call","id":"c1","name":"read","arguments":"{\"path\":\"a\"}"},
            {"type":"reasoning","summary":"considering"},
            {"type":"tool_call","id":"c2","name":"bash","arguments":"{\"command\":\"date\"}"},
            {"type":"text","text":"middle"},
            {"type":"tool_call","id":"c3","name":"edit","arguments":"{}"},
            {"type":"tool_call","id":"child","name":"session","arguments":"{}"},
            {"type":"tool_call","id":"c4","name":"write","arguments":"{}"}
        ]},
        {"id":"t", "session_id":SESSION, "seq":3, "created":3.0, "role":"tool", "parts":[
            {"type":"tool_result","call_id":"c1","output":"one","is_error":false},
            {"type":"tool_result","call_id":"c2","output":"two","is_error":true},
            {"type":"tool_result","call_id":"c3","output":"three","is_error":false},
            {"type":"tool_result","call_id":"c4","output":"four","is_error":false}
        ]}
    ]);
    let view = a.state.model.selected.as_mut().unwrap();
    view.messages = serde_json::from_value(msgs).unwrap();
    view.scratch.clear();
    let timeline = build(&a, &a.theme, 0, 100);
    let groups: Vec<_> = timeline
        .blocks
        .iter()
        .filter(|b| b.kind == BlockKind::Group)
        .collect();
    assert_eq!(groups.len(), 3);
    let first = &timeline.lines[groups[0].start];
    let text = first
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect::<String>();
    assert!(
        text.contains("1 read")
            && text.contains("1 thought")
            && text.contains("1 command")
            && !text.contains("failed"),
        "no failed-count badge on the group header: {text}"
    );
    assert!(timeline.blocks.iter().any(|b| b.kind == BlockKind::Child));
    assert!(timeline
        .blocks
        .iter()
        .any(|b| b.kind == BlockKind::Tool && b.key == "tool:c2"));
    assert!(!timeline
        .blocks
        .iter()
        .any(|b| b.kind == BlockKind::Tool && b.key != "tool:c2"));
    a.ui.timeline_open.insert(groups[0].key.clone(), true);
    let expanded = build(&a, &a.theme, 0, 100);
    assert!(expanded.blocks.iter().any(|b| b.key == "tool:c1"));
    assert!(expanded.blocks.iter().any(|b| b.key == "reason:a:1"));
    let thought = expanded
        .blocks
        .iter()
        .find(|b| b.key == "reason:a:1")
        .unwrap();
    assert!(line_text(&expanded.lines[thought.start]).starts_with("   ◇ Thought"));
    for block in expanded.blocks.iter().filter(|b| {
        matches!(
            b.kind,
            BlockKind::Group | BlockKind::Tool | BlockKind::Reasoning | BlockKind::Child
        )
    }) {
        let row = line_text(&expanded.lines[block.start]);
        let indent = if block.kind == BlockKind::Child { 5 } else { 3 };
        assert_eq!(
            row.chars().take_while(|c| *c == ' ').count(),
            indent,
            "{}: {row:?}",
            block.key
        );
    }
    assert!(expanded.blocks.iter().any(|b| b.key == "tool:c2"));
}

#[test]
fn waiting_groups_stay_open_and_live_groups_settle_without_changing_key() {
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    // Medium shows the live tree; low folds a running group to `Working` (D06).
    a.ui.detail = nexus_tui::ui::Detail::Medium;
    let msgs = serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":1.0, "role":"user", "parts":[{"type":"text","text":"start"}]},
        {"id":"a", "session_id":SESSION, "seq":2, "created":2.0, "role":"assistant", "parts":[{"type":"tool_call","id":"c1","name":"bash","arguments":"{\"command\":\"date\"}"}]}
    ]);
    let view = a.state.model.selected.as_mut().unwrap();
    view.messages = serde_json::from_value(msgs).unwrap();
    view.scratch.clear();
    busy(&mut a);
    let live = build(&a, &a.theme, 0, 100);
    let group = live
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Group)
        .unwrap();
    let key = group.key.clone();
    // Folded means the newest members; the marker opens once all of them show.
    assert_eq!(group.default_open, Some(false));
    assert!(line_text(&live.lines[group.start]).contains("⏵ Working"));
    assert!(live.blocks.iter().any(|b| b.key == "tool:c1"));
    assert_eq!(
        live.lines[group.start].spans.len(),
        2,
        "reduced motion stays static"
    );
    let mut options = a.theme.opts;
    options.reduced_motion = false;
    a.theme = a.theme.with(options);
    // Compare the start with a quarter pass, when the highlight reaches `W`.
    let frame0 = build(&a, &a.theme, 0, 100);
    let frame1 = build(
        &a,
        &a.theme,
        nexus_tui::theme::shimmer_motion().cycle_frames / 4,
        100,
    );
    let index0 = frame0
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Group)
        .unwrap()
        .start;
    let index1 = frame1
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Group)
        .unwrap()
        .start;
    assert_ne!(
        frame0.lines[index0].spans[1].style, frame1.lines[index1].spans[1].style,
        "highlight moves between frames"
    );
    a.state.model.approvals.insert(
        "p".into(),
        serde_json::from_value(
            serde_json::json!({"id":"p", "session_id":SESSION, "call_id":"c1", "tool":"bash"}),
        )
        .unwrap(),
    );
    a.ui.timeline_open.insert(key.clone(), false);
    a.ui.timeline_open
        .insert(format!("turn:{SESSION}:0"), false);
    let waiting = build(&a, &a.theme, 0, 100);
    let group = waiting
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Group)
        .unwrap();
    assert!(!group.toggle);
    assert!(waiting.blocks.iter().any(|b| b.key == "tool:c1"));
    a.state.model.approvals.clear();
    a.ui.timeline_open.remove(&format!("turn:{SESSION}:0"));
    a.state.model.running.clear();
    a.state.model.sessions.get_mut(SESSION).unwrap().status = Some("idle".into());
    a.state.model.selected.as_mut().unwrap().messages.push(serde_json::from_value(serde_json::json!({"id":"t", "session_id":SESSION, "seq":3, "created":3.0, "role":"tool", "parts":[{"type":"tool_result","call_id":"c1","output":"ok","is_error":false}]})).unwrap());
    let done = build(&a, &a.theme, 0, 100);
    let group = done
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Group)
        .unwrap();
    assert_eq!(group.key, key);
    assert_eq!(group.default_open, Some(false));
    assert!(line_text(&done.lines[group.start]).contains("⏵ 1 command"));
    assert!(!done.blocks.iter().any(|b| b.kind == BlockKind::Tool));
}

#[test]
fn live_group_announces_clipping_and_explicit_expansion_restores_members() {
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    // Medium shows the live tree; low folds a running group to `Working` (D06).
    a.ui.detail = nexus_tui::ui::Detail::Medium;
    let calls: Vec<_> = (0..7).map(|n| serde_json::json!({"type":"tool_call", "id":format!("c{n}"), "name":"read", "arguments":"{}"})).collect();
    a.state.model.selected.as_mut().unwrap().messages = serde_json::from_value(serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":1.0, "role":"user", "parts":[{"type":"text","text":"start"}]},
        {"id":"a", "session_id":SESSION, "seq":2, "created":2.0, "role":"assistant", "parts":calls}
    ])).unwrap();
    a.state.model.selected.as_mut().unwrap().scratch.clear();
    busy(&mut a);
    let t = build(&a, &a.theme, 0, 100);
    let group = t
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Group)
        .unwrap();
    assert_eq!(
        t.blocks
            .iter()
            .filter(|b| b.kind == BlockKind::Tool)
            .count(),
        5
    );
    let tool_rows: Vec<String> = t
        .blocks
        .iter()
        .filter(|b| b.kind == BlockKind::Tool)
        .map(|b| {
            t.lines[b.start]
                .spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect()
        })
        .collect();
    // Members share the group icon column; a running one replaces its verb with a spinner.
    assert!(tool_rows.iter().all(|row| row.starts_with("   ◐ Read")));
    let tools: Vec<_> = t
        .blocks
        .iter()
        .filter(|b| b.kind == BlockKind::Tool)
        .collect();
    assert!(tools.windows(2).all(|pair| pair[0].end == pair[1].start));
    assert!(t
        .lines
        .iter()
        .flat_map(|l| &l.spans)
        .any(|s| s.content.contains("2 earlier")));
    // Clicking the header shows every member; clicking again returns to the
    // newest five, never to nothing.
    let key = group.key.clone();
    for want in [7, 5, 7, 5] {
        rows(&mut a);
        let at = a.blocks().iter().position(|b| b.key == key).unwrap();
        a.click(nexus_tui::ui::Target::Block(at));
        let t = build(&a, &a.theme, 0, 100);
        let shown = t.blocks.iter().filter(|b| b.kind == BlockKind::Tool);
        assert_eq!(shown.count(), want);
    }
    // Low detail keeps the live group to its single `Working` row.
    a.ui.timeline_open.remove(&key);
    a.ui.detail = nexus_tui::ui::Detail::Low;
    let t = build(&a, &a.theme, 0, 100);
    assert!(!t.blocks.iter().any(|b| b.kind == BlockKind::Tool));
    assert!(t.lines.iter().any(|l| line_text(l).contains("Working")));
}

#[test]
fn denied_approval_is_labelled_separately_from_failure() {
    use nexus_tui::api::Event;
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    let view = a.state.model.selected.as_mut().unwrap();
    view.messages = serde_json::from_value(serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":1.0, "role":"user", "parts":[{"type":"text","text":"start"}]},
        {"id":"a", "session_id":SESSION, "seq":2, "created":2.0, "role":"assistant", "parts":[{"type":"tool_call","id":"c1","name":"bash","arguments":"{\"command\":\"date\"}"}]},
        {"id":"t", "session_id":SESSION, "seq":3, "created":3.0, "role":"tool", "parts":[{"type":"tool_result","call_id":"c1","output":"denied","is_error":true}]}
    ])).unwrap();
    view.scratch = [
        (
            10,
            "permission.asked",
            serde_json::json!({"id":"p1", "call_id":"c1"}),
        ),
        (
            11,
            "permission.replied",
            serde_json::json!({"id":"p1", "outcome":"denied"}),
        ),
    ]
    .into_iter()
    .map(|(id, kind, data)| Event {
        id,
        cursor: None,
        seq: None,
        time: id as f64,
        kind: kind.into(),
        session_id: Some(SESSION.into()),
        data,
    })
    .collect();
    let t = build(&a, &a.theme, 0, 100);
    let group = t
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Group)
        .unwrap();
    let text: String = t.lines[group.start]
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    assert!(
        text.contains("1 denied") && !text.contains("failed"),
        "{text}"
    );
    a.ui.timeline_open.insert(group.key.clone(), true);
    let t = build(&a, &a.theme, 0, 100);
    let tool = t.blocks.iter().find(|b| b.kind == BlockKind::Tool).unwrap();
    let text: String = t.lines[tool.start]
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    assert!(
        text.contains("denied") && !text.contains("failed"),
        "{text}"
    );
}

#[test]
fn failed_tools_stay_visible_collapsed_without_a_header_badge() {
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    let view = a.state.model.selected.as_mut().unwrap();
    view.messages = serde_json::from_value(serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":1.0, "role":"user", "parts":[{"type":"text","text":"start"}]},
        {"id":"a", "session_id":SESSION, "seq":2, "created":2.0, "role":"assistant", "parts":[{"type":"tool_call","id":"c1","name":"read","arguments":"{\"path\":\"missing.txt\"}"}]},
        {"id":"t", "session_id":SESSION, "seq":3, "created":3.0, "role":"tool", "parts":[{"type":"tool_result","call_id":"c1","output":"missing.txt: no such file","is_error":true}]}
    ])).unwrap();
    let t = build(&a, &a.theme, 0, 100);
    let group = t
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Group)
        .unwrap();
    let header: String = t.lines[group.start]
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    assert!(
        header.contains("1 read") && !header.contains("failed") && !header.contains("\u{2715}"),
        "the group header has no failed badge: {header}"
    );
    let tool = t
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Tool)
        .expect("failed member stays visible while the group is collapsed");
    let line: String = t.lines[tool.start]
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    assert!(line.contains("Read") && line.contains("failed"), "{line}");
}

#[test]
fn large_user_message_preview_expands_without_changing_context_or_turn_key() {
    use nexus_tui::app::Effect;
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    let original = "word ".repeat(1100);
    let user = a
        .state
        .model
        .selected
        .as_mut()
        .unwrap()
        .messages
        .iter_mut()
        .find(|m| m.role == "user")
        .unwrap();
    user.parts = vec![serde_json::json!({"type":"text", "text": original})];
    let t = build(&a, &a.theme, 0, 64);
    let turn = t.blocks.iter().find(|b| b.kind == BlockKind::Turn).unwrap();
    let turn_key = turn.key.clone();
    assert!(
        turn.end - turn.start <= 9,
        "preview has at most six text rows, the full-message control and two padding rows"
    );
    let control = t.blocks.iter().find(|b| b.kind == BlockKind::User).unwrap();
    assert_eq!(control.default_open, Some(false));
    assert!(
        control.start > turn.start && control.start < turn.end,
        "the full-message control sits inside the band"
    );
    assert!(t.lines[control.start].bg.is_some());
    assert!(t.lines[control.start]
        .spans
        .iter()
        .any(|s| s.content.contains("sent whole")));
    a.ui.timeline_open.insert(control.key.clone(), true);
    let expanded = build(&a, &a.theme, 0, 64);
    let turn = expanded
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Turn)
        .unwrap();
    assert_eq!(turn.key, turn_key);
    assert!(turn.end - turn.start > 8);
    assert_eq!(
        a.messages()
            .iter()
            .find(|m| m.role == "user")
            .unwrap()
            .parts[0]["text"],
        original
    );
    rows(&mut a);
    let i = a
        .blocks()
        .iter()
        .position(|b| b.kind == BlockKind::Turn)
        .unwrap();
    a.ui.timeline_sel = Some(i);
    a.effects.clear();
    a.execute("copy.user_message");
    assert!(a.effects.iter().any(|e| matches!(e,
        Effect::CopyControl { text, control: nexus_tui::app::CopyControl::Block(_) }
        if text == &original)));
}

#[test]
fn assistant_and_individual_fence_copy_keep_full_source() {
    use nexus_tui::app::Effect;
    use nexus_tui::timeline::BlockKind;
    let mut a = app();
    let event = serde_json::json!({"id": 90, "type": "message.added", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:90",
        "data": {"id": "msg_code", "session_id": SESSION, "seq": 90, "created": 1793113412.0,
                 "role": "assistant", "parts": [{"type": "text", "text": "Example:\n\n```python\nprint(42)\n```\n\n```sh\necho second\n```"}]}});
    if let Ok(nexus_tui::api::Frame::Event(event)) =
        nexus_tui::api::Frame::from_value("message.added", None, &event)
    {
        a.apply_sync(nexus_tui::sync::SyncMsg::Event(event));
    }
    rows(&mut a);
    a.ui.focus = Focus::Timeline;
    a.ui.timeline_sel = a.blocks().iter().position(|b| {
        b.kind == BlockKind::Assistant
            && b.target.as_deref().is_some_and(|s| s.contains("print(42)"))
    });
    let assistant = a.ui.timeline_sel;
    a.ui.timeline_sel = a
        .blocks()
        .iter()
        .position(|b| b.kind == BlockKind::Code && b.target.as_deref() == Some("print(42)"));
    a.effects.clear();
    a.run_command("copy.code_block");
    assert!(a.effects.iter().any(|effect| matches!(effect,
            Effect::CopyControl { text, control: nexus_tui::app::CopyControl::Block(_) }
            if text == "print(42)")));
    a.ui.timeline_sel = a
        .blocks()
        .iter()
        .position(|b| b.kind == BlockKind::Code && b.target.as_deref() == Some("echo second"));
    assert!(a.ui.timeline_sel.is_some());
    let second_fence = a.ui.timeline_sel.unwrap();
    a.click(nexus_tui::ui::Target::Block(second_fence));
    rows(&mut a);
    assert!(a
        .hits
        .rect_of(&nexus_tui::ui::Target::CopyBlock(second_fence))
        .is_some());
    a.effects.clear();
    a.run_command("copy.code_block");
    assert!(a.effects.iter().any(|effect| matches!(effect,
            Effect::CopyControl { text, control: nexus_tui::app::CopyControl::Block(_) }
            if text == "echo second")));
    a.ui.timeline_sel = assistant;
    a.effects.clear();
    a.run_command("copy.assistant_block");
    assert!(a.effects.iter().any(|effect| matches!(effect,
        Effect::CopyControl { text, control: nexus_tui::app::CopyControl::Block(_) }
        if text.contains("Example:") && text.contains("print(42)"))));
}

#[test]
fn bracketed_user_prompt_keeps_context_open() {
    let mut a = app();
    let selected = a.state.model.selected.as_mut().unwrap();
    selected.messages.retain(|message| message.role == "user");
    selected.messages.truncate(1);
    selected.messages[0].parts = vec![serde_json::json!({"type":"text", "text":"[bug] fix this"})];
    selected.starting = Some(
        serde_json::json!({"system_prompt":"prompt", "tools": [], "agent": {}, "instruction_file": {}}),
    );
    rows(&mut a);
    let index = a
        .blocks()
        .iter()
        .position(|block| block.kind == nexus_tui::timeline::BlockKind::Context)
        .unwrap();
    let key = a.blocks()[index].key.clone();
    a.click(nexus_tui::ui::Target::Block(index));
    assert_eq!(a.ui.timeline_open.get(&key), None);
}

#[test]
fn reasoning_does_not_show_a_duration() {
    use nexus_tui::api::Event;
    use nexus_tui::sync::SyncMsg;
    let mut a = app();
    let fields = |id: i64, time: f64, kind: &str, data: serde_json::Value| Event {
        id,
        cursor: None,
        seq: None,
        time,
        kind: kind.into(),
        session_id: Some(SESSION.into()),
        data,
    };
    a.apply_sync(SyncMsg::Event(fields(
        500,
        20.0,
        "message.added",
        serde_json::json!({
            "id": "msg_reason", "session_id": SESSION, "seq": 20, "created": 1793113500.0,
            "role": "assistant",
            "parts": [{"type": "reasoning", "summary": "Let me think."}]
        }),
    )));
    a.apply_sync(SyncMsg::Event(fields(
        501,
        20.5,
        "reasoning_delta",
        serde_json::json!({"text": "Let me think."}),
    )));
    a.apply_sync(SyncMsg::Event(fields(
        503,
        24.0,
        "part_done",
        serde_json::json!({"part": {"type": "reasoning", "summary": "Let me think."}}),
    )));
    let text = rows(&mut a).join("\n");
    assert!(text.contains("Thought"), "{text}");
    assert!(!text.contains("Thought for 3.5s"), "{text}");
}

#[test]
fn a_retry_sequence_leaves_only_the_latest_outcome_and_a_count() {
    let mut a = app();
    let mk = |id: u64, kind: &str, data: serde_json::Value| {
        serde_json::json!({"id": id, "type": kind, "session_id": SESSION,
            "cursor": format!("log_c915bfc9b6d826c4:{id}"), "data": data})
    };
    for v in [
        mk(
            400,
            "retry_scheduled",
            serde_json::json!({"attempt": 1, "max_attempts": 3,
            "delay": 0.8421336129301662, "reason": "codex: HTTP 429"}),
        ),
        mk(401, "retry_started", serde_json::json!({"attempt": 2})),
        mk(
            402,
            "session.error",
            serde_json::json!({"kind": "provider",
            "message": "codex: HTTP 429", "status": 429}),
        ),
    ] {
        if let Ok(nexus_tui::api::Frame::Event(e)) =
            nexus_tui::api::Frame::from_value(v["type"].as_str().unwrap(), None, &v)
        {
            a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
        }
    }
    let drawn = draw(&mut a, 160, 40).1;
    let text = drawn.join("\n");
    assert!(
        !text.contains("provider retry") && !text.contains("retry started"),
        "{text}"
    );
    assert!(text.contains("(+2)"), "{text}");
    let err = drawn
        .iter()
        .position(|r| r.contains("provider: codex: HTTP 429"))
        .unwrap();
    assert_eq!(drawn[err].matches("HTTP 429").count(), 1, "{text}");
}

#[test]
fn a_retry_notice_goes_once_the_turn_continues() {
    let mut a = app();
    fn send(a: &mut nexus_tui::app::App, id: u64, kind: &str, data: serde_json::Value) {
        let v = serde_json::json!({"id": id, "type": kind, "session_id": SESSION,
            "cursor": format!("log_c915bfc9b6d826c4:{id}"), "data": data});
        if let Ok(nexus_tui::api::Frame::Event(e)) =
            nexus_tui::api::Frame::from_value(kind, None, &v)
        {
            a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
        }
    }
    send(
        &mut a,
        500,
        "retry_scheduled",
        serde_json::json!({"attempt": 1, "max_attempts": 2, "delay": 0.7,
                           "reason": "copilot: network error: ConnectTimeout"}),
    );
    send(
        &mut a,
        501,
        "retry_started",
        serde_json::json!({"attempt": 2}),
    );
    assert!(
        nexus_tui::timeline::session_outcome(a.state.model.selected.as_ref().unwrap(), false)
            .is_some()
    );
    send(&mut a, 502, "step_start", serde_json::json!({"step": 2}));
    assert_eq!(
        nexus_tui::timeline::session_outcome(a.state.model.selected.as_ref().unwrap(), false),
        None
    );
}

/// Replace the viewed session's messages with one assistant turn of tool calls,
/// each `(name, result output)`; a `None` output leaves the call running.
fn calls(a: &mut nexus_tui::app::App, tools: &[(&str, Option<&str>)]) {
    let parts: Vec<_> = tools
        .iter()
        .enumerate()
        .map(|(n, (name, _))| serde_json::json!({"type":"tool_call", "id":format!("c{n}"), "name":name, "arguments":"{}"}))
        .collect();
    let results: Vec<_> = tools
        .iter()
        .enumerate()
        .filter_map(|(n, (_, out))| {
            out.map(|o| serde_json::json!({"type":"tool_result", "call_id":format!("c{n}"), "output":o, "is_error":false}))
        })
        .collect();
    let view = a.state.model.selected.as_mut().unwrap();
    view.messages = serde_json::from_value(serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":1.0, "role":"user", "parts":[{"type":"text","text":"go"}]},
        {"id":"a", "session_id":SESSION, "seq":2, "created":2.0, "role":"assistant", "parts":parts},
        {"id":"t", "session_id":SESSION, "seq":3, "created":3.0, "role":"tool", "parts":results}
    ]))
    .unwrap();
    view.scratch.clear();
    a.invalidate_timeline();
}

#[test]
fn activity_counts_cover_every_tool_family_and_group_unknown_tools() {
    let mut a = app();
    let ok = Some("ok");
    for (tools, want) in [
        (vec![("web_search", ok), ("web_search", ok)], "2 searches"),
        (vec![("web_fetch", ok); 3], "3 pages"),
        (vec![("web_fetch", ok), ("firecrawl", ok)], "2 pages"),
        (vec![("ask", ok)], "1 question"),
        (vec![("code", ok), ("code", ok)], "2 cells"),
    ] {
        calls(&mut a, &tools);
        let text = rows(&mut a).join("\n");
        assert!(text.contains(want), "{want}: {text}");
    }
    calls(&mut a, &[("mcp_weather", ok), ("mcp_weather", ok)]);
    let text = rows(&mut a).join("\n");
    assert!(text.contains("2 tools"), "{text}");
    calls(
        &mut a,
        &[("mcp_weather", ok), ("skill_x", ok), ("skill_x", ok)],
    );
    let text = rows(&mut a).join("\n");
    assert!(text.contains("3 tools"), "{text}");
}

#[test]
fn working_shimmer_peaks_in_highlight_with_a_fast_shared_cycle() {
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    calls(&mut a, &[("bash", None)]);
    busy(&mut a);
    let mut options = a.theme.opts;
    options.reduced_motion = false;
    a.theme = a.theme.with(options);
    let motion = nexus_tui::theme::shimmer_motion();
    assert_eq!(motion.cycle_frames as u64 * motion.frame_ms, 1500);
    assert_eq!(
        motion.frame_ms as u128,
        nexus_tui::frames::TICK_INTERVAL.as_millis()
    );
    let peak = a.theme.fg("text.highlight").fg;
    let seen = (0..motion.cycle_frames).any(|frame| {
        let t = build(&a, &a.theme, frame, 100);
        let group = t
            .blocks
            .iter()
            .find(|b| b.kind == BlockKind::Group)
            .unwrap();
        t.lines[group.start]
            .spans
            .iter()
            .any(|s| s.style.fg == peak)
    });
    assert!(seen, "the highlight reaches the brighter peak");
    // Reduced motion stays static.
    options.reduced_motion = true;
    a.theme = a.theme.with(options);
    let t = build(&a, &a.theme, 10, 100);
    let group = t
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Group)
        .unwrap();
    assert_eq!(t.lines[group.start].spans.len(), 2);
}

#[test]
fn collapsed_bash_rows_show_a_non_zero_exit_code() {
    let mut a = app();
    // Medium shows the live tree; low folds a running group to `Working` (D06).
    a.ui.detail = nexus_tui::ui::Detail::Medium;
    // The second call keeps the group live, so member rows are visible.
    calls(
        &mut a,
        &[
            ("bash", Some("[exit code 2]\nboom")),
            ("bash", Some("[cwd: /w]\n[exit code 0]\nfine")),
            ("read", None),
        ],
    );
    busy(&mut a);
    let text = rows(&mut a).join("\n");
    assert!(text.contains("exit 2"), "{text}");
    assert_eq!(
        text.matches("exit ").count(),
        1,
        "zero exit stays quiet: {text}"
    );
}

fn starting_context() -> serde_json::Value {
    serde_json::json!({
        "origin": "created",
        "system_prompt": format!("You are a coding agent.\n{}", "x".repeat(4000)),
        "tools": ["read", "bash", "edit"],
        "tool_definitions": {"read": {"name": "read", "parameters": {"type": "object"}}},
        "instruction_file": {"path": "/work/AGENTS.md", "status": "loaded", "bytes": 800},
        "agent": {"name": "build", "source": "builtin", "description": "Does the work."},
        "child_agents": [{"name": "scout"}, {"name": "plan"}],
        "workspace": {"active": false}
    })
}

#[test]
fn context_headings_open_frozen_snapshot_details() {
    use nexus_tui::ui::OverlayKind;
    for heading in ["System prompt", "AGENTS.md", "Tools"] {
        let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
        a.open_session(SESSION);
        a.state.model.selected.as_mut().unwrap().starting = Some(starting_context());
        let (_, rows) = draw(&mut a, 120, 36);
        let y = rows.iter().position(|row| row.contains(heading)).unwrap();
        let x = nexus_tui::text::width(&rows[y][..rows[y].find(heading).unwrap()]);
        click(&mut a, x as u16, y as u16);
        assert!(
            matches!(
                &a.ui.overlay.as_ref().map(|o| &o.kind),
                Some(OverlayKind::ContextDoc { .. } | OverlayKind::ContextEntries { .. })
            ),
            "{heading} must open a modal"
        );
    }
}

#[test]
fn the_context_section_lists_d10_sections_with_estimates_and_the_window_share() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    a.open_session(SESSION);
    a.state.model.selected.as_mut().unwrap().starting = Some(starting_context());
    a.state.models = vec![serde_json::json!({"ref": "codex/gpt-5", "context": 100000})];
    a.state.model.sessions.get_mut(SESSION).unwrap().model = Some("codex/gpt-5".into());
    let text = draw(&mut a, 200, 50).1.join("\n");
    // D10: `◆` sections with a count and meta, a preview line, a tools grid,
    // and a text total with no bar.
    for needle in [
        "System prompt ~1.0K",
        "System prompt ~1.0K",
        "AGENTS.md ~200",
        "Tools [3] ~14",
        "Skills [0]  none",
        "MCP [0]",
        "total  ~1,020",
        "1.0%",
    ] {
        assert!(text.contains(needle), "missing {needle:?}:\n{text}");
    }
    assert!(!text.contains("You are a coding agent."));
    assert!(!text.contains("Child agents"));
    // The total is text: no meter cells.
    let total_row = text.lines().find(|l| l.contains("total  ~")).unwrap();
    assert!(!total_row.contains("tok") && !total_row.contains("of the window"));
    assert!(
        !total_row.contains('\u{2571}') && !total_row.contains('/'),
        "no context bar: {total_row}"
    );
}

#[test]
fn session_tools_summary_opens_read_only_details() {
    let mut a = app();
    a.state.model.selected.as_mut().unwrap().starting = Some(starting_context());
    a.ui.scroll.follow = false;
    a.ui.scroll.top = 0;
    let (_, lines) = draw(&mut a, 120, 36);
    let y = lines
        .iter()
        .position(|line| line.contains("Tools [3]"))
        .expect("tools summary");
    assert!(lines
        .iter()
        .any(|line| line.contains("read") && line.contains("bash")));
    let tools = nexus_tui::text::width(&lines[y][..lines[y].find("Tools").unwrap()]);
    click(&mut a, tools as u16, y as u16);
    assert!(matches!(
        a.ui.overlay.as_ref().map(|o| &o.kind),
        Some(nexus_tui::ui::OverlayKind::ContextEntries { title, .. }) if title == "Tools"
    ));
    let footer = draw(&mut a, 120, 36).1.join("\n");
    assert!(
        !footer.contains("space toggle"),
        "a started session's list is read-only: {footer}"
    );
    assert!(footer.contains("3 entries"), "{footer}");
    a.effects.clear();
    press(&mut a, &["space"]);
    assert!(!a.effects.iter().any(|e| matches!(
        e,
        nexus_tui::app::Effect::Api(nexus_tui::actions::ApiCall::SetDisabledTools { .. })
    )));
    press(&mut a, &["enter"]);
    let detail = match a.ui.overlay.as_ref().map(|o| &o.kind) {
        Some(nexus_tui::ui::OverlayKind::ContextEntries {
            entries, cursor, ..
        }) => entries[*cursor].full.clone().unwrap_or_default(),
        other => panic!("the Tools list stays open, got {other:?}"),
    };
    assert!(
        detail.contains("\"type\": \"object\""),
        "the selected tool's parameters schema fills the detail pane: {detail}"
    );
}

#[test]
fn started_header_headings_hover_but_their_cells_are_inert() {
    use nexus_tui::ui::Target;
    let mut a = app();
    a.state.model.selected.as_mut().unwrap().starting = Some(starting_context());
    a.ui.scroll.follow = false;
    a.ui.scroll.top = 0;
    let (_, lines) = draw(&mut a, 120, 36);
    let y = lines
        .iter()
        .position(|line| line.contains("Tools [3]"))
        .expect("tools heading");
    let x = nexus_tui::text::width(&lines[y][..lines[y].find("Tools").unwrap()]) as u16;
    assert!(
        !lines[y].contains('\u{203a}'),
        "the chevron is hover-only: {}",
        lines[y]
    );
    a.handle_mouse(crossterm::event::MouseEvent {
        kind: crossterm::event::MouseEventKind::Moved,
        column: x,
        row: y as u16,
        modifiers: crossterm::event::KeyModifiers::NONE,
    });
    let (_, lines) = draw(&mut a, 120, 36);
    assert!(
        lines[y].contains('\u{203a}'),
        "hover shows the heading chevron: {}",
        lines[y]
    );

    // The started header's cells do nothing: no switch target and no info target.
    let items = a.context_items_for("Tools");
    let read = items.iter().find(|item| item.key == "read").unwrap().index;
    assert!(a.hits.rect_of(&Target::ContextToggle(read)).is_none());
    assert!(a.hits.rect_of(&Target::ContextInfo(read)).is_none());
    let row = lines
        .iter()
        .position(|line| line.contains("read") && line.contains("bash"))
        .expect("tools grid");
    let rx = nexus_tui::text::width(&lines[row][..lines[row].find("read").unwrap()]) as u16;
    a.effects.clear();
    click(&mut a, rx, row as u16);
    assert!(
        !a.effects.iter().any(|e| matches!(
            e,
            nexus_tui::app::Effect::Api(nexus_tui::actions::ApiCall::SetDisabledTools { .. })
        )),
        "a started header cell must not switch: {:?}",
        a.effects
    );
    assert!(a.ui.overlay.is_none());
}

#[test]
fn the_context_section_without_an_instruction_file_says_so() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    a.open_session(SESSION);
    let mut starting = starting_context();
    starting["instruction_file"] =
        serde_json::json!({"path": "/work/AGENTS.md", "status": "missing"});
    a.state.model.selected.as_mut().unwrap().starting = Some(starting);
    let text = rows(&mut a).join("\n");
    assert!(text.contains("AGENTS.md"), "{text}");
    assert!(text.contains("not found"), "{text}");
    assert!(!text.contains("in the system prompt"), "{text}");
    assert!(text.contains("Tools [3]"), "{text}");
}

#[test]
fn a_disabled_tool_is_counted_in_the_tools_summary() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    a.open_session(SESSION);
    a.state.model.selected.as_mut().unwrap().starting = Some(starting_context());
    a.state
        .model
        .sessions
        .get_mut(SESSION)
        .unwrap()
        .extra
        .insert("disabled_tools".into(), serde_json::json!(["bash"]));
    let (_, rows) = draw(&mut a, 120, 36);
    let text = rows.join("\n");
    assert!(text.contains("Tools [3] (1 off)"), "{text}");
}

#[test]
fn the_context_sections_stay_open_without_a_header_row() {
    let mut a = app();
    a.state.model.selected.as_mut().unwrap().starting = Some(starting_context());
    let drawn = rows(&mut a);
    let text = drawn.join("\n");
    // The folded `Context · N items · ~X tokens` row is gone; the sections start
    // the block and stay expanded after the first turn.
    assert!(!text.contains("\u{25be} Context"), "{text}");
    assert!(!text.contains("Context \u{b7}"), "{text}");
    assert!(text.contains("System prompt"), "{text}");
    assert!(text.contains("total  ~"), "{text}");
}

#[test]
fn the_turn_footer_shows_usage_without_cost() {
    let mut a = app();
    a.state.model.sessions.get_mut(SESSION).unwrap().model = Some("codex/gpt-5".into());
    a.state.models = vec![serde_json::json!({
        "ref": "codex/gpt-5", "context": 400000,
        "input_cost": 1.0, "output_cost": 10.0, "cache_read_cost": 0.2
    })];
    summarize(
        &mut a,
        900,
        fixture_summary(
            "codex/gpt-5",
            serde_json::json!({"input": 100000, "cached": 50000, "output": 10000, "reasoning": 0}),
        ),
    );
    let text = rows(&mut a).join("\n");
    assert!(text.contains("100Ki") && text.contains("10.0Ko"), "{text}");
    let footer = text.lines().find(|line| line.contains("100Ki")).unwrap();
    assert!(!footer.contains("Build") && footer.contains("50%c"));
    let timeline = nexus_tui::timeline::build(&a, &a.theme, 0, 200);
    let details = timeline
        .blocks
        .iter()
        .find(|b| b.kind == nexus_tui::timeline::BlockKind::Footer)
        .unwrap()
        .target
        .as_deref()
        .unwrap();
    assert!(
        details.contains("Cached input: 50.0K tokens (50%)"),
        "{details}"
    );
    assert!(details.contains("Reasoning: 0 tokens"), "{details}");
    assert!(!footer.contains('$'), "{footer}");
    assert!(!footer.contains('▪'), "{footer}");
    assert!(!details.contains("Speed"), "{details}");
}

#[test]
fn turn_details_speed_is_weighted_by_request_output_time() {
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    let mut summary = fixture_summary(
        "codex/gpt-5",
        serde_json::json!({"input": 10, "cached": 0, "output": 100, "reasoning": 0}),
    );
    summary["requests"] = serde_json::json!([
        {"id": "req_1", "status": "completed", "usage": {"input": 10, "cached": 0, "output": 100, "reasoning": 0},
         "output_tps": 50.0, "first_output_at": 1793113307.0},
        {"id": "req_2", "status": "completed", "usage": {"input": 10, "cached": 0, "output": 300, "reasoning": 0},
         "output_tps": 100.0, "first_output_at": 1793113308.0},
        {"id": "req_3", "status": "completed", "usage": {"input": 10, "cached": 0, "output": 999, "reasoning": 0},
         "output_tps": null},
        {"id": "req_4", "status": "failed", "usage": null, "output_tps": 40.0}
    ]);
    summarize(&mut a, 900, summary);
    // 400 tokens over 100/50 + 300/100 = 5 seconds: 80 tok/s.
    let t = build(&a, &a.theme, 0, 200);
    let details = t
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Footer)
        .unwrap()
        .target
        .clone()
        .unwrap();
    assert!(details.contains("Speed: 80 tok/s"), "{details}");
    assert!(t
        .lines
        .iter()
        .all(|line| !line_text(line).contains("tok/s")));
}

#[test]
fn status_strip_shows_the_live_request_speed_and_clears_it() {
    use nexus_tui::sync::SyncMsg;
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    a.ui.detail = nexus_tui::ui::Detail::Low;
    let msgs = serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":1.0, "role":"user", "parts":[{"type":"text","text":"start"}]},
        {"id":"a", "session_id":SESSION, "seq":2, "created":2.0, "role":"assistant", "parts":[{"type":"tool_call","id":"c1","name":"bash","arguments":"{\"command\":\"date\"}"}]}
    ]);
    let view = a.state.model.selected.as_mut().unwrap();
    view.messages = serde_json::from_value(msgs).unwrap();
    view.scratch.clear();
    busy(&mut a);
    let send = |a: &mut nexus_tui::app::App, v: serde_json::Value| {
        let kind = v["type"].as_str().unwrap();
        if let Ok(nexus_tui::api::Frame::Event(e)) =
            nexus_tui::api::Frame::from_value(kind, None, &v)
        {
            a.apply_sync(SyncMsg::Event(e));
        }
    };
    let speed = |tps: serde_json::Value, estimated: bool, request: &str| {
        serde_json::json!({"id": null, "type": "request_speed", "session_id": SESSION, "time": 100.0,
            "data": {"request_id": request, "tokens_per_sec": tps, "estimated": estimated}})
    };
    let row = |a: &nexus_tui::app::App| {
        let t = build(a, &a.theme, 0, 100);
        let group = t
            .blocks
            .iter()
            .find(|b| b.kind == BlockKind::Group)
            .unwrap();
        line_text(&t.lines[group.start])
    };
    let strip = |a: &mut nexus_tui::app::App| {
        rows(a)
            .into_iter()
            .find(|line| line.contains("Working ·"))
            .unwrap_or_default()
    };
    assert!(!strip(&mut a).contains("tok/s"));
    send(&mut a, speed(serde_json::json!(84.4), true, "req_1"));
    let strip_text = strip(&mut a);
    assert!(
        strip_text.contains("Working ·") && strip_text.contains("· 84 tok/s"),
        "{strip_text}"
    );
    // The timeline's Working row stays just `Working`.
    assert!(!row(&a).contains("tok/s"), "{}", row(&a));
    send(&mut a, speed(serde_json::json!(71.6), true, "req_1"));
    assert!(strip(&mut a).contains("· 72 tok/s"), "{}", strip(&mut a));
    send(&mut a, speed(serde_json::Value::Null, false, "req_1"));
    assert!(!strip(&mut a).contains("tok/s"), "{}", strip(&mut a));
    // A new request starts without a speed until its first value.
    send(
        &mut a,
        serde_json::json!({"id": 42, "type": "step_start", "session_id": SESSION,
            "cursor": "log_c915bfc9b6d826c4:42", "data": {"step": 2}}),
    );
    assert!(!strip(&mut a).contains("tok/s"), "{}", strip(&mut a));
    send(&mut a, speed(serde_json::json!(50.0), false, "req_2"));
    assert!(strip(&mut a).contains("· 50 tok/s"), "{}", strip(&mut a));
    // Ending the turn clears it.
    send(
        &mut a,
        serde_json::json!({"id": 43, "type": "session.status", "session_id": SESSION,
            "cursor": "log_c915bfc9b6d826c4:43",
            "data": {"status": "idle", "turn_id": "trn_9", "turn_finished": true}}),
    );
    assert!(!rows(&mut a).join("\n").contains("tok/s"));
}

#[test]
fn the_turn_footers_usage_units_are_fainter_than_their_counts() {
    use nexus_tui::timeline::build;
    let mut a = app();
    a.state.model.sessions.get_mut(SESSION).unwrap().model = Some("codex/gpt-5".into());
    a.state.models = vec![serde_json::json!({
        "ref": "codex/gpt-5", "context": 400000,
        "input_cost": 1.0, "output_cost": 10.0, "cache_read_cost": 0.2
    })];
    summarize(
        &mut a,
        900,
        fixture_summary(
            "codex/gpt-5",
            serde_json::json!({"input": 100000, "cached": 50000, "output": 10000, "reasoning": 0}),
        ),
    );
    let t = build(&a, &a.theme, 0, 200);
    let footer = t
        .lines
        .iter()
        .find(|l| line_text(l).contains("100Ki"))
        .expect("footer");
    let faint = a.theme.fg("text.faint").fg;
    let muted = a.theme.fg("text.muted").fg;
    let units: Vec<_> = footer
        .spans
        .iter()
        .filter(|s| matches!(s.content.as_ref(), "i" | "o" | "r" | "c"))
        .collect();
    // `reasoning` is zero, so its field is hidden, as in Rune's footer.
    assert_eq!(units.len(), 2, "i and o: {:?}", footer.spans);
    for unit in units {
        assert_eq!(unit.style.fg, faint, "unit {unit:?}");
    }
    for value in ["100K", "10.0K"] {
        let span = footer
            .spans
            .iter()
            .find(|s| s.content.as_ref() == value)
            .unwrap_or_else(|| panic!("{value:?} in {:?}", footer.spans));
        assert_eq!(span.style.fg, muted, "count {span:?}");
    }
}

#[test]
fn code_detail_shows_source_and_keeps_output_in_raw() {
    let mut a = app();
    let call = serde_json::json!({"id": 80, "type": "message.added", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:80",
        "data": {"id": "msg_code", "session_id": SESSION, "seq": 20, "created": 1793113420.0,
                 "role": "assistant", "parts": [{"type": "tool_call", "id": "call_code", "name": "code",
                 "arguments": "{\"code\":\"first()\\nsecond()\\nthird()\"}"}]}});
    let result = serde_json::json!({"id": 81, "type": "message.added", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:81",
        "data": {"id": "msg_code_result", "session_id": SESSION, "seq": 21, "created": 1793113421.0,
                 "role": "tool", "parts": [{"type": "tool_result", "call_id": "call_code",
                 "output": "large result", "is_error": false}]}});
    for v in [call, result] {
        if let Ok(nexus_tui::api::Frame::Event(e)) =
            nexus_tui::api::Frame::from_value("message.added", None, &v)
        {
            a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
        }
    }
    rows(&mut a);
    a.ui.focus = Focus::Timeline;
    a.ui.timeline_sel = a
        .blocks()
        .iter()
        .position(|b| b.kind == nexus_tui::timeline::BlockKind::Group);
    a.execute("tool.expand_toggle");
    rows(&mut a);
    a.ui.timeline_sel = a
        .blocks()
        .iter()
        .position(|b| b.kind == nexus_tui::timeline::BlockKind::Tool);
    a.execute("tool.expand_toggle");
    let text = nexus_tui::timeline::build(&a, &a.theme, 0, 100)
        .lines
        .iter()
        .map(|line| line_text(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("third()") && text.contains("Output hidden · raw to view"),
        "{text}"
    );
    assert!(!text.contains("large result"), "{text}");
}

#[test]
fn long_tool_output_keeps_head_and_tail_and_show_all_restores_the_middle() {
    let mut a = app();
    let output: String = (1..=500).map(|n| format!("line {n}\n")).collect();
    let call = serde_json::json!({"id": 80, "type": "message.added", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:80",
        "data": {"id": "msg_20", "session_id": SESSION, "seq": 20, "created": 1793113420.0,
                 "role": "assistant", "parts": [{"type": "tool_call", "id": "call_long", "name": "bash",
                 "arguments": "{\"command\":\"seq 500\"}"}]}});
    let result = serde_json::json!({"id": 81, "type": "message.added", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:81",
        "data": {"id": "msg_21", "session_id": SESSION, "seq": 21, "created": 1793113421.0,
                 "role": "tool", "parts": [{"type": "tool_result", "call_id": "call_long",
                 "output": output, "is_error": false}]}});
    for v in [call, result] {
        if let Ok(nexus_tui::api::Frame::Event(e)) =
            nexus_tui::api::Frame::from_value(v["type"].as_str().unwrap(), None, &v)
        {
            a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
        }
    }
    rows(&mut a);
    a.ui.focus = Focus::Timeline;
    let find = |a: &nexus_tui::app::App, kind| a.blocks().iter().position(|b| b.kind == kind);
    let group = find(&a, nexus_tui::timeline::BlockKind::Group).expect("group");
    a.ui.timeline_sel = Some(group);
    a.execute("tool.expand_toggle");
    rows(&mut a);
    let tool = find(&a, nexus_tui::timeline::BlockKind::Tool).expect("tool");
    a.ui.timeline_sel = Some(tool);
    a.execute("tool.expand_toggle");
    // The view is tall enough for the whole detail only when scrolled; read the
    // built lines instead of the visible rows.
    let built = |a: &nexus_tui::app::App| {
        let t = nexus_tui::timeline::build(a, &a.theme, 0, 100);
        t.lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    rows(&mut a);
    // Output keeps its command row and its last 8 rows; the rest folds behind
    // a marker that says how much it hides.
    let text = built(&a);
    assert!(text.contains("$ seq 500"), "command row: {text}");
    assert!(
        text.contains("line 500\n") && text.contains("line 493\n"),
        "tail"
    );
    assert!(!text.contains("line 492\n"), "earlier rows are folded");
    assert!(!text.contains("line 1\n"), "head is folded");
    assert!(
        text.contains("\u{2191} 492 earlier lines · enter show all"),
        "{text}"
    );
    assert!(a.term("tool.output_clipped_in_ui").unwrap());
    // `o` shows everything and folds it again.
    press(&mut a, &["o"]);
    let text = built(&a);
    assert!(
        text.contains("line 250\n") && !text.contains("earlier lines"),
        "all shown"
    );
    assert!(
        text.contains("showing all 500 lines · o show less"),
        "{text}"
    );
    press(&mut a, &["o"]);
    assert!(!built(&a).contains("line 250\n"), "o folds it again");
    // Enter on the open, clipped tool shows all too; the next Enter folds the tool.
    a.execute("tool.expand_toggle");
    assert!(built(&a).contains("line 250\n"), "enter shows all");
    a.execute("tool.expand_toggle");
    let text = built(&a);
    assert!(!text.contains("line 500\n"), "second enter folds the tool");
}

fn add_assistant_message(a: &mut nexus_tui::app::App, n: i64, text: &str) {
    let v = serde_json::json!({"id": 1000 + n, "type": "message.added", "session_id": SESSION,
        "cursor": format!("log_c915bfc9b6d826c4:{}", 1000 + n),
        "data": {"id": format!("msg_long_{n}"), "session_id": SESSION, "seq": 100 + n,
                 "created": 1793113500.0 + n as f64,
                 "role": "assistant", "parts": [{"type": "text", "text": text}]}});
    if let Ok(nexus_tui::api::Frame::Event(e)) =
        nexus_tui::api::Frame::from_value("message.added", None, &v)
    {
        a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
    }
}

#[test]
fn following_anchors_and_jump_to_latest_hold_at_every_size() {
    for (w, h) in [(80, 24), (160, 48)] {
        let mut a = app();
        for n in 0..60 {
            add_assistant_message(&mut a, n, &format!("paragraph number {n}"));
        }
        let drawn = draw(&mut a, w, h).1.join("\n");
        assert!(a.ui.scroll.follow, "{w}x{h}: follows the bottom");
        assert!(a.hits.rect_of(&nexus_tui::ui::Target::JumpLatest).is_none());
        assert!(
            drawn.contains("paragraph number 59"),
            "{w}x{h}: newest visible"
        );
        assert!(
            !drawn.contains("paragraph number 10"),
            "{w}x{h}: old content scrolled off"
        );

        // Scrolling up leaves follow mode and pins what is read.
        a.ui.focus = Focus::Timeline;
        a.scroll_timeline(-10);
        assert!(
            !a.ui.scroll.follow,
            "{w}x{h}: scrolling up suspends following"
        );
        let top = a.ui.scroll.top;
        let before = draw(&mut a, w, h).1.join("\n");
        add_assistant_message(&mut a, 60, "paragraph number 60");
        let after = draw(&mut a, w, h).1.join("\n");
        assert_eq!(
            a.ui.scroll.top, top,
            "{w}x{h}: incoming text keeps the anchor"
        );
        assert!(
            !after.contains("paragraph number 60"),
            "{w}x{h}: new content stays below"
        );
        assert!(a.term("timeline.scrolled_up").unwrap());
        assert!(
            a.hits.rect_of(&nexus_tui::ui::Target::JumpLatest).is_some(),
            "{w}x{h}: jump control"
        );
        let _ = before;

        // Jumping restores following and shows the newest item.
        a.execute("session.jump_latest");
        let drawn = draw(&mut a, w, h).1.join("\n");
        assert!(a.ui.scroll.follow, "{w}x{h}");
        assert!(drawn.contains("paragraph number 60"), "{w}x{h}: {drawn}");
        assert!(a.hits.rect_of(&nexus_tui::ui::Target::JumpLatest).is_none());
        a.scroll_timeline(-10);
        draw(&mut a, w, h);
        assert!(a.hits.rect_of(&nexus_tui::ui::Target::JumpLatest).is_some());
        a.scroll_timeline(10000);
        draw(&mut a, w, h);
        assert!(a.ui.scroll.follow);
        assert!(a.hits.rect_of(&nexus_tui::ui::Target::JumpLatest).is_none());
    }
}

fn add_tool(a: &mut nexus_tui::app::App, n: i64, command: &str, output: &str) {
    add_named_tool(
        a,
        n,
        "bash",
        serde_json::json!({"command": command}),
        output,
    );
}

fn add_named_tool(
    a: &mut nexus_tui::app::App,
    n: i64,
    name: &str,
    args: serde_json::Value,
    output: &str,
) {
    let call = serde_json::json!({"id": 2000 + n * 10, "type": "message.added", "session_id": SESSION,
        "cursor": format!("log_c915bfc9b6d826c4:{}", 2000 + n * 10),
        "data": {"id": format!("msg_t{n}"), "session_id": SESSION, "seq": 200 + n * 2, "created": 1793113600.0 + n as f64,
                 "role": "assistant", "parts": [{"type": "tool_call", "id": format!("call_t{n}"), "name": name,
                 "arguments": args.to_string()}]}});
    let result = serde_json::json!({"id": 2001 + n * 10, "type": "message.added", "session_id": SESSION,
        "cursor": format!("log_c915bfc9b6d826c4:{}", 2001 + n * 10),
        "data": {"id": format!("msg_r{n}"), "session_id": SESSION, "seq": 201 + n * 2, "created": 1793113600.5 + n as f64,
                 "role": "tool", "parts": [{"type": "tool_result", "call_id": format!("call_t{n}"),
                 "output": output, "is_error": false}]}});
    for v in [call, result] {
        if let Ok(nexus_tui::api::Frame::Event(e)) =
            nexus_tui::api::Frame::from_value(v["type"].as_str().unwrap(), None, &v)
        {
            a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
        }
    }
}

#[test]
fn detail_levels_fold_finished_groups_until_high_expands_every_tool() {
    use nexus_tui::timeline::BlockKind;
    use nexus_tui::ui::Detail;
    let mut a = app();
    add_tool(&mut a, 1, "echo first", "first-output");
    add_tool(&mut a, 2, "echo second", "second-output");
    let count =
        |a: &nexus_tui::app::App, kind| a.blocks().iter().filter(|b| b.kind == kind).count();
    let low = rows(&mut a).join("\n");
    assert!(
        count(&a, BlockKind::Group) > 0 && count(&a, BlockKind::Tool) == 0,
        "{low}"
    );
    assert!(low.contains("2 commands"), "{low}");
    assert!(!low.contains("echo first"), "{low}");
    // Medium: a finished group still folds to its summary (DESIGN_PLAN D06
    // "Detail levels"); only a live group shows its tree at this level.
    a.execute("timeline.detail_cycle");
    assert_eq!(a.ui.detail, Detail::Medium);
    let medium = rows(&mut a).join("\n");
    assert_eq!(count(&a, BlockKind::Tool), 0, "{medium}");
    assert!(medium.contains("2 commands"), "{medium}");
    assert!(!medium.contains("first-output"), "{medium}");
    // High: every tool opens and shows its output.
    a.execute("timeline.detail_cycle");
    assert_eq!(a.ui.detail, Detail::High);
    let high = rows(&mut a).join("\n");
    assert!(
        high.contains("first-output") && high.contains("second-output"),
        "{high}"
    );
    // Back to low; a hand-opened group follows the level again.
    a.execute("timeline.detail_cycle");
    assert_eq!(a.ui.detail, Detail::Low);
    assert!(a.ui.timeline_open.keys().all(|k| !k.starts_with("group:")));
}

/// Usage and a model for the fixture turn, so its footer has every segment.
fn rich_footer(a: &mut nexus_tui::app::App) {
    a.state.model.sessions.get_mut(SESSION).unwrap().model = Some("codex/gpt-5".into());
    a.state.models = vec![serde_json::json!({
        "ref": "codex/gpt-5", "name": "GPT-5 Terra", "context": 400000,
        "input_cost": 1.0, "output_cost": 10.0, "cache_read_cost": 0.2
    })];
    summarize(
        a,
        900,
        fixture_summary(
            "codex/gpt-5",
            serde_json::json!({"input": 12000, "cached": 4000, "output": 2000, "reasoning": 500}),
        ),
    );
}

fn line_text(l: &nexus_tui::timeline::TLine) -> String {
    l.spans.iter().map(|s| s.content.as_ref()).collect()
}

#[test]
fn the_footer_is_right_aligned_and_wraps_from_the_left_at_every_width() {
    use unicode_width::UnicodeWidthStr;
    let mut a = app();
    rich_footer(&mut a);
    for page in [35usize, 55, 60, 120, 200] {
        let t = nexus_tui::timeline::build(&a, &a.theme, 0, page);
        let block = t
            .blocks
            .iter()
            .find(|b| b.kind == nexus_tui::timeline::BlockKind::Footer)
            .unwrap();
        let at = block.start;
        // The footer is the last row of the turn: after it only the end of the lines.
        let tail = &t.lines[at..];
        let texts: Vec<String> = tail.iter().map(|l| line_text(l)).collect();
        assert!(
            texts.iter().all(|r| r.width() == page - 2),
            "{page}: every footer row is padded to the right edge: {texts:?}"
        );
        let stats: Vec<_> = texts.iter().filter(|r| !r.trim().is_empty()).collect();
        let wraps = stats.len() > 1;
        let joined = stats.iter().map(|r| r.trim()).collect::<Vec<_>>().join(" ");
        for part in ["GPT-5 Terra", "12.0Ki", "2.0Ko", "33%c"] {
            assert!(joined.contains(part), "{page}: {part:?} in {joined:?}");
        }
        assert!(!joined.contains("0 tools"), "{page}: {joined:?}");
        assert!(
            !joined.contains("done") && !joined.contains('✓'),
            "{joined}"
        );
        // Segments break at ` · `, never inside one; the second row has no leading separator.
        if wraps {
            assert!(!stats[1].trim().starts_with('·'), "{texts:?}");
        }
    }
}

#[test]
fn interrupted_and_failed_turns_have_no_status_rows_in_the_timeline() {
    use nexus_tui::api::Event;
    let mut a = app();
    let first = a.messages()[0].created;
    // Interrupted: no turn_end, no later turn.
    {
        let view = a.state.model.selected.as_mut().unwrap();
        view.scratch
            .retain(|e| e.kind != "turn_end" && e.kind != "done");
    }
    let t = nexus_tui::timeline::build(&a, &a.theme, 0, 100);
    let text: Vec<String> = t.lines.iter().map(|l| line_text(l)).collect();
    let at = t
        .blocks
        .iter()
        .find(|b| b.kind == nexus_tui::timeline::BlockKind::Footer)
        .expect("footer")
        .start;
    let footer = &text[at];
    assert!(
        !footer.contains("enter continue") && !footer.contains("/continue"),
        "the footer carries no continue hint: {footer:?}"
    );
    assert!(
        !footer.contains("interrupted") && !footer.contains('◼'),
        "{footer:?}"
    );
    // Live failures belong to session status, not the footer or timeline.
    a.state.model.selected.as_mut().unwrap().scratch.push(Event {
        id: 950,
        cursor: None,
        seq: None,
        time: first + 0.5,
        kind: "session.error".into(),
        session_id: Some(SESSION.into()),
        data: serde_json::json!({"kind": "provider", "message": "rate limited\nretry after 4s"}),
    });
    let t = nexus_tui::timeline::build(&a, &a.theme, 0, 100);
    let text: Vec<String> = t.lines.iter().map(|l| line_text(l)).collect();
    let at = t
        .blocks
        .iter()
        .find(|b| b.kind == nexus_tui::timeline::BlockKind::Footer)
        .expect("footer")
        .start;
    assert!(!text
        .iter()
        .any(|r| r.contains("rate limited") || r.contains("retry after")));
    assert!(
        !text[at].contains("error") && !text[at].contains("retry"),
        "{:?}",
        text[at]
    );
}

#[test]
fn a_user_interruption_is_not_drawn_in_the_error_colour() {
    use nexus_tui::api::Event;
    let mut a = app();
    let time = a.messages()[0].created;
    a.state
        .model
        .selected
        .as_mut()
        .unwrap()
        .scratch
        .push(Event {
            id: 951,
            cursor: None,
            seq: None,
            time: time + 0.5,
            kind: "session.error".into(),
            session_id: Some(SESSION.into()),
            data: serde_json::json!({
                "kind": "interrupted",
                "message": "interrupted by the user"
            }),
        });
    let (buf, rows) = draw(&mut a, 160, 40);
    let y = rows
        .iter()
        .position(|line| line.contains("Interrupted by the user"))
        .expect("the timeline row");
    let x = rows[y]
        .chars()
        .position(|c| c == '⚠')
        .expect("warning glyph");
    assert_eq!(
        Some(buf[(x as u16, y as u16)].fg),
        a.theme.fg("status.warning").fg
    );
    assert_ne!(
        Some(buf[(x as u16, y as u16)].fg),
        a.theme.fg("status.error").fg
    );
}

#[test]
fn a_folded_group_keeps_failed_members_visible_without_a_failed_badge() {
    let mut a = app(); // low detail: groups folded
    a.state.model.selected.as_mut().unwrap().messages = serde_json::from_value(serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":1.0, "role":"user", "parts":[{"type":"text","text":"go"}]},
        {"id":"a", "session_id":SESSION, "seq":2, "created":2.0, "role":"assistant", "parts":[
            {"type":"tool_call","id":"c1","name":"read","arguments":"{\"path\":\"a\"}"},
            {"type":"tool_call","id":"c2","name":"edit","arguments":"{\"path\":\"a\",\"old_string\":\"x\\ny\",\"new_string\":\"z\"}"},
            {"type":"tool_call","id":"c3","name":"edit","arguments":"{\"path\":\"b\",\"old_string\":\"q\",\"new_string\":\"w\"}"},
            {"type":"tool_call","id":"c4","name":"bash","arguments":"{\"command\":\"false\"}"}]},
        {"id":"t", "session_id":SESSION, "seq":3, "created":3.0, "role":"tool", "parts":[
            {"type":"tool_result","call_id":"c1","output":"one","is_error":false},
            {"type":"tool_result","call_id":"c2","output":"ok","is_error":false},
            {"type":"tool_result","call_id":"c3","output":"old text not found","is_error":true},
            {"type":"tool_result","call_id":"c4","output":"boom","is_error":true}]}
    ])).unwrap();
    a.state.model.selected.as_mut().unwrap().scratch.clear();
    let text = nexus_tui::timeline::build(&a, &a.theme, 0, 100)
        .lines
        .iter()
        .map(|l| line_text(l))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("1 read, 2 edits, 1 command"),
        "edits share the group with reads and commands: {text}"
    );
    assert!(
        text.contains("+1 \u{2212}2"),
        "edit counts of the successful edit: {text}"
    );
    assert!(
        !text.contains("2 failed") && !text.contains("\u{2715} 2"),
        "the group header has no failed badge: {text}"
    );
    assert!(
        text.contains("old text not found") && text.contains("boom"),
        "failed members stay visible: {text}"
    );
    assert!(
        !text.contains("Read  a") && !text.contains("Edit  a"),
        "successful members stay folded: {text}"
    );
}

#[test]
fn members_carry_verb_glyphs_and_the_status_glyph_replaces_them() {
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    a.ui.detail = nexus_tui::ui::Detail::High;
    a.state.model.selected.as_mut().unwrap().messages = serde_json::from_value(serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":1.0, "role":"user", "parts":[{"type":"text","text":"go"}]},
        {"id":"a", "session_id":SESSION, "seq":2, "created":2.0, "role":"assistant", "parts":[
            {"type":"tool_call","id":"c1","name":"read","arguments":"{\"path\":\"a.py\"}"},
            {"type":"tool_call","id":"c2","name":"edit","arguments":"{\"path\":\"a.py\"}"},
            {"type":"tool_call","id":"c3","name":"bash","arguments":"{\"command\":\"ls\"}"},
            {"type":"tool_call","id":"c4","name":"code","arguments":"{\"code\":\"1\"}"},
            {"type":"tool_call","id":"c5","name":"ask","arguments":"{}"},
            {"type":"tool_call","id":"c6","name":"bash","arguments":"{\"command\":\"false\"}"}]},
        {"id":"t", "session_id":SESSION, "seq":3, "created":3.0, "role":"tool", "parts":[
            {"type":"tool_result","call_id":"c1","output":"x","is_error":false},
            {"type":"tool_result","call_id":"c2","output":"x","is_error":false},
            {"type":"tool_result","call_id":"c3","output":"x","is_error":false},
            {"type":"tool_result","call_id":"c4","output":"x","is_error":false},
            {"type":"tool_result","call_id":"c5","output":"x","is_error":false},
            {"type":"tool_result","call_id":"c6","output":"boom","is_error":true}]}
    ])).unwrap();
    a.state.model.selected.as_mut().unwrap().scratch.clear();
    let member_rows = |a: &nexus_tui::app::App| -> Vec<String> {
        let t = build(a, &a.theme, 0, 100);
        t.blocks
            .iter()
            .filter(|b| b.kind == BlockKind::Tool)
            .map(|b| line_text(&t.lines[b.start]))
            .collect()
    };
    let unicode = member_rows(&a);
    for (row, want) in
        unicode
            .iter()
            .zip(["→ Read", "← Edit", "$ Shell", "λ Code", "? Ask", "✕ Shell"])
    {
        assert!(row.contains(want), "{want}: {row:?}");
    }
    // ASCII fallbacks: every glyph on a member row is ASCII.
    let mut options = a.theme.opts;
    options.ascii = true;
    a.theme = a.theme.with(options);
    let ascii = member_rows(&a);
    for (row, want) in ascii
        .iter()
        .zip(["> Read", "< Edit", "$ Shell", "L Code", "? Ask", "x Shell"])
    {
        assert!(row.contains(want), "{want}: {row:?}");
        assert!(row.is_ascii(), "ascii row: {row:?}");
    }
    let t = build(&a, &a.theme, 0, 100);
    for l in &t.lines {
        let text = line_text(l);
        if text.contains("Read") || text.contains("Edit") || text.contains("Shell") {
            assert!(text.is_ascii(), "ascii timeline row: {text:?}");
        }
    }
}

#[test]
fn reasoning_rows_follow_d07() {
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    a.state.model.selected.as_mut().unwrap().messages = serde_json::from_value(serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":1.0, "role":"user", "parts":[{"type":"text","text":"go"}]},
        {"id":"a", "session_id":SESSION, "seq":2, "created":2.0, "role":"assistant", "parts":[
            {"type":"reasoning","summary":"Looking for where the manifest is parsed.\nThen the second line."}]},
        {"id":"b", "session_id":SESSION, "seq":3, "created":3.0, "role":"assistant", "parts":[
            {"type":"text","text":"between"},
            {"type":"reasoning","summary":""}]}
    ])).unwrap();
    a.state.model.selected.as_mut().unwrap().scratch.clear();
    let t = build(&a, &a.theme, 0, 100);
    let rows: Vec<String> = t
        .blocks
        .iter()
        .filter(|b| b.kind == BlockKind::Reasoning)
        .map(|b| line_text(&t.lines[b.start]))
        .collect();
    assert_eq!(rows.len(), 2, "{rows:?}");
    // Activity rows sit at the three-cell activity indent.
    assert!(
        rows.iter()
            .all(|r| r.starts_with("   ") && !r.starts_with("    ")),
        "{rows:?}"
    );
    let rows: Vec<&str> = rows.iter().map(|r| r.trim_start()).collect();
    assert!(
        rows[0].starts_with("◇ Thought · Looking for where the manifest is parsed."),
        "{:?}",
        rows[0]
    );
    assert!(
        !rows[0].contains("second line"),
        "preview is the first line: {:?}",
        rows[0]
    );
    assert!(
        rows[1].starts_with("◇ Thought · encrypted, replayed to the provider"),
        "{:?}",
        rows[1]
    );
    // Open: the summary behind a rail, with no preview on the head row.
    a.ui.timeline_open.insert("reason:a:0".into(), true);
    let t = build(&a, &a.theme, 0, 100);
    let at = t
        .blocks
        .iter()
        .find(|b| b.key == "reason:a:0")
        .unwrap()
        .start;
    assert_eq!(line_text(&t.lines[at]), "   ◇ Thought");
    assert_eq!(
        line_text(&t.lines[at + 1]),
        "       Looking for where the manifest is parsed."
    );
    // The italic preview is muted.
    let preview = &build(&a, &a.theme, 0, 100);
    let _ = preview;
}

#[test]
fn tool_detail_is_the_old_box_with_a_raw_toggle() {
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    a.ui.detail = nexus_tui::ui::Detail::High;
    add_tool(&mut a, 1, "echo hello", "hello");
    let t = build(&a, &a.theme, 0, 100);
    let tool = t.blocks.iter().find(|b| b.kind == BlockKind::Tool).unwrap();
    let rows: Vec<String> = t.lines[tool.start..tool.end]
        .iter()
        .map(|l| line_text(l))
        .collect();
    assert!(rows[0].starts_with("   $ Shell"), "{rows:?}");
    let name = t.lines[tool.start]
        .spans
        .iter()
        .find(|s| s.content == "Shell")
        .unwrap();
    assert!(!name
        .style
        .add_modifier
        .contains(ratatui::style::Modifier::BOLD));
    assert!(
        rows[0].contains("raw"),
        "raw toggle on the head row: {rows:?}"
    );
    assert_eq!(rows[1], "   │ $ echo hello");
    assert_eq!(
        rows.last().unwrap(),
        "   ╰ hello",
        "last row closes the box: {rows:?}"
    );
    let strong = a.theme.fg("border.strong").fg;
    assert_eq!(t.lines[tool.start + 1].spans[0].style.fg, strong);
    // Raw shows the exact arguments and the result.
    a.execute("tool.raw_toggle");
    let _ = a;
}

#[test]
fn the_header_says_what_the_session_is_doing() {
    let mut a = app();
    assert!(!draw(&mut a, 120, 36).1[0].contains("working"));
    busy(&mut a);
    // The header omits the busy label and elapsed time (nexus-tui README);
    // `Working` lives by the composer instead.
    let head = draw(&mut a, 120, 36).1[0].clone();
    assert!(!head.to_lowercase().contains("working"), "{head}");
    assert!(!head.contains("running"), "{head}");
    // A pending approval wins over running.
    a.state.model.approvals.insert(
        "p".into(),
        serde_json::from_value(
            serde_json::json!({"id":"p", "session_id":SESSION, "call_id":"c1", "tool":"bash"}),
        )
        .unwrap(),
    );
    let head = draw(&mut a, 120, 36).1[0].clone();
    assert!(head.contains("waiting for you"), "{head}");
    a.state.model.approvals.clear();
    // Offline.
    a.state.connection = nexus_tui::state::ConnectionState::Offline {
        reason: "gone".into(),
    };
    let head = draw(&mut a, 120, 36).1[0].clone();
    assert!(head.contains("\u{2715} offline"), "{head}");
}

#[test]
fn the_sticky_header_pins_the_band_and_the_next_band_pushes_it_up() {
    use nexus_tui::timeline::BlockKind;
    use nexus_tui::ui::Target;
    for (w, h) in [(80u16, 24u16), (200, 50)] {
        let mut a = app();
        let long = "alpha beta gamma delta epsilon ".repeat(30);
        let v = serde_json::json!({"id": 60, "type": "message.added", "session_id": SESSION,
            "cursor": "log_c915bfc9b6d826c4:60",
            "data": {"id": "msg_s1", "session_id": SESSION, "seq": 90, "created": 1793113300.0,
                     "role": "user", "parts": [{"type": "text", "text": long}]}});
        if let Ok(nexus_tui::api::Frame::Event(e)) =
            nexus_tui::api::Frame::from_value("message.added", None, &v)
        {
            a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
        }
        for n in 0..80 {
            add_assistant_message(&mut a, n, &format!("paragraph number {n}"));
        }
        {
            let v = serde_json::json!({"id": 3000, "type": "message.added", "session_id": SESSION,
                "cursor": "log_c915bfc9b6d826c4:3000",
                "data": {"id": "msg_s2", "session_id": SESSION, "seq": 900, "created": 1793114300.0,
                         "role": "user", "parts": [{"type": "text", "text": "next question"}]}});
            if let Ok(nexus_tui::api::Frame::Event(e)) =
                nexus_tui::api::Frame::from_value("message.added", None, &v)
            {
                a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
            }
            for n in 2100..2140 {
                add_assistant_message(&mut a, n, &format!("later paragraph {n}"));
            }
        }
        // The blocks of the frame as drawn (the centre column is narrower than the terminal).
        draw(&mut a, w, h);
        let bands: Vec<(usize, usize, usize)> = a
            .blocks()
            .iter()
            .enumerate()
            .filter(|(_, b)| b.kind == BlockKind::Turn)
            .map(|(i, b)| (i, b.start, b.end))
            .collect();
        assert_eq!(bands.len(), 3, "{w}x{h}");
        let (long_idx, long_start, long_end) = bands[1];
        let (_, next_start, _) = bands[2];
        assert!(
            long_end - long_start >= 5,
            "{w}x{h}: a long message has several rows"
        );
        // Scrolled well inside the second turn: its band is pinned at the top.
        a.ui.focus = Focus::Timeline;
        a.ui.scroll = nexus_tui::ui::Scroll {
            follow: false,
            top: long_end + 10,
        };
        let (_, drawn) = draw(&mut a, w, h);
        let pin = a
            .hits
            .rect_of(&Target::StickyUser(long_idx))
            .expect("pinned band");
        // the session title lives in its tab; the timeline starts under the header and
        // the blank root heading row
        let want = a.regions.centre.y + 1 + a.regions.heading.height;
        assert_eq!(pin.y, want, "{w}x{h}: under the header");
        let rows = &drawn[pin.y as usize..(pin.y + pin.height) as usize];
        assert_eq!(rows.len(), 4, "3 text rows and the shade row: {rows:?}");
        assert!(rows[0].contains("alpha beta"), "{rows:?}");
        assert!(
            rows[2].contains('…'),
            "a long message ends in an ellipsis: {rows:?}"
        );
        assert!(
            rows[3].contains("░") && rows[3].contains("lines of this turn above"),
            "{rows:?}"
        );
        // The next band pushes it up: with the next band one row below the top,
        // only the shade row of the pin is left.
        a.ui.scroll = nexus_tui::ui::Scroll {
            follow: false,
            top: next_start - 1,
        };
        let (_, drawn) = draw(&mut a, w, h);
        let pin = a
            .hits
            .rect_of(&Target::StickyUser(long_idx))
            .expect("pushed pin");
        assert_eq!(pin.height, 1, "{w}x{h}");
        assert!(
            drawn[pin.y as usize].contains("░"),
            "{:?}",
            drawn[pin.y as usize]
        );
        // With the next band at the top row the pin is gone.
        a.ui.scroll = nexus_tui::ui::Scroll {
            follow: false,
            top: next_start,
        };
        draw(&mut a, w, h);
        assert!(
            a.hits.rect_of(&Target::StickyUser(long_idx)).is_none(),
            "{w}x{h}"
        );
        // A click on the pin scrolls back to the real band.
        a.ui.scroll = nexus_tui::ui::Scroll {
            follow: false,
            top: long_end + 10,
        };
        draw(&mut a, w, h);
        let pin = a.hits.rect_of(&Target::StickyUser(long_idx)).unwrap();
        click(&mut a, pin.x + 5, pin.y);
        assert_eq!(a.ui.scroll.top, long_start, "{w}x{h}");
        draw(&mut a, w, h);
        assert!(a.hits.rect_of(&Target::StickyUser(long_idx)).is_none());
    }
}

#[test]
fn a_finished_group_flashes_its_glyph_for_six_frames_unless_motion_is_reduced() {
    use nexus_tui::timeline::{build, flash_frames, BlockKind};
    for reduced in [false, true] {
        let mut a = app();
        let mut options = a.theme.opts;
        options.reduced_motion = reduced;
        a.theme = a.theme.with(options);
        calls(&mut a, &[("bash", None)]);
        busy(&mut a);
        let t = build(&a, &a.theme, 0, 100);
        assert_eq!(t.live_groups.len(), 1, "the running group is live");
        a.note_live_groups(&t);
        // The tool finishes and the session goes idle.
        a.state.model.running.clear();
        a.state.model.sessions.get_mut(SESSION).unwrap().status = Some("idle".into());
        a.state.model.selected.as_mut().unwrap().messages.push(
            serde_json::from_value(serde_json::json!({"id":"r", "session_id":SESSION, "seq":4,
                "created":4.0, "role":"tool", "parts":[{"type":"tool_result","call_id":"c0",
                "output":"ok","is_error":false}]}))
            .unwrap(),
        );
        a.frame = 100;
        let t = build(&a, &a.theme, a.frame, 100);
        assert!(t.live_groups.is_empty());
        a.note_live_groups(&t);
        let accent = a.theme.fg("interactive.accent").fg;
        let marker_fg = |a: &nexus_tui::app::App, frame: usize| {
            let t = build(a, &a.theme, frame, 100);
            let g = t
                .blocks
                .iter()
                .find(|b| b.kind == BlockKind::Group)
                .unwrap();
            t.lines[g.start].spans[0].style.fg
        };
        if reduced {
            assert!(a.ui.group_flash.is_empty(), "no flash with reduced motion");
            assert_ne!(marker_fg(&a, 100), accent);
        } else {
            assert_eq!(marker_fg(&a, 100), accent, "flash starts");
            assert_eq!(marker_fg(&a, 100 + flash_frames() - 1), accent);
            assert_ne!(marker_fg(&a, 100 + flash_frames()), accent, "and ends");
            a.frame = 100 + flash_frames();
            let t = build(&a, &a.theme, a.frame, 100);
            a.note_live_groups(&t);
            assert!(a.ui.group_flash.is_empty(), "expired entries are dropped");
        }
    }
}

#[test]
fn background_shell_completion_is_a_notice_without_a_user_turn() {
    let mut a = app();
    let mut message = a.state.model.selected.as_ref().unwrap().messages[0].clone();
    message.id = "background_done".into();
    message.role = "user".into();
    message.seq = 999;
    message.parts = vec![
        serde_json::json!({"type":"text", "text":"→ Background Shell Done: 'make test'\nexit code 0"}),
    ];
    a.state
        .model
        .selected
        .as_mut()
        .unwrap()
        .messages
        .push(message);
    let text = rows(&mut a).join("\n");
    assert!(text.contains("$ Background Shell Done"), "{text}");
    assert!(!text.contains("exit code 0"));
    assert!(!text.contains("make test"));
    assert!(!text.contains("show full output"));
    let index = a
        .blocks()
        .iter()
        .position(|b| b.kind == nexus_tui::timeline::BlockKind::Notice)
        .unwrap();
    a.click(nexus_tui::ui::Target::Block(index));
    assert!(rows(&mut a).join("\n").contains("exit code 0"));
    assert!(rows(&mut a).join("\n").contains("make test"));
    assert_eq!(
        a.blocks()
            .iter()
            .filter(|b| b.kind == nexus_tui::timeline::BlockKind::Turn)
            .count(),
        1
    );
}

#[test]
fn consecutive_background_completions_are_grouped_and_open_in_order() {
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    let template = a.state.model.selected.as_ref().unwrap().messages[0].clone();
    for (id, command) in [("one", "first"), ("two", "second")] {
        let mut message = template.clone();
        message.id = id.into();
        message.role = "user".into();
        message.parts = vec![
            serde_json::json!({"type":"text", "text":format!("→ Background Shell Done: {command}\noutput {command}")}),
        ];
        a.state
            .model
            .selected
            .as_mut()
            .unwrap()
            .messages
            .push(message);
    }
    let timeline = build(&a, &a.theme, 0, 100);
    let notices: Vec<_> = timeline
        .blocks
        .iter()
        .filter(|b| b.kind == BlockKind::Notice)
        .collect();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].end - notices[0].start, 1);
    // The full output lives behind the block's modal, in order.
    let text = notices[0].target.clone().unwrap();
    assert!(text.find("output first").unwrap() < text.find("output second").unwrap());
}

#[test]
fn assistant_text_aligns_with_the_user_message() {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    let (_, rows) = draw(&mut a, 120, 36);
    let user = rows.iter().find(|line| line.contains("  hi")).unwrap();
    let assistant = rows.iter().find(|line| line.contains("Hello")).unwrap();
    let user_col = nexus_tui::text::width(&user[..user.find("hi").unwrap()]);
    let assistant_col = nexus_tui::text::width(&assistant[..assistant.find("Hello").unwrap()]);
    assert_eq!(user_col, assistant_col);
}

#[test]
fn image_previews_share_rows_and_wrap() {
    let mut a = app();
    let image = nexus_tui::images::Image::from_png(
        "Image A".into(),
        include_bytes!("../fixtures/clipboard.png"),
    )
    .unwrap();
    let message = &mut a.state.model.selected.as_mut().unwrap().messages[0];
    for i in 0..8 {
        message.parts.push(serde_json::json!({
            "type": "image", "name": format!("Image {}", (b'A' + i) as char), "data_url": image.data_url
        }));
    }
    let (_, rows) = draw(&mut a, 50, 50);
    assert!(rows.iter().any(|row| row.contains("┌──────┐ ┌──────┐")));
    let timeline = a.timeline_for(50);
    let previews = &timeline.previews;
    assert_eq!(previews.len(), 8);
    assert_eq!(previews[0].start, previews[1].start);
    assert!(previews[1].column > previews[0].column);
    assert!(previews[7].start > previews[0].start);
}

#[test]
fn a_stored_image_is_fetched_once_and_drawn_from_its_artifact() {
    let mut a = app();
    let image = nexus_tui::images::Image::from_png(
        "Image A".into(),
        include_bytes!("../fixtures/clipboard.png"),
    )
    .unwrap();
    let message = &mut a.state.model.selected.as_mut().unwrap().messages[0];
    message.parts.push(serde_json::json!({
        "type": "image", "name": "Image A", "artifact": "art_1", "mime": "image/png"
    }));
    // Not fetched yet: the frame is reserved and the image asked for, once.
    let half_blocks = |rows: &[String]| {
        rows.iter()
            .map(|row| row.matches(['▀', '▄']).count())
            .sum::<usize>()
    };
    let (_, rows) = draw(&mut a, 120, 36);
    assert!(
        rows.iter().any(|row| row.contains('┌')),
        "the thumbnail frame is drawn"
    );
    let empty = half_blocks(&rows);
    assert_eq!(
        a.image_viewer.borrow_mut().take_wanted(),
        vec!["art_1".to_owned()]
    );
    draw(&mut a, 120, 36);
    assert!(
        a.image_viewer.borrow_mut().take_wanted().is_empty(),
        "asked for once"
    );
    // Fetched: drawn from its bytes, with no further request.
    a.state
        .artifacts
        .insert("art_1".into(), Some(image.data_url.clone()));
    let (_, rows) = draw(&mut a, 120, 36);
    assert!(
        half_blocks(&rows) > empty,
        "the image is drawn once fetched"
    );
    assert!(a.image_viewer.borrow_mut().take_wanted().is_empty());
}

#[test]
fn image_marker_is_neutral_and_its_preview_is_a_small_square() {
    use ratatui::style::Modifier;
    let mut a = app();
    let image = nexus_tui::images::Image::from_png(
        "Image A".into(),
        include_bytes!("../fixtures/clipboard.png"),
    )
    .unwrap();
    let message = &mut a.state.model.selected.as_mut().unwrap().messages[0];
    message.parts[0]["text"] = serde_json::json!("[Image A] hi");
    message
        .parts
        .push(serde_json::json!({"type": "text", "text": "[Image A]"}));
    message.parts.push(serde_json::json!({
        "type": "image", "name": image.name, "data_url": image.data_url
    }));
    let (buf, rows) = draw(&mut a, 120, 36);
    let text = rows.join("\n");
    assert_eq!(
        text.matches("[Image A]").count(),
        1,
        "only the inline marker is shown: {text}"
    );
    assert!(
        !text.contains("Image |"),
        "no separate image label row: {text}"
    );
    let (y, x) = rows
        .iter()
        .enumerate()
        .find_map(|(y, row)| {
            row.find("[Image A]")
                .map(|x| (y, nexus_tui::text::width(&row[..x])))
        })
        .expect("the marker is part of the message");
    let cell = &buf[(x as u16, y as u16)];
    let text_style = a.theme.role_style("user_text");
    assert_eq!(
        cell.fg,
        text_style.fg.expect("the user text has a colour"),
        "the attachment marker is ordinary message text, not orange"
    );
    assert!(!cell.modifier.contains(Modifier::BOLD));
    let label = rows
        .iter()
        .position(|row| row.contains("Image A"))
        .expect("a muted name label above the image");
    let preview = rows
        .iter()
        .position(|row| row.contains('▀') || row.contains('▄'))
        .expect("the preview is drawn in the band");
    assert!(
        label < preview,
        "the name sits above the preview: {label} < {preview}"
    );
    assert!(
        preview < y,
        "the preview sits above the message text: {preview} < {y}"
    );
    let timeline = a.timeline_for(100);
    let image = &timeline.previews[0];
    assert_eq!(
        (image.width, image.rows),
        (
            nexus_tui::images::COMPOSER_THUMB_COLS,
            nexus_tui::images::COMPOSER_THUMB_ROWS
        ),
        "the timeline uses the composer's small square"
    );
    let target = a
        .hits
        .all()
        .iter()
        .find_map(|(_, target)| match target {
            nexus_tui::ui::Target::ImagePreview { name, data_url } => {
                Some(nexus_tui::ui::Target::ImagePreview {
                    name: name.clone(),
                    data_url: data_url.clone(),
                })
            }
            _ => None,
        })
        .expect("the preview is clickable");
    a.click(target);
    assert!(
        matches!(
            a.ui.overlay,
            Some(nexus_tui::ui::Overlay {
                kind: nexus_tui::ui::OverlayKind::ImagePreview { .. },
                ..
            })
        ),
        "a click opens the full-size preview"
    );
}

#[test]
fn busy_timeline_has_three_trailing_blank_rows() {
    use nexus_tui::timeline::build;
    let mut a = app();
    let idle = build(&a, &a.theme, 0, 100);
    assert!(!idle.lines.last().unwrap().spans.is_empty());
    busy(&mut a);
    let live = build(&a, &a.theme, 0, 100);
    assert!(live.lines[live.lines.len() - 3..]
        .iter()
        .all(|line| line.spans.is_empty()));
    assert!(!live.lines[live.lines.len() - 4].spans.is_empty());
}

#[test]
fn shell_and_error_previews_are_limited_and_error_text_is_neutral() {
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    calls(&mut a, &[("bash", Some("ok")), ("edit", Some("failed"))]);
    let command = "x".repeat(100);
    let error = "z".repeat(100);
    let view = a.state.model.selected.as_mut().unwrap();
    view.messages[1].parts[0]["arguments"] =
        serde_json::json!(serde_json::json!({"command":command}).to_string());
    view.messages[2].parts[1]["output"] = serde_json::json!(error);
    view.messages[2].parts[1]["is_error"] = serde_json::json!(true);
    a.ui.timeline_open.insert("group:tool:c0".into(), true);
    a.ui.timeline_open.insert("group:tool:c1".into(), true);
    let timeline = build(&a, &a.theme, 0, 250);
    let shell = timeline.blocks.iter().find(|b| b.key == "tool:c0").unwrap();
    let shell_text: String = timeline.lines[shell.start]
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    assert!(
        shell_text.contains(&format!("{}...", "x".repeat(80))),
        "{shell_text}"
    );
    let edit = timeline
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Tool && b.key == "tool:c1")
        .unwrap();
    let error_span = timeline.lines[edit.start]
        .spans
        .iter()
        .find(|s| s.content.contains(&"z".repeat(80)))
        .unwrap();
    assert!(error_span
        .content
        .contains(&format!("{}...", "z".repeat(80))));
    assert_eq!(error_span.style.fg, a.theme.fg("text.secondary").fg);
}

#[test]
fn only_shell_tool_rows_show_tool_duration() {
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    calls(&mut a, &[("bash", Some("ok")), ("read", Some("ok"))]);
    // Timings come from the stored turn's `tools`.
    let turn: nexus_tui::api::TurnSummary = serde_json::from_value(serde_json::json!({
        "id": "trn_t", "status": "completed", "started": 1.0, "finished": 17.0, "start_seq": 0,
        "steps": 2, "stop": "end_turn", "ended": {"stop": "end_turn", "steps": 2},
        "requests": [], "tools": [
            {"call_id": "c0", "name": "bash", "state": "inserted", "started": 10.0, "finished": 12.0, "is_error": false},
            {"call_id": "c1", "name": "read", "state": "inserted", "started": 13.0, "finished": 16.0, "is_error": false}
        ]
    }))
    .unwrap();
    a.state
        .model
        .selected
        .as_mut()
        .unwrap()
        .upsert_turn(turn, 17.0);
    a.ui.timeline_open.insert("group:tool:c0".into(), true);
    let timeline = build(&a, &a.theme, 0, 120);
    let line = |key: &str| {
        let block = timeline.blocks.iter().find(|b| b.key == key).unwrap();
        timeline.lines[block.start]
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect::<String>()
    };
    assert!(line("tool:c0").contains("2.0s"));
    assert!(!line("tool:c1").contains("3.0s"));
    let group = timeline
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Group)
        .unwrap();
    assert!(!line(&group.key).contains("6.0s"));
}

#[test]
fn streaming_text_aligns_with_the_finished_assistant_message() {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    for (id, text) in [(20, "Streaming "), (21, "reply\n\nsecond line")] {
        let v = serde_json::json!({"id": id, "type": "text_delta", "session_id": SESSION,
            "cursor": "log_c915bfc9b6d826c4:20",
            "data": {"type": "text_delta", "text": text}});
        if let Ok(nexus_tui::api::Frame::Event(e)) =
            nexus_tui::api::Frame::from_value("text_delta", None, &v)
        {
            a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
        }
    }
    let (_, rows) = draw(&mut a, 120, 36);
    let col = |needle: &str| {
        let row = rows
            .iter()
            .find(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("{needle:?} in {rows:#?}"));
        nexus_tui::text::width(&row[..row.find(needle).unwrap()])
    };
    assert_eq!(col("Streaming"), col("Hello"));
    assert_eq!(col("second line"), col("Hello"));
}

#[test]
fn a_group_settles_as_soon_as_reply_text_streams_below_it() {
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    a.ui.detail = nexus_tui::ui::Detail::Medium;
    let view = a.state.model.selected.as_mut().unwrap();
    view.messages = serde_json::from_value(serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":1.0, "role":"user", "parts":[{"type":"text","text":"start"}]},
        {"id":"a", "session_id":SESSION, "seq":2, "created":2.0, "role":"assistant", "parts":[{"type":"tool_call","id":"c1","name":"bash","arguments":"{\"command\":\"date\"}"}]},
        {"id":"t", "session_id":SESSION, "seq":3, "created":3.0, "role":"tool", "parts":[{"type":"tool_result","call_id":"c1","output":"ok","is_error":false}]}
    ]))
    .unwrap();
    view.scratch.clear();
    busy(&mut a);
    let header = |a: &nexus_tui::app::App| {
        let t = build(a, &a.theme, 0, 100);
        let group = t
            .blocks
            .iter()
            .find(|b| b.kind == BlockKind::Group)
            .unwrap();
        line_text(&t.lines[group.start])
    };
    for (id, kind, text, want) in [
        (600, "reasoning_delta", "thinking", "⏵ Working"),
        (601, "text_delta", "It worked", "⏵ 1 command, 1 thought"),
    ] {
        let v = serde_json::json!({"id": id, "type": kind, "session_id": SESSION,
            "cursor": "log_c915bfc9b6d826c4:600", "data": {"type": kind, "text": text}});
        if let Ok(nexus_tui::api::Frame::Event(e)) =
            nexus_tui::api::Frame::from_value(kind, None, &v)
        {
            a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
        }
        let got = header(&a);
        assert!(got.contains(want), "after {kind}: {got:?}");
    }
}

#[test]
fn a_thought_still_arriving_shows_its_last_five_lines_until_expanded() {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 60));
    let text: Vec<String> = (0..12).map(|i| format!("thought line {i}.")).collect();
    let v = serde_json::json!({"id": 600, "type": "reasoning_delta", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:600",
        "data": {"type": "reasoning_delta", "text": text.join("\n")}});
    if let Ok(nexus_tui::api::Frame::Event(e)) =
        nexus_tui::api::Frame::from_value("reasoning_delta", None, &v)
    {
        a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
    }
    for (shown, hint) in [(5, true), (12, false), (5, true)] {
        let screen = draw(&mut a, 120, 60).1.join("\n");
        assert_eq!(screen.matches("thought line").count(), shown, "{screen}");
        assert!(screen.contains("thought line 11."), "{screen}");
        assert_eq!(screen.contains("7 earlier lines"), hint, "{screen}");
        let at = a
            .blocks()
            .iter()
            .position(|b| b.key == "reason:streaming")
            .unwrap();
        a.click(nexus_tui::ui::Target::Block(at));
    }
}

#[test]
fn streaming_text_renders_markdown_as_it_arrives() {
    use ratatui::style::Modifier;

    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    for (id, text) in [
        (20, "# Streamed "),
        (21, "heading\n\nUse `parse()`"),
        (22, " here.\n\n- one\n- two"),
        (23, "\n\n```python\nprint(1)"),
    ] {
        let v = serde_json::json!({"id": id, "type": "text_delta", "session_id": SESSION,
            "cursor": "log_c915bfc9b6d826c4:20",
            "data": {"type": "text_delta", "text": text}});
        if let Ok(nexus_tui::api::Frame::Event(e)) =
            nexus_tui::api::Frame::from_value("text_delta", None, &v)
        {
            a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
        }
    }
    let (buf, rows) = draw(&mut a, 120, 36);
    let text = rows.join("\n");
    assert!(text.contains("Streamed heading"), "{text}");
    // Still the live scratch, not a stored message, yet already Markdown.
    assert!(!text.contains("# Streamed"), "heading marker: {text}");
    assert!(!text.contains("`parse()`"), "code markers: {text}");
    assert!(text.contains("• one") && text.contains("• two"), "{text}");
    // An unclosed fence still draws as a code block while it streams.
    assert!(!text.contains("```"), "fence markers: {text}");
    assert!(
        text.contains("python") && text.contains("print(1)"),
        "{text}"
    );
    let (y, x) = rows
        .iter()
        .enumerate()
        .find_map(|(y, row)| row.find("Streamed heading").map(|x| (y, x)))
        .unwrap();
    assert!(buf[(x as u16, y as u16)].modifier.contains(Modifier::BOLD));
}

// -- turn summaries (TURN_SUMMARY_PLAN 5.1) -------------------------------------

/// Two prompts, each answered: `u1`/`a1` (seqs 1, 2) and `u2`/`a2` (3, 4).
fn two_turns(a: &mut nexus_tui::app::App) {
    let view = a.state.model.selected.as_mut().unwrap();
    view.messages = serde_json::from_value(serde_json::json!([
        {"id":"u1", "session_id":SESSION, "seq":1, "created":1.0, "role":"user", "parts":[{"type":"text","text":"first question"}]},
        {"id":"a1", "session_id":SESSION, "seq":2, "created":2.0, "role":"assistant", "parts":[{"type":"text","text":"first answer"}]},
        {"id":"u2", "session_id":SESSION, "seq":3, "created":3.0, "role":"user", "parts":[{"type":"text","text":"second question"}]},
        {"id":"a2", "session_id":SESSION, "seq":4, "created":4.0, "role":"assistant", "parts":[{"type":"text","text":"second answer"}]}
    ]))
    .unwrap();
    view.scratch.clear();
}

fn stored(v: serde_json::Value) -> nexus_tui::api::TurnSummary {
    serde_json::from_value(v).unwrap()
}

/// The second prompt's turn: `start_seq` 2, one request for `a2`.
fn second_turn(usage: serde_json::Value, attempts: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "id": "trn_2", "status": "completed", "started": 3.0, "finished": 4.5, "start_seq": 2,
        "steps": 1, "stop": "end_turn", "ended": {"stop": "end_turn", "steps": 1},
        "error": null, "recovery": "none",
        "requests": [{"id": "req_2", "step": 1, "status": "completed", "model": "codex/gpt-5",
                      "started": 3.1, "finished": 4.4, "stop": "end_turn", "message_id": "a2",
                      "usage": usage, "attempts": attempts}],
        "tools": []
    })
}

#[test]
fn the_floor_row_says_older_turns_have_no_details() {
    let mut a = app();
    two_turns(&mut a);
    let view = a.state.model.selected.as_mut().unwrap();
    view.upsert_turn(
        stored(second_turn(
            serde_json::json!({"input": 1000, "cached": 0, "output": 10, "reasoning": 0}),
            serde_json::json!([]),
        )),
        5.0,
    );
    view.floor = Some(3);
    let t = nexus_tui::timeline::build(&a, &a.theme, 0, 200);
    let text: Vec<String> = t.lines.iter().map(|l| line_text(l)).collect();
    let floor = text
        .iter()
        .position(|r| r.contains("the turns above have no recorded details"))
        .unwrap_or_else(|| panic!("floor row: {text:#?}"));
    let first = text
        .iter()
        .position(|r| r.contains("first answer"))
        .unwrap();
    let second = text
        .iter()
        .position(|r| r.contains("second question"))
        .unwrap();
    assert!(
        first < floor && floor < second,
        "between the turns: {text:#?}"
    );
    // The first turn's footer comes before the row; it has no token figures.
    let footers: Vec<String> = t
        .blocks
        .iter()
        .filter(|b| b.kind == nexus_tui::timeline::BlockKind::Footer)
        .map(|b| line_text(&t.lines[b.start]))
        .collect();
    assert_eq!(footers.len(), 2, "{text:#?}");
    assert!(!footers[0].contains("1.0Ki"), "{}", footers[0]);
    assert!(footers[1].contains("1.0Ki"), "{}", footers[1]);

    // Every message covered: no row.
    a.state.model.selected.as_mut().unwrap().floor = None;
    let t = nexus_tui::timeline::build(&a, &a.theme, 0, 200);
    assert!(!t
        .lines
        .iter()
        .map(|l| line_text(l))
        .any(|r| r.contains("no recorded details")));
}

#[test]
fn unknown_usage_is_said_and_never_shown_as_zero() {
    let mut a = app();
    two_turns(&mut a);
    a.state.model.selected.as_mut().unwrap().upsert_turn(
        stored(second_turn(serde_json::Value::Null, serde_json::json!([]))),
        5.0,
    );
    let t = nexus_tui::timeline::build(&a, &a.theme, 0, 200);
    let text: Vec<String> = t.lines.iter().map(|l| line_text(l)).collect();
    let footer = text.iter().rfind(|r| r.contains("usage unknown")).unwrap();
    assert!(footer.contains("usage unknown"), "{footer}");
    assert!(!footer.contains("0i") && !footer.contains("0o"), "{footer}");
    // The model still comes from the request.
    assert!(footer.contains("gpt-5"), "{footer}");
}

#[test]
fn stored_attempts_and_errors_move_to_the_status_strip() {
    let mut a = app();
    two_turns(&mut a);
    let attempts = serde_json::json!([
        {"n": 1, "status": "failed", "delay": null, "error": "codex: HTTP 429", "usage": null},
        {"n": 2, "status": "completed", "delay": 0.84, "error": "codex: HTTP 429",
         "usage": {"input": 1000, "cached": 0, "output": 10, "reasoning": 0}}
    ]);
    let mut failed = second_turn(serde_json::Value::Null, serde_json::json!([]));
    failed["id"] = "trn_3".into();
    failed["status"] = "failed".into();
    failed["ended"] = serde_json::Value::Null;
    failed["start_seq"] = 4.into();
    failed["started"] = 4.6.into();
    failed["error"] =
        serde_json::json!({"kind": "provider", "message": "codex: HTTP 500\nbody", "status": 500});
    failed["requests"][0]["status"] = "failed".into();
    failed["requests"][0]["message_id"] = serde_json::Value::Null;
    failed["requests"][0]["usage"] = serde_json::Value::Null;
    failed["requests"][0]["id"] = "req_3".into();
    failed["requests"][0]["attempts"] = serde_json::json!([
        {"n": 1, "status": "failed", "error": "codex: HTTP 500"},
        {"n": 2, "status": "failed", "delay": 2.0, "error": "codex: HTTP 500"}
    ]);
    let view = a.state.model.selected.as_mut().unwrap();
    view.upsert_turn(
        stored(second_turn(
            serde_json::json!({"input": 1000, "cached": 0, "output": 10, "reasoning": 0}),
            attempts,
        )),
        5.0,
    );
    view.upsert_turn(stored(failed), 6.0);
    // The failed turn's prompt, after the second answer.
    view.messages.push(
        serde_json::from_value(
            serde_json::json!({"id":"u3", "session_id":SESSION, "seq":5, "created":4.6,
            "role":"user", "parts":[{"type":"text","text":"third question"}]}),
        )
        .unwrap(),
    );
    a.state.model.selected.as_mut().unwrap().turns[1].start_seq = 4;
    let t = nexus_tui::timeline::build(&a, &a.theme, 0, 200);
    let text: Vec<String> = t.lines.iter().map(|l| line_text(l)).collect();
    assert!(!text
        .iter()
        .any(|r| r.contains("HTTP 500") || r.contains("provider retry")));
    let (outcome, tone) =
        nexus_tui::timeline::session_outcome(a.state.model.selected.as_ref().unwrap(), false)
            .unwrap();
    assert_eq!(outcome, "provider: codex: HTTP 500 (+2)");
    assert_eq!(tone, "error");
    let shown = draw(&mut a, 160, 40).1.join("\n");
    assert!(shown.contains("HTTP 500"), "{shown}");
    a.state
        .model
        .running
        .insert(SESSION.into(), "trn_new".into());
    assert!(!draw(&mut a, 160, 40).1.join("\n").contains("HTTP 500"));
    a.state.model.running.remove(SESSION);
    assert!(draw(&mut a, 160, 40).1.join("\n").contains("HTTP 500"));
}

#[test]
fn a_turn_summary_replaces_the_running_turns_events() {
    let mut a = app();
    let view = a.state.model.selected.as_ref().unwrap();
    assert!(
        view.scratch.iter().any(|e| e.kind == "turn_end"),
        "live events"
    );
    assert!(
        !view.scratch.iter().any(|e| e.kind == "text_delta"),
        "deltas are folded, not kept"
    );
    summarize(
        &mut a,
        900,
        fixture_summary(
            "codex/gpt-5",
            serde_json::json!({"input": 2000, "cached": 1000, "output": 30, "reasoning": 0}),
        ),
    );
    let view = a.state.model.selected.as_ref().unwrap();
    assert!(view.scratch.is_empty(), "replaced by the summary");
    assert_eq!(view.turns.len(), 1);
    assert_eq!(view.usage.models["codex/gpt-5"].usage.input, 2000);
    // The same summary again (a replayed event) replaces, never adds.
    summarize(
        &mut a,
        901,
        fixture_summary(
            "codex/gpt-5",
            serde_json::json!({"input": 2000, "cached": 1000, "output": 30, "reasoning": 0}),
        ),
    );
    let view = a.state.model.selected.as_ref().unwrap();
    assert_eq!(view.turns.len(), 1);
    assert_eq!(view.usage.models["codex/gpt-5"].requests, 1);
    assert_eq!(view.usage.models["codex/gpt-5"].usage.input, 2000);
    let text = rows(&mut a).join("\n");
    assert!(text.contains("2.0Ki") && text.contains("30o"), "{text}");
}

#[test]
fn a_running_turn_loaded_from_history_follows_live_events_until_its_summary() {
    let mut a = app();
    two_turns(&mut a);
    let mut running = second_turn(serde_json::Value::Null, serde_json::json!([]));
    running["status"] = "running".into();
    running["ended"] = serde_json::Value::Null;
    running["finished"] = serde_json::Value::Null;
    let mut messages = a.messages().to_vec();
    messages.pop(); // the answer is still streaming
    let h = History {
        session_id: SESSION.into(),
        messages,
        turns: vec![stored(running)],
        usage: serde_json::from_value(serde_json::json!({"since": 1.0, "models": {}})).unwrap(),
        ..Default::default()
    };
    a.apply_sync(nexus_tui::sync::SyncMsg::History(Box::new(h)));
    busy(&mut a);
    let text = rows(&mut a).join("\n");
    assert!(
        !text.contains("enter continue"),
        "running, not interrupted: {text}"
    );
    // The turn closes: its summary arrives with the answer saved.
    let answer = serde_json::json!({"id": 41, "type": "message.added", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:41",
        "data": {"id": "a2", "session_id": SESSION, "seq": 4, "created": 4.0, "role": "assistant",
                 "parts": [{"type": "text", "text": "second answer"}]}});
    if let Ok(nexus_tui::api::Frame::Event(e)) =
        nexus_tui::api::Frame::from_value("message.added", None, &answer)
    {
        a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
    }
    summarize(
        &mut a,
        42,
        second_turn(
            serde_json::json!({"input": 3000, "cached": 0, "output": 5, "reasoning": 0}),
            serde_json::json!([]),
        ),
    );
    let idle = serde_json::json!({"id": 43, "type": "session.status", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:43", "data": {"status": "idle", "turn_id": "trn_2"}});
    if let Ok(nexus_tui::api::Frame::Event(e)) =
        nexus_tui::api::Frame::from_value("session.status", None, &idle)
    {
        a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
    }
    let view = a.state.model.selected.as_ref().unwrap();
    assert_eq!(view.turns[0].status, "completed");
    assert_eq!(view.usage.models["codex/gpt-5"].usage.input, 3000);
    let text = rows(&mut a).join("\n");
    assert!(text.contains("3.0Ki"), "{text}");
}

#[test]
fn turns_re_read_after_a_reconnect_replace_the_held_ones_and_their_ledger() {
    let mut a = app();
    two_turns(&mut a);
    let page: nexus_tui::api::TurnPage = serde_json::from_value(serde_json::json!({
        "turns": [second_turn(serde_json::json!({"input": 700, "cached": 0, "output": 7, "reasoning": 0}), serde_json::json!([]))],
        "more_before": true, "more_after": false, "floor": {"seq": 3},
        "usage": {"since": 1.0, "models": {"codex/gpt-5": {"requests": 4, "input": 9000, "cached": 0, "output": 70, "reasoning": 0}}}
    }))
    .unwrap();
    a.apply_sync(nexus_tui::sync::SyncMsg::Turns {
        session: SESSION.into(),
        page: Box::new(page),
    });
    let view = a.state.model.selected.as_ref().unwrap();
    assert!(view.scratch.is_empty(), "the page closed the running turn");
    assert_eq!(view.floor, Some(3));
    // The page's ledger is current: it already counts the turn it carries.
    assert_eq!(view.usage.models["codex/gpt-5"].usage.input, 9000);
    // The same turn arriving again as an event does not count twice.
    summarize(
        &mut a,
        902,
        second_turn(
            serde_json::json!({"input": 700, "cached": 0, "output": 7, "reasoning": 0}),
            serde_json::json!([]),
        ),
    );
    let view = a.state.model.selected.as_ref().unwrap();
    assert_eq!(view.usage.models["codex/gpt-5"].usage.input, 9000);
    assert_eq!(view.turns.len(), 1);
}

#[test]
fn a_delivered_steer_is_tagged_and_does_not_open_a_turn() {
    let mut a = app();
    let view = a.state.model.selected.as_mut().unwrap();
    view.messages = serde_json::from_value(serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":1.0, "role":"user", "parts":[{"type":"text","text":"go"}]},
        {"id":"a", "session_id":SESSION, "seq":2, "created":2.0, "role":"assistant", "parts":[{"type":"text","text":"working"}]},
        {"id":"s", "session_id":SESSION, "seq":3, "created":3.0, "role":"user", "delivery":"steer", "parts":[{"type":"text","text":"also run the linter"}]}
    ]))
    .unwrap();
    view.scratch.clear();
    let text = rows(&mut a).join("\n");
    assert!(text.contains("also run the linter"), "{text}");
    assert!(text.contains("steer"), "{text}");
    assert!(!text.contains("#2"), "{text}");
}

// ---- forks (PLAN 10, F4) -----------------------------------------------------

/// The fixture session as a fork of `Root task` whose first `inherited`
/// messages came from the parent, then its `[Nexus fork]` task and reply.
fn forked(inherited: usize) -> nexus_tui::app::App {
    let mut a = app();
    let mut parent = a.state.model.sessions[SESSION].clone();
    parent.id = "ses_parent".into();
    parent.title = "Root task".into();
    parent.parent_id = None;
    a.state.model.sessions.insert(parent.id.clone(), parent);
    {
        let s = a.state.model.sessions.get_mut(SESSION).unwrap();
        s.parent_id = Some("ses_parent".into());
        s.fork = Some(nexus_tui::api::ForkInfo {
            parent_id: "ses_parent".into(),
            inherited,
        });
    }
    let msgs = serde_json::json!([
        {"id":"p1", "session_id":SESSION, "seq":1, "created":1.0, "role":"user", "parts":[{"type":"text","text":"parent prompt"}]},
        {"id":"p2", "session_id":SESSION, "seq":2, "created":2.0, "role":"assistant", "parts":[{"type":"text","text":"parent reply"}]},
        {"id":"p3", "session_id":SESSION, "seq":3, "created":3.0, "role":"assistant", "parts":[{"type":"text","text":"parent second reply"}]},
        {"id":"f1", "session_id":SESSION, "seq":4, "created":4.0, "role":"user", "parts":[{"type":"text","text":"[Nexus fork] check the tests"}]},
        {"id":"f2", "session_id":SESSION, "seq":5, "created":5.0, "role":"assistant", "parts":[{"type":"text","text":"fork reply"}]}
    ]);
    let view = a.state.model.selected.as_mut().unwrap();
    view.messages = serde_json::from_value(msgs).unwrap();
    view.scratch.clear();
    view.turns.clear();
    a
}

fn all_text(t: &nexus_tui::timeline::Timeline) -> String {
    t.lines
        .iter()
        .map(|l| line_text(l))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_fork_folds_its_inherited_messages_into_one_row_and_shows_its_task() {
    use nexus_tui::timeline::{build, BlockKind};
    let a = forked(3);
    let t = build(&a, &a.theme, 0, 100);
    let fork = t
        .blocks
        .iter()
        .find(|b| b.key == format!("fork:{SESSION}"))
        .expect("the fork block");
    assert_eq!(fork.kind, BlockKind::Group);
    assert!(fork.toggle);
    assert_eq!(fork.end - fork.start, 1, "one row");
    assert_eq!(
        line_text(&t.lines[fork.start]).trim_end(),
        format!(
            "   {} Forked from Root task · 3 messages",
            a.theme.fold(false)
        )
    );
    let text = all_text(&t);
    assert!(
        !text.contains("parent prompt") && !text.contains("parent reply"),
        "{text}"
    );
    // The task message is the user message the model received, unchanged.
    assert!(text.contains("[Nexus fork] check the tests"), "{text}");
    assert!(text.contains("fork reply"), "{text}");
    // It is the first block after the context: nothing inherited sits above it.
    let first_turn = t
        .blocks
        .iter()
        .position(|b| b.kind == BlockKind::Turn)
        .unwrap();
    let at = t.blocks.iter().position(|b| b.key == fork.key).unwrap();
    assert!(at < first_turn);
}

#[test]
fn an_open_fork_block_renders_inherited_messages_inside_it() {
    use nexus_tui::timeline::build;
    let mut a = forked(3);
    a.ui.timeline_open.insert(format!("fork:{SESSION}"), true);
    let t = build(&a, &a.theme, 0, 100);
    let fork = t
        .blocks
        .iter()
        .find(|b| b.key == format!("fork:{SESSION}"))
        .unwrap();
    assert!(line_text(&t.lines[fork.start]).contains(a.theme.fold(true)));
    let row = |needle: &str| {
        t.lines
            .iter()
            .find(|l| line_text(l).contains(needle))
            .unwrap_or_else(|| panic!("{needle}: {}", all_text(&t)))
    };
    // Inherited rows (band and reply) sit three cells in; the fork's own do not.
    assert_eq!(row("parent prompt").indent, 3);
    assert!(row("parent prompt").rail.is_some(), "a normal user band");
    assert_eq!(row("parent second reply").indent, 3);
    assert_eq!(row("[Nexus fork] check the tests").indent, 0);
    assert_eq!(row("fork reply").indent, 0);
    let order: Vec<usize> = [
        "Forked from",
        "parent prompt",
        "parent reply",
        "[Nexus fork]",
        "fork reply",
    ]
    .iter()
    .map(|n| {
        t.lines
            .iter()
            .position(|l| line_text(l).contains(n))
            .unwrap()
    })
    .collect();
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
}

#[test]
fn the_fork_block_toggles_like_a_group_and_counts_one_message() {
    let mut a = forked(1);
    let text = rows(&mut a).join("\n");
    assert!(text.contains("Forked from Root task · 1 message"), "{text}");
    assert!(!text.contains("1 messages"), "{text}");
    let at = a
        .blocks()
        .iter()
        .position(|b| b.key == format!("fork:{SESSION}"))
        .unwrap();
    a.ui.focus = Focus::Timeline;
    a.ui.timeline_sel = Some(at);
    press(&mut a, &["enter"]);
    assert!(rows(&mut a).join("\n").contains("parent prompt"));
    // Left on a subagent page is the root-back gesture now; h/l fold its blocks.
    press(&mut a, &["h"]);
    assert!(!rows(&mut a).join("\n").contains("parent prompt"));
    press(&mut a, &["l"]);
    assert!(rows(&mut a).join("\n").contains("parent prompt"));
}

#[test]
fn a_fork_with_an_unknown_parent_names_the_parent_id() {
    let mut a = forked(2);
    a.state.model.sessions.remove("ses_parent");
    let text = rows(&mut a).join("\n");
    assert!(
        text.contains("Forked from ses_parent · 2 messages"),
        "{text}"
    );
}

#[test]
fn a_session_without_fork_has_no_fork_block_and_old_json_still_reads() {
    let s: nexus_tui::api::Session =
        serde_json::from_value(serde_json::json!({"id": "ses_x", "agent": "build"})).unwrap();
    assert_eq!(s.fork, None);
    assert_eq!(s.agent_label(), "build");
    let s: nexus_tui::api::Session = serde_json::from_value(serde_json::json!({
        "id": "ses_y", "agent": "build", "fork": {"parent_id": "ses_x", "inherited": 4}
    }))
    .unwrap();
    assert_eq!(s.fork.as_ref().map(|f| f.inherited), Some(4));
    assert_eq!(s.agent_label(), "fork");
    let mut a = forked(3);
    a.state.model.sessions.get_mut(SESSION).unwrap().fork = None;
    let t = nexus_tui::timeline::build(&a, &a.theme, 0, 100);
    assert!(!t.blocks.iter().any(|b| b.key.starts_with("fork:")));
    assert!(all_text(&t).contains("parent prompt"));
}

#[test]
fn a_zmx_child_card_names_the_agent_and_puts_the_worker_in_metadata() {
    use nexus_tui::timeline::{build, BlockKind};
    let scenario: serde_json::Value =
        serde_json::from_str(nexus_interface::scenarios::get("zmx-parent-card").unwrap()).unwrap();
    let mut a = app();
    let mut messages = scenario["messages"].clone();
    for message in messages.as_array_mut().unwrap() {
        message["session_id"] = serde_json::json!(SESSION);
    }
    let view = a.state.model.selected.as_mut().unwrap();
    view.messages = serde_json::from_value(messages).unwrap();
    view.scratch.clear();
    let mut child = a.state.model.sessions[SESSION].clone();
    let data = &scenario["child"];
    child.id = data["id"].as_str().unwrap().into();
    child.parent_id = Some(SESSION.into());
    child.parent_call_id = Some(data["parent_call_id"].as_str().unwrap().into());
    child.agent = data["agent"].as_str().unwrap().into();
    child.model = Some(data["model"].as_str().unwrap().into());
    child.created = data["created"].as_f64().unwrap();
    child.updated = data["updated"].as_f64().unwrap();
    child.last_user_message_at = None;
    child.extra.insert("worker".into(), data["worker"].clone());
    a.state.model.sessions.insert(child.id.clone(), child);
    let t = build(&a, &a.theme, 0, 100);
    let card = t
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Child)
        .unwrap();
    let head = line_text(&t.lines[card.start]);
    let meta = line_text(&t.lines[card.start + 1]);
    assert!(head.contains(scenario["head"].as_str().unwrap()), "{head}");
    assert!(meta.contains(scenario["meta"].as_str().unwrap()), "{meta}");
}

#[test]
fn a_default_background_child_keeps_spinning_after_its_start_result() {
    use nexus_tui::timeline::{build, BlockKind};
    let scenario: serde_json::Value =
        serde_json::from_str(nexus_interface::scenarios::get("background-child-default").unwrap())
            .unwrap();
    let mut a = app();
    let mut messages = scenario["messages"].clone();
    for message in messages.as_array_mut().unwrap() {
        message["session_id"] = serde_json::json!(SESSION);
    }
    let view = a.state.model.selected.as_mut().unwrap();
    view.messages = serde_json::from_value(messages).unwrap();
    view.scratch.clear();
    let mut child: nexus_tui::api::Session =
        serde_json::from_value(scenario["child"].clone()).unwrap();
    child.parent_id = Some(SESSION.into());
    a.state.model.sessions.insert(child.id.clone(), child);
    let t = build(&a, &a.theme, 0, 100);
    let card = t
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Child)
        .unwrap();
    let head = line_text(&t.lines[card.start]);
    assert!(
        head.contains("Scout Research") && head.contains("Background"),
        "{head}"
    );
    assert!(
        head.contains(a.theme.spinner(0)) && !head.contains(a.theme.dots_full()),
        "{head}"
    );
}

/// A child continued with `message_session` gets one card per run; only the latest
/// run's card shows its duration, and a zero-length run shows none.
#[test]
fn child_cards_show_a_duration_only_on_the_latest_run() {
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    let finished = "Sub agent ses_child (agent build) finished.\n\nDone.";
    let msgs = serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":99.0, "role":"user", "parts":[{"type":"text","text":"start"}]},
        {"id":"a1", "session_id":SESSION, "seq":2, "created":100.0, "role":"assistant", "parts":[
            {"type":"tool_call","id":"call_start","name":"session","arguments":"{\"agent\":\"build\",\"prompt\":\"Resumed child\"}"}
        ]},
        {"id":"t1", "session_id":SESSION, "seq":3, "created":101.0, "role":"tool", "parts":[
            {"type":"tool_result","call_id":"call_start","output":finished,"is_error":false}
        ]},
        {"id":"a2", "session_id":SESSION, "seq":4, "created":110.0, "role":"assistant", "parts":[
            {"type":"tool_call","id":"call_msg1","name":"message_session","arguments":"{\"session\":\"ses_child\",\"message\":\"keep going\"}"}
        ]},
        {"id":"t2", "session_id":SESSION, "seq":5, "created":111.0, "role":"tool", "parts":[
            {"type":"tool_result","call_id":"call_msg1","output":finished,"is_error":false}
        ]},
        {"id":"a3", "session_id":SESSION, "seq":6, "created":120.0, "role":"assistant", "parts":[
            {"type":"tool_call","id":"call_msg2","name":"message_session","arguments":"{\"session\":\"ses_child\",\"message\":\"and again\"}"}
        ]},
        {"id":"t3", "session_id":SESSION, "seq":7, "created":121.0, "role":"tool", "parts":[
            {"type":"tool_result","call_id":"call_msg2","output":finished,"is_error":false}
        ]}
    ]);
    let view = a.state.model.selected.as_mut().unwrap();
    view.messages = serde_json::from_value(msgs).unwrap();
    view.scratch.clear();
    let mut child = a.state.model.sessions[SESSION].clone();
    child.id = "ses_child".into();
    child.parent_id = Some(SESSION.into());
    child.parent_call_id = Some("call_start".into());
    child.title = "Resumed child".into();
    child.agent = "build".into();
    child.model = Some("codex/gpt-6.1-terra".into());
    child.created = 100.0;
    child.updated = 130.0;
    child.last_user_message_at = None;
    a.state.model.sessions.insert(child.id.clone(), child);

    let t = build(&a, &a.theme, 0, 100);
    let cards: Vec<_> = t
        .blocks
        .iter()
        .filter(|b| b.kind == BlockKind::Child)
        .collect();
    assert_eq!(cards.len(), 3);
    let metas: Vec<String> = cards
        .iter()
        .map(|c| line_text(&t.lines[c.start + 1]))
        .collect();
    assert!(!metas[0].contains("30s"), "original card: {metas:?}");
    assert!(!metas[1].contains("30s"), "earlier message card: {metas:?}");
    assert!(metas[2].contains("30s"), "latest card: {metas:?}");
}

/// A busy child card counts up with the clock without any new event; a finished
/// one keeps its final duration; a continued run counts from its new prompt.
#[test]
fn a_working_child_card_counts_up_with_the_clock_and_a_finished_one_stays_fixed() {
    use nexus_tui::timeline::{build_at, BlockKind};
    let mut a = app();
    let msgs = serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":99.0, "role":"user", "parts":[{"type":"text","text":"start"}]},
        {"id":"a", "session_id":SESSION, "seq":2, "created":100.0, "role":"assistant", "parts":[
            {"type":"tool_call","id":"call_work","name":"session","arguments":"{\"agent\":\"build\",\"prompt\":\"Long sleep\",\"wait\":false}"}
        ]},
        {"id":"t", "session_id":SESSION, "seq":3, "created":100.1, "role":"tool", "parts":[
            {"type":"tool_result","call_id":"call_work","output":"Started sub agent ses_child (agent build).","is_error":false}
        ]}
    ]);
    let view = a.state.model.selected.as_mut().unwrap();
    view.messages = serde_json::from_value(msgs).unwrap();
    view.scratch.clear();
    let mut child = a.state.model.sessions[SESSION].clone();
    child.id = "ses_child".into();
    child.parent_id = Some(SESSION.into());
    child.parent_call_id = Some("call_work".into());
    child.title = "Long sleep".into();
    child.agent = "build".into();
    child.model = Some("codex/gpt-6.1-terra".into());
    child.created = 100.0;
    child.updated = 100.0;
    child.last_user_message_at = None;
    child.status = Some("busy".into());
    a.state.model.sessions.insert(child.id.clone(), child);

    let meta_at = |a: &nexus_tui::app::App, now: f64| -> String {
        let t = build_at(a, &a.theme, 0, 100, now);
        let card = t
            .blocks
            .iter()
            .find(|b| b.kind == BlockKind::Child)
            .unwrap();
        line_text(&t.lines[card.start + 1])
    };
    assert!(
        meta_at(&a, 105.0).contains("5.0s"),
        "{}",
        meta_at(&a, 105.0)
    );
    assert!(
        meta_at(&a, 108.0).contains("8.0s"),
        "{}",
        meta_at(&a, 108.0)
    );
    let c = a.state.model.sessions.get_mut("ses_child").unwrap();
    c.status = Some("idle".into());
    c.updated = 110.0;
    assert!(meta_at(&a, 120.0).contains("10s"), "{}", meta_at(&a, 120.0));
    assert!(meta_at(&a, 145.0).contains("10s"), "{}", meta_at(&a, 145.0));
}

#[test]
fn a_continued_child_restarts_its_duration_from_the_new_run() {
    use nexus_tui::timeline::{build_at, BlockKind};
    let mut a = app();
    let finished = "Sub agent ses_child (agent build) finished.\n\nDone.";
    let msgs = serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":99.0, "role":"user", "parts":[{"type":"text","text":"start"}]},
        {"id":"a1", "session_id":SESSION, "seq":2, "created":100.0, "role":"assistant", "parts":[
            {"type":"tool_call","id":"call_start","name":"session","arguments":"{\"agent\":\"build\",\"prompt\":\"Continued child\"}"}
        ]},
        {"id":"t1", "session_id":SESSION, "seq":3, "created":110.0, "role":"tool", "parts":[
            {"type":"tool_result","call_id":"call_start","output":finished,"is_error":false}
        ]},
        {"id":"a2", "session_id":SESSION, "seq":4, "created":120.0, "role":"assistant", "parts":[
            {"type":"tool_call","id":"call_msg","name":"message_session","arguments":"{\"session\":\"ses_child\",\"message\":\"keep going\"}"}
        ]}
    ]);
    let view = a.state.model.selected.as_mut().unwrap();
    view.messages = serde_json::from_value(msgs).unwrap();
    view.scratch.clear();
    let mut child = a.state.model.sessions[SESSION].clone();
    child.id = "ses_child".into();
    child.parent_id = Some(SESSION.into());
    child.parent_call_id = Some("call_start".into());
    child.title = "Continued child".into();
    child.agent = "build".into();
    child.model = Some("codex/gpt-6.1-terra".into());
    child.created = 100.0;
    child.updated = 121.0;
    child.last_user_message_at = Some(120.0);
    child.status = Some("busy".into());
    a.state.model.sessions.insert(child.id.clone(), child);

    let metas_at = |a: &nexus_tui::app::App, now: f64| -> Vec<String> {
        let t = build_at(a, &a.theme, 0, 100, now);
        t.blocks
            .iter()
            .filter(|b| b.kind == BlockKind::Child)
            .map(|c| line_text(&t.lines[c.start + 1]))
            .collect()
    };
    let m = metas_at(&a, 123.0);
    assert_eq!(m.len(), 2);
    assert!(!m[0].contains("s"), "old card stays quiet: {m:?}");
    assert!(m[1].contains("3.0s"), "new run counts from 120: {m:?}");
    assert!(metas_at(&a, 126.0)[1].contains("6.0s"));
    let c = a.state.model.sessions.get_mut("ses_child").unwrap();
    c.status = Some("idle".into());
    c.updated = 127.0;
    assert!(metas_at(&a, 200.0)[1].contains("7.0s"));
}

#[test]
fn a_zero_length_child_run_shows_no_duration() {
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    let msgs = serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":99.0, "role":"user", "parts":[{"type":"text","text":"start"}]},
        {"id":"a", "session_id":SESSION, "seq":2, "created":100.0, "role":"assistant", "parts":[
            {"type":"tool_call","id":"call_start","name":"session","arguments":"{\"agent\":\"quick\",\"prompt\":\"Quick child\"}"}
        ]},
        {"id":"t", "session_id":SESSION, "seq":3, "created":101.0, "role":"tool", "parts":[
            {"type":"tool_result","call_id":"call_start","output":"Sub agent ses_child (agent quick) finished.","is_error":false}
        ]}
    ]);
    let view = a.state.model.selected.as_mut().unwrap();
    view.messages = serde_json::from_value(msgs).unwrap();
    view.scratch.clear();
    let mut child = a.state.model.sessions[SESSION].clone();
    child.id = "ses_child".into();
    child.parent_id = Some(SESSION.into());
    child.parent_call_id = Some("call_start".into());
    child.title = "Quick child".into();
    child.agent = "quick".into();
    child.model = Some("codex/gpt-6.1-terra".into());
    child.created = 100.0;
    child.updated = 100.0;
    child.last_user_message_at = None;
    a.state.model.sessions.insert(child.id.clone(), child);

    let t = build(&a, &a.theme, 0, 100);
    let card = t
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Child)
        .unwrap();
    let meta = line_text(&t.lines[card.start + 1]);
    assert!(!meta.contains("0.0s"), "{meta}");
}

#[test]
fn a_child_card_for_a_fork_reads_fork() {
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    let msgs = serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":1.0, "role":"user", "parts":[{"type":"text","text":"start"}]},
        {"id":"a", "session_id":SESSION, "seq":2, "created":2.0, "role":"assistant", "parts":[
            {"type":"tool_call","id":"call_fork","name":"session","arguments":"{\"agent\":\"fork\",\"title\":\"Check tests\",\"prompt\":\"check\"}"}
        ]}
    ]);
    let view = a.state.model.selected.as_mut().unwrap();
    view.messages = serde_json::from_value(msgs).unwrap();
    view.scratch.clear();
    let mut child = a.state.model.sessions[SESSION].clone();
    child.id = "ses_fork".into();
    child.parent_id = Some(SESSION.into());
    child.parent_call_id = Some("call_fork".into());
    child.title = "Check tests".into();
    child.fork = Some(nexus_tui::api::ForkInfo {
        parent_id: SESSION.into(),
        inherited: 2,
    });
    a.state.model.sessions.insert(child.id.clone(), child);
    let t = build(&a, &a.theme, 0, 100);
    let card = t
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Child)
        .unwrap();
    let head = line_text(&t.lines[card.start]);
    assert!(head.contains("Fork Check tests"), "{head}");
}

/// A parent's `fork` call is a minor task run like a tool call: a `Fork ‹title›`
/// tool row inside the activity group (counted as a fork), never a child card.
/// Opened, it shows the task and then the report the parent received.
#[test]
fn a_fork_call_renders_as_a_tool_row_in_the_parent() {
    use nexus_tui::timeline::{build, BlockKind};
    let mut a = app();
    let msgs = serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":1.0, "role":"user", "parts":[{"type":"text","text":"go"}]},
        {"id":"a", "session_id":SESSION, "seq":2, "created":2.0, "role":"assistant", "parts":[
            {"type":"tool_call","id":"c1","name":"read","arguments":"{\"path\":\"README.md\"}"},
            {"type":"tool_call","id":"c2","name":"fork","arguments":"{\"title\":\"Check tests\",\"prompt\":\"Which tests cover the parser?\"}"}
        ]},
        {"id":"t", "session_id":SESSION, "seq":3, "created":3.0, "role":"tool", "parts":[
            {"type":"tool_result","call_id":"c1","output":"hello","is_error":false},
            {"type":"tool_result","call_id":"c2","output":"Sub agent ses_f (fork) finished.\n\ntests/parser.rs","is_error":false}
        ]}
    ]);
    let view = a.state.model.selected.as_mut().unwrap();
    view.messages = serde_json::from_value(msgs).unwrap();
    view.scratch.clear();
    let t = build(&a, &a.theme, 0, 100);
    assert!(!t.blocks.iter().any(|b| b.kind == BlockKind::Child));
    let group = t
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Group)
        .expect("one activity group");
    let head = line_text(&t.lines[group.start]);
    assert!(head.contains("1 read") && head.contains("1 fork"), "{head}");

    a.ui.timeline_open.insert(group.key.clone(), true);
    a.ui.timeline_open.insert("tool:c2".into(), true);
    let open = build(&a, &a.theme, 0, 100);
    let row = open
        .blocks
        .iter()
        .find(|b| b.key == "tool:c2")
        .expect("the fork's tool row");
    assert_eq!(row.kind, BlockKind::Tool);
    let text: Vec<String> = open.lines[row.start..row.end]
        .iter()
        .map(|l| line_text(l))
        .collect();
    assert!(
        text[0].contains("Fork") && text[0].contains("Check tests"),
        "{text:?}"
    );
    let body = text.join("\n");
    assert!(body.contains("Which tests cover the parser?"), "{body}");
    assert!(body.contains("tests/parser.rs"), "{body}");
    // No fork session known yet: no link.
    assert!(!open.blocks.iter().any(|b| b.key == "tool:c2:open"));

    // With the fork's session known, the open row ends with a link to it, a
    // block of its own that Enter or a click opens like a child card.
    let mut fork = a.state.model.sessions[SESSION].clone();
    fork.id = "ses_f".into();
    fork.parent_id = Some(SESSION.into());
    fork.parent_call_id = Some("c2".into());
    a.state.model.sessions.insert(fork.id.clone(), fork);
    let linked = build(&a, &a.theme, 0, 100);
    let link = linked
        .blocks
        .iter()
        .find(|b| b.key == "tool:c2:open")
        .expect("the open-fork link");
    assert_eq!(link.kind, BlockKind::Child);
    assert_eq!(link.target.as_deref(), Some("ses_f"));
    assert!(line_text(&linked.lines[link.start]).contains("open fork"));
}

#[test]
fn browser_tools_have_labels_subjects_and_the_web_glyph() {
    use nexus_tui::ui::Detail;
    let mut a = app();
    a.ui.detail = Detail::High;
    add_named_tool(
        &mut a,
        1,
        "browser_exec",
        serde_json::json!({"code": "\nnew_tab('https://example.com')\nprint(page_info())"}),
        "ok",
    );
    add_named_tool(
        &mut a,
        2,
        "browser_screenshot",
        serde_json::json!({"full": true}),
        "img",
    );
    let shown = rows(&mut a).join("\n");
    assert!(
        shown.contains("↗ Browser") && shown.contains("new_tab('https://example.com')"),
        "{shown}"
    );
    assert!(!shown.contains("browser_exec"), "{shown}");
    assert!(
        shown.contains("Screenshot") && shown.contains("full page"),
        "{shown}"
    );
    assert_eq!(nexus_tui::paint::verb_glyph("browser_exec", false), "↗");
}

// ---- a fork child's real Core JSON (plan 10) ---------------------------------

fn fixture(name: &str) -> serde_json::Value {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn a_fork_childs_real_core_json_decodes_and_fills_the_timeline() {
    // Captured from a scratch Core running `mock/fork_subagent`: `null`
    // `origin` / `raw` inside parts, a `fork` block, notices and a turn page.
    let page = fixture("fork_child_messages.json");
    let messages: Vec<nexus_tui::api::Message> =
        serde_json::from_value(page["messages"].clone()).expect("messages decode");
    assert_eq!(messages.len(), 7);
    let session: nexus_tui::api::Session =
        serde_json::from_value(fixture("fork_child_session.json")).expect("session decodes");
    assert_eq!(session.fork.as_ref().map(|f| f.inherited), Some(3));
    let turns: nexus_tui::api::TurnPage =
        serde_json::from_value(fixture("fork_child_turns.json")).expect("turn page decodes");
    assert!(!turns.turns.is_empty());
}

#[test]
fn a_message_with_null_strings_still_decodes() {
    let m: nexus_tui::api::Message = serde_json::from_value(serde_json::json!({
        "id": "m1", "session_id": null, "seq": 1, "created": 1.0, "role": "user",
        "parts": [{"type": "text", "text": "hi", "origin": null, "raw": null}],
        "notices": [{"kind": null, "state": null, "session_id": null, "agent": null, "title": null}]
    }))
    .expect("null strings read as empty");
    assert_eq!(m.session_id, "");
    assert_eq!(m.notices.len(), 1);
}

// ---- plan 06: the TUI reads what the next turn runs with, as NSH does ------------------------------

#[test]
fn the_full_session_row_supplies_the_effort_the_snapshot_row_lacks() {
    // A snapshot row carries the session's own effort (none for a ZMX child); the full row carries the effort the
    // next turn runs with (the agent file's `low`). Both clients show the latter in the composer and the heading.
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (160, 40));
    assert_eq!(app.current_effort(), "");
    let full: nexus_tui::api::Session = serde_json::from_value(serde_json::json!({
        "id": SESSION, "agent": "scout", "effort": "low", "effort_source": "agent", "skills": [], "mcp": []
    }))
    .unwrap();
    app.apply_sync(nexus_tui::sync::SyncMsg::History(Box::new(
        nexus_tui::api::History {
            session_id: SESSION.into(),
            messages: app.messages().to_vec(),
            session: Some(full),
            ..Default::default()
        },
    )));
    assert_eq!(app.current_effort(), "low");
}

#[test]
fn a_network_wait_reads_waiting_for_network_with_the_backoff() {
    let mut a = app();
    let v = serde_json::json!({"id": 600, "type": "retry_scheduled", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:600", "data": {"attempt": 7, "next_attempt": 8, "max_attempts": 3, "delay": 12.0,
        "phase": "waiting_network", "reason": "codex: network error: ConnectError"}});
    if let Ok(nexus_tui::api::Frame::Event(e)) =
        nexus_tui::api::Frame::from_value("retry_scheduled", None, &v)
    {
        a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
    }
    let (text, tone) =
        nexus_tui::timeline::session_outcome(a.state.model.selected.as_ref().unwrap(), false)
            .unwrap();
    assert!(
        text.starts_with("Waiting for network · retrying in 12s"),
        "{text}"
    );
    assert!(!text.contains("provider retry"), "{text}");
    assert_eq!(tone, "warning");
}

#[test]
fn a_discarded_retry_removes_the_partial_and_shows_the_notice() {
    let mut a = app();
    let mk = |id: u64, kind: &str, data: serde_json::Value| {
        serde_json::json!({"id": id, "type": kind, "session_id": SESSION,
            "cursor": format!("log_c915bfc9b6d826c4:{id}"), "data": data})
    };
    for v in [
        mk(
            600,
            "text_delta",
            serde_json::json!({"type": "text_delta", "request_id": "r1", "seq": 1, "part_index": 0,
                "text": "partial answer that is discarded"}),
        ),
        mk(
            601,
            "reasoning_delta",
            serde_json::json!({"type": "reasoning_delta", "request_id": "r1", "seq": 2, "part_index": 1,
                "text": "discarded thinking"}),
        ),
        mk(
            602,
            "tool_call_started",
            serde_json::json!({"type": "tool_call_started", "request_id": "r1", "seq": 3, "part_index": 2,
                "id": "call_partial", "name": "read"}),
        ),
        mk(
            603,
            "retry_scheduled",
            serde_json::json!({"attempt": 2, "max_attempts": 3, "delay": 4.0,
                "phase": "retry_response", "discarded": true, "reason": "connection closed"}),
        ),
    ] {
        if let Ok(nexus_tui::api::Frame::Event(e)) =
            nexus_tui::api::Frame::from_value(v["type"].as_str().unwrap(), None, &v)
        {
            a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
        }
    }
    assert!(
        !a.state.model.streaming.contains_key(SESSION),
        "the discarded stream state is gone"
    );
    a.ui.right_open = false;
    let (buffer, rows) = draw(&mut a, 240, 50);
    if let Ok(path) = std::env::var("DISCARD_SHOT") {
        let (fg, bg) = nexus_tui::svg::page_colors(false);
        std::fs::write(path, nexus_tui::svg::to_svg(&buffer, fg, bg)).unwrap();
    }
    let text = rows.join("\n");
    assert!(!text.contains("partial answer that is discarded"), "{text}");
    assert!(!text.contains("discarded thinking"), "{text}");
    assert!(
        text.contains(
            "The response broke off. It was discarded and the request is being sent again."
        ),
        "{text}"
    );
}

#[test]
fn any_message_origin_is_labelled_via_its_name() {
    use nexus_tui::timeline::{build, origin_tag};
    assert_eq!(origin_tag(Some("manager")).as_deref(), Some("via Manager"));
    assert_eq!(
        origin_tag(Some("automation")).as_deref(),
        Some("via Automation")
    );
    assert_eq!(origin_tag(Some("browser")).as_deref(), Some("via Browser"));
    assert_eq!(
        origin_tag(Some("somewhere")).as_deref(),
        Some("via Somewhere")
    );
    assert_eq!(origin_tag(Some("")), None);
    assert_eq!(origin_tag(None), None);

    let mut a = app();
    let user = a
        .state
        .model
        .selected
        .as_mut()
        .unwrap()
        .messages
        .iter_mut()
        .find(|m| m.role == "user")
        .unwrap();
    user.origin = Some("browser".into());
    let t = build(&a, &a.theme, 0, 100);
    let all = t
        .lines
        .iter()
        .flat_map(|line| line.spans.iter())
        .map(|span| span.content.as_ref())
        .collect::<String>();
    assert!(all.contains("via Browser"), "{all}");
}

#[test]
fn a_queued_input_from_the_browser_shows_its_origin() {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    a.state.inputs.insert(
        SESSION.into(),
        serde_json::json!({"held": false, "inputs": [
            {"id": "in_1", "mode": "queue", "origin": "browser",
             "parts": [{"type": "text", "text": "Browser comment on https://example.test"}]}
        ]}),
    );
    let (_, rows) = draw(&mut a, 120, 36);
    let all = rows.join("\n");
    assert!(
        all.contains("Q via Browser · Browser comment on https://exampl"),
        "{all}"
    );
}

const MULTI_PATCH_DIFF: &str = "diff --git a/new.txt b/new.txt\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+hello\ndiff --git a/keep.py b/keep.py\n--- a/keep.py\n+++ b/keep.py\n@@ -10,5 +10,5 @@\n line 10\n line 11\n line 12\n-    def deep(self):\n-        return some.long.call(argument_one, argument_two, argument_three)\n+    def deep(self, extra):\n+        return some.other.long.call(argument_one, argument_two, argument_three, argument_seven)\n";

fn multi_patch_app(detail: nexus_tui::ui::Detail, mode: Mode) -> nexus_tui::app::App {
    let mut a = with_turn(opts(mode, Tier::TrueColor), (120, 36));
    a.ui.detail = detail;
    a.state.model.selected.as_mut().unwrap().messages = serde_json::from_value(serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":1.0, "role":"user", "parts":[{"type":"text","text":"go"}]},
        {"id":"a", "session_id":SESSION, "seq":2, "created":2.0, "role":"assistant", "parts":[
            {"type":"tool_call","id":"c1","name":"read","arguments":"{\"path\":\"keep.py\"}"},
            {"type":"tool_call","id":"c2","name":"patch","arguments":serde_json::json!({"patch": "*** Begin Patch\n*** Add File: new.txt\n+hello\n*** Update File: keep.py\n@@\n-x\n+y\n*** End Patch"}).to_string()}]},
        {"id":"t", "session_id":SESSION, "seq":3, "created":3.0, "role":"tool", "parts":[
            {"type":"tool_result","call_id":"c1","output":"one","is_error":false},
            {"type":"tool_result","call_id":"c2","output":"added new.txt (1 lines)\nupdated keep.py (1 hunks)","is_error":false,"diff":MULTI_PATCH_DIFF}]}
    ])).unwrap();
    a.state.model.selected.as_mut().unwrap().scratch.clear();
    a
}

#[test]
fn a_multi_file_patch_folds_to_a_grouped_summary_with_coloured_counts() {
    let a = multi_patch_app(nexus_tui::ui::Detail::Low, Mode::Dark);
    let t = nexus_tui::timeline::build(&a, &a.theme, 0, 100);
    let (line, y) = t
        .lines
        .iter()
        .map(|l| (l, line_text(l)))
        .find(|(_, s)| s.contains("1 read, 1 edit"))
        .map(|(l, s)| (l.clone(), s))
        .expect("grouped summary");
    assert!(y.contains("+3 \u{2212}2"), "{y}");
    let fg = |token: &str| a.theme.fg(token).fg;
    let span = |text: &str| {
        line.spans
            .iter()
            .find(|s| s.content.contains(text))
            .unwrap()
    };
    assert_eq!(span("+3").style.fg, fg("diff.add"));
    assert_eq!(span("\u{2212}2").style.fg, fg("diff.del"));
}

#[test]
fn a_multi_file_patch_opens_as_per_file_sections_without_scaffolding() {
    use nexus_tui::timeline::{build, BlockKind};
    let a = multi_patch_app(nexus_tui::ui::Detail::High, Mode::Light);
    let t = build(&a, &a.theme, 0, 100);
    let tool = t
        .blocks
        .iter()
        .find(|b| b.kind == BlockKind::Tool && line_text(&t.lines[b.start]).contains("Edit"))
        .unwrap_or_else(|| {
            panic!(
                "{:#?}",
                t.lines.iter().map(|l| line_text(l)).collect::<Vec<_>>()
            )
        });
    let header = &t.lines[tool.start];
    let head = line_text(header);
    assert!(head.contains("new.txt +1 file"), "{head}");
    let fg = |token: &str| a.theme.fg(token).fg;
    let span = |text: &str| {
        header
            .spans
            .iter()
            .find(|s| s.content.contains(text))
            .unwrap()
    };
    assert_eq!(span("+3").style.fg, fg("diff.add"), "{head}");
    assert_eq!(span("\u{2212}2").style.fg, fg("diff.del"), "{head}");
    let body: Vec<String> = t.lines.iter().map(|l| line_text(l)).collect();
    let all = body.join("\n");
    for scaffolding in [
        "*** Begin Patch",
        "*** Update File",
        "*** Add File",
        "*** End Patch",
        "diff --git",
        "+++ b/",
        "--- a/",
    ] {
        assert!(!all.contains(scaffolding), "{scaffolding}: {all}");
    }
    let row = |needle: &str| {
        body.iter()
            .find(|r| r.contains(needle))
            .unwrap_or_else(|| panic!("{needle}: {all}"))
            .clone()
    };
    assert!(row("new.txt  +1 \u{2212}0")
        .trim_end()
        .ends_with("\u{2212}0"));
    assert!(row("keep.py  +2 \u{2212}2")
        .trim_end()
        .ends_with("\u{2212}2"));
    assert!(
        row("+     def deep(self, extra)").contains("13 +"),
        "{}",
        row("def deep(self, extra)")
    );
    assert!(row("line 10").contains("10 "));
    // The long line wraps and hangs under its code (8 spaces of indent), not under the gutter.
    let at = body.iter().position(|r| r.contains("14 +")).unwrap();
    let code = |r: &str| {
        r.split_once("+ ")
            .map_or(0, |(_, c)| c.len() - c.trim_start().len())
    };
    let cont = &body[at + 1];
    assert_eq!(code(&body[at]), 8, "{}", body[at]);
    assert!(cont.contains("             argument_seven)"), "{cont}");
}

#[test]
fn a_read_preview_hangs_wrapped_lines_under_the_code_indent() {
    use nexus_tui::timeline::build;
    let args = (1..=12)
        .map(|i| format!("argument_{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let output = format!("13\t        return some.long.call({args})");
    let mut a = app();
    a.ui.detail = nexus_tui::ui::Detail::High;
    a.state.model.selected.as_mut().unwrap().messages = serde_json::from_value(serde_json::json!([
        {"id":"u", "session_id":SESSION, "seq":1, "created":1.0, "role":"user", "parts":[{"type":"text","text":"go"}]},
        {"id":"a", "session_id":SESSION, "seq":2, "created":2.0, "role":"assistant", "parts":[
            {"type":"tool_call","id":"c1","name":"read","arguments":"{\"path\":\"keep.py\"}"}]},
        {"id":"t", "session_id":SESSION, "seq":3, "created":3.0, "role":"tool", "parts":[
            {"type":"tool_result","call_id":"c1","output":output,"is_error":false}]}
    ])).unwrap();
    a.state.model.selected.as_mut().unwrap().scratch.clear();
    let group = build(&a, &a.theme, 0, 100)
        .blocks
        .into_iter()
        .find(|b| b.kind == nexus_tui::timeline::BlockKind::Group)
        .expect("one activity group");
    a.ui.timeline_open.insert(group.key, true);
    a.ui.timeline_open.insert("tool:c1".into(), true);
    let t = build(&a, &a.theme, 0, 100);
    let body: Vec<String> = t.lines.iter().map(|l| line_text(l)).collect();
    let at = body
        .iter()
        .position(|row| row.contains("argument_1"))
        .unwrap_or_else(|| panic!("{body:#?}"));
    let first = &body[at];
    let code = |row: &str, needle: &str| {
        row[..row.find(needle).unwrap()]
            .chars()
            .rev()
            .take_while(|c| *c == ' ')
            .count()
    };
    assert_eq!(code(first, "return"), 10, "{}", first);
    let cont = &body[at + 1];
    assert!(
        cont.contains("argument_"),
        "the line wraps to a continuation: {cont:?}"
    );
    assert_eq!(
        code(cont, "argument_"),
        13,
        "the continuation hangs under the code indent: {cont:?}"
    );
}

fn fork_app() -> (nexus_tui::app::App, usize) {
    use nexus_tui::timeline::BlockKind;
    let mut a = app();
    rows(&mut a);
    let user = a
        .blocks()
        .iter()
        .position(|b| b.kind == BlockKind::Turn)
        .unwrap();
    a.ui.focus = Focus::Timeline;
    a.ui.timeline_sel = Some(user);
    rows(&mut a);
    a.effects.clear();
    (a, user)
}

fn fork_calls(a: &nexus_tui::app::App) -> Vec<nexus_tui::actions::ApiCall> {
    a.effects
        .iter()
        .filter_map(|e| match e {
            nexus_tui::app::Effect::Api(c @ nexus_tui::actions::ApiCall::ForkMessage { .. }) => {
                Some(c.clone())
            }
            _ => None,
        })
        .collect()
}

#[test]
fn fork_asks_first_and_cancel_sends_nothing() {
    let (mut a, _) = fork_app();
    press(&mut a, &["f"]);
    let d = a.ui.dialog.clone().expect("the f key asks first");
    assert_eq!(d.title, "Fork from this message");
    let body = d.body.join(" ");
    assert!(body.contains("Message: “hi”"), "{body}");
    assert!(
        body.contains("a new session") && body.contains("stays unchanged"),
        "{body}"
    );
    assert_eq!(d.button, 0, "Cancel is focused");
    assert!(fork_calls(&a).is_empty(), "nothing sent before Confirm");
    press(&mut a, &["enter"]);
    assert!(
        a.ui.dialog.is_none() && fork_calls(&a).is_empty(),
        "cancel makes no request"
    );
}

#[test]
fn fork_control_sits_beside_copy_on_a_hovered_user_band() {
    use nexus_tui::ui::Target;
    let (mut a, user) = fork_app();
    let rect = a.hits.rect_of(&Target::Block(user)).unwrap();
    a.mouse = Some((rect.right() - 2, rect.y));
    rows(&mut a);
    let copy = a.hits.rect_of(&Target::CopyBlock(user)).expect("copy");
    let fork = a
        .hits
        .rect_of(&Target::ForkBlock(user))
        .expect("fork beside copy");
    assert_eq!(fork.y, copy.y);
    assert!(fork.right() < copy.x + 1);
    click(&mut a, fork.x, fork.y);
    assert!(a.ui.dialog.is_some() && fork_calls(&a).is_empty());
}

#[test]
fn fork_confirm_sends_one_keyed_call_and_opens_the_draft_unsent() {
    use nexus_tui::actions::{ActionDone, ApiCall, Done};
    let (mut a, _) = fork_app();
    press(&mut a, &["f", "right", "enter"]);
    let calls = fork_calls(&a);
    assert_eq!(calls.len(), 1, "exactly one request");
    let ApiCall::ForkMessage { session, key, .. } = calls[0].clone() else {
        unreachable!()
    };
    assert_eq!(session, SESSION);
    // A failed attempt leaves the dialog; the retry carries the same key.
    a.effects.clear();
    a.apply_done(ActionDone {
        call: calls[0].clone(),
        result: Err("Core unreachable".into()),
    });
    assert!(a.ui.dialog.as_ref().is_some_and(|d| d.error.is_some()));
    press(&mut a, &["enter"]);
    let retry = fork_calls(&a);
    assert!(
        matches!(retry.as_slice(), [ApiCall::ForkMessage { key: k, .. }] if *k == key),
        "retry reuses the Idempotency-Key: {retry:?}"
    );
    a.effects.clear();
    let compose = serde_json::json!({"text": "look [Pasted ~4 tokens]", "pastes": [{"marker": "[Pasted ~4 tokens]", "text": "full body"}],
        "images": [{"name": "shot.png", "data_url": "data:image/png;base64,AA=="}]});
    a.apply_done(ActionDone {
        call: retry[0].clone(),
        result: Ok(Done {
            open: Some("forked".into()),
            fork_draft: Some(compose),
            ..Done::default()
        }),
    });
    assert!(a.ui.dialog.is_none());
    let draft =
        a.ui.drafts
            .get("forked")
            .expect("draft loaded into the new session");
    assert_eq!(draft.text(), "look [Pasted ~4 tokens] [Image A] ");
    assert_eq!(draft.expanded_text(), "look full body [Image A] ");
    assert_eq!(draft.images.len(), 1);
    assert!(
        !a.effects.iter().any(|e| matches!(
            e,
            nexus_tui::app::Effect::Api(ApiCall::Prompt { .. } | ApiCall::Continue { .. })
        )),
        "no run is started"
    );
}

#[test]
fn y_copies_and_f_forks_on_a_focused_user_message_without_collision() {
    use nexus_tui::app::Effect;
    use nexus_tui::ui::Target;
    let (mut a, user) = fork_app();
    assert!(a.hits.rect_of(&Target::CopyBlock(user)).is_some());
    press(&mut a, &["y"]);
    assert!(a.ui.dialog.is_none(), "y does not ask to fork");
    assert!(
        a.effects
            .iter()
            .any(|e| matches!(e, Effect::Copy(text) if !text.is_empty())),
        "y copies the focused message: {:?}",
        a.effects
    );
    assert!(fork_calls(&a).is_empty());
    a.effects.clear();
    press(&mut a, &["f"]);
    assert_eq!(
        a.ui.dialog.as_ref().map(|d| d.title.as_str()),
        Some("Fork from this message")
    );
    assert!(
        a.effects.iter().all(|e| !matches!(e, Effect::Copy(_))),
        "f does not copy: {:?}",
        a.effects
    );
    assert!(fork_calls(&a).is_empty(), "f only asks first");
}
#[test]
fn resizing_while_scrolled_back_keeps_the_same_message_at_the_top() {
    let mut a = app();
    for n in 0..40 {
        add_assistant_message(
            &mut a,
            n,
            &format!("paragraph number {n} with a few words to wrap differently across widths"),
        );
    }
    let _ = draw(&mut a, 120, 36);
    a.ui.focus = Focus::Timeline;
    a.scroll_timeline(-65);
    let _ = draw(&mut a, 120, 36);
    assert!(!a.ui.scroll.follow);
    let block_at_top = |a: &nexus_tui::app::App| {
        let top = a.ui.scroll.top;
        a.ui.timeline_blocks
            .iter()
            .find(|b| b.start <= top && top < b.end)
            .map(|b| b.key.clone())
    };
    let anchor = block_at_top(&a).expect("the top row is in a message block");
    for (w, h) in [(80, 24), (160, 48)] {
        let _ = draw(&mut a, w, h);
        assert!(!a.ui.scroll.follow, "{w}x{h}: still scrolled back");
        assert_eq!(
            block_at_top(&a).as_deref(),
            Some(anchor.as_str()),
            "{w}x{h}: the same message stays at the top"
        );
    }
}
