//! Home is a read-only operation on the paired desktop host. Only normalized
//! subscription windows and numeric resource counters leave this process.
use super::{Snapshot, WINDOWS, codex_windows};
use crate::{epoch, health};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

fn window(label: &str, used: f64, reset: Option<u64>, minutes: u64) -> Value {
    json!({"label":label,"remaining":100.-used,"reset":reset,"minutes":minutes})
}

fn codex(value: &Value, now: u64) -> Value {
    let windows: Vec<_> = codex_windows(value, now)
        .into_iter()
        .map(|(label, used, reset, mins)| window(&label, used, reset, mins))
        .collect();
    json!({"at":now,"windows":windows,"restricted":value["ordinaryUsageAllowed"]==false})
}
fn claude(s: Snapshot, now: u64) -> Value {
    let mut windows = vec![];
    for ((_, label, seconds), reading) in WINDOWS.into_iter().zip(s.windows) {
        if let Some((used, reset)) = reading.filter(|(_, reset)| s.at <= now && *reset > now) {
            windows.push(window(label, used, Some(reset), seconds / 60));
        }
    }
    json!({"at":s.at,"windows":windows})
}

// Coalesce requests from all clients. Slow account reads must not block
// resource samples or a steer. Never cache the provider response itself.
#[derive(Default)]
struct Account {
    next: Option<Instant>,
    busy: bool,
    last: Value,
}
fn account() -> Value {
    static STATE: std::sync::LazyLock<Mutex<Account>> = std::sync::LazyLock::new(Default::default);
    let mut cache = STATE.lock().unwrap();
    if !cache.busy && cache.next.is_none_or(|t| Instant::now() >= t) {
        cache.busy = true;
        tokio::spawn(async {
            #[cfg(not(test))]
            let value = nightwire_agent::limits().await.ok();
            #[cfg(test)]
            let value = Some(json!({"rateLimits":{}}));
            let mut cache = STATE.lock().unwrap();
            cache.busy = false;
            cache.next =
                Some(Instant::now() + Duration::from_secs(if value.is_some() { 300 } else { 60 }));
            if let Some(value) = value {
                cache.last = codex(&value, epoch() as u64);
            }
        });
    }
    let mut result = cache.last.clone();
    result["loading"] = cache.busy.into();
    result
}

fn discord(path: &Path, now: i64) -> Option<Value> {
    let db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .ok()?;
    db.busy_timeout(Duration::from_millis(100)).ok()?;
    db.query_row(
        "SELECT sum(CASE WHEN name IN ('rust_rss','launcher_rss') THEN value END),
        sum(CASE WHEN name IN ('rust_cpu','launcher_cpu') THEN value END) FROM metrics
        WHERE stamp=(SELECT max(stamp) FROM metrics WHERE name='rust_rss' AND stamp>=?)",
        [now - 90],
        |row| Ok(json!({"rss":row.get::<_,f64>(0)?,"cpu":row.get::<_,Option<f64>>(1)?})),
    )
    .ok()
}

fn sample(file: Option<PathBuf>) -> Value {
    let mut counters: Value = health::resources(true)
        .into_iter()
        .map(|(k, v)| (k.to_string(), Value::from(v)))
        .collect::<serde_json::Map<_, _>>()
        .into();
    if let Some(metrics) = file.and_then(|p| discord(&p, epoch())) {
        counters["discord"] = metrics;
    }
    counters["at"] = epoch().into();
    counters
}

pub(crate) async fn report(file: Option<PathBuf>) -> anyhow::Result<Value> {
    static SYSTEM: tokio::sync::Mutex<Option<(Instant, Value)>> =
        tokio::sync::Mutex::const_new(None);
    let system = {
        let mut cached = SYSTEM.lock().await;
        if cached.as_ref().is_none_or(|(at, v)| {
            at.elapsed() >= Duration::from_secs(if v["rust_cpu"].is_null() { 1 } else { 8 })
        }) {
            let data = tokio::task::spawn_blocking(|| sample(file)).await?;
            *cached = Some((Instant::now(), data));
        }
        cached.as_ref().unwrap().1.clone()
    };
    #[cfg(not(test))]
    let snapshot = tokio::task::spawn_blocking(super::shared::current).await?;
    #[cfg(test)]
    let snapshot = None::<Snapshot>;
    let credits = tokio::task::spawn_blocking(|| super::openai::current(epoch())).await?;
    Ok(
        json!({"system":system,"openai_credits":credits,"codex":account(),"claude":snapshot.map(|s|claude(s,epoch() as u64))}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filtered_windows_only() {
        let v = codex(
            &json!({"rateLimits":{"limitId":"codex","primary":{"windowDurationMins":300,"usedPercent":25.5,"resetsAt":500},"secondary":{"usedPercent":35,"resetsAt":100},"private":"excluded"}}),
            100,
        );
        assert_eq!(
            v["windows"],
            json!([{"minutes":300,"remaining":74.5,"reset":500,"label":"5h"}])
        );
        assert!(!v.to_string().contains("excluded"));
        let s = Snapshot {
            at: 100,
            windows: [Some((0., 110)), Some((99., 120))],
        };
        assert_eq!(claude(s, 110)["windows"][0]["remaining"], 1.);
        assert_eq!(claude(s, 125)["windows"], json!([]));
    }
}
