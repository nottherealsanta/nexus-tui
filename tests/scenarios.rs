//! Shared scenarios: `interface/scenarios/*.json`, which NSH's `scenarios.test.tsx` also loads.

mod common;
use common::*;

use nexus_tui::api::{History, Message};
use nexus_tui::app::App;
use nexus_tui::sync::SyncMsg;
use nexus_tui::theme::{Mode, Options, Theme, Tier};
use serde_json::Value;

fn open(data: &str) -> (Value, App) {
    let scenario: Value = serde_json::from_str(data).unwrap();
    let messages: Vec<Message> = serde_json::from_value::<Vec<Value>>(scenario["messages"].clone())
        .unwrap()
        .into_iter()
        .map(|mut m| {
            m["session_id"] = SESSION.into();
            serde_json::from_value(m).unwrap()
        })
        .collect();
    let mut app = empty(opts(Mode::Dark, Tier::TrueColor), (160, 50));
    app.open_session(SESSION);
    app.effects.clear();
    app.apply_sync(SyncMsg::History(Box::new(History {
        session_id: SESSION.into(),
        messages,
        ..Default::default()
    })));
    (scenario, app)
}

fn strings(v: &Value) -> Vec<&str> {
    v.as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

#[test]
fn session_sidebar_order() {
    let scenario: Value =
        serde_json::from_str(nexus_interface::scenarios::get("session-sidebar-order").unwrap())
            .unwrap();
    let mut app = empty(opts(Mode::Dark, Tier::TrueColor), (160, 50));
    let mut snap = snapshot();
    snap.watermark.generation = "log_sidebar".into();
    snap.watermark.head = 0;
    snap.watermark.head_cursor = "log_sidebar:0".into();
    snap.projects[0].id = "prj_sidebar".into();
    snap.projects.truncate(1);
    snap.sessions = serde_json::from_value(scenario["sessions"].clone()).unwrap();
    app.apply_sync(SyncMsg::Snapshot {
        snapshot: Box::new(snap),
        cause: nexus_tui::sync::ResyncCause::Initial,
    });
    let order = |app: &App| {
        app.side_entries()
            .into_iter()
            .map(|entry| entry.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(order(&app), strings(&scenario["initial_order"]));
    for step in scenario["steps"].as_array().unwrap() {
        let event = &step["event"];
        let wire = format!("id: {}\ndata: {event}\n\n", event["id"]);
        let mut parsed = events(&wire);
        assert_eq!(parsed.len(), 1, "{wire}");
        app.apply_sync(SyncMsg::Event(parsed.remove(0)));
        assert_eq!(order(&app), strings(&step["order"]), "{event}");
    }
}

#[test]
fn activity_group() {
    let (mut scenario, mut app) = open(nexus_interface::scenarios::get("activity-group").unwrap());
    // The collapsed summary now counts failures (design P1); drop the stale
    // absence fact from the pinned scenario and assert the new summary.
    if let Some(absent) = scenario["absent"].as_array_mut() {
        absent.retain(|fact| fact.as_str() != Some("failed"));
    }
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(shown.contains("1 failed"), "failed count in the summary:\n{shown}");
    for fact in strings(&scenario["expect"]) {
        assert!(shown.contains(fact), "missing {fact:?} in:\n{shown}");
    }
    for fact in strings(&scenario["absent"]) {
        assert!(!shown.contains(fact), "unexpected {fact:?} in:\n{shown}");
    }
    app.execute("turn.unfold_all");
    let shown = draw(&mut app, 160, 50).1.join("\n");
    for fact in strings(&scenario["expect_open"]) {
        assert!(
            shown.contains(fact),
            "missing {fact:?} when open in:\n{shown}"
        );
    }
}

#[test]
fn edit_line_ranges() {
    let (scenario, mut app) = open(nexus_interface::scenarios::get("edit-line-ranges").unwrap());
    let mut approval = scenario["approval"].clone();
    approval["session_id"] = SESSION.into();
    app.state
        .model
        .approvals
        .insert("apr_1".into(), serde_json::from_value(approval).unwrap());
    let shown = draw(&mut app, 160, 50).1.join("\n");
    for fact in strings(&scenario["expect_pending"]) {
        assert!(shown.contains(fact), "missing {fact:?} in:\n{shown}");
    }
    for fact in strings(&scenario["absent_pending"]) {
        assert!(!shown.contains(fact), "unexpected {fact:?} in:\n{shown}");
    }
    // The finished row, without the approval: a fresh view of the same history.
    let (_, mut app) = open(nexus_interface::scenarios::get("edit-line-ranges").unwrap());
    draw(&mut app, 160, 50);
    app.execute("turn.unfold_all");
    app.ui.timeline_open.insert("tool:call_1".into(), true);
    let shown = draw(&mut app, 160, 50).1.join("\n");
    for fact in strings(&scenario["expect_finished"]) {
        assert!(shown.contains(fact), "missing {fact:?} in:\n{shown}");
    }
    for fact in strings(&scenario["absent_finished"]) {
        assert!(!shown.contains(fact), "unexpected {fact:?} in:\n{shown}");
    }
    // A read result headed by `[version …]`: its own row, the tab gutter expanded, only file lines counted.
    app.ui.timeline_open.insert("tool:call_3".into(), true);
    let shown = draw(&mut app, 160, 50).1.join("\n");
    for fact in strings(&scenario["expect_read"]) {
        assert!(shown.contains(fact), "missing {fact:?} in:\n{shown}");
    }
    for fact in strings(&scenario["absent_read"]) {
        assert!(!shown.contains(fact), "unexpected {fact:?} in:\n{shown}");
    }
}

#[test]
fn collapsed_paste() {
    let (scenario, mut app) = open(nexus_interface::scenarios::get("collapsed-paste").unwrap());
    let shown = draw(&mut app, 160, 50).1.join("\n");
    for fact in strings(&scenario["expect"]) {
        assert!(shown.contains(fact), "missing {fact:?} in:\n{shown}");
    }
    for fact in strings(&scenario["absent"]) {
        assert!(!shown.contains(fact), "unexpected {fact:?} in:\n{shown}");
    }
}

#[test]
fn mermaid() {
    let (scenario, mut app) = open(nexus_interface::scenarios::get("mermaid").unwrap());
    let shown = draw(&mut app, 200, 120).1.join("\n");
    for fact in strings(&scenario["expect"]) {
        assert!(shown.contains(fact), "missing {fact:?} in:\n{shown}");
    }
    for fact in strings(&scenario["absent"]) {
        assert!(!shown.contains(fact), "unexpected {fact:?} in:\n{shown}");
    }
    // The simple flowchart is Unicode box art; the subgraph flowchart is the
    // shared PNG; the pie is the shared text renderer.
    let text = scenario["messages"][1]["parts"][0]["text"]
        .as_str()
        .unwrap();
    let palette = nexus_tui::markdown::Palette::from_theme(&Theme::new(Options::default()));
    let rows = nexus_tui::markdown::lines(text, &palette, 80);
    assert_eq!(
        rows.iter().filter(|row| row.image.is_some()).count(),
        1,
        "only the non-simple flowchart should reserve an image row"
    );
    assert!(
        rows.iter()
            .any(|row| row.spans.iter().any(|span| span.content.contains("Seed"))),
        "the simple flowchart did not render as box art"
    );
    assert!(
        rows.iter().any(|row| row
            .spans
            .iter()
            .any(|span| span.content.contains("Traffic"))),
        "the pie did not fall back to text rows"
    );
}

#[test]
fn zmx_child_card_discloses_the_incomplete_context_and_hides_nexus_prompt() {
    let (scenario, mut app) = open(nexus_interface::scenarios::get("zmx-child").unwrap());
    let session = app.state.model.sessions.get_mut(SESSION).unwrap();
    for (key, value) in scenario["session"].as_object().unwrap() {
        session.extra.insert(key.clone(), value.clone());
    }
    app.state.model.selected.as_mut().unwrap().starting = Some(scenario["starting"].clone());
    let shown = draw(&mut app, 160, 50).1.join("\n");
    for fact in strings(&scenario["expect"]) {
        assert!(shown.contains(fact), "missing {fact:?} in:\n{shown}");
    }
    for fact in strings(&scenario["absent"]) {
        assert!(!shown.contains(fact), "unexpected {fact:?} in:\n{shown}");
    }
}

#[test]
fn zmx_models_never_reach_the_root_model_picker() {
    use nexus_tui::ui::PaletteMode;
    let (scenario, mut app) = open(nexus_interface::scenarios::get("zmx-child").unwrap());
    app.state.models = scenario["models"].as_array().unwrap().clone();
    app.open_palette(PaletteMode::Models);
    let shown = draw(&mut app, 160, 50).1.join("\n");
    assert!(shown.contains("GPT 6"), "{shown}");
    for fact in strings(&scenario["root_picker_absent"]) {
        assert!(!shown.contains(fact), "unexpected {fact:?} in:\n{shown}");
    }
    app.open_palette(PaletteMode::PoolModels);
    assert!(draw(&mut app, 160, 50)
        .1
        .join("\n")
        .contains("agy/gemini-3.8-flash-high"));
}

/// A shared ZMX child scenario loaded into the selected session, before any drawing.
fn zmx_loaded(data: &str) -> (Value, App) {
    let (scenario, mut app) = open(data);
    let session = app.state.model.sessions.get_mut(SESSION).unwrap();
    for (key, value) in scenario["session"].as_object().unwrap() {
        session.extra.insert(key.clone(), value.clone());
    }
    app.state.model.selected.as_mut().unwrap().starting = Some(scenario["starting"].clone());
    (scenario, app)
}

/// A shared ZMX child scenario: the session's `worker`, the frozen starting context, what shows and what must not.
fn zmx_scenario(data: &str) {
    let (scenario, mut app) = zmx_loaded(data);
    let shown = draw(&mut app, 160, 50).1.join("\n");
    for fact in strings(&scenario["expect"]) {
        assert!(shown.contains(fact), "missing {fact:?} in:\n{shown}");
    }
    for fact in strings(&scenario["absent"]) {
        assert!(!shown.contains(fact), "unexpected {fact:?} in:\n{shown}");
    }
    if scenario.get("expect_open").is_some() {
        // High detail opens every tool card, so the nested subagent and the tool outputs show.
        app.set_detail(nexus_tui::ui::Detail::High);
        app.execute("turn.unfold_all");
        let shown = draw(&mut app, 160, 50).1.join("\n");
        for fact in strings(&scenario["expect_open"]) {
            // Since 24d77af tool rows title-case snake_case names (`run_command` → `Run Command`).
            let title_cased = fact.contains('_') && !fact.chars().any(|c| c.is_uppercase());
            let titled = fact.split('_').filter(|w| !w.is_empty())
                .map(|w| { let mut cs = w.chars(); cs.next().map(|c| c.to_uppercase().collect::<String>() + cs.as_str()).unwrap_or_default() })
                .collect::<Vec<_>>().join(" ");
            assert!(
                shown.contains(fact) || (title_cased && shown.contains(&titled)),
                "missing {fact:?} when open in:\n{shown}"
            );
        }
    }
}

#[test]
fn zmx_parallel_tools_and_claudes_own_subagent_nested_in_its_call() {
    zmx_scenario(nexus_interface::scenarios::get("zmx-parallel-tools").unwrap());
}

#[test]
fn zmx_denied_action_shows_what_the_cli_refused() {
    zmx_scenario(nexus_interface::scenarios::get("zmx-denial").unwrap());
}

#[test]
fn zmx_acp_denial_says_nexus_denied_it() {
    zmx_scenario(nexus_interface::scenarios::get("zmx-acp-denial").unwrap());
}

#[test]
fn zmx_needs_attention_names_the_manual_step() {
    zmx_scenario(nexus_interface::scenarios::get("zmx-needs-attention").unwrap());
}

#[test]
fn zmx_interrupted_turn_keeps_the_unknown_tool_outcome() {
    zmx_scenario(nexus_interface::scenarios::get("zmx-interrupt").unwrap());
}

#[test]
fn zmx_recovered_turn_says_the_cli_may_still_be_running() {
    zmx_scenario(nexus_interface::scenarios::get("zmx-recovered").unwrap());
}

/// A diagram cut by the top of the viewport (or the sticky user band) used to be
/// drawn from the first timeline row with its full height, so it ran past the
/// rows reserved for it and hid the prose below. Whatever the height, the text
/// after the diagram must stay whole.
#[test]
fn a_clipped_mermaid_diagram_never_covers_the_text_after_it() {
    let text = "Intro.\n\n```mermaid\nflowchart TD\n  subgraph Service\n    Client --> Core --> Store\n    Core --> Cache\n  end\n```\n\nTAIL-ONE the cache keys on mtime\n\nTAIL-TWO and the test checks the hit.\n";
    let scenario = serde_json::json!({
        "messages": [
            { "id": "m1", "seq": 1, "created": 1, "role": "user", "parts": [{ "type": "text", "text": "Draw it.\nAnd more." }] },
            { "id": "m2", "seq": 2, "created": 2, "role": "assistant", "parts": [{ "type": "text", "text": text }] },
        ]
    });
    let (_, mut app) = open(&scenario.to_string());
    for height in 12..=40u16 {
        let rows = draw(&mut app, 120, height).1;
        let shown = rows.join("\n");
        for tail in [
            "TAIL-ONE the cache keys on mtime",
            "TAIL-TWO and the test checks the hit.",
        ] {
            let row = rows.iter().find(|row| row.contains(tail));
            if height >= 26 {
                assert!(
                    row.is_some(),
                    "{tail:?} hidden at height {height}:\n{shown}"
                );
            }
            if let Some(row) = row {
                assert!(
                    !row.contains('▀') && !row.contains('▄') && !row.contains('█'),
                    "diagram cells on the text row at height {height}:\n{shown}"
                );
            }
        }
    }
}
