mod common;

use common::*;
use nexus_tui::app::Effect;
use nexus_tui::sync::{Command, SyncMsg};
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::{OverlayKind, Target};
use serde_json::json;

#[test]
fn session_context_meter_opens_refreshes_and_closes() {
    let mut app = with_turn(opts(Mode::Light, Tier::TrueColor), (160, 50));
    app.state.apply(SyncMsg::Context { session: SESSION.into(), data: json!({
        "used": 11000, "window": 1000000, "exact": false,
        "parts": {"instructions": 1400, "instruction_file": 200, "tools": 5000, "skills": 100, "mcp": 50, "messages": 4250},
        "stats": {"turns": 2, "tool_calls": 3, "requests": 4, "created": 1700000000.0, "model": "codex/gpt-5", "usage_since": 1700000200.0},
        "totals": {"input": 12000, "cached": 2000, "output": 1400, "reasoning": 100, "cost": {"total": 0.04}}
    }) });
    draw(&mut app, 160, 50);
    let meter = app
        .hits
        .rect_of(&Target::ComposerContext)
        .expect("meter hit target");
    app.effects.clear();
    click(&mut app, meter.x, meter.y);
    assert!(matches!(
        app.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::ContextMeter { .. })
    ));
    assert!(app
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Sync(Command::ContextBreakdown(id)) if id == SESSION)));
    let (buffer, rows) = draw(&mut app, 160, 50);
    let screen = rows.join("\n");
    let panel = app
        .hits
        .rect_of(&Target::Swallow)
        .expect("panel hit target");
    assert_eq!(panel.right(), meter.right());
    assert_eq!(panel.bottom(), app.regions.composer.y);
    assert_eq!(
        buffer[(panel.x, panel.y)].symbol(),
        app.theme.border_set().top_left
    );
    assert_eq!(
        buffer[(panel.right() - 1, panel.y)].symbol(),
        app.theme.border_set().top_right
    );
    let footer_y = rows
        .iter()
        .position(|row| row.contains("Breakdown is estimated"))
        .unwrap() as u16;
    assert_eq!(
        buffer[(panel.x + 2, footer_y)].fg,
        app.theme.fg("text.muted").fg.unwrap()
    );
    let mut last = 0;
    for label in [
        "Context",
        "Breakdown",
        "System prompt",
        "AGENTS.md",
        "Tools",
        "Skills",
        "MCP",
        "Messages",
        "Session",
        "Started",
        "Turns",
        "Tool calls",
        "Requests",
        "Usage",
        "Input",
        "Cached",
        "Output",
        "Reasoning",
        "Cost",
        "Usage since",
        "Breakdown is estimated",
    ] {
        let pos = screen[last..]
            .find(label)
            .unwrap_or_else(|| panic!("missing {label}:\n{screen}"))
            + last;
        last = pos + label.len();
    }
    assert!(screen.contains("~11.0K / 1.0M · 1%"));
    assert!(screen.contains("~1.4K"));
    assert!(screen.contains("$0.04"));
    app.effects.clear();
    summarize(&mut app, 100, fixture_summary("codex/gpt-5", json!(null)));
    assert!(app
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Sync(Command::ContextBreakdown(id)) if id == SESSION)));
    press(&mut app, &["esc"]);
    assert!(app.ui.overlay.is_none());
    draw(&mut app, 160, 50);
    click(&mut app, meter.x, meter.y);
    draw(&mut app, 160, 50);
    click(&mut app, meter.x, meter.y);
    assert!(app.ui.overlay.is_none());
}

#[test]
fn draft_context_meter_uses_draft_parts() {
    let mut app = empty(opts(Mode::Light, Tier::TrueColor), (160, 50));
    let request = app.draft_request().unwrap();
    app.state.apply(SyncMsg::DraftContext {
        request,
        data: Ok(json!({
            "parts": {"instructions": 1400, "instruction_file": 200, "tools": 5000}
        })),
    });
    draw(&mut app, 160, 50);
    let meter = app
        .hits
        .rect_of(&Target::ComposerContext)
        .expect("draft meter hit target");
    click(&mut app, meter.x, meter.y);
    let screen = draw(&mut app, 160, 50).1.join("\n");
    for text in [
        "Context",
        "Breakdown",
        "System prompt",
        "~1.4K",
        "AGENTS.md",
        "Tools",
        "Breakdown is estimated",
    ] {
        assert!(screen.contains(text), "missing {text}:\n{screen}");
    }
    assert!(!screen.contains("Tool calls"));
    assert!(!screen.contains("Messages"));
    press(&mut app, &["esc"]);
    assert!(app.ui.overlay.is_none());
}
