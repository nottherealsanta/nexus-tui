mod common;
use common::*;
use nexus_tui::actions::{ActionDone, ApiCall, Done};
use nexus_tui::api::{ManagerText, ManagerTextConflict};
use nexus_tui::app::{App, Effect, SettingsItem};
use nexus_tui::theme::{Mode, Tier};

fn joined(rows: &[String]) -> String {
    rows.join("\n")
}

fn manager_settings_app(memory: &str, soul: &str) -> App {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 40));
    app.execute("app.settings");
    let at = app
        .settings_sections()
        .iter()
        .position(|section| section.id == "manager")
        .unwrap();
    app.select_settings_section(at);
    app.ui.settings_nav_focus = false;
    app.effects.clear();
    app.apply_done(ActionDone {
        call: ApiCall::ManagerText {
            kind: "memory".into(),
        },
        result: Ok(Done {
            manager_text: Some(ManagerText {
                text: memory.into(),
                revision: "rev-m1".into(),
                limit: 8000,
                applies: "next_episode".into(),
            }),
            ..Done::default()
        }),
    });
    app.apply_done(ActionDone {
        call: ApiCall::ManagerText {
            kind: "soul".into(),
        },
        result: Ok(Done {
            manager_text: Some(ManagerText {
                text: soul.into(),
                revision: "rev-s1".into(),
                limit: 8000,
                applies: "next_voice_call".into(),
            }),
            ..Done::default()
        }),
    });
    app.effects.clear();
    app
}

fn manager_row(app: &App, id: &str) -> usize {
    let items = app.settings_items();
    app.settings_rows()
        .iter()
        .enumerate()
        .find_map(|(position, index)| match items.get(*index) {
            Some(SettingsItem::Row { row, .. }) if row.id == id => Some(position),
            _ => None,
        })
        .unwrap()
}

fn manager_put(app: &App) -> Option<(String, String, String)> {
    app.effects.iter().rev().find_map(|effect| match effect {
        Effect::Api(ApiCall::SaveManagerText {
            kind,
            text,
            revision,
        }) => Some((kind.clone(), text.clone(), revision.clone())),
        _ => None,
    })
}

#[test]
fn manager_section_fetches_both_texts_and_shows_their_counts() {
    let mut app = with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 40));
    app.execute("app.settings");
    let at = app
        .settings_sections()
        .iter()
        .position(|section| section.id == "manager")
        .unwrap();
    app.select_settings_section(at);
    let kinds: Vec<String> = app
        .effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Api(ApiCall::ManagerText { kind }) => Some(kind.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(kinds, ["memory", "soul"]);
    app.ui.settings_nav_focus = false;
    app.apply_done(ActionDone {
        call: ApiCall::ManagerText {
            kind: "memory".into(),
        },
        result: Ok(Done {
            manager_text: Some(ManagerText {
                text: "x".repeat(1240),
                revision: "rev-m1".into(),
                limit: 8000,
                applies: "next_episode".into(),
            }),
            ..Done::default()
        }),
    });
    app.apply_done(ActionDone {
        call: ApiCall::ManagerText {
            kind: "soul".into(),
        },
        result: Ok(Done {
            manager_text: Some(ManagerText {
                text: String::new(),
                revision: "rev-s1".into(),
                limit: 8000,
                applies: "next_voice_call".into(),
            }),
            ..Done::default()
        }),
    });
    let (_, rows) = draw(&mut app, 120, 50);
    let all = joined(&rows);
    assert!(all.contains("Memory and personality"), "{all}");
    assert_eq!(
        all.matches("Memory and personality").count(),
        1,
        "one group heading: {all}"
    );
    assert!(all.contains("1,240 characters"), "{all}");
    assert!(all.contains("Empty"), "{all}");

    let row = manager_row(&app, "manager.memory");
    app.ui.settings_row = row;
    press(&mut app, &["enter"]);
    assert_eq!(app.ui.settings_page.as_deref(), Some("manager/memory"));
    let all = joined(&draw(&mut app, 120, 40).1);
    for needle in [
        "Settings \u{203a} Manager \u{203a} Memory",
        "What the Manager remembers between episodes.",
        "1,240 / 8,000 \u{b7} Applies from the next episode \u{b7} ctrl+s save \u{b7} esc back",
    ] {
        assert!(all.contains(needle), "missing {needle:?}: {all}");
    }
}

#[test]
fn manager_editor_saves_with_the_revision_from_get_and_updates_the_row() {
    let mut app = manager_settings_app("hello", "");
    let row = manager_row(&app, "manager.memory");
    app.ui.settings_row = row;
    press(&mut app, &["enter"]);
    typing(&mut app, "!");
    app.effects.clear();
    press(&mut app, &["ctrl+s"]);
    let (kind, text, revision) = manager_put(&app).expect("PUT requested");
    assert_eq!(kind, "memory");
    assert_eq!(revision, "rev-m1");
    assert!(text.contains('!'), "{text:?}");
    let count = text.chars().count();
    app.apply_done(ActionDone {
        call: ApiCall::SaveManagerText {
            kind: "memory".into(),
            text: text.clone(),
            revision: revision.clone(),
        },
        result: Ok(Done {
            manager_text: Some(ManagerText {
                text: text.clone(),
                revision: "rev-m2".into(),
                limit: 8000,
                applies: "next_episode".into(),
            }),
            ..Done::default()
        }),
    });
    assert!(app.ui.manager_edit.is_none());
    assert_eq!(app.ui.settings_page, None);
    assert_eq!(app.ui.settings_section, "manager");
    assert!(app
        .ui
        .alerts
        .history
        .iter()
        .any(|notice| notice.text == "Saved"));
    let all = joined(&draw(&mut app, 120, 40).1);
    assert!(all.contains(&format!("{count} characters")), "{all}");
}

