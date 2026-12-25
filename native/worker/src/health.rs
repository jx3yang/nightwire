//! Compact Discord dashboard. Resource readings refer to this native worker
//! alone, so keep them separate from the Python worker's tree-wide samples.
use rusqlite::{Connection, params};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

pub fn record(db: &Connection, key: &str, elapsed: Duration) {
    let _ = db.execute(
        "INSERT INTO metrics(stamp,name,value) VALUES(?,?,?)",
        params![now(), key, elapsed.as_secs_f64()],
    );
}

#[cfg(windows)]
fn resources() -> Vec<(&'static str, f64)> {
    use std::{sync::Mutex, time::Instant};
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::{
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::{GetCurrentProcess, GetProcessTimes},
        },
    };

    const MIB: f64 = 1048576.0;
    static PREVIOUS: Mutex<Option<(Instant, u64)>> = Mutex::new(None);
    let mut values = Vec::new();
    let mut mem = PROCESS_MEMORY_COUNTERS_EX::default();
    mem.cb = size_of_val(&mem) as u32;
    let mut host = MEMORYSTATUSEX::default();
    host.dwLength = size_of_val(&host) as u32;
    let [mut born, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: current process pseudo-handle and sized, initialized output buffers.
    unsafe {
        let process = GetCurrentProcess();
        if K32GetProcessMemoryInfo(process, (&raw mut mem).cast(), mem.cb) != 0 {
            values.push(("rust_rss", mem.WorkingSetSize as f64 / MIB));
            values.push(("rust_private", mem.PrivateUsage as f64 / MIB));
        }
        if GlobalMemoryStatusEx(&mut host) != 0 {
            values.push(("host_total", host.ullTotalPhys as f64 / MIB));
            values.push((
                "host_used",
                (host.ullTotalPhys - host.ullAvailPhys) as f64 / MIB,
            ));
        }
        if GetProcessTimes(process, &mut born, &mut exit, &mut kernel, &mut user) != 0 {
            let ticks =
                |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
            let used = ticks(kernel) + ticks(user);
            let instant = Instant::now();
            if let Some((old, previous)) = PREVIOUS.lock().unwrap().replace((instant, used)) {
                let cpus = std::thread::available_parallelism().map_or(1, usize::from);
                let pct = used.saturating_sub(previous) as f64
                    / (100000.0 * (instant - old).as_secs_f64() * cpus as f64);
                if pct.is_finite() {
                    values.push(("rust_cpu", pct));
                }
            }
        }
    }
    values
}

pub fn sample(db: &Connection) {
    let stamp = now();
    #[cfg(windows)]
    {
        let readings = resources();
        if let Ok(tx) = db.unchecked_transaction() {
            for (key, value) in readings {
                let _ = tx.execute(
                    "INSERT INTO metrics(stamp,name,value) VALUES(?,?,?)",
                    params![stamp, key, value],
                );
            }
            let _ = tx.commit();
        }
    }
    let _ = db.execute("DELETE FROM metrics WHERE stamp<?", [stamp - 86400.0]);
}

fn bar(pct: f64) -> String {
    let n = (pct / 10.0).round().clamp(0.0, 10.0) as usize;
    if n == 0 && pct > 0.0 {
        return "▏░░░░░░░░░".into();
    }
    format!("{}{}", "█".repeat(n), "░".repeat(10 - n))
}

fn duration(s: f64) -> String {
    if s < 1.0 {
        format!("{:.0}ms", s * 1000.0)
    } else if s < 60.0 {
        format!("{s:.1}s")
    } else {
        format!("{:.1}m", s / 60.0)
    }
}

pub fn report(db: &Connection, uptime: Duration, active: usize, hours: u32) -> String {
    use std::fmt::Write;
    let t = now();
    let hours = hours.clamp(1, 24);
    let start = t - 3600.0 * f64::from(hours);
    let min = uptime.as_secs() / 60;
    let mut text = format!(
        "```\n🟢 Nightwire · System health\nUptime    {}d {}h {}m\n\nResources\n",
        min / 1440,
        min / 60 % 24,
        min % 60
    );
    let value = |name: &str| {
        db.query_row(
            "SELECT value FROM metrics WHERE name=? AND stamp>=? ORDER BY stamp DESC LIMIT 1",
            params![name, t - 90.0],
            |r| r.get::<_, f64>(0),
        )
        .ok()
    };
    if let Some(cpu) = value("rust_cpu") {
        let _ = writeln!(text, "CPU       {}  {cpu:.2}%", bar(cpu));
    }
    if let Some(total) = value("host_total") {
        if let Some(rss) = value("rust_rss") {
            let _ = writeln!(
                text,
                "Worker    {}  {rss:.1} MiB RSS",
                bar(rss * 100.0 / total)
            );
        }
        if let Some(used) = value("host_used") {
            let _ = writeln!(
                text,
                "Host RAM  {}  {:.1}/{:.1} GiB",
                bar(used * 100.0 / total),
                used / 1024.0,
                total / 1024.0
            );
        }
    }
    if let Some(private) = value("rust_private") {
        let _ = writeln!(text, "Private   {private:.1} MiB");
    }
    let _ = writeln!(
        text,
        "Agents    {active} active\n\n{:<18}{:>9}{:>9}{:>6}",
        format!("Latency · {hours}h"),
        "p50",
        "p95",
        "n"
    );
    if let Ok(mut query) =
        db.prepare("SELECT value FROM metrics WHERE name=? AND stamp>=? ORDER BY value")
    {
        for (key, label) in [
            ("gateway", "Discord gateway"),
            ("intake", "Message intake"),
            ("ack", "Slash ACK"),
            ("dispatch", "Agent dispatch"),
            ("first_text", "First Codex text"),
            ("steer", "Steering ACK"),
            ("turn", "Agent turn"),
            ("delivery", "Final delivery"),
        ] {
            if let Ok(rows) = query.query_map(params![key, start], |r| r.get::<_, f64>(0)) {
                let values: Vec<_> = rows.flatten().collect();
                let n = values.len();
                if n > 0 {
                    let _ = writeln!(
                        text,
                        "{label:<18}{:>9}{:>9}{n:>6}",
                        duration(values[(n - 1) / 2]),
                        duration(values[(95 * n).div_ceil(100) - 1])
                    );
                }
            }
        }
    }
    text.push_str("```");
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dashboard() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE metrics (stamp REAL,name TEXT,value REAL); INSERT INTO metrics VALUES(1,'turn',100);").unwrap();
        sample(&db);
        record(&db, "turn", Duration::from_millis(1600));
        let text = report(&db, Duration::from_secs(3600), 2, 24);
        assert!(
            text.contains("Latency · 24h") && text.contains("2 active") && text.contains("1.6s")
        );
        assert!(!text.contains("1.7m"));
        #[cfg(windows)]
        assert!(text.contains("MiB RSS"));
    }
}
