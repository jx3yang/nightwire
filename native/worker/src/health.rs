//! Numeric telemetry for the native worker, launcher chain and descendants.
use rusqlite::{Connection, params};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

pub fn koji_timing(db: &Connection, elapsed: Duration, api: Option<(u64, u64)>) {
    if let Some((tokens, saved)) = api {
        let _=db.execute("INSERT INTO metrics VALUES(?1,'koji_api',?2),(?1,'koji_input',?3),(?1,'koji_saved',?4)",params![now(),elapsed.as_secs_f64(),tokens,saved]);
    } else {
        record(db, "koji_shell", elapsed);
    }
}

pub fn record(db: &Connection, key: &str, elapsed: Duration) {
    let _ = db.execute(
        "INSERT INTO metrics(stamp,name,value) VALUES(?,?,?)",
        params![now(), key, elapsed.as_secs_f64()],
    );
}

use std::collections::{HashMap, HashSet};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE},
    System::{
        Diagnostics::ToolHelp::*,
        Performance::*,
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    },
};
const MIB: f64 = 1048576.0;

// Classify runner processes as service memory and their CLI trees as agent
// memory. Only include siblings directly owned by this app's supervisor.
type Processes = HashMap<u32, (u32, bool, bool)>;
fn snapshot(desktop: bool) -> (Processes, Vec<u32>) {
    let mut entries = HashMap::new();
    let mut clients = Vec::new();
    // SAFETY: a valid process snapshot is closed once, and the entry declares its size.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return (entries, clients);
        }
        let mut e = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snap, &mut e);
        while ok != 0 {
            let len = e
                .szExeFile
                .iter()
                .position(|x| *x == 0)
                .unwrap_or(e.szExeFile.len());
            let name = String::from_utf16_lossy(&e.szExeFile[..len]).to_ascii_lowercase();
            if desktop && name == "nightwire-client.exe" {
                clients.push(e.th32ProcessID);
            }
            entries.insert(
                e.th32ProcessID,
                (
                    e.th32ParentProcessID,
                    name.starts_with("nightwire-supervisor-")
                        || matches!(
                            name.as_str(),
                            "python.exe"
                                | "pythonw.exe"
                                | "nightwire-supervisor.exe"
                                | "nightwire-job.exe"
                        ),
                    name == "nightwire.exe",
                ),
            );
            ok = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    (entries, clients)
}

pub(crate) fn runner_ancestors() -> Vec<u32> {
    let (entries, _) = snapshot(false);
    let mut current = std::process::id();
    let mut seen = HashSet::new();
    let mut runners = vec![];
    while seen.insert(current)
        && let Some(&(parent, _, _)) = entries.get(&current)
    {
        if entries.get(&parent).is_some_and(|p| p.2) {
            runners.push(parent);
        }
        current = parent;
    }
    runners
}

fn tree(root: u32, desktop: bool) -> HashMap<u32, usize> {
    let (entries, clients) = snapshot(desktop);
    let app = root == std::process::id();
    let mut ids = classify(
        root,
        &entries,
        app,
        app && std::env::var_os("NIGHTWIRE_RUNNERS").is_some(),
    );
    for id in clients {
        ids.insert(id, 4);
    }
    ids
}
fn classify(
    root: u32,
    entries: &HashMap<u32, (u32, bool, bool)>,
    app: bool,
    runner_mode: bool,
) -> HashMap<u32, usize> {
    let mut ids = HashMap::from([(root, 0)]);
    if runner_mode
        && let Some(&(supervisor, _, _)) = entries.get(&root)
        && entries.get(&supervisor).is_some_and(|entry| entry.1)
    {
        for (&pid, &(parent, _, runner)) in entries {
            if runner && parent == supervisor && pid != root {
                ids.insert(pid, 3);
            }
        }
    }
    loop {
        let n = ids.len();
        for (&id, &(parent, _, _)) in entries {
            if ids.contains_key(&parent) {
                ids.entry(id).or_insert(2);
            }
        }
        if n == ids.len() {
            break;
        }
    }
    if !app {
        return ids;
    }
    let mut child = root;
    while let Some(&(parent, _, _)) = entries.get(&child) {
        if ids.contains_key(&parent) || !entries.get(&parent).is_some_and(|e| e.1) {
            break;
        }
        ids.insert(parent, 1);
        child = parent;
    }
    ids
}

