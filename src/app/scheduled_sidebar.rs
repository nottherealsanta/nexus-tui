//! The Scheduled group at the top of the session sidebar: the current project's pending
//! scheduled sends, with a row menu (Send now, Cancel) and a click through to the Scheduled
//! messages view (docs/scheduled-sends.md). Rows are not sessions; keyboard navigation skips them.

use super::schedule::{first_line, scheduled_listed, upsert_scheduled};
use super::*;

/// Row-menu command ids of a Scheduled sidebar row (handled here, not manifest commands).
pub(crate) const MENU_SEND_NOW: &str = "scheduled.row_send_now";
pub(crate) const MENU_CANCEL: &str = "scheduled.row_cancel";

impl App {
    /// Whether the rail shows its Scheduled button: some send is pending or failed.
    pub(crate) fn rail_has_scheduled(&self) -> bool {
        !self.ui.rail_scheduled.is_empty()
    }

    /// This project's pending scheduled sends, in delivery order.
    pub(crate) fn sidebar_scheduled(&self) -> Vec<&Value> {
        let project = self.current_project();
        self.ui
            .sidebar_scheduled
            .iter()
            .filter(|r| {
                r["state"].as_str() == Some("pending")
                    && project.is_some()
                    && r["project"].as_str() == project.as_deref()
            })
            .collect()
    }

    /// Core's list answer or a write's record, applied to the sidebar group.
    pub(crate) fn sidebar_scheduled_done(&mut self, done: &ActionDone) {
        let Ok(result) = &done.result else {
            return;
        };
        match &done.call {
            ApiCall::ScheduledSends => {
                if let Some(all) = result
                    .scheduled_sends
                    .as_ref()
                    .and_then(|v| v["scheduled_sends"].as_array())
                {
                    self.ui.rail_scheduled = all
                        .iter()
                        .filter(|r| scheduled_listed(r))
                        .filter_map(|r| r["id"].as_str().map(str::to_owned))
                        .collect();
                }
                if let Some(list) = result
                    .scheduled_sends
                    .as_ref()
                    .and_then(|v| v["scheduled_sends"].as_array())
                {
                    self.ui.sidebar_scheduled = list
                        .iter()
                        .filter(|r| scheduled_listed(r) && r["state"].as_str() == Some("pending"))
                        .cloned()
                        .collect();
                    super::schedule::sort_scheduled(&mut self.ui.sidebar_scheduled);
                }
            }
            ApiCall::SendScheduledNow { .. } | ApiCall::CancelScheduledSend { .. } => {
                if let Some(record) = result
                    .scheduled_send
                    .as_ref()
                    .and_then(|reply| reply.get("scheduled_send"))
                {
                    self.sidebar_scheduled_upsert(record);
                }
            }
            _ => {}
        }
    }

    /// `scheduled_send.updated`: upsert while pending, remove otherwise.
    pub(crate) fn sidebar_scheduled_upsert(&mut self, record: &Value) {
        if let Some(id) = record["id"].as_str() {
            if scheduled_listed(record) {
                self.ui.rail_scheduled.insert(id.to_owned());
            } else {
                self.ui.rail_scheduled.remove(id);
            }
        }
        let mut list = Some(std::mem::take(&mut self.ui.sidebar_scheduled));
        if record["state"].as_str() == Some("pending") {
            upsert_scheduled(&mut list, record);
        } else if let Some(id) = record["id"].as_str() {
            super::schedule::remove_scheduled(&mut list, id);
        }
        self.ui.sidebar_scheduled = list.unwrap_or_default();
    }

    /// Open the row menu of one Scheduled sidebar row, anchored at the click.
    pub(crate) fn sidebar_scheduled_menu(&mut self, index: usize, anchor: (u16, u16)) {
        let Some(id) = self
            .sidebar_scheduled()
            .get(index)
            .and_then(|r| r["id"].as_str().map(str::to_owned))
        else {
            return;
        };
        self.ui.focus = Focus::Sidebar;
        self.ui.files_blank_menu = None;
        self.ui.scheduled_menu = Some((id, anchor.0, anchor.1));
        self.open_palette(PaletteMode::RowMenu);
    }

    /// A chosen Scheduled row-menu item; false when `id` is not one of them.
    pub(crate) fn sidebar_scheduled_menu_pick(&mut self, id: &str) -> bool {
        if id != MENU_SEND_NOW && id != MENU_CANCEL {
            return false;
        }
        let Some((record_id, _, _)) = self.ui.scheduled_menu.take() else {
            return true;
        };
        let Some(entry) = self
            .ui
            .sidebar_scheduled
            .iter()
            .find(|r| r["id"].as_str() == Some(record_id.as_str()))
            .cloned()
        else {
            return true;
        };
        if id == MENU_SEND_NOW {
            self.api(ApiCall::SendScheduledNow { id: record_id });
            return true;
        }
        let when = entry["deliver_at"]
            .as_str()
            .and_then(super::schedule::parse_rfc3339)
            .map(|at| super::schedule::local_label(at, now_secs() as u64))
            .unwrap_or_else(|| "that time".into());
        let preview = first_line(entry["text"].as_str().unwrap_or(""));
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
            Confirmed::CancelScheduledSend { id: record_id },
            0,
            self.restore_point(),
        ));
        true
    }
}
