//! The `/schedule` modal: schedule a message for a new agent session, and
//! list, cancel or send-now the pending ones (docs/scheduled-sends.md). Its
//! project, agent, model and effort choices live in the modal and never touch
//! the current session or the new-session draft.

use super::*;
use crate::ui::{ScheduleFocus, SchedulePreset, ScheduleUi};

/// Pending rows the modal shows at once.
pub(crate) const SCHEDULE_LIST_ROWS: usize = 5;

/// Whether a record belongs in the lists: pending, or failed and not dismissed. Sent, cancelled
/// and dismissed records leave.
pub(crate) fn scheduled_listed(entry: &Value) -> bool {
    entry["dismissed"].as_bool() != Some(true)
        && matches!(entry["state"].as_str(), Some("pending" | "failed"))
}

/// The name to show for a scheduled send's project: the name stored at create time, then this
/// client's project name, then the raw id.
pub(crate) fn scheduled_project_name(app: &App, entry: &Value) -> String {
    entry["project_name"]
        .as_str()
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            entry["project"]
                .as_str()
                .and_then(|id| app.state.model.projects.get(id))
                .map(|p| p.name.clone())
        })
        .or_else(|| entry["project"].as_str().map(str::to_owned))
        .unwrap_or_else(|| "Unknown project".to_owned())
}

impl App {
    /// Open the modal on the current project and read the pending list.
    pub(crate) fn open_schedule(&mut self) {
        let Some(project) = self.current_project() else {
            self.toast(Level::Info, "Open a project to schedule a message");
            return;
        };
        let draft = &self.ui.draft;
        let pick = |value: &Option<String>| {
            value
                .as_deref()
                .filter(|v| !v.is_empty())
                .unwrap_or_default()
                .to_owned()
        };
        let schedule = ScheduleUi {
            project,
            agent: pick(&draft.agent),
            model: pick(&draft.model),
            effort: pick(&draft.effort),
            now: now_secs() as u64,
            ..ScheduleUi::default()
        };
        self.open_overlay(OverlayKind::Schedule(schedule));
        self.refresh_scheduled_sends();
    }

    pub(crate) fn schedule_ui(&self) -> Option<&ScheduleUi> {
        match self.ui.overlay.as_ref().map(|o| &o.kind) {
            Some(OverlayKind::Schedule(schedule)) => Some(schedule),
            _ => None,
        }
    }

    pub(crate) fn schedule_ui_mut(&mut self) -> Option<&mut ScheduleUi> {
        match self.ui.overlay.as_mut().map(|o| &mut o.kind) {
            Some(OverlayKind::Schedule(schedule)) => Some(schedule),
            _ => None,
        }
    }

    /// The pending scheduled sends as the list shows them.
    pub(crate) fn scheduled_sends(&self) -> &[Value] {
        self.ui.scheduled_sends.as_deref().unwrap_or(&[])
    }

    /// Read the pending list from Core, if the modal is open.
    pub(crate) fn refresh_scheduled_sends(&mut self) {
        if self.schedule_ui().is_none() && !self.scheduled_open() {
            return;
        }
        self.ui.scheduled_sends = None;
        self.ui.scheduled_sends_error = None;
        self.api(ApiCall::ScheduledSends);
    }

    fn schedule_agents(&self) -> Vec<String> {
        let mut out = vec![String::new()];
        for agent in &self.state.agents {
            if !matches!(agent["mode"].as_str(), Some("all" | "primary")) {
                continue;
            }
            if let Some(name) = agent["name"].as_str().filter(|n| !n.is_empty()) {
                if !out.iter().any(|o| o == name) {
                    out.push(name.to_owned());
                }
            }
        }
        out
    }

    fn schedule_models(&self) -> Vec<String> {
        let mut out = vec![String::new()];
        for model in &self.state.models {
            if model["zmx"].as_bool() == Some(true) {
                continue;
            }
            if let Some(reference) = model["ref"].as_str().filter(|r| !r.is_empty()) {
                if !out.iter().any(|o| o == reference) {
                    out.push(reference.to_owned());
                }
            }
        }
        out
    }

