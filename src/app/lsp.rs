//! Settings › Tools › Language servers: one switch for all, then Core's row per language (`GET /api/lsp`)
//! with its switch, its state and, when they apply, "Copy install command" and "Stop".

use std::time::{Duration, Instant};

use serde_json::Value;

use super::*;
use crate::actions::LspOp;
use crate::manifest::Row;

const SERVER: &str = "tools.lsp_server:";
const COPY: &str = "tools.lsp_copy:";
const STOP: &str = "tools.lsp_stop:";
const REFRESH: Duration = Duration::from_secs(5);
const RESTART_CORE: &str = "Restart Core to see language servers";

#[derive(Debug, Default)]
pub struct LspUi {
    /// The last `/api/lsp` payload.
    pub data: Option<Value>,
    /// Core has no `/api/lsp`; asked again only when Settings is next opened.
    pub unsupported: bool,
    /// The last read failed.
    pub error: Option<String>,
    /// The one request whose reply is wanted.
    inflight: Option<u64>,
    /// A switch or stop is in flight; repeats are ignored.
    acting: bool,
    /// Read again once the request in flight has answered.
    again: bool,
    asked_at: Option<Instant>,
    seq: u64,
}

pub fn display_name(language: &str) -> String {
    let mut chars = language.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn memory(mb: f64) -> String {
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else {
        format!("{mb:.0} MB")
    }
}

/// What one server row says about its process.
pub fn state_text(row: &Value) -> String {
    let state = row["state"].as_str().unwrap_or("");
    let mut text = match state {
        "disabled" => "Off".to_owned(),
        "not_installed" => "Not installed".into(),
        "ready" => "Ready to start".into(),
        "indexing" => "Indexing".into(),
        "running" => row["memory_mb"].as_f64().map_or_else(
            || "Running".into(),
            |mb| format!("Running \u{b7} {}", memory(mb)),
        ),
        "failed" => row["reason"]
            .as_str()
            .filter(|reason| !reason.is_empty())
            .map_or_else(|| "Failed".into(), |reason| format!("Failed: {reason}")),
        other => other.to_owned(),
    };
    let roots = row["roots"].as_array().map_or(0, Vec::len);
    if roots > 1 {
        text.push_str(&format!(" \u{b7} {roots} projects"));
    }
    text
}

fn install_command(row: &Value) -> Option<&str> {
    (row["state"] == "not_installed")
        .then(|| row["install_command"].as_str())
        .flatten()
        .filter(|command| !command.is_empty())
}

fn made(id: String, label: String, kind: &str, note: String) -> Row {
    Row {
        id,
        label,
        group: Some("Language servers".into()),
        kind: kind.into(),
        scope: Some("core".into()),
        clients: "both".into(),
        default: None,
        options: Vec::new(),
        command: None,
        unavailable_reason: None,
        note,
    }
}

/// Whether `id` is a row made here from Core's payload.
pub(super) fn is_lsp_row(id: &str) -> bool {
    id == "lsp.enabled"
        || id == "tools.lsp_servers"
        || [SERVER, COPY, STOP]
            .iter()
            .any(|prefix| id.starts_with(prefix))
}

impl App {
    pub(super) fn lsp_on(&self) -> bool {
        self.state
            .config
            .as_ref()
            .and_then(|c| c["values"]["lsp"]["enabled"].as_bool())
            .or_else(|| self.ui.lsp.data.as_ref()?["enabled"].as_bool())
            .unwrap_or(false)
    }

    fn lsp_server(&self, language: &str) -> Option<&Value> {
        self.ui.lsp.data.as_ref()?["servers"]
            .as_array()?
            .iter()
            .find(|row| row["language"] == language)
    }

    /// The rows the manifest's `tools.lsp_servers` entry stands for.
    pub(super) fn lsp_rows(&self) -> Vec<Row> {
        let info = |note: &str| {
            vec![made(
                "tools.lsp_servers".into(),
                "Languages".into(),
                "info",
                note.to_owned(),
            )]
        };
        if self.ui.lsp.unsupported {
            return info(RESTART_CORE);
        }
        if !self.lsp_on() {
            return Vec::new();
        }
        let Some(servers) = self
            .ui
            .lsp
            .data
            .as_ref()
            .and_then(|d| d["servers"].as_array())
        else {
            return info(if self.ui.lsp.error.is_some() {
                "Status unavailable"
            } else {
                "Loading status\u{2026}"
            });
        };
        let mut rows = Vec::new();
        for server in servers {
            let Some(language) = server["language"].as_str() else {
                rows.push(made(
                    "tools.lsp_servers".into(),
                    "Configuration error".into(),
                    "info",
                    server["reason"]
                        .as_str()
                        .unwrap_or("Invalid settings")
                        .into(),
                ));
                continue;
            };
            rows.push(made(
                format!("{SERVER}{language}"),
                display_name(language),
                "toggle",
                state_text(server),
            ));
            if install_command(server).is_some() {
                rows.push(made(
                    format!("{COPY}{language}"),
                    format!("Copy {} install command", display_name(language)),
                    "action",
                    String::new(),
                ));
            }
            if matches!(server["state"].as_str(), Some("running" | "indexing")) {
                rows.push(made(
                    format!("{STOP}{language}"),
                    format!("Stop {}", display_name(language)),
                    "action",
                    String::new(),
                ));
            }
        }
        rows
    }

    /// The current option of a language's switch.
    pub(super) fn lsp_switch(&self, id: &str) -> Option<bool> {
        if id == "lsp.enabled" {
            return Some(self.lsp_on());
        }
        let row = self.lsp_server(id.strip_prefix(SERVER)?)?;
        row["enabled"].as_bool()
    }

    pub(super) fn lsp_apply(&mut self, id: &str, on: bool) {
        if id == "lsp.enabled" {
            self.patch_config_value("lsp.enabled", Value::Bool(on));
        } else if let Some(language) = id.strip_prefix(SERVER) {
            self.lsp_act(LspOp::Set {
                language: language.to_owned(),
                enabled: on,
            });
        }
    }

    /// Enter on a "Copy install command" or "Stop" row.
    pub(super) fn lsp_activate(&mut self, id: &str) {
        if let Some(language) = id.strip_prefix(COPY) {
            let Some(command) = self.lsp_server(language).and_then(install_command) else {
                return;
            };
            let command = command.to_owned();
            self.effects.push(Effect::Copy(command));
            self.toast(Level::Success, "Install command copied");
        } else if let Some(language) = id.strip_prefix(STOP) {
            self.lsp_act(LspOp::Stop {
                language: language.to_owned(),
            });
        }
    }

    fn lsp_send(&mut self, op: LspOp) {
        let lsp = &mut self.ui.lsp;
        lsp.seq += 1;
        lsp.inflight = Some(lsp.seq);
        lsp.asked_at = Some(self.clock);
        let seq = lsp.seq;
        self.api(ApiCall::Lsp { op, seq });
    }

    fn lsp_act(&mut self, op: LspOp) {
        if !self.ui.lsp.acting {
            self.ui.lsp.acting = true;
            // Supersedes a read in flight, whose answer may predate this write.
            self.lsp_send(op);
        }
    }

    /// Read the rows again, after the request in flight if there is one.
    pub(super) fn lsp_reload(&mut self) {
        if self.ui.lsp.unsupported {
        } else if self.ui.lsp.inflight.is_some() {
            self.ui.lsp.again = true;
        } else {
            self.lsp_send(LspOp::List);
        }
    }

    /// Settings was opened: forget requests and an old Core's answer, then read.
    pub(super) fn lsp_opened(&mut self) {
        let lsp = &mut self.ui.lsp;
        lsp.unsupported = false;
        lsp.inflight = None;
        lsp.acting = false;
        lsp.again = false;
        self.lsp_send(LspOp::List);
    }

    pub(super) fn lsp_tick(&mut self) {
        let visible = self.ui.view == View::Settings
            && !self.ui.settings_search_active
            && self.settings_open_page().is_none()
            && self
                .settings_section()
                .is_some_and(|section| section.id == "tools");
        let due = self
            .ui
            .lsp
            .asked_at
            .is_none_or(|at| self.clock.saturating_duration_since(at) >= REFRESH);
        if visible && due && self.ui.lsp.inflight.is_none() && self.lsp_on() {
            self.lsp_reload();
        }
    }

    fn selected_setting(&self) -> Option<String> {
        let at = *self.settings_rows().get(self.ui.settings_row)?;
        match self.settings_items().into_iter().nth(at)? {
            SettingsItem::Row { row, .. } => Some(row.id),
            _ => None,
        }
    }

    /// Keep the cursor on its row when rows appear or disappear above or under it.
    fn reselect_setting(&mut self, id: &str) {
        let ids: Vec<String> = self
            .settings_items()
            .into_iter()
            .filter_map(|item| match item {
                SettingsItem::Row { row, .. } => Some(row.id),
                _ => None,
            })
            .collect();
        let owner = id
            .split_once(':')
            .map(|(_, language)| format!("{SERVER}{language}"));
        let found = ids.iter().position(|row| row == id).or_else(|| {
            ids.iter()
                .position(|row| Some(row.as_str()) == owner.as_deref())
        });
        if let Some(found) = found {
            self.ui.settings_row = found;
        }
    }

    /// Apply a reply. Returns whether anything on screen changed.
    pub(super) fn lsp_done(
        &mut self,
        op: &LspOp,
        seq: u64,
        result: Result<crate::actions::Done, String>,
    ) -> bool {
        if self.ui.lsp.inflight != Some(seq) {
            return false;
        }
        self.ui.lsp.inflight = None;
        let acted = *op != LspOp::List;
        if acted {
            self.ui.lsp.acting = false;
        }
        let selected = self.selected_setting();
        let mut changed = false;
        match result {
            Ok(done) if done.lsp_missing => {
                changed = !self.ui.lsp.unsupported;
                self.ui.lsp.unsupported = true;
                self.ui.lsp.again = false;
            }
            Ok(done) => {
                // A stop also answers with `stopped`, which is not part of the rows.
                let data = done.lsp.map(|mut data| {
                    if let Some(map) = data.as_object_mut() {
                        map.remove("stopped");
                    }
                    data
                });
                changed = self.ui.lsp.data != data || self.ui.lsp.error.is_some();
                self.ui.lsp.data = data;
                self.ui.lsp.error = None;
            }
            Err(error) => {
                if acted {
                    self.toast(
                        Level::Error,
                        format!("Language server change failed: {error}"),
                    );
                    self.ui.lsp.again = true;
                    changed = true;
                } else if self.ui.lsp.error.is_none() {
                    self.toast(
                        Level::Error,
                        format!("Language servers could not be read: {error}"),
                    );
                    self.ui.lsp.error = Some(error);
                    changed = true;
                }
            }
        }
        if changed {
            if let Some(id) = selected {
                self.reselect_setting(&id);
            }
        }
        if std::mem::take(&mut self.ui.lsp.again) {
            self.lsp_reload();
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::actions::Done;
    use crate::theme::{Mode, Options, Theme, Tier};

    fn app(on: bool) -> App {
        let options = Options {
            mode: Mode::Dark,
            tier: Tier::TrueColor,
            ascii: false,
            reduced_motion: true,
        };
        let mut app = App::new(AppState::new(), Theme::new(options), (100, 60));
        app.state.config = Some(json!({"revision": "r", "values": {"lsp": {"enabled": on}}}));
        app.ui.view = View::Settings;
        app.ui.settings_section = "tools".into();
        app.ui.settings_nav_focus = false;
        app
    }

    fn server(language: &str, state: &str) -> Value {
        json!({"language": language, "enabled": state != "disabled", "state": state,
            "memory_mb": null, "root": null, "reason": null,
            "install_command": format!("install {language}"), "server": "x"})
    }

    fn payload() -> Value {
        let mut running = server("rust", "running");
        running["memory_mb"] = json!(640);
        running["roots"] = json!(["/a", "/b"]);
        let mut failed = server("go", "failed");
        failed["reason"] = json!("exited with status 2");
        json!({"enabled": true, "servers": [server("python", "not_installed"), running,
            server("zig", "indexing"), failed, server("lua", "ready"), server("ocaml", "disabled")]})
    }

    fn sent(app: &mut App) -> Vec<(LspOp, u64)> {
        app.effects
            .drain(..)
            .filter_map(|effect| match effect {
                Effect::Api(ApiCall::Lsp { op, seq }) => Some((op, seq)),
                _ => None,
            })
            .collect()
    }

    fn answer(app: &mut App, op: LspOp, seq: u64, result: Result<Value, &str>) {
        app.apply_done(ActionDone {
            call: ApiCall::Lsp { op, seq },
            result: result
                .map(|data| Done {
                    lsp: Some(data),
                    ..Done::default()
                })
                .map_err(str::to_owned),
        });
    }

    fn loaded(data: Value) -> App {
        let mut app = app(true);
        app.lsp_opened();
        let (op, seq) = sent(&mut app).remove(0);
        answer(&mut app, op, seq, Ok(data));
        app
    }

    fn rows(app: &App) -> Vec<Row> {
        app.settings_items()
            .into_iter()
            .filter_map(|item| match item {
                SettingsItem::Row { row, .. } if is_lsp_row(&row.id) => Some(*row),
                _ => None,
            })
            .collect()
    }

    fn ids(app: &App) -> Vec<String> {
        rows(app).into_iter().map(|row| row.id).collect()
    }

    fn press(app: &mut App, id: &str) {
        let row = app.settings_row_by_id(id).expect(id);
        app.settings_activate_row(row);
    }

    fn select(app: &mut App, id: &str) {
        app.ui.settings_row = app
            .settings_items()
            .into_iter()
            .filter_map(|item| match item {
                SettingsItem::Row { row, .. } => Some(row.id),
                _ => None,
            })
            .position(|row| row == id)
            .expect(id);
    }

    fn screen(app: &mut App, w: u16, h: u16) -> String {
        app.set_size(w, h);
        crate::render::render_text(app, w, h).join("\n")
    }

    #[test]
    fn every_state_has_its_text_and_actions() {
        let app = loaded(payload());
        let got: Vec<(String, String)> = rows(&app)
            .into_iter()
            .skip(1)
            .map(|row| (row.id.replace("tools.lsp_", ""), row.note))
            .collect();
        let want = [
            ("server:python", "Not installed"),
            ("copy:python", ""),
            ("server:rust", "Running \u{b7} 640 MB \u{b7} 2 projects"),
            ("stop:rust", ""),
            ("server:zig", "Indexing"),
            ("stop:zig", ""),
            ("server:go", "Failed: exited with status 2"),
            ("server:lua", "Ready to start"),
            ("server:ocaml", "Off"),
        ];
        assert_eq!(got, want.map(|(a, b)| (a.to_owned(), b.to_owned())));
        let labels: Vec<String> = rows(&app).into_iter().map(|row| row.label).collect();
        for label in ["Language servers", "Python", "Rust", "Zig", "Ocaml"] {
            assert!(labels.iter().any(|l| l == label), "{label}");
        }
    }

    #[test]
    fn action_rows_name_their_language() {
        let app = loaded(
            json!({"enabled": true, "servers": [server("python", "running"),
            server("rust", "running"), server("go", "not_installed")]}),
        );
        let labels: Vec<String> = rows(&app)
            .into_iter()
            .filter(|row| row.kind == "action")
            .map(|row| row.label)
            .collect();
        assert_eq!(
            labels,
            ["Stop Python", "Stop Rust", "Copy Go install command"]
        );
    }

    #[test]
    fn global_off_shows_only_the_switch() {
        let mut app = loaded(payload());
        app.state.config = Some(json!({"revision": "r", "values": {"lsp": {"enabled": false}}}));
        assert_eq!(ids(&app), ["lsp.enabled"]);
        assert!(!screen(&mut app, 100, 60).contains("Python"));
    }

    #[test]
    fn a_process_still_running_while_disabled_shows_its_live_state() {
        let mut row = server("rust", "running");
        row["enabled"] = json!(false);
        row["memory_mb"] = json!(1536);
        let app = loaded(json!({"enabled": true, "servers": [row]}));
        assert_eq!(rows(&app)[1].note, "Running \u{b7} 1.5 GB");
        assert_eq!(app.lsp_switch("tools.lsp_server:rust"), Some(false));
        assert!(ids(&app).contains(&"tools.lsp_stop:rust".to_owned()));
    }

    #[test]
    fn a_config_error_row_has_its_reason_and_no_switch() {
        let mut bad = server("x", "failed");
        bad["language"] = Value::Null;
        bad["reason"] = json!("lsp.servers.x: command is required");
        let mut app = loaded(json!({"enabled": true, "servers": [bad]}));
        assert_eq!(ids(&app), ["lsp.enabled", "tools.lsp_servers"]);
        let row = rows(&app).remove(1);
        assert_eq!(row.note, "lsp.servers.x: command is required");
        assert!(app.settings_segments(&row).is_none());
        press(&mut app, "tools.lsp_servers");
        assert!(sent(&mut app).is_empty());
    }

    #[test]
    fn switches_stop_and_copy_send_once_and_keep_the_global_switch() {
        let mut app = loaded(payload());
        press(&mut app, "tools.lsp_copy:python");
        assert!(app
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Copy(text) if text == "install python")));
        app.effects.clear();

        let stop = app.settings_row_by_id("tools.lsp_stop:rust").unwrap();
        app.settings_change_row(stop, 1);
        assert!(sent(&mut app).is_empty(), "arrows do not stop");

        press(&mut app, "tools.lsp_stop:rust");
        press(&mut app, "tools.lsp_stop:rust");
        press(&mut app, "tools.lsp_server:lua");
        let calls = sent(&mut app);
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0].0,
            LspOp::Stop {
                language: "rust".into()
            }
        );
        let mut after = payload();
        after["servers"][1] = server("rust", "ready");
        after["stopped"] = json!(2);
        answer(&mut app, calls[0].0.clone(), calls[0].1, Ok(after));
        assert!(!ids(&app).contains(&"tools.lsp_stop:rust".to_owned()));
        assert!(app.lsp_on());

        press(&mut app, "tools.lsp_server:lua");
        assert_eq!(
            sent(&mut app)[0].0,
            LspOp::Set {
                language: "lua".into(),
                enabled: false
            }
        );
    }

    #[test]
    fn a_failed_action_says_so_and_reads_the_actual_state() {
        let mut app = loaded(payload());
        press(&mut app, "tools.lsp_server:lua");
        let (op, seq) = sent(&mut app).remove(0);
        answer(&mut app, op, seq, Err("boom"));
        assert_eq!(app.lsp_switch("tools.lsp_server:lua"), Some(true));
        assert_eq!(sent(&mut app)[0].0, LspOp::List);
        assert!(screen(&mut app, 100, 60).contains("boom"));
    }

    #[test]
    fn refresh_runs_only_while_visible_without_overlap_or_needless_redraw() {
        let mut app = loaded(payload());
        let start = app.clock;
        app.tick(start + Duration::from_secs(4));
        assert!(sent(&mut app).is_empty());
        app.tick(start + Duration::from_secs(6));
        let calls = sent(&mut app);
        assert_eq!(calls.len(), 1);
        app.tick(start + Duration::from_secs(20));
        assert!(sent(&mut app).is_empty(), "one request at a time");
        answer(&mut app, LspOp::List, calls[0].1, Ok(payload()));
        assert!(app.ui.quiet_done, "an unchanged answer owes no frame");

        app.ui.settings_section = "appearance".into();
        app.tick(start + Duration::from_secs(30));
        app.ui.settings_section = "tools".into();
        app.ui.view = View::Session;
        app.tick(start + Duration::from_secs(40));
        assert!(sent(&mut app).is_empty());

        app.ui.view = View::Settings;
        app.state.config = Some(json!({"revision": "r", "values": {"lsp": {"enabled": false}}}));
        app.tick(start + Duration::from_secs(50));
        assert!(sent(&mut app).is_empty());
    }

    #[test]
    fn a_changed_global_switch_reads_the_rows_again() {
        let mut app = loaded(payload());
        app.apply_sync_tracked(crate::sync::SyncMsg::Config(Ok(
            json!({"revision": "s", "values": {"lsp": {"enabled": false}}}),
        )));
        assert_eq!(sent(&mut app).len(), 1);
    }

    #[test]
    fn the_cursor_stays_on_its_row_when_rows_change() {
        let mut app = loaded(payload());
        select(&mut app, "tools.lsp_server:go");
        let now = app.clock + Duration::from_secs(6);
        app.tick(now);
        let (op, seq) = sent(&mut app).remove(0);
        let mut next = payload();
        next["servers"][1] = server("rust", "ready");
        answer(&mut app, op, seq, Ok(next));
        assert_eq!(
            app.selected_setting().as_deref(),
            Some("tools.lsp_server:go")
        );
    }

    #[test]
    fn an_old_core_is_told_to_restart_and_not_asked_again() {
        let mut app = app(true);
        app.lsp_opened();
        let (op, seq) = sent(&mut app).remove(0);
        app.apply_done(ActionDone {
            call: ApiCall::Lsp { op, seq },
            result: Ok(Done {
                lsp_missing: true,
                ..Done::default()
            }),
        });
        assert_eq!(ids(&app), ["tools.lsp_servers"]);
        assert!(screen(&mut app, 100, 60).contains(RESTART_CORE));
        app.tick(app.clock + Duration::from_secs(60));
        assert!(sent(&mut app).is_empty());
    }

    #[test]
    fn narrow_screens_keep_every_name_and_state() {
        for row in ["python", "go", "ocaml"] {
            let mut app = loaded(payload());
            select(&mut app, &format!("tools.lsp_server:{row}"));
            let text = screen(&mut app, 48, 60);
            let want = match row {
                "python" => ["Python", "Not installed", "Copy Python install command"],
                "go" => ["Go", "exited with status", "Indexing"],
                _ => ["Ocaml", "Off", "Lua"],
            };
            for want in want {
                assert!(text.contains(want), "{row}: {want}\n{text}");
            }
        }
    }
}
