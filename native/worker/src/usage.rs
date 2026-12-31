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
    let mut report = format!("**Codex · account usage** · <t:{now}:t>\n{body}");
    if let Some(section) = claude_section(now).await {
        report.push_str("\n\n");
        report.push_str(&section);
    }
    report
}

#[cfg(not(test))]
async fn claude_section(now: u64) -> Option<String> {
    let home = std::path::PathBuf::from(std::env::var_os("USERPROFILE")?);
    let bytes = match tokio::fs::read(home.join(".claude.json")).await {
        Ok(bytes) => bytes,
        Err(_) if !crate::claude::installed() => return None,
        Err(_) => vec![],
    };
    Some(format_claude(&bytes, now).unwrap_or_else(|| {
        "**Claude Code** - No current quota snapshot. Check /usage in Claude Code.".into()
    }))
}

#[cfg(test)]
async fn claude_section(now: u64) -> Option<String> {
    let data = serde_json::json!({"oauthAccount":{"accountUuid":"test"},"cachedUsageUtilization":{
        "accountUuid":"test","fetchedAtMs":now*1000,"utilization":{"five_hour":{"utilization":12}}
    }});
    format_claude(&serde_json::to_vec(&data).ok()?, now)
}

// Only read the account match and usage snapshot. Never forward raw cache fields.
fn format_claude(bytes: &[u8], now: u64) -> Option<String> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Profile {
        oauth_account: Account,
        cached_usage_utilization: Snapshot,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Account {
        account_uuid: String,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Snapshot {
        account_uuid: String,
        fetched_at_ms: u64,
        utilization: Value,
    }
    let profile: Profile = serde_json::from_slice(bytes).ok()?;
    let cache = profile.cached_usage_utilization;
    let at = cache.fetched_at_ms / 1000;
    if cache.account_uuid.is_empty()
        || cache.account_uuid != profile.oauth_account.account_uuid
        || at == 0
        || at > now
    {
        return None;
    }
    let mut lines = vec![];
    for (key, label, seconds) in [
        ("five_hour", "5h", 18000),
        ("seven_day", "Weekly", 604800),
        ("seven_day_sonnet", "Sonnet weekly", 604800),
        ("seven_day_opus", "Opus weekly", 604800),
    ] {
        let w = &cache.utilization[key];
        let Some(used) = w["utilization"]
            .as_f64()
            .filter(|n| (0.0..=100.0).contains(n))
        else {
            continue;
        };
        let reset = if w["resets_at"].is_null() {
            if now - at >= seconds {
                continue;
            }
            None
        } else {
            let Some(t) = w["resets_at"]
                .as_str()
                .and_then(|s| {
                    time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339)
                        .ok()
                })
                .and_then(|dt| u64::try_from(dt.unix_timestamp()).ok())
                .filter(|t| *t > now)
            else {
                continue;
            };
            Some(t)
        };
        lines.push(window_line(label, used, reset));
        if key == "seven_day"
            && let Some(t) = reset
            && t - at <= seconds
        {
            lines.push(pace(used, t - at));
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
    Some(format!(
        "**Claude Code** - {age} <t:{at}:R>\n{}",
        lines.join("\n")
    ))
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
    use serde_json::json;
    #[test]
    fn claude_uses_snapshot_time_and_ignores_expired_or_unrelated_limits() {
        let mut data = json!({"oauthAccount":{"accountUuid":"private"},
        "cachedUsageUtilization":{"accountUuid":"private","fetchedAtMs":1735689600000u64,
          "utilization":{
            "five_hour":{"utilization":12.5,"resets_at":"2025-01-01T05:00:00Z"},
            "seven_day":{"utilization":60,"resets_at":"2025-01-04T12:00:00+00:00"},
            "seven_day_opus":{"utilization":101},
            "seven_day_sonnet":{"utilization":30,"resets_at":"invalid"}
          }}});
        let render = |v: &Value, now| format_claude(&serde_json::to_vec(v).unwrap(), now);
        let at = 1735689600;
        let report = render(&data, at + 3600).unwrap();
        for part in [
            "stale snapshot",
            "87.5% left",
            "40% left",
            "10.0 points over pace",
            "<t:1735707600:R>",
        ] {
            assert!(report.contains(part), "{report}");
        }
        for part in ["private", "Sonnet", "Opus"] {
            assert!(!report.contains(part));
        }
        assert!(!render(&data, at + 18000).unwrap().contains("87.5%"));
        assert!(render(&data, at + 604800).is_none());
        assert!(render(&data, at - 1).is_none());
        data["oauthAccount"]["accountUuid"] = json!("changed");
        assert!(render(&data, at).is_none());
        assert!(format_claude(b"partial", at).is_none());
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