pub fn monitor(path: std::path::PathBuf) -> nightwire_agent::Warmup {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut batch = Vec::new();
        while rx.recv_many(&mut batch, 64).await > 0 {
            let path = path.clone();
            let samples = std::mem::take(&mut batch);
            let result = tokio::task::spawn_blocking(move || {
                let db =
                    Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
                save_startup(&db, samples)
            })
            .await;
            if !matches!(result, Ok(Ok(()))) {
                crate::log_event("Codex telemetry write failed");
            }
        }
    });
    nightwire_agent::Warmup::monitored(tx)
}

fn save_startup(db: &Connection, samples: Vec<nightwire_agent::Sample>) -> rusqlite::Result<()> {
    use nightwire_agent::Sample;
    let stamp = now();
    let mut rows = vec![];
    for sample in samples {
        match sample {
            Sample::Metric(key, v) => rows.push((key, v)),
            Sample::Ready(pid, idle) => {
                // Don't count an active turn if checkout raced the snapshot.
                if idle.strong_count() == 0 {
                    continue;
                }
                let mut rss = 0.;
                let mut private = 0.;
                let mut root = false;
                for id in tree(pid, false).into_keys() {
                    let mut mem = PROCESS_MEMORY_COUNTERS_EX {
                        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
                        ..Default::default()
                    };
                    // SAFETY: initialized, sized buffer and one close per valid handle.
                    unsafe {
                        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
                        if h.is_null() {
                            continue;
                        }
                        if K32GetProcessMemoryInfo(h, (&raw mut mem).cast(), mem.cb) != 0 {
                            root |= id == pid;
                            rss += mem.WorkingSetSize as f64 / MIB;
                            private += mem.PrivateUsage as f64 / MIB;
                        }
                        CloseHandle(h);
                    }
                }
                if root && idle.strong_count() > 0 {
                    rows.extend([("pre_rss", rss), ("pre_private", private)]);
                }
            }
        }
    }
    let tx = db.unchecked_transaction()?;
    for (key, v) in rows {
        tx.execute(
            "INSERT INTO metrics(stamp,name,value) VALUES(?,?,?)",
            params![stamp, key, v],
        )?;
    }
    tx.commit()
}

fn gpu(ids: &HashSet<u32>) -> Option<(f64, f64)> {
    struct Query(PDH_HQUERY);
    impl Drop for Query {
        fn drop(&mut self) {
            // SAFETY: one successfully opened local query, owns both counter handles.
            unsafe {
                PdhCloseQuery(self.0);
            }
        }
    }
    // SAFETY: PDH owns the counter handles for the query lifetime. The output
    // buffer is aligned for items and includes the returned UTF-16 names.
    unsafe {
        let mut raw = std::ptr::null_mut();
        if PdhOpenQueryW(std::ptr::null(), 0, &mut raw) != 0 {
            return None;
        }
        let query = Query(raw);
        let mut handles = [std::ptr::null_mut(); 2];
        for (path, counter) in [
            r"\GPU Engine(*)\Utilization Percentage",
            r"\GPU Process Memory(*)\Dedicated Usage",
        ]
        .iter()
        .zip(&mut handles)
        {
            let wide: Vec<_> = path.encode_utf16().chain([0]).collect();
            if PdhAddEnglishCounterW(query.0, wide.as_ptr(), 0, counter) != 0 {
                return None;
            }
        }
        if PdhCollectQueryData(query.0) != 0 {
            return None;
        }
        std::thread::sleep(Duration::from_millis(250));
        if PdhCollectQueryData(query.0) != 0 {
            return None;
        }
        let (mut busy, mut bytes) = (0f64, 0f64);
        for (idx, h) in handles.into_iter().enumerate() {
            let (mut size, mut count) = (0, 0);
            if PdhGetFormattedCounterArrayW(
                h,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                std::ptr::null_mut(),
            ) != PDH_MORE_DATA
            {
                return None;
            }
            type Item = PDH_FMT_COUNTERVALUE_ITEM_W;
            let mut items = vec![Item::default(); (size as usize).div_ceil(size_of::<Item>())];
            if PdhGetFormattedCounterArrayW(
                h,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                items.as_mut_ptr(),
            ) != 0
            {
                return None;
            }
            for item in items.iter().take(count as usize) {
                if item.FmtValue.CStatus > 1 || item.szName.is_null() {
                    continue;
                }
                // Names from the Windows GPU provider start with pid_<decimal>_.
                let mut pid = 0u32;
                let mut i = 0;
                while *item.szName.add(i) != 0 {
                    let c = *item.szName.add(i);
                    if i >= 4 {
                        if !(48..=57).contains(&c) {
                            break;
                        }
                        pid = pid.saturating_mul(10).saturating_add((c - 48).into());
                    }
                    i += 1;
                }
                if ids.contains(&pid) {
                    let value = item.FmtValue.Anonymous.doubleValue;
                    if idx == 0 {
                        busy = busy.max(value);
                    } else {
                        bytes += value;
                    }
                }
            }
        }
        Some((busy, bytes / MIB))
    }
}

