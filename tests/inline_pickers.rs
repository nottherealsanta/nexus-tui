//! The agent, model and effort choices are an inline list in the composer's completion overlay,
//! as in NSH (`nexus-nsh/inline-pickers.test.tsx`): opened by their commands (`own`, typing edits
//! the list's query, never the draft) or by `/model <filter>` (`argument`).

mod common;
use common::*;
use nexus_tui::actions::ApiCall;
use nexus_tui::app::{App, Effect, InlineKind};
use nexus_tui::sync::SyncMsg;
use nexus_tui::theme::{Mode, Tier};

fn catalog(a: &mut App) {
    a.apply_sync(SyncMsg::Catalog {
        models: vec![
            serde_json::json!({"ref": "codex/gpt-6", "name": "GPT 6", "context": 400000,
                "efforts": ["low", "medium", "high"]}),
            serde_json::json!({"ref": "claude/sonnet", "name": "Sonnet", "context": 200000, "efforts": []}),
            serde_json::json!({"ref": "zmx/claude-code", "name": "Claude Code", "zmx": true}),
        ],
        agents: vec![
            serde_json::json!({"name": "build", "source": "builtin", "mode": "all"}),
            serde_json::json!({"name": "plan", "source": "builtin", "mode": "primary"}),
            serde_json::json!({"name": "scout", "source": "builtin", "mode": "subagent"}),
        ],
        source: "models.dev".into(),
        last_model: "codex/gpt-6".into(),
        providers: vec![],
        problems: vec![],
    });
}

fn app() -> App {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    catalog(&mut a);
    a
}

fn labels(a: &App) -> Vec<String> {
    a.inline_list()
        .unwrap()
        .rows
        .into_iter()
        .map(|r| r.label)
        .collect()
}

#[test]
fn commands_and_keys_open_the_inline_list_without_a_palette() {
    for (key, kind, title) in [
        ("ctrl+m", InlineKind::Model, "Change model"),
        ("ctrl+g", InlineKind::Agent, "Change agent"),
    ] {
        let mut a = app();
        press(&mut a, &[key]);
        assert!(a.ui.overlay.is_none(), "{key}: no palette");
        let list = a
            .inline_list()
            .unwrap_or_else(|| panic!("{key} opens the list"));
        assert_eq!((list.kind, list.kind.title()), (kind, title));
        assert!(!list.argument);
    }
    let mut a = app();
    a.run_command("model.effort");
    assert!(a.ui.overlay.is_none());
    assert_eq!(labels(&a), ["low", "medium", "high", "(default)"]);
    // External-worker models are never offered to a root session.
    a.run_command("model.change");
    assert_eq!(labels(&a), ["GPT 6", "Sonnet"]);
}

#[test]
fn typing_filters_the_query_and_leaves_the_draft_alone() {
    let mut a = app();
    typing(&mut a, "keep me");
    press(&mut a, &["ctrl+m"]);
    typing(&mut a, "son");
    assert_eq!(a.composer_ref().text(), "keep me");
    assert_eq!(labels(&a), ["Sonnet"]);
    assert_eq!(a.inline_list().unwrap().query, "son");
    press(&mut a, &["backspace", "backspace", "backspace"]);
    assert_eq!(labels(&a).len(), 2);
    assert_eq!(a.composer_ref().text(), "keep me");
    // Esc closes the list and the draft is as it was.
    typing(&mut a, "x");
    press(&mut a, &["esc"]);
    assert!(a.inline_list().is_none());
    assert_eq!(a.composer_ref().text(), "keep me");
}

