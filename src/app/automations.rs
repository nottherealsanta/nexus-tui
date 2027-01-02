//! The Automations list (plan 56, docs/automations.md): every automation of
//! this project (or of all projects) with its schedule and last check, as the
//! shared entry list. Enter opens an automation's details and recent checks,
//! Space pauses or resumes it, `r` checks it now, `o` opens its newest run and
//! `a` switches between this project and all projects. NSH's
//! `src/ui/automations.tsx` is the same list.

use super::*;

impl App {
    /// Open the list and read it from Core.
    pub(crate) fn open_automations(&mut self) {
        self.open_overlay(OverlayKind::Automations {
            all: false,
            selected: 0,
            open: None,
            top: 0,
        });
        self.refresh_automations();
    }

    fn automations_all(&self) -> Option<bool> {
        match self.ui.overlay.as_ref().map(|o| &o.kind) {
            Some(OverlayKind::Automations { all, .. }) => Some(*all),
            _ => None,
        }
    }

    /// Read the list again (and the open automation's details), if the list is open.
    pub(crate) fn refresh_automations(&mut self) {
        let Some(all) = self.automations_all() else {
            return;
        };
        let project = if all { None } else { self.current_project() };
        self.api(ApiCall::Automations { project });
        if let Some(id) = self.open_automation_id() {
            self.api(ApiCall::AutomationDetail { id });
        }
    }

    /// Whether the rail shows its Automations button: some automation exists.
    pub(crate) fn rail_has_automations(&self) -> bool {
        self.ui.rail_automations > 0
    }

    /// The automations as the list shows them, in order.
    pub(crate) fn automation_entries(&self) -> Vec<&Value> {
        self.ui
            .automations
            .as_ref()
            .map(|list| list.iter().collect())
            .unwrap_or_default()
    }

    fn selected_automation(&self) -> Option<&Value> {
        match self.ui.overlay.as_ref().map(|o| &o.kind) {
            Some(OverlayKind::Automations { selected, .. }) => {
                self.automation_entries().get(*selected).copied()
            }
            _ => None,
        }
    }

    fn open_automation_id(&self) -> Option<String> {
        match self.ui.overlay.as_ref().map(|o| &o.kind) {
            Some(OverlayKind::Automations { open: Some(i), .. }) => self
                .automation_entries()
                .get(*i)
                .and_then(|a| a["id"].as_str())
                .map(str::to_owned),
            _ => None,
        }
    }

    /// Open or close an automation's details (`None`: the selected one), reading them the first time.
    pub(crate) fn automation_entry_toggle(&mut self, index: Option<usize>) {
        let total = self.automation_entries().len();
        if total == 0 {
            return;
        }
        let Some(Overlay {
            kind:
                OverlayKind::Automations {
                    selected,
                    open,
                    top,
                    ..
                },
            ..
        }) = self.ui.overlay.as_mut()
        else {
            return;
        };
        let index = index.unwrap_or(*selected).min(total - 1);
        *selected = index;
        *top = 0;
        *open = (*open != Some(index)).then_some(index);
        if open.is_some() {
            if let Some(id) = self.open_automation_id() {
                self.api(ApiCall::AutomationDetail { id });
            }
        }
    }

    /// Pause or resume, run now, from the selected entry or a click (`index`).
    pub(crate) fn automation_action(&mut self, index: Option<usize>, action: &str) {
        let entry = match index {
            Some(i) => self.automation_entries().get(i).copied(),
            None => self.selected_automation(),
        };
        let Some(entry) = entry else {
            return;
        };
        let Some(id) = entry["id"].as_str().map(str::to_owned) else {
            return;
        };
        if entry["error"].as_str().is_some() {
            self.toast(Level::Warning, "Fix the automation's file first");
            return;
        }
        let action = match action {
            "toggle" if entry["paused"].as_bool() == Some(true) => "resume",
            "toggle" if entry["enabled"].as_bool() == Some(false) => {
                self.toast(
                    Level::Info,
                    "This automation is off in its file (enabled: false)",
                );
                return;
            }
            "toggle" => "pause",
            other => other,
        };
        self.api(ApiCall::AutomationAction {
            id,
            action: action.to_owned(),
        });
    }

