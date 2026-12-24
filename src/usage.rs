//! Provider usage table for `GET /api/usage` (K11).

use serde_json::Value;

const WEEK: f64 = 604_800.0;

pub fn gauge_cells(used: Option<f64>) -> [u8; 10] {
    let eighths = used
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
        .clamp(0.0, 100.0);
    let eighths = (eighths * 0.8).round_ties_even() as i32;
    std::array::from_fn(|i| (eighths - 8 * i as i32).clamp(0, 8) as u8)
}

pub fn percent_left(used: Option<f64>) -> String {
    let Some(used) = used.filter(|v| v.is_finite()) else {
        return "—".into();
    };
    let left = 100.0 - used.clamp(0.0, 100.0);
    if left.fract() != 0.0 && !(10.0..=90.0).contains(&left) {
        format!("{left:.1}%")
    } else {
        format!("{left:.0}%")
    }
}

pub fn reserve(
    used: Option<f64>,
    reset: Option<f64>,
    period: Option<f64>,
    now: f64,
) -> Option<f64> {
    let (used, reset, period) = (used?, reset?, period?);
    if !used.is_finite()
        || !reset.is_finite()
        || !period.is_finite()
        || period < WEEK
        || reset <= now
    {
        return None;
    }
    Some(100.0 * (1.0 - (reset - now) / period) - used.clamp(0.0, 100.0))
}

pub fn reserve_text(value: Option<f64>) -> String {
    match value.filter(|v| v.is_finite()).map(f64::round_ties_even) {
        Some(v) if v > 0.0 => format!("+{v:.0}%"),
        Some(v) if v < 0.0 => format!("{v:.0}%"),
        Some(_) => "0%".into(),
        None => "—".into(),
    }
}