    /// The effort levels for the modal's model, from the same catalog the
    /// new-session effort picker reads; `low`..`high` when it lists none.
    fn schedule_efforts(&self, model: &str) -> Vec<String> {
        let mut out = vec![String::new()];
        let effective = if model.is_empty() {
            self.effective_model(None)
        } else {
            model.to_owned()
        };
        let mut levels = self.model_efforts(&effective);
        if levels.is_empty() {
            levels = ["low", "medium", "high"]
                .iter()
                .map(|s| (*s).to_owned())
                .collect();
        }
        for level in levels {
            if !out.iter().any(|o| o == &level) {
                out.push(level);
            }
        }
        out
    }

    fn schedule_options(&self, focus: ScheduleFocus, model: &str) -> Vec<String> {
        match focus {
            ScheduleFocus::Project => self.project_ids(),
            ScheduleFocus::Agent => self.schedule_agents(),
            ScheduleFocus::Model => self.schedule_models(),
            ScheduleFocus::Effort => self.schedule_efforts(model),
            _ => Vec::new(),
        }
    }

    /// Step a selector field's choice (`delta` -1/1), wrapping at both ends.
    fn schedule_cycle(&mut self, focus: ScheduleFocus, delta: isize) {
        let Some(current) = self.schedule_ui().map(|s| match focus {
            ScheduleFocus::Project => s.project.clone(),
            ScheduleFocus::Agent => s.agent.clone(),
            ScheduleFocus::Model => s.model.clone(),
            ScheduleFocus::Effort => s.effort.clone(),
            _ => String::new(),
        }) else {
            return;
        };
        let model = self
            .schedule_ui()
            .map(|s| s.model.clone())
            .unwrap_or_default();
        let options = self.schedule_options(focus, &model);
        if options.is_empty() {
            return;
        }
        let index = options.iter().position(|o| o == &current).unwrap_or(0);
        let next = (index as isize + delta).rem_euclid(options.len() as isize) as usize;
        let value = options[next].clone();
        let Some(schedule) = self.schedule_ui_mut() else {
            return;
        };
        match focus {
            ScheduleFocus::Project => schedule.project = value,
            ScheduleFocus::Agent => schedule.agent = value,
            ScheduleFocus::Model => {
                if schedule.model != value {
                    schedule.effort.clear();
                }
                schedule.model = value;
            }
            ScheduleFocus::Effort => schedule.effort = value,
            _ => {}
        }
    }

    /// Move focus through the form, the pending list and the button.
    fn schedule_move_focus(&mut self, forward: bool) {
        let Some(schedule) = self.schedule_ui_mut() else {
            return;
        };
        let mut order = vec![
            ScheduleFocus::Project,
            ScheduleFocus::Agent,
            ScheduleFocus::Model,
            ScheduleFocus::Effort,
            ScheduleFocus::Message,
            ScheduleFocus::Preset,
        ];
        if schedule.preset == SchedulePreset::Custom {
            order.push(ScheduleFocus::Custom);
        }
        order.push(ScheduleFocus::List);
        order.push(ScheduleFocus::Submit);
        let index = order.iter().position(|f| *f == schedule.focus).unwrap_or(0);
        let next = if forward {
            (index + 1) % order.len()
        } else {
            (index + order.len() - 1) % order.len()
        };
        schedule.focus = order[next];
    }

    pub(crate) fn schedule_focus(&mut self, focus: ScheduleFocus) {
        if let Some(schedule) = self.schedule_ui_mut() {
            schedule.focus = focus;
        }
    }

    /// `n` with the form hidden: start another schedule, keeping the list.
    fn schedule_new(&mut self) {
        let Some(project) = self.current_project() else {
            self.toast(Level::Info, "Open a project to schedule a message");
            return;
        };
        let draft = &self.ui.draft;
        let pick = |value: &Option<String>| {
            value
                .as_deref()
                .filter(|v| !v.is_empty())
                .unwrap_or_default()
                .to_owned()
        };
        let agent = pick(&draft.agent);
        let model = pick(&draft.model);
        let effort = pick(&draft.effort);
        let Some(schedule) = self.schedule_ui_mut() else {
            return;
        };
        schedule.project = project;
        schedule.agent = agent;
        schedule.model = model;
        schedule.effort = effort;
        schedule.message.clear();
        schedule.custom.clear();
        schedule.preset = SchedulePreset::In1Hour;
        schedule.focus = ScheduleFocus::Project;
        schedule.error = None;
        schedule.show_form = true;
        schedule.now = now_secs() as u64;
    }

