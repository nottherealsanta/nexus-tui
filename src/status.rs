//! Core's disk-space state (`/api/info` `disk`, `disk.space`) and whether the code changed after a turn's checks.

use serde_json::Value;

/// The turn-details line for [`code_changed`]. The checks themselves are not shown.
pub const CODE_CHANGED: &str = "Code changed since checks ran";

/// Whether the code changed after a turn's recorded checks (`checks` in turn summaries,
/// `session.checks`); `None` without a record.
pub fn code_changed(v: &Value) -> Option<bool> {
    v.get("status")?;
    Some(
        v["checks"]
            .as_array()?
            .iter()
            .any(|c| c["stale"].as_bool() == Some(true)),
    )
}

/// Sizes as Core words them.
pub fn bytes(n: u64) -> String {
    let n = n as f64;
    let k = 1024.0f64;
    if n >= k.powi(4) {
        format!("{:.1} TB", n / k.powi(4))
    } else if n >= k.powi(3) {
        format!("{:.1} GB", n / k.powi(3))
    } else if n >= k * k {
        format!("{:.0} MB", n / (k * k))
    } else if n >= k {
        format!("{:.0} KB", n / k)
    } else {
        format!("{n:.0} B")
    }
}

/// Core's disk state while it is low or critical.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Disk {
    state: String,
    free: u64,
    hidden: bool,
}

impl Disk {
    /// Take `/api/info` `disk` or a `disk.space` event. A changed state brings a hidden warning back.
    pub fn set(&mut self, v: &Value) {
        let Some(state) = v.get("state").and_then(Value::as_str) else {
            return;
        };
        let state = if state == "ok" { "" } else { state };
        if self.state != state {
            self.hidden = false;
        }
        self.state = state.to_owned();
        self.free = v.get("free_bytes").and_then(Value::as_u64).unwrap_or(0);
    }

    pub fn critical(&self) -> bool {
        self.state == "critical"
    }

    /// The banner's words; `None` when space is fine or the warning was hidden.
    pub fn banner(&self) -> Option<String> {
        if self.critical() {
            Some(format!(
                "Disk almost full: {} free. New turns are paused.",
                bytes(self.free)
            ))
        } else {
            (!self.state.is_empty() && !self.hidden)
                .then(|| format!("Low disk space: {} free", bytes(self.free)))
        }
    }

    pub fn hide(&mut self) {
        self.hidden = !self.critical();
    }
}

/// `disk.build_folders` of `/api/info?disk_folders=1`.
pub fn folders_of(info: &Value) -> Vec<(String, u64)> {
    info.pointer("/disk/build_folders")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|f| {
            Some((
                f["path"].as_str()?.to_owned(),
                f["bytes"].as_u64().unwrap_or(0),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn disk_banner_follows_the_state_and_only_a_warning_hides() {
        let gb = |x: f64| (x * 1024.0 * 1024.0 * 1024.0) as u64;
        let mut d = Disk::default();
        d.set(&json!({"state": "warning", "free_bytes": gb(8.2)}));
        assert_eq!(d.banner().as_deref(), Some("Low disk space: 8.2 GB free"));
        d.hide();
        d.set(&json!({"state": "warning", "free_bytes": gb(8.0)}));
        assert_eq!(d.banner(), None, "stays hidden in one state");
        d.set(&json!({"state": "critical", "free_bytes": gb(1.4)}));
        d.hide();
        assert_eq!(
            d.banner().as_deref(),
            Some("Disk almost full: 1.4 GB free. New turns are paused.")
        );
        d.set(&json!({"state": "warning", "free_bytes": gb(8.0)}));
        assert!(d.banner().is_some(), "a new state shows again");
        d.set(&json!({"state": "ok", "free_bytes": gb(50.0)}));
        assert_eq!(d.banner(), None);
        let info = json!({"disk": {"build_folders": [{"path": "/c/build/a", "bytes": gb(3.0)}]}});
        assert_eq!(folders_of(&info), vec![("/c/build/a".to_owned(), gb(3.0))]);
    }
}