#[test]
fn the_model_header_rows_and_footer_are_drawn_above_the_composer() {
    let mut a = app();
    a.state.model.sessions.get_mut(SESSION).unwrap().model = Some("codex/gpt-6".into());
    press(&mut a, &["ctrl+m"]);
    let (_, screen) = draw(&mut a, 200, 40);
    let text = screen.join("\n");
    assert!(text.contains("Change model"), "{text}");
    assert!(text.contains("2 matches"), "{text}");
    assert!(text.contains("codex"), "{text}");
    assert!(
        !text.contains("\u{2713}"),
        "the current model is a row fill, not a tick: {text}"
    );
    assert!(text.contains("GPT 6"), "{text}");
    let tray_start = screen
        .iter()
        .position(|r| r.contains("Change model"))
        .unwrap();
    let tray_end = screen.iter().position(|r| r.contains("1 of 2")).unwrap();
    let tray = screen[tray_start..=tray_end].join("\n");
    assert!(!tray.contains("codex/gpt-6"), "{tray}");
    assert!(!tray.contains("Context:"), "{tray}");
    assert!(!tray.contains("Efforts:"), "{tray}");
    assert!(text.contains("tab/enter accept"), "{text}");
    assert!(text.contains("ctrl+f favorite"), "{text}");
    assert!(text.contains("1 of 2"), "{text}");
    typing(&mut a, "son");
    let (_, screen) = draw(&mut a, 200, 40);
    assert!(screen.join("\n").contains("filter: son"));
    press(&mut a, &["esc", "ctrl+g"]);
    let (_, screen) = draw(&mut a, 200, 40);
    let text = screen.join("\n");
    assert!(
        text.contains("Change agent") && !text.contains("favorite"),
        "{text}"
    );
}

#[test]
fn the_model_picker_puts_the_provider_right_after_the_model_name() {
    let mut a = app();
    a.state.model.sessions.get_mut(SESSION).unwrap().model = Some("codex/gpt-6".into());
    press(&mut a, &["ctrl+m"]);
    let (_, screen) = draw(&mut a, 200, 40);
    let line = screen
        .iter()
        .find(|r| r.contains("GPT 6") && r.contains("codex"))
        .unwrap_or_else(|| panic!("model row missing:\n{}", screen.join("\n")));
    let after = &line[line.find("GPT 6").unwrap() + "GPT 6".len()..];
    assert!(
        after.starts_with("  codex"),
        "the provider follows the name with a small gap: {line:?}"
    );
    assert!(
        line.trim_end().ends_with("codex"),
        "the provider is inline, not right-aligned: {line:?}"
    );
    assert!(
        screen.iter().any(|r| r.contains("Sonnet  claude")),
        "every model row carries its provider inline:\n{}",
        screen.join("\n")
    );
}

#[test]
fn accepting_writes_the_live_session_with_its_revision() {
    let mut a = app();
    press(&mut a, &["ctrl+m", "down", "enter"]);
    assert!(a.inline_list().is_none());
    assert!(
        a.effects.iter().any(|e| matches!(
            e,
            Effect::Api(ApiCall::SwitchCost { model: Some(m), .. }) if m == "claude/sonnet"
        )),
        "{:?}",
        a.effects
    );
    a.effects.clear();
    press(&mut a, &["ctrl+g", "down", "tab"]);
    assert!(a.effects.iter().any(|e| matches!(
        e,
        Effect::Api(ApiCall::SwitchCost { agent: Some(m), .. }) if m == "plan"
    )));
    a.effects.clear();
    a.run_command("model.effort");
    press(&mut a, &["up", "enter"]);
    assert!(a.effects.iter().any(|e| matches!(
        e,
        Effect::Api(ApiCall::SetEffort { effort, .. }) if effort == "high"
    )));
}

#[test]
fn model_picker_opens_with_the_current_model_selected() {
    let mut a = app();
    a.state.model.sessions.get_mut(SESSION).unwrap().model = Some("claude/sonnet".into());
    press(&mut a, &["ctrl+m"]);
    let (_, screen) = draw(&mut a, 120, 36);
    assert!(screen.join("\n").contains("2 of 2"), "{screen:?}");
}

#[test]
fn accepting_a_draft_choice_sets_the_creation_fields() {
    let mut a = app();
    a.state.model.select(None);
    press(&mut a, &["ctrl+m", "down", "enter"]);
    assert_eq!(a.ui.draft.model.as_deref(), Some("claude/sonnet"));
    press(&mut a, &["ctrl+g", "down", "enter"]);
    assert_eq!(a.ui.draft.agent.as_deref(), Some("plan"));
    a.run_command("model.effort");
    typing(&mut a, "high");
    press(&mut a, &["enter"]);
    assert_eq!(a.ui.draft.effort.as_deref(), Some("high"));
}