    fn schedule_list_move(&mut self, delta: isize) {
        let total = self.scheduled_sends().len();
        if let Some(schedule) = self.schedule_ui_mut() {
            let selected = (schedule.selected as isize + delta)
                .clamp(0, total.saturating_sub(1) as isize) as usize;
            schedule.selected = selected;
            schedule.top = schedule_top(selected, schedule.top);
        }
    }

    pub(crate) fn schedule_pick_preset(&mut self, index: usize) {
        let Some(preset) = SchedulePreset::ALL.get(index).copied() else {
            return;
        };
        if let Some(schedule) = self.schedule_ui_mut() {
            schedule.preset = preset;
            schedule.focus = if preset == SchedulePreset::Custom {
                ScheduleFocus::Custom
            } else {
                ScheduleFocus::Preset
            };
            schedule.error = None;
        }
    }

    pub(crate) fn schedule_pick_entry(&mut self, index: usize) {
        let total = self.scheduled_sends().len();
        if index >= total {
            return;
        }
        if let Some(schedule) = self.schedule_ui_mut() {
            schedule.selected = index;
            schedule.focus = ScheduleFocus::List;
        }
    }

    fn selected_scheduled(&self) -> Option<&Value> {
        let schedule = self.schedule_ui()?;
        self.scheduled_sends().get(schedule.selected)
    }

    /// Ctrl+Enter and the button: validate the form and ask Core to schedule.
    pub(crate) fn schedule_submit(&mut self) {
        let Some(schedule) = self.schedule_ui() else {
            return;
        };
        let text = schedule.message.text();
        if text.trim().is_empty() {
            self.schedule_error("Type a message first");
            return;
        }
        let at = match schedule_deliver_at(schedule) {
            Ok(at) => at,
            Err(error) => {
                self.schedule_error(error);
                return;
            }
        };
        let model = if schedule.model.is_empty() {
            self.schedule_default_model(&schedule.agent)
        } else {
            schedule.model.clone()
        };
        if model.is_empty() {
            self.schedule_error("Choose a model first");
            return;
        }
        let agent = schedule.agent.clone();
        let effort = schedule.effort.clone();
        let project = schedule.project.clone();
        let optional = |value: &str| {
            if value.is_empty() {
                Value::Null
            } else {
                Value::String(value.to_owned())
            }
        };
        let body = serde_json::json!({
            "project": project,
            "agent": optional(&agent),
            "model": model,
            "effort": optional(&effort),
            "text": text,
            "deliver_at": rfc3339_utc(at),
        });
        self.schedule_error("");
        self.api(ApiCall::ScheduleSend { body });
    }

    /// Show an error in the modal's form (an empty string clears it).
    fn schedule_error(&mut self, error: impl Into<String>) {
        if let Some(schedule) = self.schedule_ui_mut() {
            let error = error.into();
            schedule.error = (!error.is_empty()).then_some(error);
        }
    }

    /// The model a new session with this agent would get, for a "Default" choice that Core now
    /// rejects: the new-session composer's own resolution, or the agent's catalog model.
    fn schedule_default_model(&self, agent: &str) -> String {
        let draft_agent = self
            .ui
            .draft
            .agent
            .clone()
            .or_else(|| self.draft_plan("agent"))
            .unwrap_or_else(|| "build".into());
        if agent.is_empty() || agent == draft_agent {
            return self.effective_model(None);
        }
        self.state
            .agents
            .iter()
            .find(|a| a["name"].as_str() == Some(agent))
            .and_then(|a| a["model"].as_str())
            .filter(|m| !m.is_empty())
            .map_or_else(|| self.state.last_model.clone(), str::to_owned)
    }

    /// Enter on the pending list: send the selected schedule now.
    fn send_scheduled_now(&mut self) {
        let Some(entry) = self.selected_scheduled() else {
            return;
        };
        if entry["state"].as_str() != Some("pending") {
            return;
        }
        let Some(id) = entry["id"].as_str().map(str::to_owned) else {
            return;
        };
        self.api(ApiCall::SendScheduledNow { id });
    }

    /// `d` on the pending list: ask before cancelling it.
    fn ask_cancel_scheduled(&mut self) {
        let Some(entry) = self.selected_scheduled() else {
            return;
        };
        if entry["state"].as_str() != Some("pending") {
            return;
        }
        let Some(id) = entry["id"].as_str().map(str::to_owned) else {
            return;
        };
        let when = entry["deliver_at"]
            .as_str()
            .and_then(parse_rfc3339)
            .map(|at| local_label(at, now_secs() as u64))
            .unwrap_or_else(|| "that time".into());
        let text = entry["text"].as_str().unwrap_or("");
        let preview = first_line(text);
        self.ui.dialog = Some(Dialog::new(
            "Cancel scheduled send",
            vec![
                format!("\"{preview}\""),
                format!("Scheduled for {when}."),
                "It will not be sent.".into(),
            ],
            "Keep",
            "Cancel send",
            true,
            Confirmed::CancelScheduledSend { id },
            0,
            self.restore_point(),
        ));
    }

