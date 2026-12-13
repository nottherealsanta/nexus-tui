//! The Scheduled messages view (`scheduled.open`, `/scheduled`): pending and failed scheduled
//! sends of every project, with send-now, cancel, copy and dismiss. The composer's schedule mode
//! shares the list (`app/schedule.rs`), so both show failed records (docs/scheduled-sends.md).

use super::schedule::first_line;
use super::*;

impl App {
    /// Open the list of every project's pending and failed scheduled sends.
    pub(crate) fn open_scheduled(&mut self) {
        self.open_overlay(OverlayKind::Scheduled {
            selected: 0,
            top: 0,
        });
        self.ui.scheduled_sends = None;
        self.ui.scheduled_sends_error = None;
        self.api(ApiCall::ScheduledSends);
    }

    pub(crate) fn scheduled_open(&self) -> bool {
        matches!(
            self.ui.overlay.as_ref().map(|o| &o.kind),
            Some(OverlayKind::Scheduled { .. })
        )
    }

    pub(crate) fn scheduled_selected_mut(&mut self) -> Option<&mut usize> {
        match self.ui.overlay.as_mut().map(|o| &mut o.kind) {
            Some(OverlayKind::Scheduled { selected, .. }) => Some(selected),
            _ => None,
        }
    }

    fn scheduled_selected(&self) -> Option<&Value> {
        let Some(Overlay {
            kind: OverlayKind::Scheduled { selected, .. },
            ..
        }) = self.ui.overlay.as_ref()
        else {
            return None;
        };
        self.scheduled_sends().get(*selected)
    }

    fn scheduled_move(&mut self, delta: isize) {
        let total = self.scheduled_sends().len();
        if total == 0 {
            return;
        }
        let (current, top) = self.scheduled_cursor();
        let selected_index =
            (current as isize + delta).clamp(0, total.saturating_sub(1) as isize) as usize;
        let top_index = crate::render::scheduled_top(self, selected_index, top, self.regions.area);
        if let Some(Overlay {
            kind: OverlayKind::Scheduled { selected, top },
            ..
        }) = self.ui.overlay.as_mut()
        {
            *selected = selected_index;
            *top = top_index;
        }
    }

    fn scheduled_cursor(&self) -> (usize, usize) {
        match self.ui.overlay.as_ref().map(|o| &o.kind) {
            Some(OverlayKind::Scheduled { selected, top }) => (*selected, *top),
            _ => (0, 0),
        }
    }

    /// Enter or a click on the row: send a pending message now, or copy a failed one's text.
    pub(crate) fn scheduled_activate(&mut self, index: Option<usize>) {
        if let Some(index) = index {
            self.scheduled_select(index);
        }
        let Some(entry) = self.scheduled_selected() else {
            return;
        };
        let entry = entry.clone();
        if entry["state"].as_str() == Some("failed") {
            self.scheduled_copy(&entry);
        } else {
            self.scheduled_send_now(&entry);
        }
    }

    pub(crate) fn scheduled_select(&mut self, index: usize) {
        if index >= self.scheduled_sends().len() {
            return;
        }
        let (_, top) = self.scheduled_cursor();
        let top_index = crate::render::scheduled_top(self, index, top, self.regions.area);
        if let Some(Overlay {
            kind: OverlayKind::Scheduled { selected, top },
            ..
        }) = self.ui.overlay.as_mut()
        {
            *selected = index;
            *top = top_index;
        }
    }

    pub(crate) fn scheduled_send_now_at(&mut self, index: usize) {
        let entry = self.scheduled_sends().get(index).cloned();
        if let Some(entry) = entry {
            self.scheduled_select(index);
            self.scheduled_send_now(&entry);
        }
    }

    pub(crate) fn scheduled_copy_at(&mut self, index: usize) {
        let entry = self.scheduled_sends().get(index).cloned();
        if let Some(entry) = entry {
            self.scheduled_select(index);
            self.scheduled_copy(&entry);
        }
    }

    fn scheduled_send_now(&mut self, entry: &Value) {
        let Some(id) = entry["id"].as_str().map(str::to_owned) else {
            return;
        };
        self.api(ApiCall::SendScheduledNow { id });
    }

    fn scheduled_copy(&mut self, entry: &Value) {
        let text = entry["text"].as_str().unwrap_or("").to_owned();
        if text.is_empty() {
            return;
        }
        self.effects.push(Effect::Copy(text));
        self.toast(Level::Success, "Copied");
    }

    /// `d`: cancel a pending message (after asking) or dismiss a failed one (no confirm).
    fn scheduled_remove_selected(&mut self) {
        let Some(entry) = self.scheduled_selected().cloned() else {
            return;
        };
        let Some(id) = entry["id"].as_str().map(str::to_owned) else {
            return;
        };
        if entry["state"].as_str() == Some("failed") {
            self.api(ApiCall::DismissScheduledSend { id });
            return;
        }
        let when = entry["deliver_at"]
            .as_str()
            .and_then(crate::app::schedule::parse_rfc3339)
            .map(|at| crate::app::schedule::local_label(at, now_secs() as u64))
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
            Confirmed::CancelScheduledSend { id },
            0,
            self.restore_point(),
        ));
    }

    /// The Scheduled list's keys; the arrows move the selection and Esc is the shared close.
    pub(crate) fn scheduled_key(&mut self, name: &str) -> bool {
        match name {
            "up" => self.scheduled_move(-1),
            "down" => self.scheduled_move(1),
            "enter" => self.scheduled_activate(None),
            "d" => self.scheduled_remove_selected(),
            _ => return false,
        }
        true
    }
}