    /// Open the newest session the selected automation started.
    fn open_newest_run(&mut self) {
        let Some(id) = self
            .selected_automation()
            .and_then(|a| a["last"]["sessions"].as_array())
            .and_then(|sessions| sessions.last())
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            self.toast(Level::Info, "No run yet");
            return;
        };
        self.close_overlay();
        self.open_session(&id);
    }

    /// Open the selected automation's file in the editor, when it is one of the files the explorer shows.
    fn edit_automation(&mut self) {
        let Some(path) = self
            .selected_automation()
            .and_then(|a| a["path"].as_str())
            .map(str::to_owned)
        else {
            return;
        };
        let relative = self.files_root().and_then(|root| {
            std::path::Path::new(&path)
                .strip_prefix(&root)
                .ok()
                .map(|p| p.to_string_lossy().into_owned())
        });
        let Some(relative) = relative.filter(|p| !p.is_empty()) else {
            self.toast(Level::Info, format!("Not in this project's files: {path}"));
            return;
        };
        self.close_overlay();
        self.open_project_file(relative);
    }

    /// Ask before deleting the selected automation's file and its history.
    fn ask_delete_automation(&mut self) {
        let Some(a) = self.selected_automation() else {
            return;
        };
        let Some(id) = a["id"].as_str().map(str::to_owned) else {
            return;
        };
        let name = a["name"].as_str().unwrap_or("automation").to_owned();
        let path = a["path"].as_str().unwrap_or("").to_owned();
        self.ui.dialog = Some(Dialog::new(
            "Delete automation",
            vec![
                format!("Delete {name}?"),
                format!("Removes {path} and its check history."),
                "This cannot be undone.".into(),
            ],
            "Cancel",
            "Delete",
            true,
            Confirmed::DeleteAutomation { id },
            0,
            self.restore_point(),
        ));
    }

    /// The delete was confirmed: close the open entry and delete it.
    pub(crate) fn delete_automation(&mut self, id: String) {
        if let Some(Overlay {
            kind: OverlayKind::Automations { open, top, .. },
            ..
        }) = self.ui.overlay.as_mut()
        {
            *open = None;
            *top = 0;
        }
        self.ui.automation_details.remove(&id);
        self.api(ApiCall::AutomationAction {
            id,
            action: "delete".into(),
        });
    }

    /// The list's own keys; the arrows and Esc are the shared overlay keys.
    pub(crate) fn automations_key(&mut self, name: &str) -> bool {
        match name {
            "enter" => self.automation_entry_toggle(None),
            "space" => self.automation_action(None, "toggle"),
            "r" => self.automation_action(None, "run"),
            "o" => self.open_newest_run(),
            "e" => self.edit_automation(),
            "d" => self.ask_delete_automation(),
            "a" => {
                if let Some(Overlay {
                    kind:
                        OverlayKind::Automations {
                            all,
                            selected,
                            open,
                            top,
                        },
                    ..
                }) = self.ui.overlay.as_mut()
                {
                    *all = !*all;
                    *selected = 0;
                    *open = None;
                    *top = 0;
                }
                self.ui.automations = None;
                self.refresh_automations();
            }
            _ => return false,
        }
        true
    }

    /// An automation told the user something (its run's `notify`, or Nexus's notice of a failure): a notice that
    /// opens the run, a terminal notification unless they are off or the run is in view, and the input cue.
    /// A General agent's run only leaves the notice.
    pub(crate) fn automation_notified(&mut self, data: &Value) {
        let level = match data["level"].as_str() {
            Some("error") => Level::Error,
            Some("warning") => Level::Warning,
            _ => Level::Info,
        };
        let title = data["title"].as_str().unwrap_or("Automation");
        let message = data["message"].as_str().unwrap_or("");
        let session = data["session"].as_str().map(str::to_owned);
        let general = session
            .as_deref()
            .is_some_and(|id| self.general_session(id));
        let in_view = session.is_some() && self.viewed_id() == session.as_deref();
        if !in_view && !general && self.ui.notify != Notify::Off {
            self.effects
                .push(Effect::Notify(format!("Nexus: {title}: {message}")));
        }
        if self.ui.sound && !general {
            self.effects.push(Effect::Sound(Sound::Input));
        }
        let now = self.clock;
        self.ui
            .alerts
            .push_for(level, format!("{title}\n{message}"), session, now);
        self.refresh_automations();
    }

    /// Core's answers for the list, its details and its actions.
    pub(crate) fn automations_done(&mut self, done: &ActionDone) {
        match (&done.call, &done.result) {
            (ApiCall::Automations { project: None }, Ok(result))
                if !self.automations_all().unwrap_or(false) =>
            {
                self.ui.rail_automations = result
                    .automations
                    .as_ref()
                    .and_then(|v| v["automations"].as_array())
                    .map_or(0, Vec::len);
            }
            (ApiCall::Automations { project }, Ok(result)) => {
                if project.is_none() {
                    self.ui.rail_automations = result
                        .automations
                        .as_ref()
                        .and_then(|v| v["automations"].as_array())
                        .map_or(0, Vec::len);
                }
                self.ui.automations_error = None;
                self.ui.automations = result
                    .automations
                    .as_ref()
                    .and_then(|v| v["automations"].as_array().cloned());
            }
            (ApiCall::Automations { .. }, Err(error)) => {
                self.ui.automations_error = Some(error.clone());
            }
            (ApiCall::AutomationDetail { id }, Ok(result)) => {
                if let Some(detail) = result.automation.clone() {
                    self.ui.automation_details.insert(id.clone(), detail);
                }
            }
            (ApiCall::AutomationAction { .. }, _) => self.refresh_automations(),
            _ => {}
        }
    }
}