    /// The confirmation said yes: cancel the schedule in Core.
    pub(crate) fn cancel_scheduled_send(&mut self, id: String) {
        self.api(ApiCall::CancelScheduledSend { id });
    }

    /// The modal's keys. While it is open it owns every key, so typing in its
    /// fields never reaches the composer or a global shortcut.
    pub(crate) fn schedule_key(&mut self, ev: &KeyEvent, name: &str) -> bool {
        let Some(schedule) = self.schedule_ui() else {
            return false;
        };
        if name == "esc" {
            self.close_overlay();
            return true;
        }
        if !schedule.show_form {
            match name {
                "n" => self.schedule_new(),
                "up" => self.schedule_list_move(-1),
                "down" => self.schedule_list_move(1),
                "enter" => self.send_scheduled_now(),
                "d" => self.ask_cancel_scheduled(),
                _ => {}
            }
            return true;
        }
        if name == "ctrl+enter" {
            self.schedule_submit();
            return true;
        }
        if name == "tab" {
            self.schedule_move_focus(true);
            return true;
        }
        if name == "shift+tab" {
            self.schedule_move_focus(false);
            return true;
        }
        let focus = schedule.focus;
        match focus {
            ScheduleFocus::Project
            | ScheduleFocus::Agent
            | ScheduleFocus::Model
            | ScheduleFocus::Effort => match name {
                "left" | "up" => self.schedule_cycle(focus, -1),
                "right" | "down" | "space" => self.schedule_cycle(focus, 1),
                "enter" => self.schedule_move_focus(true),
                _ => {}
            },
            ScheduleFocus::Message => match name {
                "enter" | "alt+enter" | "shift+enter" => {
                    if let Some(schedule) = self.schedule_ui_mut() {
                        schedule.message.newline();
                    }
                }
                _ => {
                    if let Some(schedule) = self.schedule_ui_mut() {
                        edit_composer(&mut schedule.message, ev, name);
                    }
                }
            },
            ScheduleFocus::Preset => match name {
                "left" | "up" => {
                    let index = SchedulePreset::ALL
                        .iter()
                        .position(|p| *p == schedule.preset)
                        .unwrap_or(0);
                    self.schedule_pick_preset((index + 3) % 4);
                    self.schedule_focus(ScheduleFocus::Preset);
                }
                "right" | "down" | "space" => {
                    let index = SchedulePreset::ALL
                        .iter()
                        .position(|p| *p == schedule.preset)
                        .unwrap_or(0);
                    self.schedule_pick_preset((index + 1) % 4);
                }
                "enter" => self.schedule_move_focus(true),
                _ => {}
            },
            ScheduleFocus::Custom => match name {
                "enter" => self.schedule_move_focus(true),
                _ => {
                    if let Some(schedule) = self.schedule_ui_mut() {
                        edit_buffer(&mut schedule.custom, ev, name, true);
                        schedule.error = None;
                    }
                }
            },
            ScheduleFocus::List => match name {
                "up" => self.schedule_list_move(-1),
                "down" => self.schedule_list_move(1),
                "enter" => self.send_scheduled_now(),
                "d" => self.ask_cancel_scheduled(),
                _ => {}
            },
            ScheduleFocus::Submit => match name {
                "enter" | "space" => self.schedule_submit(),
                _ => {}
            },
        }
        true
    }

