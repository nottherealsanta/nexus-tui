mod common;
use common::*;
use nexus_tui::sync::SyncMsg;
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::OverlayKind;
use serde_json::{json, Value};

fn scenario() -> Value {
    serde_json::from_str(nexus_interface::scenarios::get("skill-picker").unwrap()).unwrap()
}

fn setup(count: usize) -> nexus_tui::app::App {
    let data = scenario();
    let mut app = empty(opts(Mode::Dark, Tier::TrueColor), (170, 50));
    app.ui.right_open = false;
    app.state.agents =
        vec![json!({"name": "build", "prompt": "Build carefully.", "tools": ["read"]})];
    let skills: Vec<_> = data["names"]
        .as_array()
        .unwrap()
        .iter()
        .take(count)
        .map(|name| {
            json!({
                "name": name, "description": data["description"], "state": "on", "locked": false
            })
        })
        .collect();
    app.apply_sync(SyncMsg::DraftContext {
        request: app.draft_request().unwrap(),
        data: Ok(json!({"used": 1200, "parts": {"instructions": 1200}, "tools": [], "skills": skills, "mcp": []})),
    });
    app
}

fn open_picker(app: &mut nexus_tui::app::App) {
    let (_, rows) = draw(app, 170, 50);
    let y = rows
        .iter()
        .position(|row| row.contains("Skills ["))
        .unwrap();
    let x = rows[y].find("Skills [").unwrap();
    click(app, x as u16, y as u16);
    assert!(
        matches!(app.ui.overlay.as_ref().map(|o| &o.kind), Some(OverlayKind::ContextEntries { title, .. }) if title == "Skills")
    );
}

fn screenshot(app: &mut nexus_tui::app::App, name: &str) {
    if let Ok(dir) = std::env::var("NEXUS_SKILL_SHOTS") {
        let (buffer, _) = draw(app, 170, 50);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            format!("{dir}/{name}.svg"),
            nexus_tui::svg::to_svg(&buffer, "#ededed", "#0b0b0b"),
        )
        .unwrap();
    }
}

#[test]
fn shared_skill_grid_and_inline_details() {
    for count in [12, 13] {
        let mut app = setup(count);
        let (_, rows) = draw(&mut app, 170, 50);
        let shown = rows.join("\n");
        // The grid no longer drops a long Skills inventory.
        assert!(shown.contains("accessibility"), "{shown}");
        screenshot(&mut app, &format!("inline-{count}"));
        open_picker(&mut app);
        let (_, rows) = draw(&mut app, 170, 50);
        let y = rows
            .iter()
            .position(|row| row.contains("accessibility"))
            .unwrap();
        // The left column is compact: marker and name only, one row per skill.
        assert!(rows[y].contains("\u{25cf} accessibility"), "{}", rows[y]);
        assert!(
            !rows[y + 1].contains("Build accessible"),
            "no description under the name: {}",
            rows[y + 1]
        );
        assert!(rows[y + 1].contains("api-design"), "{}", rows[y + 1]);
        let shown = rows.join("\n");
        assert!(shown.contains("space toggle"), "{shown}");
        assert!(
            shown.contains("Loading\u{2026}"),
            "the first skill's details are being fetched: {shown}"
        );
        screenshot(&mut app, &format!("picker-{count}"));
        press(&mut app, &["space"]);
        assert!(app
            .ui
            .draft
            .disabled_tools
            .contains(&"skill:accessibility".into()));
        assert!(matches!(
            app.ui.overlay.as_ref().map(|o| &o.kind),
            Some(OverlayKind::ContextEntries { open: None, .. })
        ));
        press(&mut app, &["space"]);
        assert!(!app
            .ui
            .draft
            .disabled_tools
            .contains(&"skill:accessibility".into()));
        press(&mut app, &["down", "down", "down", "down", "down"]);
        // Core answers the selected skill; the right pane shows its body.
        if let Some(overlay) = app.ui.overlay.as_mut() {
            if let OverlayKind::ContextEntries {
                entries, cursor, ..
            } = &mut overlay.kind
            {
                let data = scenario();
                entries[*cursor].full = Some(nexus_tui::actions::skill_detail(&data));
            }
        }
        screenshot(&mut app, &format!("detail-{count}"));
        let (_, rows) = draw(&mut app, 170, 50);
        let mut shown = rows.join("\n");
        assert!(shown.contains("debugging"), "{shown}");
        press(&mut app, &["pagedown"]);
        screenshot(&mut app, &format!("detail-markdown-{count}"));
        shown.push_str(&draw(&mut app, 170, 50).1.join("\n"));
        assert!(
            shown.contains("detail view."),
            "the full description must wrap: {shown}"
        );
        for expected in scenario()["detail_expect"].as_array().unwrap() {
            assert!(shown.contains(expected.as_str().unwrap()), "{shown}");
        }
        assert!(matches!(
            app.ui.overlay.as_ref().map(|o| &o.kind),
            Some(OverlayKind::ContextEntries {
                cursor: 5,
                open: None,
                ..
            })
        ));
        press(&mut app, &["esc"]);
        assert!(app.ui.overlay.is_none());
    }
}

#[test]
fn inline_skill_name_is_a_switch_below_the_overflow_limit() {
    let mut app = setup(12);
    let (_, rows) = draw(&mut app, 170, 50);
    let y = rows
        .iter()
        .position(|row| row.contains("accessibility"))
        .unwrap();
    let x = rows[y].find("accessibility").unwrap();
    click(&mut app, x as u16, y as u16);
    assert_eq!(
        app.ui.draft.disabled_tools,
        ["skill:accessibility"],
        "a draft cell's name switches it, it does not open a modal"
    );
    assert!(app.ui.overlay.is_none());
}

#[test]
fn open_location_label_reveals_skill_through_core() {
    let mut app = setup(12);
    open_picker(&mut app);
    let (_, rows) = draw(&mut app, 170, 50);
    let y = rows
        .iter()
        .position(|row| row.contains("Open location"))
        .expect("skill detail has an Open location label");
    assert!(
        rows[y].contains("accessibility"),
        "label sits on the detail name row: {}",
        rows[y]
    );
    let x = rows[y].find("Open location").unwrap();
    app.effects.clear();
    let project = app.current_project().unwrap();
    click(&mut app, x as u16, y as u16);
    assert!(
        app.effects.iter().any(|effect| matches!(
            effect,
            nexus_tui::app::Effect::Api(nexus_tui::actions::ApiCall::SkillReveal {
                name,
                project: call_project,
            }) if name == "accessibility" && call_project == &project
        )),
        "clicking Open location asks Core to reveal the skill: {:?}",
        app.effects
    );
    screenshot(&mut app, "open-location");
}
