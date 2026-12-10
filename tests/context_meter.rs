mod common;

use common::*;
use nexus_tui::app::Effect;
use nexus_tui::sync::{Command, SyncMsg};
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::{Focus, OverlayKind, Side, Target};
use serde_json::{json, Value};

fn frame(app: &mut nexus_tui::app::App, name: &str) -> String {
    frame_at(app, name, 160, 50)
}

fn frame_at(app: &mut nexus_tui::app::App, name: &str, width: u16, height: u16) -> String {
    let (buf, rows) = draw(app, width, height);
    if let Some(dir) = std::env::var_os("NEXUS_DETAILS_SCREENSHOTS") {
        let (fg, bg) = nexus_tui::svg::page_colors(true);
        std::fs::write(
            std::path::Path::new(&dir).join(format!("tui-{name}.svg")),
            nexus_tui::svg::to_svg(&buf, fg, bg),
        )
        .unwrap();
    }
    rows.join("\n")
}

#[test]
fn context_more_opens_tabbed_details_and_subagents() {
    let fixture: Value =
        serde_json::from_str(nexus_interface::scenarios::get("session-details").unwrap()).unwrap();
    let mut app = with_turn(opts(Mode::Light, Tier::TrueColor), (160, 50));
    app.ui.right_open = false;
    app.state.model.sessions.get_mut(SESSION).unwrap().model =
        fixture["model"]["ref"].as_str().map(str::to_owned);
    app.state.models.push(fixture["model"].clone());
    let context = fixture["context"].clone();
    app.state.apply(SyncMsg::Context {
        session: SESSION.into(),
        data: context.clone(),
    });
    app.state.apply(SyncMsg::Context {
        session: SESSION.into(),
        data: json!({"used": 45000, "window": 200000, "exact": true}),
    });
    for fields in fixture["children"].as_array().unwrap() {
        let mut child = app.state.model.sessions[SESSION].clone();
        child.id = fields["id"].as_str().unwrap().into();
        child.title = fields["title"].as_str().unwrap().into();
        child.agent = fields["agent"].as_str().unwrap().into();
        child.model = fields["model"].as_str().map(str::to_owned);
        child.parent_id = Some(SESSION.into());
        child.status = fields["status"].as_str().map(str::to_owned);
        app.state.model.sessions.insert(child.id.clone(), child);
    }
    draw(&mut app, 160, 50);
    let meter = app
        .hits
        .rect_of(&Target::ComposerContext)
        .expect("meter target");
    app.effects.clear();
    app.handle_mouse(crossterm::event::MouseEvent {
        kind: crossterm::event::MouseEventKind::Moved,
        column: meter.x,
        row: meter.y,
        modifiers: crossterm::event::KeyModifiers::NONE,
    });
    let hover = draw(&mut app, 160, 50).1.join("\n");
    assert!(
        !hover.contains("Provider usage")
            && !hover.contains("Cached input:")
            && !hover.contains("Context:")
    );
    click(&mut app, meter.x, meter.y);
    assert!(matches!(
        app.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::ContextMeter)
    ));
    assert!(!app
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Sync(Command::ContextBreakdown(_)))));
    let quick = frame(&mut app, "quick");
    assert!(quick.contains("[ More ] Enter"));
    assert!(quick.contains("45.0K / 200K · 23%"));
    for expected in [
        "Price tiers: 56.2% at 80.0K",
        "Provider usage",
        "Remaining: 155K",
        "Session: 650K in (580K cached)",
        "Cached input: 89.2%",
        "Cost: $3.46",
        "Input $1.25 · cached $1.85 · output $0.36",
    ] {
        assert!(quick.contains(expected), "missing {expected}:\n{quick}");
    }
    assert!(!quick.contains("Breakdown is estimated"));
    press(&mut app, &["esc"]);
    draw(&mut app, 160, 50);
    click(&mut app, meter.x, meter.y);
    let _ = draw(&mut app, 160, 50);
    let more = app.hits.rect_of(&Target::ContextMore).expect("More target");
    click(&mut app, more.x, more.y);
    assert!(app.ui.right_open && !app.ui.right_subagents && app.ui.overlay.is_none());
    assert_eq!(app.ui.focus, Focus::Right);
    assert!(app
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Sync(Command::ContextBreakdown(id)) if id == SESSION)));
    let context_tab = frame(&mut app, "context");
    for label in [
        "Context window",
        "Breakdown is estimated",
        "Tool definitions",
        "Conversation",
        "Tool calls & results",
        "39.0K",
        "Tool calls",
        "Cached",
        "89.2%",
        "$3.46",
    ] {
        assert!(
            context_tab.contains(label),
            "missing {label}:\n{context_tab}"
        );
    }
    assert!(!context_tab.contains("Conversation & tools"));
    assert!(!context_tab.contains("~39.0K") && !context_tab.contains("Estimated context"));
    app.effects.clear();
    summarize(&mut app, 100, fixture_summary("codex/gpt-5", json!(null)));
    assert!(app
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Sync(Command::ContextBreakdown(id)) if id == SESSION)));
    press(&mut app, &["right"]);
    assert!(app
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Sync(Command::SubagentUsage(id)) if id == SESSION)));
    app.state.apply(SyncMsg::SubagentUsage {
        session: SESSION.into(),
        data: fixture["subagent_usage"].clone(),
    });
    let agents = frame(&mut app, "subagents");
    for label in [
        "2 total",
        "Background research",
        "Review findings",
        "Last context",
        "34.4K / 200K · 17%",
        "Tool calls",
        "Est. cost",
        "$0.0042",
        "Not reported",
    ] {
        assert!(agents.contains(label), "missing {label}:\n{agents}");
    }
    assert!(!agents.contains("Breakdown is estimated"));
    press(&mut app, &["down", "enter"]);
    assert_ne!(app.viewed_id(), Some(SESSION));
}

#[test]
fn draft_more_uses_draft_parts_without_session_usage_in_narrow_drawer() {
    let mut app = empty(opts(Mode::Light, Tier::TrueColor), (88, 30));
    let request = app.draft_request().unwrap();
    app.state.apply(SyncMsg::DraftContext {
        request,
        data: Ok(json!({
            "used": 6600, "window": 200000,
            "parts": {"instructions": 1400, "instruction_file": 200, "tools": 5000}
        })),
    });
    draw(&mut app, 88, 30);
    let meter = app
        .hits
        .rect_of(&Target::ComposerContext)
        .expect("draft meter target");
    click(&mut app, meter.x, meter.y);
    press(&mut app, &["enter"]);
    assert_eq!(app.ui.drawer, Some(Side::Right));
    let screen = frame_at(&mut app, "draft", 88, 30);
    for label in [
        "Context window",
        "6.6K / 200K",
        "193K",
        "Estimated context",
        "System prompt",
        "Breakdown is estimated",
    ] {
        assert!(screen.contains(label), "missing {label}:\n{screen}");
    }
    assert!(!screen.contains("Tool calls"));
    assert!(!screen.contains("~6.6K") && !screen.contains("~193K"));
    assert!(!screen.contains("Cost"));
    press(&mut app, &["esc"]);
    assert!(app.ui.drawer.is_none());
}