    /// A `scheduled_send.updated` wire event: keep an open modal's list current.
    pub(crate) fn scheduled_send_updated(&mut self, data: &Value) {
        let record = &data["scheduled_send"];
        let Some(id) = record["id"].as_str() else {
            return;
        };
        // A send that failed at fire time tells the user once, whether or not a list is open.
        if record["state"].as_str() == Some("failed")
            && record["dismissed"].as_bool() != Some(true)
            && self.ui.notified_scheduled_failures.insert(id.to_owned())
        {
            let title = "Scheduled message not sent";
            let body = format!(
                "{}: {}",
                scheduled_project_name(self, record),
                record["error"]
                    .as_str()
                    .filter(|e| !e.is_empty())
                    .unwrap_or("unknown error")
            );
            if self.ui.notify != Notify::Off {
                self.effects
                    .push(Effect::Notify(format!("Nexus: {title}: {body}")));
            }
            let now = self.clock;
            self.ui
                .alerts
                .push_for(Level::Error, format!("{title}\n{body}"), None, now);
            if self.ui.sound {
                self.effects.push(Effect::Sound(Sound::Input));
            }
        }
        if self.schedule_ui().is_none() && !self.scheduled_open() {
            return;
        }
        let total = {
            upsert_scheduled(&mut self.ui.scheduled_sends, record);
            self.ui.scheduled_sends.as_ref().map_or(0, Vec::len)
        };
        if let Some(schedule) = self.schedule_ui_mut() {
            schedule.selected = schedule.selected.min(total.saturating_sub(1));
            schedule.top = schedule_top(schedule.selected, schedule.top);
        }
        if let Some(selected) = self.scheduled_selected_mut() {
            *selected = (*selected).min(total.saturating_sub(1));
        }
    }

    /// Core's answers for the pending list and the three writes.
    pub(crate) fn schedule_done(&mut self, done: &ActionDone) {
        match (&done.call, &done.result) {
            (ApiCall::ScheduledSends, Ok(result)) => {
                self.ui.scheduled_sends_error = None;
                let mut list = result
                    .scheduled_sends
                    .as_ref()
                    .and_then(|v| v["scheduled_sends"].as_array().cloned())
                    .unwrap_or_default();
                list.retain(|entry| scheduled_listed(entry));
                sort_scheduled(&mut list);
                let total = list.len();
                self.ui.scheduled_sends = Some(list);
                if let Some(schedule) = self.schedule_ui_mut() {
                    schedule.selected = schedule.selected.min(total.saturating_sub(1));
                    schedule.top = schedule_top(schedule.selected, schedule.top);
                }
            }
            (ApiCall::ScheduledSends, Err(error)) => {
                self.ui.scheduled_sends = None;
                self.ui.scheduled_sends_error = Some(clean_error(error));
            }
            (ApiCall::ScheduleSend { .. }, Ok(result)) => {
                let record = result
                    .scheduled_send
                    .as_ref()
                    .and_then(|reply| reply.get("scheduled_send"));
                let when = record
                    .and_then(|record| record["deliver_at"].as_str())
                    .and_then(parse_rfc3339)
                    .or_else(|| {
                        self.schedule_ui()
                            .and_then(|schedule| schedule_deliver_at(schedule).ok())
                    });
                let selected = record.map(|record| {
                    upsert_scheduled(&mut self.ui.scheduled_sends, record);
                    let id = record["id"].as_str();
                    self.scheduled_sends()
                        .iter()
                        .position(|entry| entry["id"].as_str() == id)
                });
                if let Some(schedule) = self.schedule_ui_mut() {
                    schedule.show_form = false;
                    schedule.focus = ScheduleFocus::List;
                    schedule.error = None;
                    if let Some(Some(index)) = selected {
                        schedule.selected = index;
                        schedule.top = schedule_top(index, schedule.top);
                    }
                }
                let label = when
                    .map(|at| local_label(at, now_secs() as u64))
                    .unwrap_or_else(|| "the chosen time".into());
                self.toast(Level::Success, format!("Scheduled for {label}"));
            }
            (ApiCall::ScheduleSend { .. }, Err(error)) => {
                if let Some(schedule) = self.schedule_ui_mut() {
                    schedule.error = Some(clean_error(error));
                }
            }
            (ApiCall::CancelScheduledSend { id }, Ok(_)) => {
                remove_scheduled(&mut self.ui.scheduled_sends, id);
                self.toast(Level::Info, "Scheduled send cancelled");
            }
            (ApiCall::CancelScheduledSend { .. }, Err(error)) => {
                self.toast(
                    Level::Warning,
                    format!(
                        "Could not cancel the scheduled send: {}",
                        clean_error(error)
                    ),
                );
            }
            (ApiCall::SendScheduledNow { id }, Ok(_)) => {
                remove_scheduled(&mut self.ui.scheduled_sends, id);
                self.toast(Level::Info, "Sending the scheduled message now");
            }
            (ApiCall::SendScheduledNow { .. }, Err(error)) => {
                self.toast(
                    Level::Warning,
                    format!("Could not send now: {}", clean_error(error)),
                );
            }
            (ApiCall::DismissScheduledSend { id }, Ok(_)) => {
                remove_scheduled(&mut self.ui.scheduled_sends, id);
                self.toast(Level::Info, "Scheduled message dismissed");
            }
            (ApiCall::DismissScheduledSend { .. }, Err(error)) => {
                self.toast(
                    Level::Warning,
                    format!("Could not dismiss the message: {}", clean_error(error)),
                );
            }
            _ => {}
        }
    }
}

