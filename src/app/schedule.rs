//! Scheduled sends: schedule mode of the new-session composer (`schedule.open`) and the
//! helpers it shares with the Scheduled messages view (`app/scheduled.rs`, plan 83).

use super::*;
use crate::ui::{ScheduleCompose, ScheduleField, SchedulePreset};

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
    /// Enter schedule mode in the new-session composer, opening it first when an existing
    /// session is in view (`schedule.open`, the clock button).
    pub(crate) fn open_schedule(&mut self) {
        if self.schedule_mode().is_some() {
            self.schedule_focus_strip();
            return;
        }
        let Some(project) = self.current_project() else {
            self.toast(Level::Info, "Open a project to schedule a message");
            return;
        };
        if self.viewed_id().is_some() {
            self.show_new_session();
        }
        let now = now_secs() as u64;
        self.ui.schedule = Some(ScheduleCompose {
            project,
            now,
            ..ScheduleCompose::default()
        });
        self.ui.focus = Focus::Composer;
        // The usage-reset choice reads Core's provider usage; refresh it for the strip.
        self.api(ApiCall::UsagePreview);
    }

    /// Leave schedule mode; the draft stays.
    pub(crate) fn leave_schedule(&mut self) {
        self.ui.schedule = None;
    }

    /// Schedule mode, only while the new-session composer is the one in view.
    pub(crate) fn schedule_mode(&self) -> Option<&ScheduleCompose> {
        self.ui
            .schedule
            .as_ref()
            .filter(|_| self.viewed_id().is_none())
    }

    pub(crate) fn schedule_mode_mut(&mut self) -> Option<&mut ScheduleCompose> {
        let active = self.viewed_id().is_none();
        self.ui.schedule.as_mut().filter(|_| active)
    }

    /// The strip's fields, in Tab order; Custom is only a field while it is chosen.
    pub(crate) fn schedule_fields(&self) -> Vec<ScheduleField> {
        let mut fields = vec![ScheduleField::Project, ScheduleField::SendAt];
        if self
            .schedule_mode()
            .is_some_and(|s| s.preset == SchedulePreset::Custom)
        {
            fields.push(ScheduleField::Custom);
        }
        fields
    }

    /// Alt+Up from the composer: the strip takes the keys.
    pub(crate) fn schedule_focus_strip(&mut self) {
        if let Some(schedule) = self.schedule_mode_mut() {
            schedule.focused = true;
        }
    }

    /// Enter or Esc in the strip: the composer takes the keys again.
    pub(crate) fn schedule_focus_composer(&mut self) {
        if let Some(schedule) = self.schedule_mode_mut() {
            schedule.focused = false;
        }
        self.ui.focus = Focus::Composer;
    }

    fn schedule_move_field(&mut self, forward: bool) {
        let fields = self.schedule_fields();
        let Some(schedule) = self.schedule_mode_mut() else {
            return;
        };
        let index = fields
            .iter()
            .position(|field| *field == schedule.field)
            .unwrap_or(0);
        let next = if forward {
            (index + 1) % fields.len()
        } else {
            (index + fields.len() - 1) % fields.len()
        };
        schedule.field = fields[next];
    }

    fn schedule_project_options(&self) -> Vec<String> {
        self.project_ids()
    }

    /// The project name the strip shows.
    pub(crate) fn schedule_project_label(&self, id: &str) -> String {
        self.state
            .model
            .projects
            .get(id)
            .map(|p| p.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| id.to_owned())
    }

    fn schedule_cycle_project(&mut self, delta: isize) {
        let options = self.schedule_project_options();
        if options.is_empty() {
            return;
        }
        let Some(schedule) = self.schedule_mode_mut() else {
            return;
        };
        let index = options
            .iter()
            .position(|id| *id == schedule.project)
            .unwrap_or(0);
        let next = (index as isize + delta).rem_euclid(options.len() as isize) as usize;
        schedule.project = options[next].clone();
        schedule.error = None;
    }

    /// The provider a model reference belongs to: its `provider/model` prefix, as the composer
    /// shows it, falling back to Core's usual `codex` for a bare id.
    fn schedule_provider(model: &str) -> &str {
        model
            .split_once('/')
            .map_or("codex", |(provider, _)| provider)
    }

    /// The selected model's provider row in the last usage snapshot.
    fn schedule_usage_row(&self, model: &str) -> Option<&Value> {
        let provider = Self::schedule_provider(model);
        self.ui
            .usage_snapshot
            .as_ref()?
            .get("providers")?
            .as_array()?
            .iter()
            .find(|row| row["id"].as_str() == Some(provider))
    }

    /// When the selected model's provider next resets, and its display name: the latest
    /// `resets_at` among windows at 100% or more, else the soonest future one (plan 83). The
    /// scheduled time is 60 s after it.
    pub(crate) fn schedule_usage_reset(&self) -> Option<(u64, String)> {
        let model = self.effective_model(None);
        if model.is_empty() {
            return None;
        }
        let row = self.schedule_usage_row(&model)?;
        let label = row["label"]
            .as_str()
            .or(row["id"].as_str())
            .unwrap_or_else(|| Self::schedule_provider(&model))
            .to_owned();
        let now = now_secs();
        let mut full: Option<f64> = None;
        let mut soonest: Option<f64> = None;
        let windows: Vec<&Value> = row["windows"].as_array().into_iter().flatten().collect();
        for window in windows {
            let Some(reset) = window["resets_at"]
                .as_f64()
                .filter(|r| r.is_finite() && *r > now)
            else {
                continue;
            };
            let used = window["used_percent"].as_f64().unwrap_or(0.0);
            if used >= 100.0 {
                full = Some(full.map_or(reset, |at| at.max(reset)));
            }
            soonest = Some(soonest.map_or(reset, |at| at.min(reset)));
        }
        let reset = full.or(soonest)?;
        let at = reset.max(now) as u64 + 60;
        Some((at, label))
    }

    /// The Send-at choices the strip offers; the usage-reset choice is hidden when there is no
    /// concrete model or no future reset.
    pub(crate) fn schedule_presets(&self) -> Vec<SchedulePreset> {
        let mut presets = vec![
            SchedulePreset::In1Hour,
            SchedulePreset::In2Hours,
            SchedulePreset::Tomorrow9,
        ];
        if self.schedule_usage_reset().is_some() {
            presets.push(SchedulePreset::UsageReset);
        }
        presets.push(SchedulePreset::Custom);
        presets
    }

    fn schedule_cycle_preset(&mut self, delta: isize) {
        let presets = self.schedule_presets();
        if presets.is_empty() {
            return;
        }
        let Some(schedule) = self.schedule_mode_mut() else {
            return;
        };
        let index = presets
            .iter()
            .position(|preset| *preset == schedule.preset)
            .unwrap_or(0);
        let next = (index as isize + delta).rem_euclid(presets.len() as isize) as usize;
        schedule.preset = presets[next];
        schedule.field = if schedule.preset == SchedulePreset::Custom {
            ScheduleField::Custom
        } else {
            ScheduleField::SendAt
        };
        schedule.error = None;
    }

    /// The strip's keys while it owns focus. Esc and Enter return to the composer with schedule
    /// mode still on; Tab moves fields; ←/→ change the focused field.
    pub(crate) fn schedule_strip_key(&mut self, ev: &KeyEvent, name: &str) -> bool {
        let Some(field) = self.schedule_mode().map(|s| s.field) else {
            return false;
        };
        match name {
            "esc" | "enter" => {
                self.schedule_focus_composer();
                return true;
            }
            "tab" => {
                self.schedule_move_field(true);
                return true;
            }
            "shift+tab" => {
                self.schedule_move_field(false);
                return true;
            }
            _ => {}
        }
        match field {
            ScheduleField::Project => match name {
                "left" | "up" => self.schedule_cycle_project(-1),
                "right" | "down" | "space" => self.schedule_cycle_project(1),
                _ => {}
            },
            ScheduleField::SendAt => match name {
                "left" | "up" => self.schedule_cycle_preset(-1),
                "right" | "down" | "space" => self.schedule_cycle_preset(1),
                _ => {}
            },
            ScheduleField::Custom => {
                if let Some(schedule) = self.schedule_mode_mut() {
                    edit_buffer(&mut schedule.custom, ev, name, true);
                    schedule.error = None;
                }
            }
        }
        true
    }

    /// Enter in the composer while in schedule mode: validate and ask Core to schedule.
    pub(crate) fn schedule_submit(&mut self) {
        let Some(schedule) = self.schedule_mode() else {
            return;
        };
        let text = self.composer_ref().expanded_text();
        if !self.composer_ref().images.is_empty() || !self.composer_ref().pastes().is_empty() {
            self.schedule_error("Scheduled messages are text only");
            return;
        }
        if text.trim().is_empty() {
            self.schedule_error("Type a message first");
            return;
        }
        let model = self.effective_model(None);
        if model.is_empty() {
            self.schedule_error("Choose a model first");
            return;
        }
        let at = match self.schedule_deliver_at(schedule) {
            Ok(at) => at,
            Err(error) => {
                self.schedule_error(error);
                return;
            }
        };
        let project = schedule.project.clone();
        let agent = self.ui.draft.agent.clone().filter(|a| !a.is_empty());
        let effort = self.ui.draft.effort.clone().filter(|e| !e.is_empty());
        let body = serde_json::json!({
            "project": project,
            "agent": agent,
            "model": model,
            "effort": effort,
            "text": text,
            "deliver_at": rfc3339_local(at),
        });
        if let Some(schedule) = self.schedule_mode_mut() {
            schedule.error = None;
        }
        self.api(ApiCall::ScheduleSend { body });
    }

    /// When the strip's choice fires, as epoch seconds.
    fn schedule_deliver_at(&self, schedule: &ScheduleCompose) -> Result<u64, String> {
        match schedule.preset {
            SchedulePreset::In1Hour => Ok(schedule.now + 3_600),
            SchedulePreset::In2Hours => Ok(schedule.now + 7_200),
            SchedulePreset::Tomorrow9 => tomorrow_at_nine(schedule.now)
                .ok_or_else(|| "Could not resolve tomorrow's time".to_owned()),
            SchedulePreset::UsageReset => self
                .schedule_usage_reset()
                .map(|(at, _)| at)
                .ok_or_else(|| "No usage reset time".to_owned()),
            SchedulePreset::Custom => custom_time(&schedule.custom.text(), schedule.now),
        }
    }

    /// The resolved local time next to the strip's choice, or why it is invalid.
    pub(crate) fn schedule_resolved(&self) -> Result<String, String> {
        let schedule = self
            .schedule_mode()
            .ok_or_else(|| "Schedule mode is off".to_owned())?;
        let at = self.schedule_deliver_at(schedule)?;
        Ok(local_label(at, now_secs() as u64))
    }

    /// Show an error in the strip (an empty string clears it).
    fn schedule_error(&mut self, error: impl Into<String>) {
        if let Some(schedule) = self.schedule_mode_mut() {
            let error = error.into();
            schedule.error = (!error.is_empty()).then_some(error);
        }
    }

    /// A click on a strip field: focus it (and the strip).
    pub(crate) fn schedule_pick_field(&mut self, field: ScheduleField) {
        if let Some(schedule) = self.schedule_mode_mut() {
            schedule.field = field;
            schedule.focused = true;
        }
        self.ui.focus = Focus::Composer;
    }

    /// A `scheduled_send.updated` wire event: notify a failure, and keep an open list current.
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
        if !self.scheduled_open() {
            return;
        }
        let total = {
            upsert_scheduled(&mut self.ui.scheduled_sends, record);
            self.ui.scheduled_sends.as_ref().map_or(0, Vec::len)
        };
        if let Some(selected) = self.scheduled_selected_mut() {
            *selected = (*selected).min(total.saturating_sub(1));
        }
    }

    /// Core's answers for the pending list and the scheduled-send writes.
    pub(crate) fn schedule_done(&mut self, done: &ActionDone) {
        match (&done.call, &done.result) {
            (ApiCall::ScheduledSends, Ok(result)) => {
                self.ui.scheduled_sends_error = None;
                let mut list = result
                    .scheduled_sends
                    .as_ref()
                    .and_then(|v| v["scheduled_sends"].as_array().cloned())
                    .unwrap_or_default();
                list.retain(scheduled_listed);
                sort_scheduled(&mut list);
                let total = list.len();
                self.ui.scheduled_sends = Some(list);
                if let Some(selected) = self.scheduled_selected_mut() {
                    *selected = (*selected).min(total.saturating_sub(1));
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
                        self.schedule_mode()
                            .and_then(|schedule| self.schedule_deliver_at(schedule).ok())
                    });
                if let Some(record) = record {
                    upsert_scheduled(&mut self.ui.scheduled_sends, record);
                }
                if self.schedule_mode().is_some() {
                    self.composer().clear();
                    self.leave_schedule();
                }
                let label = when
                    .map(|at| local_label(at, now_secs() as u64))
                    .unwrap_or_else(|| "the chosen time".into());
                self.toast(Level::Success, format!("Scheduled for {label}"));
            }
            (ApiCall::ScheduleSend { .. }, Err(error)) => {
                if self.schedule_mode().is_some() {
                    self.schedule_error(clean_error(error));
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

    /// The scheduled sends as Core last answered them.
    pub(crate) fn scheduled_sends(&self) -> &[Value] {
        self.ui.scheduled_sends.as_deref().unwrap_or(&[])
    }

    /// Cancel a pending scheduled send, after the dialog's answer.
    pub(crate) fn cancel_scheduled_send(&mut self, id: String) {
        self.api(ApiCall::CancelScheduledSend { id });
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

/// The label the strip shows for a preset; the usage-reset choice names its provider in the
/// strip, so this is the generic wording.
pub(crate) fn preset_name(preset: SchedulePreset) -> &'static str {
    match preset {
        SchedulePreset::In1Hour => "In 1 hour",
        SchedulePreset::In2Hours => "In 2 hours",
        SchedulePreset::Tomorrow9 => "Tomorrow 09:00",
        SchedulePreset::UsageReset => "When usage resets",
        SchedulePreset::Custom => "Custom…",
    }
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
        return match crate::timeline::local_date_at(at as f64, now as f64) {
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

/// A local RFC3339 timestamp with its UTC offset (`2026-12-14T09:00:00+01:00`), as Core's
/// scheduled-send API takes it.
pub(crate) fn rfc3339_local(at: u64) -> String {
    let Some(tm) = local_tm(at) else {
        return rfc3339_utc(at);
    };
    let offset = local_offset_minutes(at).unwrap_or(0);
    let sign = if offset < 0 { '-' } else { '+' };
    let offset = offset.unsigned_abs();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{sign}{:02}:{:02}",
        1900 + tm.tm_year,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
        offset / 60,
        offset % 60,
    )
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

/// The local UTC offset in minutes (east positive) at `at`.
#[cfg(unix)]
fn local_offset_minutes(at: u64) -> Option<i64> {
    let tm = local_tm(at)?;
    Some(tm.tm_gmtoff / 60)
}

#[cfg(not(unix))]
fn local_offset_minutes(_at: u64) -> Option<i64> {
    None
}

pub(crate) fn local_ymd(at: u64) -> Option<(i32, u32, u32)> {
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
        assert!(custom_time("08:00", now).unwrap() <= now + 86_400);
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