#[test]
fn changing_the_draft_model_drops_the_effort_chosen_for_the_old_one() {
    let mut a = app();
    a.state.model.select(None);
    press(&mut a, &["ctrl+m", "down", "enter"]);
    assert_eq!(a.ui.draft.model.as_deref(), Some("claude/sonnet"));
    a.run_command("model.effort");
    typing(&mut a, "high");
    press(&mut a, &["enter"]);
    assert_eq!(a.ui.draft.effort.as_deref(), Some("high"));
    // The effort belonged to the old model; the new model's remembered effort takes over.
    press(&mut a, &["ctrl+m", "up", "enter"]);
    assert_eq!(a.ui.draft.model.as_deref(), Some("codex/gpt-6"));
    assert_eq!(
        a.ui.draft.effort, None,
        "stale explicit effort survives a model change"
    );
    // An explicit choice after the switch still wins.
    a.run_command("model.effort");
    typing(&mut a, "low");
    press(&mut a, &["enter"]);
    assert_eq!(a.ui.draft.effort.as_deref(), Some("low"));
    // Re-choosing the same model is not a change and keeps the explicit choice.
    press(&mut a, &["ctrl+m", "enter"]);
    assert_eq!(a.ui.draft.effort.as_deref(), Some("low"));
}

#[test]
fn model_argument_completion_filters_and_accepting_removes_the_command_text() {
    let mut a = app();
    typing(&mut a, "/model ");
    let list = a.inline_list().expect("`/model ` opens the list");
    assert!(list.argument);
    assert_eq!(list.rows.len(), 2);
    typing(&mut a, "son");
    assert_eq!(labels(&a), ["Sonnet"]);
    assert_eq!(a.composer_ref().text(), "/model son");
    press(&mut a, &["enter"]);
    assert_eq!(a.composer_ref().text(), "", "the command text is gone");
    assert!(a.inline_list().is_none());
    assert!(a.effects.iter().any(|e| matches!(
        e,
        Effect::Api(ApiCall::SwitchCost { model: Some(m), .. }) if m == "claude/sonnet"
    )));
    // /agent and /effort follow the same rule; Esc hides the list but keeps the text.
    typing(&mut a, "/agent pl");
    assert_eq!(labels(&a), ["plan"]);
    press(&mut a, &["esc"]);
    assert!(a.inline_list().is_none());
    assert_eq!(a.composer_ref().text(), "/agent pl");
    typing(&mut a, "a");
    assert_eq!(labels(&a), ["plan"], "a new filter shows it again");
    a.composer().set_text("/effort hi");
    typing(&mut a, "");
    assert_eq!(
        labels(&a),
        ["high", "(default)"],
        "the hint is fuzzy-matched too"
    );
}

#[test]
fn ctrl_f_toggles_the_favourite_and_stars_float_to_the_top() {
    let mut a = app();
    a.state.config = Some(serde_json::json!({"revision": "cfg-1", "values": {}}));
    press(&mut a, &["ctrl+m", "down", "ctrl+f"]);
    let patch = a
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::Sync(nexus_tui::sync::Command::PatchConfig { path, value, .. }) => {
                Some((path.clone(), value.clone()))
            }
            _ => None,
        })
        .expect("a config patch");
    assert_eq!(
        patch,
        (
            "ui.favorite_models".into(),
            serde_json::json!(["claude/sonnet"])
        )
    );
    a.state.config = Some(serde_json::json!({"revision": "cfg-2",
        "values": {"ui": {"favorite_models": ["claude/sonnet"]}}}));
    let rows = a.inline_list().unwrap().rows;
    assert_eq!((rows[0].label.as_str(), rows[0].favorite), ("Sonnet", true));
    let (_, screen) = draw(&mut a, 120, 36);
    assert!(screen
        .iter()
        .any(|r| r.contains('\u{2605}') && r.contains("Sonnet")));
    // Ctrl+F does nothing in the agent list.
    a.effects.clear();
    press(&mut a, &["esc", "ctrl+g", "ctrl+f"]);
    assert!(a.effects.iter().all(|e| !matches!(
        e,
        Effect::Sync(nexus_tui::sync::Command::PatchConfig { .. })
    )));
}

#[test]
fn a_click_outside_the_inline_list_closes_it_and_a_click_inside_does_not() {
    let mut a = app();
    press(&mut a, &["ctrl+m"]);
    let (_, screen) = draw(&mut a, 200, 40);
    let title = screen
        .iter()
        .position(|r| r.contains("Change model"))
        .unwrap() as u16;
    click(&mut a, 20, title);
    assert!(a.inline_list().is_some(), "the header is part of the list");
    click(&mut a, 100, 1);
    assert!(a.inline_list().is_none(), "a click elsewhere closes it");
}
