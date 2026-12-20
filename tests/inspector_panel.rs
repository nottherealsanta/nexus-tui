mod common;
use common::*;
use nexus_tui::actions::{ActionDone, ApiCall, Done};
use nexus_tui::app::{App, Effect};
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::OverlayKind;
use serde_json::Value;

fn timing() -> Value {
    let all: Value =
        serde_json::from_str(nexus_interface::scenarios::get("inspector").unwrap()).unwrap();
    all["timing"].clone()
}
fn app_at(w: u16, h: u16) -> App {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (w, h));
    app.ui.right_open = false;
    app.ui.right_inspector = false;
    draw(&mut app, w, h);
    app
}
fn panel_calls(app: &mut App) -> Vec<ApiCall> {
    let out = app
        .effects
        .iter()
        .filter_map(|e| match e {
            Effect::Api(c @ ApiCall::InspectorPanel { .. }) => Some(c.clone()),
            _ => None,
        })
        .collect();
    app.effects.clear();
    out
}
fn answer(app: &mut App, call: &ApiCall) {
    let mut body = timing();
    let ApiCall::InspectorPanel { session } = call else {
        panic!()
    };
    body["session_id"] = session.clone().into();
    app.apply_done(ActionDone {
        call: call.clone(),
        result: Ok(Done {
            inspection: Some(body),
            ..Done::default()
        }),
    });
}
fn shown(app: &mut App, w: u16, h: u16) -> String {
    draw(app, w, h).1.join("\n")
}

#[test]
fn the_toggle_command_opens_and_closes_the_inspector_section() {
    let mut app = app_at(160, 50);
    app.run_command("inspector.toggle_panel");
    assert!(app.ui.right_open && app.ui.right_inspector);
    let calls = panel_calls(&mut app);
    assert_eq!(calls.len(), 1, "opening reads the Timing page once");
    answer(&mut app, &calls[0]);
    let text = shown(&mut app, 160, 50);
    assert!(text.contains("Inspector"), "{text}");
    assert!(text.contains("Recent steps"), "{text}");
    app.run_command("inspector.toggle_panel");
    assert!(!app.ui.right_open, "toggling again closes it");
}

#[test]
fn a_panel_row_opens_the_full_inspector_at_that_record() {
    let mut app = app_at(160, 50);
    app.run_command("inspector.toggle_panel");
    let calls = panel_calls(&mut app);
    answer(&mut app, &calls[0]);
    shown(&mut app, 160, 50);
    press(&mut app, &["enter"]);
    match app.ui.overlay.as_ref().map(|o| &o.kind) {
        Some(OverlayKind::Inspector(i)) => {
            let selected = i.page().selected.clone();
            assert!(selected.is_some_and(|id| id.contains(":tool:") || id.contains(":model:")));
        }
        _ => panic!("Enter on a panel row opens the inspector"),
    }
}

#[test]
fn the_panel_collapses_when_the_conversation_would_be_squeezed_and_returns_when_widened() {
    let mut app = app_at(160, 50);
    app.run_command("inspector.toggle_panel");
    draw(&mut app, 160, 50);
    assert!(app.right_docked());
    app.set_size(120, 50);
    draw(&mut app, 120, 50);
    assert!(
        !app.right_docked(),
        "120 columns leave the conversation under 60"
    );
    assert!(app.ui.right_open, "the remembered state is untouched");
    app.set_size(160, 50);
    draw(&mut app, 160, 50);
    assert!(app.right_docked(), "widening restores it");
}

#[test]
fn the_section_is_remembered_in_the_preferences() {
    let mut app = app_at(160, 50);
    app.run_command("inspector.toggle_panel");
    let prefs = app.prefs_now();
    assert_eq!(prefs.ui.right_section.as_deref(), Some("inspector"));
    let mut fresh = app_at(160, 50);
    let mut p = prefs;
    p.ui.right_open = Some(true);
    let home = std::env::temp_dir().join("nexus-tui-inspector-panel-test");
    fresh.apply_prefs(&home, p, Default::default());
    assert!(fresh.ui.right_open && fresh.ui.right_inspector);
}