pub(crate) fn resources(desktop: bool) -> Vec<(&'static str, f64)> {
    use std::{sync::Mutex, time::Instant};
    type Baseline = (Instant, HashMap<(u32, u64), u64>);
    static PREVIOUS: Mutex<Option<Baseline>> = Mutex::new(None);
    let mut values = Vec::new();
    let mut host = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: initialized, sized output buffer.
    if unsafe { GlobalMemoryStatusEx(&mut host) } != 0 {
        values.push(("host_total", host.ullTotalPhys as f64 / MIB));
        values.push((
            "host_used",
            (host.ullTotalPhys - host.ullAvailPhys) as f64 / MIB,
        ));
    }
    let ids = tree(std::process::id(), desktop);
    let mut previous = PREVIOUS.lock().unwrap();
    let t = Instant::now();
    let mut baseline = HashMap::new();
    let mut groups = [[0f64; 3]; 5];
    let cpus = std::thread::available_parallelism().map_or(1, usize::from) as f64;
    for (&pid, &group) in &ids {
        let mut mem = PROCESS_MEMORY_COUNTERS_EX {
            cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        let [mut born, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
        // SAFETY: each successful OpenProcess is paired with CloseHandle.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                continue;
            }
            if K32GetProcessMemoryInfo(h, (&raw mut mem).cast(), mem.cb) != 0 {
                groups[group][0] += mem.WorkingSetSize as f64 / MIB;
                groups[group][1] += mem.PrivateUsage as f64 / MIB;
            }
            if GetProcessTimes(h, &mut born, &mut exit, &mut kernel, &mut user) != 0 {
                let ticks =
                    |v: FILETIME| ((v.dwHighDateTime as u64) << 32) | v.dwLowDateTime as u64;
                let key = (pid, ticks(born));
                let used = ticks(kernel) + ticks(user);
                baseline.insert(key, used);
                if let Some((stamp, old)) = previous.as_ref()
                    && let Some(last) = old.get(&key)
                    && t > *stamp
                {
                    groups[group][2] += used.saturating_sub(*last) as f64
                        / (100000.0 * (t - *stamp).as_secs_f64() * cpus);
                }
            }
            CloseHandle(h);
        }
    }
    let warm = previous.replace((t, baseline)).is_some();
    drop(previous);
    // Preserve the combined Rust service series for dashboard comparisons.
    for (i, runner) in groups[3].into_iter().enumerate() {
        groups[0][i] += runner;
    }
    for (group, keys) in groups.iter().take(if desktop { 5 } else { 4 }).zip([
        ["rust_rss", "rust_private", "rust_cpu"],
        ["launcher_rss", "launcher_private", "launcher_cpu"],
        ["child_rss", "child_private", "child_cpu"],
        ["runner_rss", "runner_private", "runner_cpu"],
        ["client_rss", "client_private", "client_cpu"],
    ]) {
        for i in 0..if warm { 3 } else { 2 } {
            values.push((keys[i], group[i]));
        }
    }
    if let Some((busy, vram)) = gpu(&ids.keys().copied().collect()) {
        values.push(("gpu", busy));
        values.push(("vram", vram));
    }
    values
}