/// Keep the selected pending row inside the visible page.
pub(crate) fn schedule_top(selected: usize, top: usize) -> usize {
    if selected < top {
        selected
    } else if selected >= top + SCHEDULE_LIST_ROWS {
        selected + 1 - SCHEDULE_LIST_ROWS
    } else {
        top
    }
}

pub(crate) fn sort_scheduled(list: &mut [Value]) {
    list.sort_by(|a, b| {
        a["deliver_at"]
            .as_str()
            .unwrap_or("")
            .cmp(b["deliver_at"].as_str().unwrap_or(""))
    });
}

/// Add or replace the record a write or event reports; records that are no longer listed (sent,
/// cancelled, dismissed) leave.
pub(crate) fn upsert_scheduled(list: &mut Option<Vec<Value>>, record: &Value) {
    let Some(id) = record["id"].as_str() else {
        return;
    };
    let listed = scheduled_listed(record);
    let list = list.get_or_insert_with(Vec::new);
    list.retain(|entry| entry["id"].as_str() != Some(id));
    if listed {
        list.push(record.clone());
    }
    sort_scheduled(list);
}

pub(crate) fn remove_scheduled(list: &mut Option<Vec<Value>>, id: &str) {
    if let Some(list) = list {
        list.retain(|entry| entry["id"].as_str() != Some(id));
    }
}

/// Core's `{error}` without the transport's `HTTP 400: ` wrapper.
pub(crate) fn clean_error(error: &str) -> String {
    if let Some(rest) = error.strip_prefix("HTTP ") {
        if let Some((_, message)) = rest.split_once(": ") {
            return message.to_owned();
        }
    }
    error.to_owned()
}

pub(crate) fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    if line.is_empty() {
        "(empty message)".into()
    } else {
        line.to_owned()
    }
}

/// The label the modal shows for a preset.
pub(crate) fn preset_name(preset: SchedulePreset) -> &'static str {
    match preset {
        SchedulePreset::In1Hour => "In 1 hour",
        SchedulePreset::In2Hours => "In 2 hours",
        SchedulePreset::Tomorrow9 => "Tomorrow 09:00",
        SchedulePreset::Custom => "Custom…",
    }
}

/// When the selected preset fires, as epoch seconds.
fn schedule_deliver_at(schedule: &ScheduleUi) -> Result<u64, String> {
    match schedule.preset {
        SchedulePreset::In1Hour => Ok(schedule.now + 3_600),
        SchedulePreset::In2Hours => Ok(schedule.now + 7_200),
        SchedulePreset::Tomorrow9 => tomorrow_at_nine(schedule.now)
            .ok_or_else(|| "Could not resolve tomorrow's time".to_owned()),
        SchedulePreset::Custom => custom_time(&schedule.custom.text(), schedule.now),
    }
}

/// The resolved local time next to the chosen preset, or why it is invalid.
pub(crate) fn schedule_resolved(schedule: &ScheduleUi) -> Result<String, String> {
    let at = schedule_deliver_at(schedule)?;
    Ok(local_label(at, schedule.now))
}

