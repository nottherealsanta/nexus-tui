//! Recorded checks stay out of the turn footer (its details say only that the code changed), plus the disk banner and a turn stopped by a full disk.

mod common;

use common::{click, draw, fixture_summary, opts, press, summarize, with_turn, SESSION};
use nexus_tui::api::Frame;
use nexus_tui::app::{App, Effect};
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::Target;
use serde_json::{json, Value};

fn event(a: &mut App, id: i64, kind: &str, session: Option<&str>, data: Value) {
    let v = json!({"id": id, "type": kind, "session_id": session, "time": 1793113320.0,
        "cursor": format!("log_c915bfc9b6d826c4:{id}"), "data": data});
    let Ok(Frame::Event(e)) = Frame::from_value(kind, None, &v) else {
        panic!("{kind}")
    };
    a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
}

fn checks(status: &str, items: &[(&str, &str, bool)]) -> Value {
    let list: Vec<Value> = items
        .iter()
        .map(|(n, r, stale)| json!({"name": n, "result": r, "stale": stale, "command": format!("{n} --all"), "directory": "/r", "commit": "9f2c0000aaaa", "finished": 1793113314.0}))
        .collect();
    json!({"status": status, "checks": list})
}

fn footer(value: Option<Value>, width: u16) -> (App, String) {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (width, 36));
    let mut summary = fixture_summary("m", json!({"input": 10, "output": 5}));
    if let Some(v) = value {
        summary["checks"] = v;
    }
    summarize(&mut a, 100, summary);
    let text = draw(&mut a, width, 36).1.join("\n");
    (a, text)
}

#[test]
fn recorded_checks_show_only_that_the_code_changed_and_only_in_the_details() {
    let failed = checks(
        "ran",
        &[("cargo test", "passed", true), ("ruff", "failed", false)],
    );
    let (mut a, text) = footer(Some(failed), 160);
    assert!(
        text.contains("15s")
            && text.contains("10i")
            && text.contains("5o")
            && text.contains("Cost"),
        "{text}"
    );
    for needle in [
        "cargo test",
        "ruff",
        "passed",
        "failed",
        "code changed since",
        "no checks ran",
        "check",
    ] {
        assert!(!text.contains(needle), "{needle} in {text}");
    }
    event(
        &mut a,
        101,
        "session.checks",
        Some(SESSION),
        json!({"session_id": SESSION, "turn_id": "trn_1", "checks": checks("ran", &[("pytest", "failed", true)])}),
    );
    let text = draw(&mut a, 160, 36).1.join("\n");
    assert!(
        !text.contains("pytest") && !text.contains("failed") && !text.contains("changed since"),
        "{text}"
    );
    let index = a
        .blocks()
        .iter()
        .position(|b| b.kind == nexus_tui::timeline::BlockKind::Footer)
        .unwrap();
    let rect = a.hits.rect_of(&Target::Block(index)).unwrap();
    click(&mut a, rect.right() - 2, rect.y);
    let text = draw(&mut a, 160, 36).1.join("\n");
    assert!(
        text.contains("Turn details")
            && text.contains("15s")
            && text.contains("10i")
            && text.contains("Cost")
            && text.contains("Code changed since checks ran"),
        "{text}"
    );
    for needle in [
        "pytest",
        "cargo test",
        "ruff",
        "$ ",
        "in /r",
        "commit 9f2c0000",
        "no checks",
    ] {
        assert!(!text.contains(needle), "{needle} in {text}");
    }
    event(
        &mut a,
        102,
        "session.checks",
        Some(SESSION),
        json!({"session_id": SESSION, "turn_id": "trn_1", "checks": checks("ran", &[("pytest", "passed", false)])}),
    );
    // The open popover keeps what it opened with; reopening it shows the new record.
    click(&mut a, rect.right() - 2, rect.y);
    draw(&mut a, 160, 36);
    click(&mut a, rect.right() - 2, rect.y);
    let text = draw(&mut a, 160, 36).1.join("\n");
    assert!(
        text.contains("Turn details") && !text.contains("Code changed"),
        "{text}"
    );
}

