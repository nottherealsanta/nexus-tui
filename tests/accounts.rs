//! Extra provider accounts read as their label ("Claude 2"); a first account and an older Core
//! read as before.

mod common;
use common::*;
use nexus_tui::api::{Frame, Snapshot};
use nexus_tui::app::{App, Effect, PageLine};
use nexus_tui::sync::{Command, SyncMsg};
use nexus_tui::theme::{Mode, Tier};
use serde_json::{json, Value};

const LONG: &str = "Claude work account for the platform ops";

fn model(reference: &str, label: &str, base: &str) -> Value {
    json!({"ref": reference, "name": "Sonnet", "context": 200000,
        "provider_label": label, "provider_base": base})
}

fn row(id: &str, label: &str, base: &str, account: u32, state: &str) -> Value {
    json!({"id": id, "label": label, "base": base, "account": account, "state": state,
        "connected": state == "active", "methods": ["oauth"], "note": "line one\nline two"})
}

fn catalog(a: &mut App, models: Vec<Value>, providers: Vec<Value>) {
    a.apply_sync(SyncMsg::Catalog {
        models,
        agents: vec![json!({"name": "build", "source": "builtin", "mode": "all"})],
        source: "models.dev".into(),
        last_model: "claude-2/sonnet".into(),
        providers,
        problems: vec![],
    });
}

fn accounts(a: &mut App, label: &str) {
    catalog(
        a,
        vec![
            model("claude/sonnet", "Claude", "claude"),
            model("claude-2/sonnet", label, "claude"),
        ],
        vec![
            row("claude", "Claude (subscription)", "claude", 1, "active"),
            row("claude-2", label, "claude", 2, "active"),
        ],
    );
}

fn app(size: (u16, u16)) -> App {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), size);
    let session = a.state.model.sessions.get_mut(SESSION).unwrap();
    session.model = Some("claude-2/sonnet".into());
    a
}

fn screen(a: &mut App, w: u16, h: u16) -> String {
    draw(a, w, h).1.join("\n")
}

fn hints(a: &App) -> Vec<String> {
    a.inline_list()
        .unwrap()
        .rows
        .into_iter()
        .map(|r| r.hint)
        .collect()
}

#[test]
fn labels_follow_the_account_through_rename_removal_and_an_older_core() {
    let mut a = app((140, 36));
    accounts(&mut a, "Claude 2");
    press(&mut a, &["ctrl+m"]);
    assert_eq!(hints(&a), ["claude", "Claude 2"]);
    press(&mut a, &["esc"]);
    let text = screen(&mut a, 140, 36);
    assert!(text.contains("Claude 2"), "{text}");
    assert!(!text.contains("claude-2"), "{text}");

    accounts(&mut a, "Work");
    press(&mut a, &["ctrl+m"]);
    assert_eq!(hints(&a), ["claude", "Work"]);
    press(&mut a, &["esc"]);

    // Removed: the session still names it, the catalog no longer does.
    catalog(&mut a, vec![], vec![]);
    assert!(screen(&mut a, 140, 36).contains("claude-2"));

    catalog(
        &mut a,
        vec![json!({"ref": "claude-2/sonnet", "name": "Sonnet"})],
        vec![json!({"id": "claude-2", "label": "Claude 2", "connected": true})],
    );
    press(&mut a, &["ctrl+m"]);
    assert_eq!(hints(&a), ["claude-2"]);
}

#[test]
fn the_picker_search_matches_the_label() {
    let mut a = app((140, 36));
    accounts(&mut a, "Work");
    press(&mut a, &["ctrl+m"]);
    typing(&mut a, "work");
    assert_eq!(hints(&a), ["Work"]);
}

#[test]
fn settings_lists_extra_and_pending_accounts_and_keeps_the_claude_note() {
    let mut a = app((140, 36));
    catalog(
        &mut a,
        vec![],
        vec![
            row("claude-2", "Claude 2", "claude", 2, "active"),
            row("claude-3", "Claude 3", "claude", 3, "pending"),
        ],
    );
    a.ui.settings_page = Some("providers".into());
    let items: Vec<(String, String)> = a
        .settings_page_lines()
        .into_iter()
        .filter_map(|l| match l {
            PageLine::Item { label, value, .. } => Some((label, value)),
            _ => None,
        })
        .collect();
    assert!(
        items
            .iter()
            .any(|(label, value)| label == "Claude 2" && value.starts_with("connected")),
        "{items:?}"
    );
    assert!(items.contains(&("Claude 3".into(), "sign-in not finished \u{b7} open".into())));
    let notes: Vec<String> = a
        .provider_detail_lines("claude-2")
        .into_iter()
        .filter_map(|l| match l {
            PageLine::Text(text, _) if text.starts_with("line") => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(notes, ["line one", "line two"]);
}

#[test]
fn usage_applies_a_providers_rules_to_its_extra_account() {
    let usage = json!({"providers": [
        {"id": "codex", "label": "ChatGPT", "base": "codex", "notes": ["hidden"]},
        {"id": "codex-2", "label": "ChatGPT 2", "base": "codex", "notes": ["hidden"]},
    ]});
    let rows = format!("{:?}", nexus_tui::usage::rows(&usage, 0.0));
    assert!(rows.contains("ChatGPT 2"), "{rows}");
    assert!(!rows.contains("hidden"), "{rows}");
}

#[test]
fn account_events_and_sign_in_refresh_the_catalog() {
    let generation = serde_json::from_str::<Snapshot>(SNAPSHOT)
        .unwrap()
        .watermark
        .generation;
    for (kind, data) in [
        (
            "provider.account",
            json!({"provider": "claude-2", "base": "claude", "label": "Work", "action": "renamed"}),
        ),
        (
            "provider.login",
            json!({"provider": "claude-2", "status": "connected"}),
        ),
    ] {
        let mut a = app((140, 36));
        let value = json!({"id": 100_000, "type": kind, "session_id": null,
            "cursor": format!("{generation}:100000"), "time": 1793113317.0, "data": data});
        let Frame::Event(event) = Frame::from_value(kind, None, &value).unwrap() else {
            panic!("expected a global event")
        };
        a.apply_sync(SyncMsg::Event(event));
        assert!(
            a.effects
                .iter()
                .any(|e| matches!(e, Effect::Sync(Command::Catalog(_)))),
            "{kind}: {:?}",
            a.effects
        );
    }
}

#[test]
fn a_forty_character_label_fits_eighty_columns() {
    assert_eq!(LONG.chars().count(), 40);
    let mut a = app((80, 24));
    accounts(&mut a, LONG);
    let composer = screen(&mut a, 80, 24);
    assert!(composer.contains("Sonnet"), "{composer}");
    press(&mut a, &["ctrl+m"]);
    let picker = screen(&mut a, 80, 24);
    assert!(picker.contains("Claude work"), "{picker}");
    press(&mut a, &["esc"]);
    a.run_command("settings.open");
    a.ui.settings_page = Some("providers".into());
    let settings = screen(&mut a, 80, 24);
    assert!(settings.contains("Claude work"), "{settings}");
}
