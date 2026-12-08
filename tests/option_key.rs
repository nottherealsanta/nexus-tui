//! The Option-key dictation gesture and the key handling the kitty
//! all-keys flag must leave unchanged.

mod common;

use std::time::{Duration, Instant};

use common::*;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, ModifierKeyCode};
use nexus_tui::app::{App, SettingsItem};
use nexus_tui::dictation::Phase;
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::View;

fn app() -> App {
    with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36))
}

fn option(kind: KeyEventKind, right: bool) -> KeyEvent {
    let code = if right {
        ModifierKeyCode::RightAlt
    } else {
        ModifierKeyCode::LeftAlt
    };
    KeyEvent::new_with_kind(KeyCode::Modifier(code), KeyModifiers::ALT, kind)
}

fn option_press(a: &mut App) {
    a.handle_key(option(KeyEventKind::Press, false));
}

fn option_release(a: &mut App) {
    a.handle_key(option(KeyEventKind::Release, false));
}

fn tap(a: &mut App, right: bool) {
    a.handle_key(option(KeyEventKind::Press, right));
    a.handle_key(option(KeyEventKind::Release, right));
}

#[test]
fn holding_option_dictates_after_the_delay_and_releasing_keeps() {
    let mut a = app();
    let press = Instant::now();
    option_press(&mut a);
    assert_eq!(a.ui.dictation.phase, Phase::Idle);
    a.tick(press + Duration::from_millis(290));
    assert_eq!(a.ui.dictation.phase, Phase::Idle);
    a.tick(press + Duration::from_millis(350));
    assert_eq!(a.ui.dictation.phase, Phase::Checking);
    assert!(a.ui.dictation.plain, "hold is quick-edit dictation");

    a.ui.dictation.phase = Phase::Recording;
    a.effects.clear();
    option_release(&mut a);
    assert_eq!(a.ui.dictation.phase, Phase::Stopping);
    assert!(!a.ui.dictation.send_after);
    assert!(a.effects.iter().any(|e| matches!(
        e,
        nexus_tui::app::Effect::Dictation(nexus_tui::dictation::CaptureCommand::Stop { .. })
    )));
}

#[test]
fn option_with_another_key_before_the_delay_is_an_alt_chord() {
    let mut a = app();
    option_press(&mut a);
    a.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT));
    option_release(&mut a);
    a.tick(Instant::now() + Duration::from_millis(400));
    assert_eq!(a.ui.dictation.phase, Phase::Idle);
    assert!(a.composer_ref().text().is_empty(), "Alt+X never types");
}

#[test]
fn a_key_during_the_hold_cancels_and_still_acts() {
    let mut a = app();
    a.composer().set_text("kept ");
    let press = Instant::now();
    option_press(&mut a);
    a.tick(press + Duration::from_millis(350));
    assert_eq!(a.ui.dictation.phase, Phase::Checking);
    a.ui.dictation.phase = Phase::Recording;
    a.effects.clear();
    a.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert_eq!(a.ui.dictation.phase, Phase::Idle);
    assert_eq!(a.composer_ref().text(), "kept x");
    assert!(a.effects.iter().any(|e| matches!(
        e,
        nexus_tui::app::Effect::Dictation(nexus_tui::dictation::CaptureCommand::Cancel { .. })
    )));
}

#[test]
fn a_double_tap_starts_and_stops_dictation() {
    let mut a = app();
    tap(&mut a, false);
    assert_eq!(a.ui.dictation.phase, Phase::Idle, "one tap does nothing");
    tap(&mut a, true);
    assert_eq!(a.ui.dictation.phase, Phase::Checking);
    assert!(
        !a.ui.dictation.plain,
        "toggle is voice.dictate, not quick-edit"
    );

    a.ui.dictation.phase = Phase::Recording;
    a.effects.clear();
    tap(&mut a, false);
    tap(&mut a, true);
    assert_eq!(a.ui.dictation.phase, Phase::Stopping);
    assert!(!a.ui.dictation.send_after);
}

#[test]
fn a_slow_second_tap_does_nothing() {
    let mut a = app();
    tap(&mut a, false);
    std::thread::sleep(Duration::from_millis(450));
    tap(&mut a, false);
    assert_eq!(a.ui.dictation.phase, Phase::Idle);
}

#[test]
fn the_setting_off_turns_the_gesture_off() {
    let mut a = app();
    a.ui.option_key = false;
    let press = Instant::now();
    option_press(&mut a);
    a.tick(press + Duration::from_millis(300));
    option_release(&mut a);
    assert_eq!(a.ui.dictation.phase, Phase::Idle);
    tap(&mut a, false);
    tap(&mut a, false);
    assert_eq!(a.ui.dictation.phase, Phase::Idle);
}

#[test]
fn a_bare_option_press_and_release_does_not_stop_a_recording() {
    let mut a = app();
    a.ui.dictation.begin(SESSION.to_owned());
    a.ui.dictation.phase = Phase::Recording;
    option_press(&mut a);
    option_release(&mut a);
    assert_eq!(a.ui.dictation.phase, Phase::Recording);
}

#[test]
fn all_keys_reported_as_escape_codes_keep_typing_intact() {
    let mut a = app();
    for (code, mods) in [
        (KeyCode::Char('a'), KeyModifiers::NONE),
        (KeyCode::Char('A'), KeyModifiers::SHIFT),
        (KeyCode::Char('!'), KeyModifiers::SHIFT),
        (KeyCode::Char('é'), KeyModifiers::NONE),
        (KeyCode::Char('√'), KeyModifiers::NONE),
    ] {
        a.handle_key(KeyEvent::new(code, mods));
    }
    assert_eq!(a.composer_ref().text(), "aA!é√");

    a.handle_key(KeyEvent::new_with_kind(
        KeyCode::Char('x'),
        KeyModifiers::NONE,
        KeyEventKind::Release,
    ));
    assert_eq!(a.composer_ref().text(), "aA!é√", "releases never type");

    a.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    assert_eq!(a.composer_ref().text(), "aA!é");
    a.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(a.composer_ref().text(), "aA!é", "Tab is not text");
    a.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(a.composer_ref().text(), "aA!é", "Esc is not text");

    a.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
    assert_eq!(
        a.composer_ref().text(),
        "aA!é\n",
        "Shift+Enter still newlines"
    );

    a.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL));
    assert_eq!(a.composer_ref().text(), "aA!é");
}

#[test]
fn the_option_key_setting_is_a_toggle_and_turns_the_gesture_off() {
    let mut a = app();
    a.ui.view = View::Settings;
    a.ui.settings_section = "dictation".into();
    a.ui.settings_nav_focus = false;
    let rows = a.settings_rows();
    let items = a.settings_items();
    let position = rows
        .iter()
        .position(|at| {
            matches!(&items[*at], SettingsItem::Row { row, .. } if row.id == "dictation.option_key")
        })
        .expect("dictation.option_key is a Settings row");
    a.ui.settings_row = position;
    let row = items[rows[position]].clone();
    let SettingsItem::Row { row, .. } = row else {
        unreachable!()
    };
    let (options, current) = a.settings_segments(&row).expect("a segmented toggle");
    assert_eq!(options, vec!["off", "on"]);
    assert_eq!(current, "on");
    assert!(a.ui.option_key);

    press(&mut a, &["space"]);
    assert!(!a.ui.option_key);
    let (_, current) = a.settings_segments(&row).unwrap();
    assert_eq!(current, "off");
}

#[test]
fn bracketed_paste_still_inserts_text() {
    let mut a = app();
    a.handle_paste("hello\nworld");
    assert_eq!(a.composer_ref().text(), "hello\nworld");
}