/// A firing's outcome as one line: `started · 2 sessions`, `skipped · nothing new since the last run`.
pub(crate) fn firing_outcome(firing: &Value) -> String {
    let status = firing["status"].as_str().unwrap_or("unknown");
    let sessions = firing["sessions"].as_array().map_or(0, Vec::len);
    match (status, firing["reason"].as_str()) {
        ("started", _) => format!(
            "started · {sessions} {}",
            if sessions == 1 { "session" } else { "sessions" }
        ),
        (status, Some(reason)) => format!("{status} · {reason}"),
        (status, None) => status.to_owned(),
    }
}

/// Lines of a model's input or answer shown in an automation's details.
const MODEL_LINES: usize = 12;

/// At most `max` lines of `text`, the last saying how many more there are.
fn clip_lines(text: &str, max: usize) -> Vec<String> {
    let all: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = all.iter().take(max).map(|l| (*l).to_owned()).collect();
    if all.len() > max {
        out.push(format!("… {} more lines", all.len() - max));
    }
    out
}

/// What a firing's condition found: `3 matched · 1 new: PROJ-1`.
pub(crate) fn condition_result(data: &Value) -> Option<String> {
    let matched = data["matched"].as_u64()?;
    let mut out = format!("{matched} matched");
    if let Some(new) = data["new"].as_u64() {
        out.push_str(&format!(" · {new} new"));
    }
    let keys: Vec<&str> = data["matches"]
        .as_array()
        .map(|m| m.iter().filter_map(|m| m["key"].as_str()).collect())
        .unwrap_or_default();
    if !keys.is_empty() {
        out.push_str(": ");
        out.push_str(&keys.iter().take(5).copied().collect::<Vec<_>>().join(", "));
        if keys.len() > 5 {
            out.push_str(&format!(" +{} more", keys.len() - 5));
        }
    }
    Some(out)
}

