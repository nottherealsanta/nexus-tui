//! Renders the four `/btw` modal states from the shared scenario in the dark
//! theme and writes an SVG per state when `BTW_OUT_DIR` is set.

mod common;
use common::*;
use nexus_tui::theme::{Mode, Tier};
use serde_json::Value;
use std::time::{Duration, Instant};

fn scenario() -> Value {
    serde_json::from_str(nexus_interface::scenarios::get("btw-modal").unwrap()).unwrap()
}

#[test]
fn btw_modal_renders_all_states() {
    let data = scenario();
    let out = std::env::var("BTW_OUT_DIR").ok();
    let question = data["question"].as_str().unwrap();
    let inherited_context = data["inherited_context"].as_str().unwrap();
    for name in ["running", "short", "long", "error"] {
        let state = &data["states"][name]["state"];
        let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (140, 50));
        let started = Instant::now() - Duration::from_secs(if name == "running" { 8 } else { 12 });
        let mut btw = nexus_tui::btw::Btw::new(SESSION.into(), question.into());
        btw.started = started;
        btw.session = Some("ses_btw".into());
        btw.inherited_context = inherited_context.to_owned();
        btw.snapshot(state);
        let text = btw.detail();
        a.ui.btw = Some(btw);
        a.open_overlay(nexus_tui::ui::OverlayKind::ContextDetail {
            title: "Side question".into(),
            text,
            top: 0,
        });
        let (buf, rows) = draw(&mut a, 140, 50);
        let body = rows.join("\n");
        if let Some(dir) = &out {
            std::fs::create_dir_all(dir).unwrap();
            let (fg, bg) = nexus_tui::svg::page_colors(false);
            std::fs::write(
                format!("{dir}/tui-{name}.svg"),
                nexus_tui::svg::to_svg(&buf, fg, bg),
            )
            .unwrap();
            std::fs::write(format!("{dir}/tui-{name}.txt"), &body).unwrap();
        }
        assert!(body.contains("Side question"), "{name}: {body}");
    }
}

#[test]
fn btw_y_copies_the_answer_and_t_expands_the_finished_tools() {
    let data = scenario();
    let state = &data["states"]["short"]["state"];
    let question = data["question"].as_str().unwrap();
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (140, 50));
    let mut btw = nexus_tui::btw::Btw::new(SESSION.into(), question.into());
    btw.session = Some("ses_btw".into());
    btw.snapshot(state);
    a.ui.btw = Some(btw);
    a.open_overlay(nexus_tui::ui::OverlayKind::ContextDetail {
        title: "Side question".into(),
        text: String::new(),
        top: 0,
    });
    a.effects.clear();
    press(&mut a, &["y"]);
    assert!(
        a.effects
            .iter()
            .any(|e| matches!(e, nexus_tui::app::Effect::Copy(t) if t.contains("4747"))),
        "{:?}",
        a.effects
    );
    let before = draw(&mut a, 140, 50).1.join("\n");
    assert!(!before.contains("Read "), "{before}");
    press(&mut a, &["t"]);
    let after = draw(&mut a, 140, 50).1.join("\n");
    assert!(after.contains("Read "), "{after}");
    assert!(after.contains("~/.nexus/daemon.json"), "{after}");
}