#[test]
fn manager_editor_conflict_offers_reload_and_overwrite() {
    let mut app = manager_settings_app("hello", "");
    let row = manager_row(&app, "manager.memory");
    app.ui.settings_row = row;
    press(&mut app, &["enter"]);
    typing(&mut app, "!");
    app.effects.clear();
    press(&mut app, &["ctrl+s"]);
    let (_, text, revision) = manager_put(&app).expect("PUT requested");
    app.apply_done(ActionDone {
        call: ApiCall::SaveManagerText {
            kind: "memory".into(),
            text: text.clone(),
            revision: revision.clone(),
        },
        result: Ok(Done {
            manager_conflict: Some(ManagerTextConflict {
                text: "server text".into(),
                revision: "rev-m2".into(),
            }),
            ..Done::default()
        }),
    });
    assert!(app.ui.dialog.is_some());
    let all = joined(&draw(&mut app, 120, 40).1);
    assert!(
        all.contains("Changed elsewhere since you opened it."),
        "{all}"
    );
    assert!(
        all.contains("r reload") && all.contains("o overwrite"),
        "{all}"
    );

    // r reloads the current text and discards the draft.
    press(&mut app, &["r"]);
    assert!(app.ui.dialog.is_none());
    assert!(app.ui.manager_edit.is_some());
    let all = joined(&draw(&mut app, 120, 40).1);
    assert!(all.contains("server text"), "{all}");
    assert!(all.contains("11 / 8,000"), "{all}");

    // Edit again, race another conflict, then o overwrites with the 409 revision.
    typing(&mut app, "?");
    app.effects.clear();
    press(&mut app, &["ctrl+s"]);
    let (_, text, revision) = manager_put(&app).expect("second PUT");
    assert_eq!(revision, "rev-m2");
    app.apply_done(ActionDone {
        call: ApiCall::SaveManagerText {
            kind: "memory".into(),
            text: text.clone(),
            revision: revision.clone(),
        },
        result: Ok(Done {
            manager_conflict: Some(ManagerTextConflict {
                text: "newer text".into(),
                revision: "rev-m3".into(),
            }),
            ..Done::default()
        }),
    });
    press(&mut app, &["o"]);
    let (kind, overwritten, revision) = manager_put(&app).expect("overwrite PUT");
    assert_eq!(kind, "memory");
    assert_eq!(revision, "rev-m3");
    assert!(overwritten.contains('?'), "{overwritten:?}");
    app.apply_done(ActionDone {
        call: ApiCall::SaveManagerText {
            kind: "memory".into(),
            text: overwritten.clone(),
            revision,
        },
        result: Ok(Done {
            manager_text: Some(ManagerText {
                text: overwritten.clone(),
                revision: "rev-m4".into(),
                limit: 8000,
                applies: "next_episode".into(),
            }),
            ..Done::default()
        }),
    });
    assert!(app.ui.manager_edit.is_none());
    assert!(app
        .ui
        .alerts
        .history
        .iter()
        .any(|notice| notice.text == "Saved"));
}

#[test]
fn manager_editor_esc_asks_only_when_dirty() {
    let mut app = manager_settings_app("hello", "");
    let row = manager_row(&app, "manager.memory");
    app.ui.settings_row = row;
    press(&mut app, &["enter"]);
    press(&mut app, &["esc"]);
    assert!(app.ui.dialog.is_none());
    assert!(app.ui.manager_edit.is_none());
    assert_eq!(app.ui.settings_page, None);
    assert_eq!(app.ui.settings_section, "manager");

    press(&mut app, &["enter"]);
    typing(&mut app, "x");
    press(&mut app, &["esc"]);
    assert!(app.ui.dialog.is_some());
    let all = joined(&draw(&mut app, 120, 40).1);
    assert!(all.contains("Discard changes?"), "{all}");
    press(&mut app, &["n"]);
    assert!(app.ui.dialog.is_none());
    assert!(app.ui.manager_edit.is_some());

    press(&mut app, &["esc"]);
    press(&mut app, &["y"]);
    assert!(app.ui.dialog.is_none());
    assert!(app.ui.manager_edit.is_none());
    assert_eq!(app.ui.settings_page, None);
}

#[test]
fn manager_editor_refuses_a_save_over_the_limit() {
    let mut app = manager_settings_app(&"a".repeat(8000), "");
    let row = manager_row(&app, "manager.memory");
    app.ui.settings_row = row;
    press(&mut app, &["enter"]);
    typing(&mut app, "b");
    let (buf, rows) = draw(&mut app, 120, 40);
    let all = joined(&rows);
    assert!(all.contains("8,001 / 8,000"), "{all}");
    let y = rows
        .iter()
        .position(|line| line.contains("8,001 / 8,000"))
        .unwrap();
    let x = rows[y].find("8,001 / 8,000").unwrap() as u16;
    assert_eq!(
        buf[(x, y as u16)].fg,
        app.theme.color("status.warning").unwrap()
    );
    app.effects.clear();
    press(&mut app, &["ctrl+s"]);
    assert!(manager_put(&app).is_none(), "over-limit save is refused");
    assert!(app
        .ui
        .alerts
        .history
        .iter()
        .any(|notice| notice.text.contains("Over the 8,000 character limit")));
}
