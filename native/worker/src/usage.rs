//! Discord quota report. Forward only checked numbers and fixed labels.
use crate::card::label;
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

pub async fn report(credits: &str) -> String {
    #[cfg(not(test))]
    let result = nightwire_agent::limits().await;
    #[cfg(test)]
    let result: Result<Value, String> = Ok(
        serde_json::json!({"rateLimitsByLimitId":{"codex":{"secondary":{"windowDurationMins":10080,"usedPercent":57,"resetsAt":crate::epoch()+302400}}}}),
    );
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let body = result
        .ok()
        .and_then(|value| format_limits(&value, now))
        .unwrap_or_else(|| {
            "Live limits unavailable. Check the service account’s Codex login and CLI version."
                .into()
        });
    let mut report = format!(
        "**{} · account usage** · <t:{now}:t>\n{body}",
        label("codex")
    );
    if let Some(section) = claude_section(now).await {
        report.push_str(&format!("\n\n**{} Code** · {section}", label("claude")));
    }
    report.push_str(&format!("\n\n**{}**\n{credits}", label("koji")));
    report
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Snapshot {
    at: u64,
    windows: [Option<(f64, u64)>; 2],
}
const WINDOWS: [(&str, &str, u64); 2] =
    [("five_hour", "5h", 18000), ("seven_day", "Weekly", 604800)];

impl Snapshot {
    fn parse(bytes: &[u8], at: u64) -> Option<Self> {
        if bytes.len() > 2048 || at == 0 {
            return None;
        }
        let data: Value = serde_json::from_slice(bytes).ok()?;
        let windows = WINDOWS.map(|(key, _, seconds)| {
            let v = &data["rate_limits"][key];
            let used = v["used_percentage"].as_f64()?;
            let reset = v["resets_at"].as_u64()?;
            ((0.0..=100.).contains(&used) && reset > at && reset - at <= seconds + 300)
                .then_some((used, reset))
        });
        Some(Self { at, windows })
    }
    fn render(&self, now: u64) -> Option<String> {
        let at = self.at;
        if at > now {
            return None;
        }
        let mut lines = vec![];
        for ((key, label, seconds), window) in WINDOWS.into_iter().zip(self.windows) {
            let Some((used, reset)) = window.filter(|(_, t)| *t > now) else {
                continue;
            };
            lines.push(window_line(label, used, Some(reset)));
            if key == "seven_day" && reset - at <= seconds {
                lines.push(pace(used, reset - at));
            }
        }
        if lines.is_empty() {
            return None;
        }
        let age = if now - at >= 3600 {
            "stale snapshot"
        } else {
            "snapshot"
        };
        Some(format!("{age} <t:{at}:R>\n{}", lines.join("\n")))
    }
}

pub(crate) mod home;
pub(crate) mod openai;
mod shared;

pub(crate) fn exhausted_claude_window(now: i64) -> Option<i64> {
    confirmed_window(shared::latest()?, now)
}

fn confirmed_window(snapshot: Snapshot, now: i64) -> Option<i64> {
    let (used, reset) = snapshot.windows[0]?;
    let now = u64::try_from(now).ok()?;
    (snapshot.at <= now
        && used >= 100.
        && reset > now
        && reset - now <= crate::quota::MAX_WINDOW
        && !snapshot.windows[1].is_some_and(|(u, t)| u >= 100. && t > now))
    .then_some(i64::try_from(reset).ok()?)
}
pub fn watch_claude() {
    shared::start();
}

#[cfg(not(test))]
async fn claude_section(now: u64) -> Option<String> {
    let snapshot = shared::current();
    if snapshot.is_none() && !crate::claude::installed() {
        return None;
    }
    Some(
        snapshot
            .and_then(|s| s.render(now))
            .unwrap_or_else(|| "No current limits. Check the Claude Code status line.".into()),
    )
}

#[cfg(test)]
async fn claude_section(now: u64) -> Option<String> {
    Snapshot {
        at: now,
        windows: [Some((12., now + 1800)), None],
    }
    .render(now)
}

fn pace(used: f64, seconds: u64) -> String {
    let days = seconds as f64 / 86400.;
    let target = 100. * (7. - days) / 7.;
    let delta = used - target;
    let status = if used == 100. {
        "🔴 Weekly quota exhausted".into()
    } else if delta.abs() <= 1. {
        "🟢 On pace".into()
    } else if delta > 0. {
        format!("🟠 {delta:.1} points over pace")
    } else {
        format!("🟢 {:.1} points under pace", -delta)
    };
    let filled = (used / 5.).round_ties_even() as usize;
    let marker = (target / 5.).round_ties_even() as usize;
    let mut bar = vec!['░'; 20];
    bar[..filled].fill('█');
    bar.insert(marker, '│');
    let bar: String = bar.into_iter().collect();
    let mut line =
        format!("**Pace** · `{bar}` {used}% used · `│` {target:.1}% target\n**{status}**");
    if days > 1. && used < 100. {
        line.push_str(&format!(" · {:.1}% per day left", (100. - used) / days));
    }
    line
}

fn window_line(label: &str, used: f64, reset: Option<u64>) -> String {
    let remaining = ((100. - used) * 100.).round() / 100.;
    let filled = (remaining / 10.).round_ties_even() as usize;
    let bar = "█".repeat(filled) + &"░".repeat(10 - filled);
    let when = reset
        .map(|t| format!(" · resets <t:{t}:R> (<t:{t}:f>)"))
        .unwrap_or_default();
    format!("**{label}** · `{bar}` **{remaining}% left**{when}")
}

fn codex_windows(result: &Value, now: u64) -> Vec<(String, f64, Option<u64>, u64)> {
    let indexed = &result["rateLimitsByLimitId"]["codex"];
    let limits = if indexed.as_object().is_some_and(|map| !map.is_empty()) {
        indexed
    } else {
        &result["rateLimits"]
    };
    if !limits["limitId"].is_null() && limits["limitId"] != "codex" {
        return vec![];
    }
    let mut lines = Vec::new();
    for (key, fallback) in [("primary", "Primary"), ("secondary", "Secondary")] {
        let window = &limits[key];
        let Some(used) = window["usedPercent"]
            .as_f64()
            .filter(|v| (0.0..=100.0).contains(v))
        else {
            continue;
        };
        let reset = window["resetsAt"].as_u64();
        if reset.is_some_and(|t| t <= now) {
            continue;
        }
        let mins = window["windowDurationMins"].as_u64().unwrap_or_default();
        let label = match mins {
            10080 => "Weekly".into(),
            1440 => "Daily".into(),
            0 => fallback.into(),
            n if n % 60 == 0 => format!("{}h", n / 60),
            n => format!("{n}m"),
        };
        lines.push((label, used, reset, mins));
    }
    lines
}

fn format_limits(result: &Value, now: u64) -> Option<String> {
    let mut lines = Vec::new();
    for (label, used, reset, mins) in codex_windows(result, now) {
        lines.push(window_line(&label, used, reset));
        if mins == 10080
            && let Some(t) = reset
            && t - now <= 604800
        {
            lines.push(pace(used, t - now));
        }
    }
    if lines.is_empty() {
        return None;
    }
    if result["ordinaryUsageAllowed"] == false {
        lines.push("Codex reports ordinary usage is currently unavailable.".into());
    }
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn continuation_requires_a_current_exhausted_five_hour_window() {
        let window = |at, short, weekly| Snapshot {
            at,
            windows: [short, weekly],
        };
        let full = Some((100., 700));
        let weekly = Some((31., 900));
        assert_eq!(confirmed_window(window(100, full, weekly), 200), Some(700));
        assert_eq!(confirmed_window(window(100, full, None), 200), Some(700));
        for s in [
            window(300, full, weekly),
            window(100, Some((99.9, 700)), weekly),
            window(100, None, weekly),
            window(100, Some((100., 200)), weekly),
            window(100, Some((100., 90000)), weekly),
            window(100, full, Some((100., 800))),
        ] {
            assert_eq!(confirmed_window(s, 200), None);
        }
    }
    use serde_json::json;
    #[test]
    fn claude_uses_snapshot_time_and_ignores_expired_or_unrelated_limits() {
        let at = 1735689600u64;
        let mut data = json!({"other":"private","rate_limits":{
            "five_hour":{"used_percentage":12.5,"resets_at":at+18000},
            "seven_day":{"used_percentage":60,"resets_at":at+302400}
        }});
        let render =
            |v: &Value, now| Snapshot::parse(&serde_json::to_vec(v).unwrap(), at)?.render(now);
        let report = render(&data, at + 3600).unwrap();
        assert_eq!(report.lines().count(), 5);
        for part in [
            "stale snapshot",
            "87.5% left",
            "40% left",
            "10.0 points over pace",
            "<t:1735707600:R>",
            "<t:1735707600:f>",
            "<t:1735689600:R>",
        ] {
            assert!(report.contains(part), "{report}");
        }
        assert!(!report.contains("private"));
        assert!(!render(&data, at + 18000).unwrap().contains("87.5%"));
        assert!(render(&data, at + 604800).is_none());
        assert!(render(&data, at - 1).is_none());
        data["rate_limits"]["five_hour"]["used_percentage"] = json!(101);
        assert!(render(&data, at).unwrap().contains("40% left"));
        data["rate_limits"]["seven_day"]["resets_at"] = json!(at * 1000);
        assert!(render(&data, at).is_none());
        assert!(Snapshot::parse(b"partial", at).is_none());
    }
    #[test]
    fn live_windows_and_weekly_target() {
        let result = json!({"rateLimitsByLimitId":{"codex":{
            "primary":{"windowDurationMins":300,"usedPercent":30,"resetsAt":1000200},
            "secondary":{"windowDurationMins":10080,"usedPercent":57,"resetsAt":1325020}
        }},"accountId":"private"});
        let line = format_limits(&result, 1_000_000).unwrap();
        for part in [
            "5h",
            "70% left",
            "<t:1000200:R>",
            "Weekly",
            "43% left",
            "█████████│██░░░░░░░░░",
            "10.7 points over pace",
            "46.3% target",
            "11.4% per day left",
        ] {
            assert!(line.contains(part), "{part}");
        }
        assert!(!line.contains("private"));
    }

    #[test]
    fn expired_or_unrelated_quota_hidden() {
        let mut result = json!({"rateLimits":{"primary":{"usedPercent":100,"windowDurationMins":10080,"resetsAt":100}}});
        assert!(format_limits(&result, 100).is_none());
        assert!(
            format_limits(&result, 90)
                .unwrap()
                .contains("Weekly quota exhausted")
        );
        result["rateLimits"]["limitId"] = json!("other");
        assert!(format_limits(&result, 90).is_none());
    }
}
