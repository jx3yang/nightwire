//! Discord quota report. Forward only checked numbers and fixed labels.
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

pub async fn report() -> String {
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
    format!("**Codex · account usage** · <t:{now}:t>\n{body}")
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

fn format_limits(result: &Value, now: u64) -> Option<String> {
    let indexed = &result["rateLimitsByLimitId"]["codex"];
    let limits = if indexed.as_object().is_some_and(|map| !map.is_empty()) {
        indexed
    } else {
        &result["rateLimits"]
    };
    if !limits["limitId"].is_null() && limits["limitId"] != "codex" {
        return None;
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
        let remaining = ((100. - used) * 100.).round() / 100.;
        let filled = (remaining / 10.).round_ties_even() as usize;
        let bar = "█".repeat(filled) + &"░".repeat(10 - filled);
        let when = reset
            .map(|t| format!(" · resets <t:{t}:R> (<t:{t}:f>)"))
            .unwrap_or_default();
        lines.push(format!("**{label}** · `{bar}` **{remaining}% left**{when}"));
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
    use serde_json::json;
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