/// Duration to a reset, at minute precision, with the two largest units.
pub fn duration(at: Option<f64>, now: f64) -> String {
    let Some(at) = at.filter(|v| v.is_finite()) else {
        return "—".into();
    };
    let secs = (at - now).max(0.0) as u64;
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    match (d, h, m) {
        (0, 0, 0) => "now".into(),
        (0, 0, m) => format!("{m}m"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

/// Seconds until the window is used up if the usage so far continues at the same rate;
/// `None` when it would outlast the window or there is nothing to extrapolate.
pub fn runs_out(
    used: Option<f64>,
    reset: Option<f64>,
    period: Option<f64>,
    now: f64,
) -> Option<f64> {
    let (used, reset, period) = (used?, reset?, period?);
    if !used.is_finite()
        || !reset.is_finite()
        || !period.is_finite()
        || period <= 0.0
        || reset <= now
    {
        return None;
    }
    let used = used.clamp(0.0, 100.0);
    let elapsed = period - (reset - now);
    if used <= 0.0 || elapsed <= 0.0 {
        return None;
    }
    let left = (100.0 - used) * elapsed / used;
    (now + left < reset).then_some(left)
}

/// Time until the window runs out at the current rate, or `—`.
pub fn runs_out_text(
    used: Option<f64>,
    reset: Option<f64>,
    period: Option<f64>,
    now: f64,
) -> String {
    duration(runs_out(used, reset, period, now).map(|s| now + s), now)
}

fn age(at: f64, now: f64) -> String {
    let secs = (now - at).max(0.0) as u64;
    if secs < 60 {
        format!("{secs}s")
    } else {
        duration(Some(now), at)
    }
}

/// Time to a reset in its largest whole unit: `5d`, `15h`, `40m` or `now`.
fn duration_largest(at: f64, now: f64) -> String {
    let secs = (at - now).max(0.0) as u64;
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    if d > 0 {
        format!("{d}d")
    } else if h > 0 {
        format!("{h}h")
    } else if m > 0 {
        format!("{m}m")
    } else {
        "now".into()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Header,
    Provider {
        name: String,
        plan: String,
        url: String,
    },
    /// `2 resets · expires in 3d`; the link opens the provider's usage page.
    Resets {
        text: String,
        url: String,
    },
    Window {
        label: String,
        used: Option<u8>,
        cells: [u8; 10],
        kind: String,
        left: String,
        reserve: String,
        level: Level,
        runs_out: String,
        expires: String,
    },
    Note(String),
    Gap,
}

fn dashboard_url(p: &Value) -> String {
    p["dashboard_url"].as_str().unwrap_or_default().to_owned()
}

/// Stale cached snapshots may still carry Claude's breakdown row, which has no usage data.
fn hidden_window(w: &Value) -> bool {
    let label = w["label"].as_str().unwrap_or_default();
    label.starts_with("Weekly (Breakdown)")
        || (w["kind"].as_str() == Some("other") && w["used_percent"].as_f64().is_none())
}

fn resets_text(p: &Value, now: f64) -> Option<String> {
    let credits = p.get("reset_credits").filter(|c| c.is_object())?;
    let available = credits["available"].as_f64().filter(|n| *n > 0.0)? as u64;
    let mut at: Vec<f64> = credits["expires_at"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_f64)
        .collect();
    at.sort_by(f64::total_cmp);
    at.dedup();
    let mut text = format!("{available} reset{}", if available == 1 { "" } else { "s" });
    if let Some(first) = at.first() {
        text += &format!(" · expires in {}", duration_largest(*first, now));
    }
    Some(text)
}

/// The four reserve levels: red (well behind), orange (moderately behind), gray (on pace), green (ahead).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Red,
    Orange,
    Gray,
    Green,
}

/// Shared thresholds, in whole percent of the period (the same values as NSH's `reserveLevel`):
/// green at +3% or more, gray from -2% to +2%, orange down to -14%, red at -15% or worse.
pub const RESERVE_AHEAD: f64 = 3.0;
pub const RESERVE_BEHIND: f64 = -3.0;
pub const RESERVE_FAR_BEHIND: f64 = -15.0;

pub fn reserve_level(value: Option<f64>) -> Level {
    match value.filter(|v| v.is_finite()).map(f64::round_ties_even) {
        Some(v) if v >= RESERVE_AHEAD => Level::Green,
        Some(v) if v > RESERVE_BEHIND => Level::Gray,
        Some(v) if v > RESERVE_FAR_BEHIND => Level::Orange,
        Some(_) => Level::Red,
        None => Level::Gray,
    }
}

/// One rail-preview row: five-hour, weekly and monthly cells, the weekly reserve and a tail.
pub struct Preview {
    pub label: String,
    pub cells: [String; 3],
    pub reserve: Option<(String, Level)>,
    pub tail: String,
    pub error: bool,
}

impl Preview {
    /// The row as plain text, columns separated by two spaces.
    pub fn text(&self) -> String {
        let reserve = self.reserve.as_ref().map_or("", |(t, _)| t.as_str()).trim();
        let cells: Vec<&str> = self
            .cells
            .iter()
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .collect();
        let mut out = format!("{}  {}", self.label, cells.first().copied().unwrap_or(""));
        if !reserve.is_empty() {
            out.push(' ');
            out.push_str(reserve);
        }
        for cell in cells.iter().skip(1) {
            out.push_str("  ");
            out.push_str(cell);
        }
        if !self.tail.is_empty() {
            out.push_str("  ");
            out.push_str(&self.tail);
        }
        out
    }
}

/// One aligned table row per provider for the rail's hover popup: fixed window columns.
pub fn preview(usage: &Value, now: f64) -> Vec<Preview> {
    let mut out = Vec::new();
    for p in usage["providers"].as_array().into_iter().flatten() {
        let label = p["label"]
            .as_str()
            .or(p["id"].as_str())
            .unwrap_or("provider")
            .to_owned();
        if let Some(error) = p["error"].as_str().filter(|s| !s.is_empty()) {
            let short: String = error.chars().take(40).collect();
            out.push(Preview {
                label,
                cells: ["—".into(), String::new(), String::new()],
                reserve: None,
                tail: short,
                error: true,
            });
            continue;
        }
        let cells: [String; 3] = ["five_hour", "weekly", "monthly"].map(|kind| {
            let tag = match kind {
                "five_hour" => "5h",
                "weekly" => "wk",
                _ => "mo",
            };
            let found = p["windows"].as_array().into_iter().flatten().find(|w| {
                !hidden_window(w)
                    && w["kind"].as_str() == Some(kind)
                    && w["used_percent"].as_f64().is_some()
            });
            found.map_or_else(String::new, |w| {
                format!("{tag} {}", percent_left(w["used_percent"].as_f64()))
            })
        });
        let reserve = p["windows"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|w| {
                !hidden_window(w)
                    && w["kind"].as_str() == Some("weekly")
                    && w["used_percent"].as_f64().is_some()
            })
            .and_then(|w| {
                let value = reserve_value(w, now);
                value.map(|v| (reserve_text(Some(v)), reserve_level(Some(v))))
            });
        let tail = p
            .get("reset_credits")
            .and_then(|c| c["available"].as_f64())
            .filter(|n| *n > 0.0)
            .map_or_else(String::new, |n| format!("{} resets", n as u64));
        let mut cells = cells;
        if cells.iter().all(String::is_empty) {
            cells[0] = "—".into();
        }
        out.push(Preview {
            label,
            cells,
            reserve,
            tail,
            error: false,
        });
    }
    out
}

fn reserve_value(w: &Value, now: f64) -> Option<f64> {
    reserve(
        w["used_percent"].as_f64().map(|u| u.clamp(0.0, 100.0)),
        w["resets_at"].as_f64(),
        w["period_seconds"].as_f64(),
        now,
    )
}

pub const EMPTY: &str = "No provider is connected. Connect one in Settings.";

pub fn rows(usage: &Value, now: f64) -> Vec<Row> {
    if usage.get("fetched").is_some_and(Value::is_null) {
        return vec![Row::Note(
            "No usage snapshot yet. Press r to refresh.".into(),
        )];
    }
    let mut out = Vec::new();
    for p in usage["providers"].as_array().into_iter().flatten() {
        // An extra account keeps its provider's display rules through `base`.
        let id = p["base"].as_str().or(p["id"].as_str()).unwrap_or_default();
        if out.is_empty() {
            out.push(Row::Header);
        } else {
            out.push(Row::Gap);
        }
        out.push(Row::Provider {
            name: p["label"]
                .as_str()
                .or(p["id"].as_str())
                .unwrap_or("provider")
                .to_owned(),
            plan: p["plan"].as_str().unwrap_or_default().to_owned(),
            url: dashboard_url(p),
        });
        if let Some(text) = resets_text(p, now) {
            out.push(Row::Resets {
                text,
                url: dashboard_url(p),
            });
        }
        if let Some(error) = p["error"].as_str().filter(|s| !s.is_empty()) {
            out.push(Row::Note(format!("Could not read the limits: {error}")));
            continue;
        }
        let windows: Vec<_> = p["windows"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|w| {
                let label = w["label"].as_str().unwrap_or_default();
                !hidden_window(w)
                    && (id != "copilot"
                        || !(label == "Chat (monthly)" || label == "Completions (monthly)"))
            })
            .collect();
        for w in &windows {
            let used = w["used_percent"].as_f64().map(|u| u.clamp(0.0, 100.0));
            let reset = w["resets_at"].as_f64();
            let value = reserve(used, reset, w["period_seconds"].as_f64(), now);
            out.push(Row::Window {
                label: w["label"].as_str().unwrap_or("window").to_owned(),
                used: used.map(|u| u as u8),
                cells: gauge_cells(used),
                kind: w["kind"].as_str().unwrap_or_default().to_owned(),
                left: percent_left(used),
                reserve: reserve_text(value),
                level: reserve_level(value),
                runs_out: runs_out_text(used, reset, w["period_seconds"].as_f64(), now),
                expires: duration(reset, now),
            });
        }
        let notes: Vec<_> = p["notes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|n| !n.is_empty())
            .filter(|_| id != "codex")
            .filter(|n| {
                !(id == "grok" && (n.starts_with("Prepaid credits:") || n.ends_with(" of credits")))
            })
            .filter(|n| {
                !(id == "copilot"
                    && (n.starts_with("AI credits used this period:")
                        || n.starts_with("Chat: ")
                        || n.starts_with("Completions: ")))
            })
            .collect();
        if windows.is_empty() && notes.is_empty() {
            out.push(Row::Note("No limit windows reported.".into()));
        }
        out.extend(notes.into_iter().map(|n| Row::Note(n.to_owned())));
    }
    if out.is_empty() {
        out.push(Row::Note(EMPTY.into()));
    }
    if let Some(fetched) = usage["fetched"].as_f64() {
        out.push(Row::Gap);
        out.push(Row::Note(format!("Updated {} ago", age(fetched, now))));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn runs_out_extrapolates_the_current_rate() {
        // Half the week gone, half used: lasts exactly to the reset, so it never runs out early.
        assert_eq!(
            runs_out_text(Some(50.), Some(WEEK / 2.0), Some(WEEK), 0.),
            "—"
        );
        // A quarter of the week gone, half used: runs out after another quarter (1d 18h).
        assert_eq!(
            runs_out_text(Some(50.), Some(WEEK * 0.75), Some(WEEK), 0.),
            "1d 18h"
        );
        assert_eq!(
            runs_out_text(Some(0.), Some(WEEK / 2.0), Some(WEEK), 0.),
            "—"
        );
        assert_eq!(runs_out_text(None, Some(100.), Some(WEEK), 0.), "—");
    }

    #[test]
    fn usage_gauge_and_left() {
        for (used, eighths) in [
            (0., 0),
            (1., 1),
            (9., 7),
            (10., 8),
            (24., 19),
            (36., 29),
            (47., 38),
            (68., 54),
            (90., 72),
            (100., 80),
        ] {
            assert_eq!(
                gauge_cells(Some(used))
                    .iter()
                    .map(|v| u32::from(*v))
                    .sum::<u32>(),
                eighths
            );
        }
        assert_eq!(gauge_cells(None), [0; 10]);
        assert_eq!(gauge_cells(Some(10.625))[1], 0); // 8.5 eighths rounds to eight
        assert_eq!(gauge_cells(Some(11.875))[1], 2); // 9.5 rounds to ten
        assert_eq!(gauge_cells(Some(24.0)), [8, 8, 3, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(gauge_cells(Some(36.0)), [8, 8, 8, 5, 0, 0, 0, 0, 0, 0]);
        assert_eq!(percent_left(Some(24.0)), "76%");
        assert_eq!(percent_left(Some(100.0)), "0%");
        assert_eq!(percent_left(Some(0.2)), "99.8%");
        assert_eq!(percent_left(Some(99.8)), "0.2%");
        assert_eq!(percent_left(None), "—");
    }
    #[test]
    fn usage_reserve_and_duration() {
        assert_eq!(reserve_text(Some(8.5)), "+8%");
        assert_eq!(
            reserve_text(reserve(Some(41.5), Some(WEEK / 2.0), Some(WEEK), 0.0)),
            "+8%"
        );
        assert_eq!(reserve_text(Some(-8.5)), "-8%");
        assert_eq!(reserve_text(Some(0.0)), "0%");
        assert_eq!(reserve_text(Some(8.6)), "+9%");
        assert_eq!(
            reserve(Some(10.), Some(302_400.), Some(WEEK), 0.),
            Some(40.)
        );
        assert!(reserve(Some(10.), Some(100.), Some(18_000.), 0.).is_none());
        assert!(reserve(Some(10.), Some(100.), Some(WEEK - 1.), 0.).is_none());
        assert!(reserve(Some(10.), Some(100.), None, 0.).is_none());
        assert!(reserve(None, Some(100.), Some(WEEK), 0.).is_none());
        assert!(reserve(Some(10.), Some(0.), Some(WEEK), 0.).is_none());
        assert!(reserve(Some(10.), Some(100.), Some(30. * 86400.), 0.).is_some());
        assert_eq!(duration(None, 0.), "—");
        assert_eq!(duration(Some(-1.), 0.), "now");
        assert_eq!(duration(Some(59.), 0.), "now");
        assert_eq!(duration(Some(11_400.), 0.), "3h 10m");
        assert_eq!(duration(Some(187_200.), 0.), "2d 4h");
        assert_eq!(duration_largest(5. * 86_400. + 15. * 3600., 0.), "5d");
        assert_eq!(duration_largest(15. * 3600., 0.), "15h");
        assert_eq!(duration_largest(40. * 60., 0.), "40m");
        assert_eq!(duration_largest(0., 0.), "now");
    }
    #[test]
    fn usage_resets_line_names_the_count_and_soonest_expiry() {
        let one = serde_json::json!({"reset_credits": {"available": 1, "expires_at": [277_200]}});
        assert_eq!(
            resets_text(&one, 1.0).as_deref(),
            Some("1 reset · expires in 3d")
        );
        let many = serde_json::json!({"reset_credits": {"available": 2, "expires_at": [277_200, 364_000]}});
        assert_eq!(
            resets_text(&many, 1.0).as_deref(),
            Some("2 resets · expires in 3d")
        );
        let none = serde_json::json!({"reset_credits": {"available": 0, "expires_at": []}});
        assert_eq!(resets_text(&none, 1.0), None);
    }
    #[test]
    fn usage_cached_notes_and_details_are_hidden() {
        let data: Value = serde_json::from_str(nexus_interface::scenarios::PROVIDER_USAGE).unwrap();
        let text = format!("{:?}", rows(&data, 1.0));
        for hidden in [
            "Limit reached",
            "of credits",
            "of 300 left",
            "Prepaid credits: $2.50",
            "AI credits used this period",
        ] {
            assert!(!text.contains(hidden), "{text}");
        }
        assert!(text.contains("Other xAI note"));
        assert!(text.contains("Prepaid credits: $1.00"));
        assert!(matches!(rows(&data, 1.0)[0], Row::Header));
    }
}