pub fn sample(db: &Connection) {
    let stamp = now();
    static FIRST: std::sync::Once = std::sync::Once::new();
    FIRST.call_once(|| {
        if let Ok(mut q) =
            db.prepare("DELETE FROM metrics WHERE name='update_pending' RETURNING value")
        {
            let pending = q
                .query_map([], |r| r.get::<_, f64>(0))
                .ok()
                .and_then(|rows| rows.flatten().max_by(f64::total_cmp));
            if let Some(request) = pending
                && request <= stamp
            {
                record(db, "update_ready", Duration::from_secs_f64(stamp - request));
            }
        }
    });
    #[cfg(windows)]
    {
        let readings = resources(false);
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
    let sample_time = db
        .query_row(
            "SELECT max(stamp) FROM metrics WHERE name='rust_rss' AND stamp>=?",
            [t - 90.],
            |r| r.get::<_, f64>(0),
        )
        .unwrap_or(t);
    let value = |name: &str| {
        db.query_row(
            "SELECT value FROM metrics WHERE name=? AND stamp>=? ORDER BY stamp DESC LIMIT 1",
            params![name, sample_time],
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
                "Rust      {}  {rss:.1} MiB RSS",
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
    if let Some(gpu) = value("gpu") {
        let _ = writeln!(text, "Tree GPU  {}  {gpu:.2}% busiest engine", bar(gpu));
        if let Some(vram) = value("vram") {
            let _ = writeln!(text, "VRAM      {vram:.1} MiB dedicated");
        }
    } else {
        text.push_str("Tree GPU  unavailable\n");
    }
    let _ = writeln!(text, "\nMiB         RSS Peak {hours}h Private    CPU");
    for (group, label) in [
        ("rust", "Rust"),
        ("runner", " Runners"),
        ("launcher", "Launcher"),
        ("child", "Children"),
    ] {
        let key = format!("{group}_rss");
        if let Some(rss) = value(&key) {
            let private = value(&format!("{group}_private")).unwrap_or_default();
            let cpu = value(&format!("{group}_cpu"))
                .map(|v| format!("{v:.2}%"))
                .unwrap_or_else(|| "—".into());
            let peak = db
                .query_row(
                    "SELECT max(value) FROM metrics WHERE name=? AND stamp>=?",
                    params![key, start],
                    |r| r.get::<_, f64>(0),
                )
                .unwrap_or(rss);
            let _ = writeln!(
                text,
                "{label:<8}{rss:>7.1}{peak:>8.1}{private:>8.1}{cpu:>8}"
            );
        }
    }
    let queued = db
        .query_row(
            "SELECT (SELECT count(*) FROM native_queue)+(SELECT count(*) FROM backlog)",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or_default();
    let _ = writeln!(
        text,
        "Agents    {active} active · {queued} queued\n\n{:<18}{:>9}{:>9}{:>6}",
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
            ("intake_check", "Channel check"),
            ("ack", "Slash ACK"),
            ("dispatch", "Agent dispatch"),
            ("warm_resume", "Resume warm"),
            ("cold_resume", "Resume cold"),
            ("warm_new", "New warm"),
            ("cold_new", "New cold"),
            ("first_delta", "First Codex delta"),
            ("first_text", "First agent text"),
            ("koji_api", "Koji API"),
            ("koji_shell", "Koji shell"),
            ("steer", "Steering ACK"),
            ("turn", "Agent turn"),
            ("delivery_first", "First Discord post"),
            ("delivery_format", "Formatting"),
            ("delivery_api", "Discord API"),
            ("delivery_upload", "Upload time"),
            ("delivery_plain", "No upload total"),
            ("delivery_files", "With upload total"),
            ("delivery", "Final delivery"),
            ("loop", "Loop lag"),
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
    if let Ok((done,failed,stopped))=db.query_row("SELECT sum(outcome='Done'),sum(outcome='Failed'),sum(outcome='Stopped') FROM events WHERE stamp>=?",[t-86400.],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?))){
        let _=writeln!(text,"\n24h · {done} done · {failed} failed · {stopped} stopped");
    }
    if let Ok(delay)=db.query_row("SELECT value FROM metrics WHERE name='update_ready' AND stamp>=? ORDER BY stamp DESC LIMIT 1",[t-86400.],|r|r.get::<_,f64>(0)){
        let _=writeln!(text,"Latest update → online  {}",duration(delay));
    }
    if let Ok((tokens,saved))=db.query_row("SELECT sum(CASE WHEN name='koji_input' THEN value ELSE 0 END),sum(CASE WHEN name='koji_saved' THEN value ELSE 0 END) FROM metrics WHERE stamp>=? AND name IN ('koji_input','koji_saved')", [start],|r|Ok((r.get::<_,f64>(0)?,r.get::<_,f64>(1)?))) {
        let _=writeln!(text,"Koji · {tokens:.0} input tokens · {:.1} MiB replay trimmed",saved/1048576.);
    }
    if let Ok((attempts,used,expired,replaced,failed,timeout,stale))=db.query_row(
        "SELECT sum(name='pre_attempt'),sum(name='pre_used'),sum(name='pre_expired'),
        sum(name='pre_replaced'),sum(name='pre_failed'),sum(name='pre_timeout'),sum(name='pre_stale')
        FROM metrics WHERE stamp>=? AND name GLOB 'pre_*'",[start],
        |r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?,r.get::<_,i64>(3)?,r.get::<_,i64>(4)?,r.get::<_,i64>(5)?,r.get::<_,i64>(6)?))){
        let _=writeln!(text,"Warmup · {attempts} started · {used} used · {expired} expired");
        if replaced+failed+timeout+stale>0 {
            let _=writeln!(text,"{replaced} replaced · {failed} failed · {timeout} timed out · {stale} stale");
        }
    }
    if let Ok((rss,private,n))=db.query_row(
        "SELECT avg(CASE WHEN name='pre_rss' THEN value END),avg(CASE WHEN name='pre_private' THEN value END),count(*)/2
        FROM metrics WHERE stamp>=? AND name IN ('pre_rss','pre_private')",[start],
        |r|Ok((r.get::<_,f64>(0)?,r.get::<_,f64>(1)?,r.get::<_,i64>(2)?))){
        let _=writeln!(text,"Idle Codex avg · {rss:.1} RSS · {private:.1} private MiB (n={n})");
    }
    text.push_str("```");
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_account_for_this_apps_sibling_runners_and_descendants() {
        let snapshot = HashMap::from([
            (1, (0, true, false)),  // supervisor
            (2, (1, false, true)),  // Discord app
            (3, (1, false, true)),  // sibling runner
            (4, (3, false, false)), // Codex
            (5, (4, false, false)), // command
            (6, (1, false, false)), // build
            (7, (8, false, true)),  // unrelated runner
        ]);
        assert_eq!(
            classify(2, &snapshot, true, true),
            HashMap::from([(1, 1), (2, 0), (3, 3), (4, 2), (5, 2)])
        );
        assert_eq!(
            classify(2, &snapshot, true, false),
            HashMap::from([(1, 1), (2, 0)])
        );
        assert_eq!(
            classify(4, &snapshot, false, false),
            HashMap::from([(4, 0), (5, 2)])
        );
    }
    #[test]
    fn warmup_dashboard_separates_startup_and_ignores_claimed_memory() {
        use nightwire_agent::Sample::*;
        use std::sync::Arc;
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE metrics(stamp REAL,name TEXT,value REAL)")
            .unwrap();
        let idle = Arc::new(());
        save_startup(
            &db,
            vec![
                Metric("warm_new", 0.044),
                Metric("cold_resume", 0.261),
                Metric("pre_attempt", 1.),
                Metric("pre_used", 0.004),
                Ready(std::process::id(), Arc::downgrade(&idle)),
                Ready(std::process::id(), Default::default()),
            ],
        )
        .unwrap();
        let text = report(&db, Duration::ZERO, 0, 1);
        assert!(
            text.contains("1 started · 1 used · 0 expired") && text.contains("private MiB (n=1)"),
            "{text}"
        );
        assert!(
            text.lines()
                .any(|s| s.contains("New warm") && s.contains("44ms"))
        );
        assert!(
            text.lines()
                .any(|s| s.contains("Resume cold") && s.contains("261ms"))
        );
        assert!(!text.contains("Resume warm"));
    }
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