#[test]
fn the_disk_banner_warns_pauses_hides_and_lists_folders() {
    let (mut a, _) = footer(None, 160);
    let gb = |x: f64| (x * 1024.0 * 1024.0 * 1024.0) as u64;
    let disk = |state: &str, free: f64| json!({"state": state, "free_bytes": gb(free)});
    event(&mut a, 101, "disk.space", None, disk("warning", 8.2));
    let text = draw(&mut a, 160, 36).1.join("\n");
    assert!(
        text.contains("Low disk space: 8.2 GB free")
            && text.contains("Show large build folders")
            && text.contains("hide"),
        "{text}"
    );
    let at = |a: &mut App, needle: &str| {
        let rows = draw(a, 160, 36).1;
        let y = rows.iter().position(|r| r.contains(needle)).unwrap();
        let x = rows[y][..rows[y].find(needle).unwrap()].chars().count();
        click(a, x as u16 + 1, y as u16);
    };
    at(&mut a, "Show large build folders");
    assert!(draw(&mut a, 160, 36)
        .1
        .join("\n")
        .contains("Measuring build folders"));
    let call = a.effects.iter().find_map(|e| match e {
        Effect::Api(c @ nexus_tui::actions::ApiCall::BuildFolders) => Some(c.clone()),
        _ => None,
    });
    let done = nexus_tui::actions::Done {
        usage: Some(json!({"disk": {"build_folders": [{"path": "/c/build/a", "bytes": gb(3.0)}]}})),
        ..Default::default()
    };
    a.apply_done(nexus_tui::actions::ActionDone {
        call: call.expect("asked once"),
        result: Ok(done),
    });
    let text = draw(&mut a, 160, 36).1.join("\n");
    assert!(
        text.contains("3.0 GB") && text.contains("/c/build/a"),
        "{text}"
    );
    a.effects.clear();
    press(&mut a, &["enter"]);
    assert!(a.effects.contains(&Effect::Copy("/c/build/a".into())));
    press(&mut a, &["esc"]);
    at(&mut a, "hide");
    assert!(!draw(&mut a, 160, 36).1.join("\n").contains("disk space"));
    event(&mut a, 102, "disk.space", None, disk("critical", 1.4));
    let text = draw(&mut a, 160, 36).1.join("\n");
    assert!(
        text.contains("Disk almost full: 1.4 GB free. New turns are paused.")
            && !text.contains("hide"),
        "{text}"
    );
    // `/api/info` is read before the snapshot that rebuilds the model.
    a.apply_sync(nexus_tui::sync::SyncMsg::Snapshot {
        snapshot: Box::new(common::snapshot()),
        cause: nexus_tui::sync::ResyncCause::Initial,
    });
    assert!(a
        .banners()
        .iter()
        .any(|b| b.text.starts_with("Disk almost full")));
    event(&mut a, 103, "disk.space", None, disk("ok", 40.0));
    assert!(!draw(&mut a, 160, 36).1.join("\n").contains("Disk almost"));
}

#[test]
fn a_turn_stopped_by_a_full_disk_says_so_and_offers_continue() {
    let mut a = with_turn(opts(Mode::Dark, Tier::TrueColor), (160, 36));
    let mut summary = fixture_summary("m", json!(null));
    summary["status"] = json!("failed");
    summary["error"] =
        json!({"kind": "disk_full", "message": "The disk is full. Free space, then continue."});
    summarize(&mut a, 100, summary);
    let text = draw(&mut a, 160, 36).1.join("\n");
    assert!(
        text.contains("The disk is full. Free space, then continue."),
        "{text}"
    );
    assert!(!text.contains("disk_full"), "{text}");
    assert!(a.hits.rect_of(&Target::Continue).is_some(), "{text}");
}