/// `HH:MM` (next occurrence) or `YYYY-MM-DD HH:MM`, in local time.
pub(crate) fn custom_time(text: &str, now: u64) -> Result<u64, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Type a time: YYYY-MM-DD HH:MM or HH:MM".into());
    }
    let invalid = || "Use YYYY-MM-DD HH:MM or HH:MM".to_owned();
    let parts: Vec<&str> = text.split_whitespace().collect();
    let (y, m, d, h, min) = match parts.as_slice() {
        [clock] => {
            let (h, min) = clock_parts(clock).ok_or_else(invalid)?;
            let (y, m, d) = local_ymd(now).ok_or_else(|| "Clock unavailable".to_owned())?;
            (y, m, d, h, min)
        }
        [date, clock] => {
            let mut date = date.split('-');
            let y = date.next().and_then(|v| v.parse::<i32>().ok());
            let m = date.next().and_then(|v| v.parse::<u32>().ok());
            let d = date.next().and_then(|v| v.parse::<u32>().ok());
            if date.next().is_some() {
                return Err(invalid());
            }
            let (y, m, d) = match (y, m, d) {
                (Some(y), Some(m), Some(d)) => (y, m, d),
                _ => return Err(invalid()),
            };
            let (h, min) = clock_parts(clock).ok_or_else(invalid)?;
            (y, m, d, h, min)
        }
        _ => return Err(invalid()),
    };
    let mut at = local_epoch(y, m, d, h, min).ok_or_else(invalid)?;
    if parts.len() == 1 && at <= now {
        let (y, m, d) = local_ymd(now).ok_or_else(|| "Clock unavailable".to_owned())?;
        at = local_epoch_rolling(y, m, d + 1, h, min).ok_or_else(invalid)?;
    }
    if at <= now {
        return Err("That time is in the past".into());
    }
    Ok(at)
}

fn clock_parts(text: &str) -> Option<(u32, u32)> {
    let (h, m) = text.split_once(':')?;
    let h: u32 = h.parse().ok()?;
    let m: u32 = m.parse().ok()?;
    (h < 24 && m < 60).then_some((h, m))
}

/// `16:40` today, `Dec 14 16:40` another day this year, and
/// `2030-01-15 14:30` in another year.
pub(crate) fn local_label(at: u64, now: u64) -> String {
    let clock = crate::timeline::local_clock(at as f64).unwrap_or_else(|| utc_clock(at));
    let (date, now_date) = match (local_ymd(at), local_ymd(now)) {
        (Some(date), Some(now_date)) => (date, now_date),
        _ => return clock,
    };
    if date == now_date {
        return clock;
    }
    if date.0 == now_date.0 {
        return match crate::timeline::local_date(at as f64) {
            Some(day) => format!("{day} {clock}"),
            None => clock,
        };
    }
    format!("{:04}-{:02}-{:02} {clock}", date.0, date.1, date.2)
}

/// A UTC RFC3339 timestamp (`2026-12-14T09:00:00Z`).
pub(crate) fn rfc3339_utc(at: u64) -> String {
    let (y, m, d, h, min, s) = utc_parts(at);
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}Z")
}

/// Epoch seconds for an RFC3339 timestamp, including a numeric offset.
pub(crate) fn parse_rfc3339(text: &str) -> Option<u64> {
    let text = text.trim();
    let (date, rest) = text.split_once(['T', ' '])?;
    let (time, offset) = if let Some(time) = rest.strip_suffix('Z') {
        (time, 0i64)
    } else if let Some(index) = rest.rfind(['+', '-']) {
        let (time, offset) = rest.split_at(index);
        let sign = &offset[..1];
        let offset = &offset[1..];
        let (oh, om) = offset.split_once(':').unwrap_or((offset, "0"));
        let minutes = oh.parse::<i64>().ok()? * 60 + om.parse::<i64>().ok()?;
        (time, if sign == "-" { -minutes } else { minutes })
    } else {
        (rest, 0)
    };
    let mut date = date.split('-');
    let y: i64 = date.next()?.parse().ok()?;
    let m: u32 = date.next()?.parse().ok()?;
    let d: u32 = date.next()?.parse().ok()?;
    let mut clock = time.split(':');
    let h: u32 = clock.next()?.parse().ok()?;
    let min: u32 = clock.next()?.parse().ok()?;
    let s: u32 = clock
        .next()
        .unwrap_or("0")
        .split('.')
        .next()
        .unwrap_or("0")
        .parse()
        .ok()?;
    let seconds = days_from_civil(y, m, d) * 86_400
        + i64::from(h) * 3_600
        + i64::from(min) * 60
        + i64::from(s)
        - offset * 60;
    u64::try_from(seconds).ok()
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + i64::from(m <= 2), m as u32, d as u32)
}

fn utc_parts(at: u64) -> (i64, u32, u32, u32, u32, u32) {
    let seconds = at as i64;
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    (
        y,
        m,
        d,
        (rest / 3_600) as u32,
        (rest % 3_600 / 60) as u32,
        (rest % 60) as u32,
    )
}

