//! Candidate-stage visual harness for the `/btw` modal prototypes (plan 21b).
//! Renders each state from `interface/scenarios/btw-candidates.json` in the dark
//! theme and writes an SVG per state when `BTW_OUT_DIR` is set.

mod common;
use common::*;
use nexus_tui::theme::{Mode, Tier};
use serde_json::Value;
use std::time::{Duration, Instant};

fn scenario() -> Value {
    let path = std::env::var("BTW_SCENARIO_PATH")
        .expect("BTW_SCENARIO_PATH must point at btw-candidates.json");
    serde_json::from_str(&std::fs::read_to_string(path).expect("read scenario")).unwrap()
}

#[test]
fn btw_candidates_render_all_states() {
    let data = scenario();
    let candidate = std::env::var("NEXUS_BTW_CANDIDATE").unwrap_or_else(|_| "A".into());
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
                format!("{dir}/tui-{}-{name}.svg", candidate.to_ascii_lowercase()),
                nexus_tui::svg::to_svg(&buf, fg, bg),
            ).unwrap();
            std::fs::write(
                format!("{dir}/tui-{}-{name}.txt", candidate.to_ascii_lowercase()),
                &body,
            ).unwrap();
        }
        assert!(body.contains("Side question"), "{name}: {body}");
    }
}
