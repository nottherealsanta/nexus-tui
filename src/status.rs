//! Core's disk-space state (`/api/info` `disk`, `disk.space`) and a turn's recorded checks
//! (`checks` in turn summaries, `session.checks`).

use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Checks {
    pub status: String,
    pub list: Vec<Check>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Check {
    pub name: String,
    pub also: Vec<String>,
    pub command: String,
    pub directory: String,
    pub result: String,
    pub reason: String,
    pub commit: String,
    pub dirty: bool,
    pub finished: Option<f64>,
    pub stale: bool,
}

/// `None` for an older Core, which sends no `checks`.
pub fn checks_of(v: &Value) -> Option<Checks> {
    let st = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    let status = v.get("status")?.as_str()?.to_owned();
    let list = v["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| Check {
            name: st(c, "name"),
            also: c["also"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|a| a.as_str().map(str::to_owned))
                .collect(),
            command: st(c, "command"),
            directory: st(c, "directory"),
            result: st(c, "result"),
            reason: st(c, "reason"),
            commit: st(c, "commit"),
            dirty: c["dirty"].as_bool().unwrap_or(false),
            finished: c["finished"].as_f64(),
            stale: c["stale"].as_bool().unwrap_or(false),
        })
        .collect();
    Some(Checks { status, list })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Failed,
    Plain,
    Muted,
}

fn rank(result: &str) -> u8 {
    match result {
        "failed" => 0,
        "running" => 1,
        "passed" => 3,
        _ => 2,
    }
}

/// The footer item's forms, longest first; a narrow footer takes the first that fits. Each form is a
/// list of `·`-separated parts. Empty when there is nothing to say.
pub fn footer_forms(c: &Checks) -> Vec<Vec<(String, Mark)>> {
    if c.list.is_empty() {
        return if c.status == "none" {
            vec![vec![("no checks ran".into(), Mark::Muted)]]
        } else {
            Vec::new()
        };
    }
    let mut list: Vec<&Check> = c.list.iter().collect();
    list.sort_by_key(|x| rank(&x.result));
    let part = |x: &Check| {
        // A result this client does not know is never shown as passed.
        let (word, mark) = match x.result.as_str() {
            "failed" => ("failed", Mark::Failed),
            "passed" => ("passed", Mark::Plain),
            "running" => ("running", Mark::Muted),
            _ => ("unclear", Mark::Muted),
        };
        (format!("{} {word}", x.name), mark)
    };
    // Every form keeps the stale mark: a pass for older code never reads as a current one.
    let stale = list.iter().any(|x| x.stale);
    let form = |shown: usize, since: &str| {
        let mut parts: Vec<(String, Mark)> = list.iter().take(shown).map(|x| part(x)).collect();
        if list.len() > shown {
            parts.push((format!("+{}", list.len() - shown), Mark::Muted));
        }
        if stale {
            parts.push((since.into(), Mark::Muted));
        }
        parts
    };
    let failed = list.iter().filter(|x| x.result == "failed").count();
    let mut short = vec![if failed > 0 {
        (format!("{failed} failed"), Mark::Failed)
    } else {
        (
            format!(
                "{} check{}",
                list.len(),
                if list.len() == 1 { "" } else { "s" }
            ),
            Mark::Muted,
        )
    }];
    if stale {
        short.push(("changed since".into(), Mark::Muted));
    }
    let mut forms = vec![
        form(2, "code changed since"),
        form(1, "code changed since"),
        form(1, "changed since"),
        short,
    ];
    forms.dedup();
    forms
}

/// The lines the turn-details popover adds for the checks.
pub fn detail_lines(c: &Checks, clock: impl Fn(f64) -> Option<String>) -> Vec<String> {
    let mut out = Vec::new();
    for x in &c.list {
        let result = if x.reason.is_empty() {
            x.result.clone()
        } else {
            format!("{}: {}", x.result, x.reason)
        };
        out.push(format!(
            "{} · {result}{}",
            x.name,
            if x.stale {
                " · code changed since"
            } else {
                ""
            }
        ));
        if !x.also.is_empty() {
            out.push(format!("also {}", x.also.join(", ")));
        }
        out.push(format!("$ {}", x.command));
        out.push(format!("in {}", x.directory));
        let mut meta = Vec::new();
        if !x.commit.is_empty() {
            let short: String = x.commit.chars().take(8).collect();
            meta.push(format!(
                "commit {short}{}",
                if x.dirty {
                    " with uncommitted changes"
                } else {
                    ""
                }
            ));
        }
        match x.finished {
            Some(f) => meta.extend(clock(f)),
            None => meta.push("not finished".into()),
        }
        out.push(meta.join(" · "));
    }
    out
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

    fn checks(status: &str, items: &[(&str, &str, bool)]) -> Checks {
        let list: Vec<Value> = items.iter().map(|(name, result, stale)| json!({
            "name": name, "result": result, "stale": stale, "command": name, "directory": "/r",
            "commit": "9f2c000011112222", "dirty": true, "finished": null, "reason": null,
        })).collect();
        checks_of(&json!({"status": status, "checks": list})).unwrap()
    }

    fn line(c: &Checks) -> String {
        footer_forms(c)
            .first()
            .map(|f| {
                f.iter()
                    .map(|p| p.0.as_str())
                    .collect::<Vec<_>>()
                    .join(" · ")
            })
            .unwrap_or_default()
    }

    #[test]
    fn footer_words_each_state_and_never_invents_a_pass() {
        assert_eq!(
            line(&checks(
                "ran",
                &[("cargo test", "passed", false), ("ruff", "failed", false)]
            )),
            "ruff failed · cargo test passed"
        );
        assert_eq!(
            line(&checks(
                "ran",
                &[
                    ("a", "passed", false),
                    ("b", "failed", false),
                    ("c", "unclear", false)
                ]
            )),
            "b failed · c unclear · +1"
        );
        assert_eq!(
            line(&checks("running", &[("pytest", "running", false)])),
            "pytest running"
        );
        assert_eq!(
            line(&checks("ran", &[("pytest", "surprising", false)])),
            "pytest unclear"
        );
        assert_eq!(
            line(&checks("ran", &[("pytest", "passed", true)])),
            "pytest passed · code changed since"
        );
        for form in footer_forms(&checks(
            "ran",
            &[("pytest", "passed", true), ("ruff", "passed", false)],
        )) {
            assert!(
                form.last().is_some_and(|p| p.0.ends_with("changed since")),
                "{form:?}"
            );
        }
        assert_eq!(line(&checks("none", &[])), "no checks ran");
        assert_eq!(line(&checks("not_needed", &[])), "");
        assert_eq!(line(&checks("unknown", &[])), "");
        assert!(checks_of(&Value::Null).is_none(), "an older Core");
        assert_eq!(
            footer_forms(&checks("ran", &[("x", "unclear", false)]))[0][0].1,
            Mark::Muted
        );
    }

    #[test]
    fn details_name_command_folder_commit_and_result() {
        let lines = detail_lines(&checks("ran", &[("ruff", "failed", true)]), |_| None);
        assert_eq!(
            lines,
            [
                "ruff · failed · code changed since",
                "$ ruff",
                "in /r",
                "commit 9f2c0000 with uncommitted changes · not finished"
            ]
        );
    }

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