fn utc_clock(at: u64) -> String {
    let (_, _, _, h, min, _) = utc_parts(at);
    format!("{h:02}:{min:02}")
}

#[cfg(unix)]
fn local_tm(at: u64) -> Option<libc::tm> {
    let value = libc::time_t::try_from(at).ok()?;
    let mut out = std::mem::MaybeUninit::<libc::tm>::uninit();
    if unsafe { libc::localtime_r(&value, out.as_mut_ptr()) }.is_null() {
        return None;
    }
    Some(unsafe { out.assume_init() })
}

#[cfg(not(unix))]
fn local_tm(_at: u64) -> Option<libc::tm> {
    None
}

fn local_ymd(at: u64) -> Option<(i32, u32, u32)> {
    let tm = local_tm(at)?;
    Some((
        1900 + tm.tm_year,
        u32::try_from(tm.tm_mon).ok()? + 1,
        u32::try_from(tm.tm_mday).ok()?,
    ))
}

/// A local wall time as epoch seconds; `None` for a date the calendar does not
/// have (mktime would otherwise roll it over).
#[cfg(unix)]
fn local_epoch(y: i32, m: u32, d: u32, h: u32, min: u32) -> Option<u64> {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = y - 1900;
    tm.tm_mon = i32::try_from(m).ok()? - 1;
    tm.tm_mday = i32::try_from(d).ok()?;
    tm.tm_hour = i32::try_from(h).ok()?;
    tm.tm_min = i32::try_from(min).ok()?;
    tm.tm_isdst = -1;
    let value = unsafe { libc::mktime(&mut tm) };
    if value < 0 {
        return None;
    }
    if tm.tm_year != y - 1900
        || tm.tm_mon != i32::try_from(m).ok()? - 1
        || tm.tm_mday != i32::try_from(d).ok()?
    {
        return None;
    }
    u64::try_from(value).ok()
}

#[cfg(not(unix))]
fn local_epoch(_y: i32, _m: u32, _d: u32, _h: u32, _min: u32) -> Option<u64> {
    None
}

/// A local wall time whose day may run past the month's end (mktime rolls it
/// into the next month).
#[cfg(unix)]
fn local_epoch_rolling(y: i32, m: u32, d: u32, h: u32, min: u32) -> Option<u64> {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = y - 1900;
    tm.tm_mon = i32::try_from(m).ok()? - 1;
    tm.tm_mday = i32::try_from(d).ok()?;
    tm.tm_hour = i32::try_from(h).ok()?;
    tm.tm_min = i32::try_from(min).ok()?;
    tm.tm_isdst = -1;
    let value = unsafe { libc::mktime(&mut tm) };
    u64::try_from(value).ok().filter(|_| value >= 0)
}

#[cfg(not(unix))]
fn local_epoch_rolling(_y: i32, _m: u32, _d: u32, _h: u32, _min: u32) -> Option<u64> {
    None
}

fn tomorrow_at_nine(now: u64) -> Option<u64> {
    let tm = local_tm(now)?;
    local_epoch_rolling(
        1900 + tm.tm_year,
        u32::try_from(tm.tm_mon).ok()? + 1,
        u32::try_from(tm.tm_mday).ok()? + 1,
        9,
        0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_round_trips() {
        assert_eq!(rfc3339_utc(1_800_000_000), "2027-01-15T08:00:00Z");
        assert_eq!(parse_rfc3339("2027-01-15T08:00:00Z"), Some(1_800_000_000));
        assert_eq!(
            parse_rfc3339("2027-01-15T09:00:00+01:00"),
            Some(1_800_000_000)
        );
    }

    #[test]
    fn an_hh_mm_time_is_the_next_occurrence() {
        let now = 1_800_000_000;
        assert!(custom_time("08:00", now).unwrap() > now);
        assert!(custom_time("08:00", now).unwrap() < now + 86_400);
    }

    #[test]
    fn local_labels_are_today_this_year_or_another_year() {
        let now = local_epoch(2026, 12, 13, 12, 0).unwrap();
        let today = local_epoch(2026, 12, 13, 16, 40).unwrap();
        assert_eq!(local_label(today, now), "16:40");
        let this_year = local_epoch(2026, 12, 14, 9, 0).unwrap();
        assert_eq!(local_label(this_year, now), "Dec 14 09:00");
        let later = local_epoch(2030, 1, 15, 14, 30).unwrap();
        assert_eq!(local_label(later, now), "2030-01-15 14:30");
    }
}