/// Everything shown when an automation's entry opens; NSH's `automationDetails` writes the same lines.
pub(crate) fn automation_details(summary: &Value, detail: Option<&Value>) -> String {
    let mut lines = Vec::new();
    let clock = |at: &Value| {
        at.as_f64()
            .and_then(crate::timeline::local_clock)
            .unwrap_or_else(|| "?".to_owned())
    };
    if let Some(error) = summary["error"].as_str() {
        lines.push(format!("Error: {error}"));
        lines.push(format!("File: {}", summary["path"].as_str().unwrap_or("")));
        return lines.join("\n");
    }
    let next = if summary["active"].as_bool() == Some(true) {
        summary["next_due"]
            .as_f64()
            .map(|_| format!(" · next {}", clock(&summary["next_due"])))
            .unwrap_or_default()
    } else {
        String::new()
    };
    lines.push(format!(
        "Schedule: {}{next}",
        summary["schedule"].as_str().unwrap_or("")
    ));
    lines.push(match summary["condition"]["summary"].as_str() {
        Some(condition) => format!("Condition: {condition}"),
        None => "Condition: none (every check runs the prompt)".to_owned(),
    });
    lines.push(format!(
        "Repeat: {} · Batch: {} · Runs in: {}",
        summary["repeat"].as_str().unwrap_or("new"),
        summary["batch"].as_str().unwrap_or("one"),
        summary["run_in"].as_str().unwrap_or("checkout")
    ));
    let limits = &summary["limits"];
    let tokens = limits["tokens"].as_u64().unwrap_or(0);
    lines.push(format!(
        "Limits: {} steps · {} min · {}",
        limits["steps"].as_u64().unwrap_or(0),
        limits["minutes"].as_u64().unwrap_or(0),
        if tokens == 0 {
            "no token cap".to_owned()
        } else {
            format!("{tokens} tokens")
        }
    ));
    lines.push(format!(
        "Agent: {} · Model: {}",
        summary["agent"].as_str().unwrap_or("default"),
        summary["model"].as_str().unwrap_or("default")
    ));
    lines.push(format!("File: {}", summary["path"].as_str().unwrap_or("")));
    lines.push(String::new());
    match detail.and_then(|d| d["firings"].as_array()) {
        None => lines.push("Recent checks: loading…".to_owned()),
        Some(firings) if firings.is_empty() => lines.push("Recent checks: none yet".to_owned()),
        Some(firings) => {
            lines.push("Recent checks:".to_owned());
            for firing in firings.iter().take(10) {
                lines.push(format!(
                    "  {} {}{}",
                    clock(&firing["started"]),
                    firing_outcome(firing),
                    if firing["trigger"].as_str() == Some("manual") {
                        " (run now)"
                    } else {
                        ""
                    }
                ));
                if let Some(result) = condition_result(&firing["data"]) {
                    lines.push(format!("      {result}"));
                }
                for note in firing["data"]["notifications"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    lines.push(format!(
                        "      notified: {}: {}",
                        note["title"].as_str().unwrap_or(""),
                        note["message"].as_str().unwrap_or("")
                    ));
                }
            }
            // The newest model call (a plain-words check or a grouping), as the model read and answered it.
            let asked = firings.iter().find_map(|f| {
                [("check", "Plain-words check"), ("grouping", "Grouping")]
                    .into_iter()
                    .find(|(key, _)| f["data"][*key].is_object())
                    .map(|(key, label)| (label, &f["data"][key]))
            });
            if let Some((label, record)) = asked {
                lines.push(String::new());
                lines.push(format!(
                    "Last {} by {}:",
                    label.to_lowercase(),
                    record["model"].as_str().unwrap_or("a model")
                ));
                for (name, key) in [("Asked", "input"), ("Answered", "answer")] {
                    lines.push(format!("  {name}:"));
                    lines.extend(
                        clip_lines(record[key].as_str().unwrap_or(""), MODEL_LINES)
                            .into_iter()
                            .map(|l| format!("    {l}")),
                    );
                }
            }
        }
    }
    lines.join("\n")
}
