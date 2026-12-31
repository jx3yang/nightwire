use super::*;
pub(crate) mod catalog;
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
    sync::LazyLock,
};
fn role(name: &str) -> Result<&'static str> {
    Ok(match name {
        "default" => "",
        "reviewer" => {
            "Review for correctness, regressions and missing tests. Cite files and lines. Do not edit."
        }
        "architect" => {
            "Propose an implementation plan, trade-offs and validation steps. Do not edit."
        }
        "debugger" => "Reproduce the issue, isolate the root cause and verify a minimal fix.",
        "tester" => {
            "Focus on edge cases and regression coverage. Report which checks actually ran."
        }
        "performance" => {
            "Measure first. Identify bottlenecks and quantify the effect of any change."
        }
        _ => anyhow::bail!("Unknown persona"),
    })
}
pub fn persona(name: &str, req: &mut nightwire_agent::Request) -> Result<()> {
    let prefix = role(name)?;
    if matches!(name, "reviewer" | "architect") {
        req.access = nightwire_agent::Access::ReadOnly;
    }
    if !prefix.is_empty() {
        req.prompt = format!("{prefix}\n\n{}", req.prompt);
    }
    Ok(())
}
pub(super) fn valid_model(m: &str) -> bool {
    m.len() <= 128
        && m.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && m.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:+/[]-".contains(&b))
}
fn settings(db: &Connection, tid: &str) -> Result<String> {
    Ok(db.query_row("SELECT strategy,coalesce(model,'default'),coalesce(effort,'default'),persona,CASE notify WHEN 1 THEN 'on' WHEN 0 THEN 'completion only' ELSE 'off' END FROM prefs WHERE tid=?",[tid],|r|Ok(format!("{} · model {} · effort {} · {} persona · pings {}",r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?)))?)
}
fn tune(
    db: &Connection,
    v: &Value,
    tid: &str,
    agent: &str,
    catalog: &catalog::Catalog,
) -> Result<String> {
    let model = option(v, "model").as_str();
    let mut effort = option(v, "effort").as_str();
    let name = option(v, "persona").as_str();
    let notify = option(v, "notify").as_bool();
    if let Some(m) = model
        && (!valid_model(m)
            || (agent == "claude" && m.starts_with("gpt-"))
            || (agent == "codex" && m.starts_with("claude-")))
    {
        return Ok("Enter a model ID or default.".into());
    }
    let (saved, old): (Option<String>, Option<String>) =
        db.query_row("SELECT model,effort FROM prefs WHERE tid=?", [tid], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    let levels = catalog.levels(agent, model.or(saved.as_deref()));
    if let Some(e) = effort
        && !catalog::allowed(agent, &levels, e)
    {
        return Ok(format!(
            "Unsupported effort for this {agent} model. Choose a suggested level or default."
        ));
    }
    if model.is_some()
        && effort.is_none()
        && old
            .as_deref()
            .is_some_and(|e| !catalog::allowed(agent, &levels, e))
    {
        effort = Some("default");
    }
    if let Some(n) = name {
        role(n)?;
    }
    ensure!(db.execute("UPDATE prefs SET model=nullif(coalesce(?1,model),'default'),effort=nullif(coalesce(?2,effort),'default'),persona=coalesce(?3,persona),notify=CASE WHEN ?4 IS NULL THEN notify WHEN ?4 THEN 1 ELSE NULL END WHERE tid=?5",params![model,effort,name,notify,tid])?==1);
    display_settings(db, tid, agent, catalog)
}
fn display_settings(
    db: &Connection,
    tid: &str,
    agent: &str,
    cat: &catalog::Catalog,
) -> Result<String> {
    let text = settings(db, tid)?;
    if agent != "claude" {
        return Ok(text);
    }
    let (model, effort): (Option<String>, Option<String>) =
        db.query_row("SELECT model,effort FROM prefs WHERE tid=?", [tid], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    let (m, e) = cat.effective(model.as_deref(), effort.as_deref());
    Ok(text
        .replace(
            "model default",
            &format!("model {}", m.unwrap_or("pending CLI")),
        )
        .replace(
            "effort default",
            &format!("effort {}", e.unwrap_or("unspecified")),
        ))
}
fn board(app: &App, v: &Value) -> Result<String> {
    let s = &app.store;
    let db = s.db()?;
    let inbox = option(v, "inbox") == true;
    let page = page_number(v);
    let mut rows=db.prepare("SELECT t.id,t.agent,t.cwd,coalesce(a.state,'Idle'),a.updated,s.due,s.remaining,(SELECT count(*) FROM native_queue n WHERE n.tid=t.id)+(SELECT count(*) FROM backlog b WHERE b.tid=t.id) FROM threads t LEFT JOIN activity a ON a.tid=t.id LEFT JOIN schedules s ON s.tid=t.id WHERE t.owner=? ORDER BY CASE a.state WHEN 'Needs input' THEN 0 WHEN 'Running' THEN 1 WHEN 'Queued' THEN 2 ELSE 3 END,a.updated DESC,t.id")?;
    let lines = rows
        .query_map(params![s.owner], |r| {
            let tid: String = r.get(0)?;
            let state: String = if app.waiting(&tid) {
                "Needs input".into()
            } else {
                r.get(3)?
            };
            if inbox
                && !matches!(
                    state.as_str(),
                    "Needs input"
                        | "Failed"
                        | "Interrupted by restart"
                        | "Queue held"
                        | "Completed · delivery unconfirmed · use /resend"
                )
                && r.get::<_, usize>(7)? == 0
            {
                return Ok(None);
            }
            let path = PathBuf::from(r.get::<_, String>(2)?);
            let folder = clip(
                path.file_name()
                    .and_then(|v| v.to_str())
                    .unwrap_or("Projects"),
                35,
            );
            let stamp = r
                .get::<_, Option<i64>>(4)?
                .map(|n| format!(" <t:{n}:R>"))
                .unwrap_or_default();
            let next = if let Some(due) = r.get::<_, Option<i64>>(5)? {
                format!(" · next <t:{due}:R> ×{}", r.get::<_, i64>(6)?)
            } else {
                String::new()
            };
            let pending: usize = r.get(7)?;
            let queued = if pending > 0 {
                format!(" · {pending} queued")
            } else {
                String::new()
            };
            Ok(Some(format!(
                "<#{tid}> · {} / {folder} · {state}{queued}{stamp}{next}",
                card::label(&r.get::<_, String>(1)?)
            )))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    let pages = lines.len().div_ceil(10).max(1);
    let mut body = lines
        .into_iter()
        .skip((page - 1) * 10)
        .take(10)
        .collect::<Vec<_>>()
        .join("\n");
    if body.is_empty() {
        body = "No tasks on this page.".into();
    }
    Ok(format!(
        "**{} · {page}/{pages}**\n{}",
        if inbox {
            "Needs attention"
        } else {
            "Nightwire"
        },
        clip(&body, 1900)
    ))
}
pub fn clip(raw: &str, n: usize) -> String {
    let mut used = 0;
    raw.chars()
        .take_while(|c| {
            used += c.len_utf16();
            used <= n
        })
        .collect()
}
fn page_number(v: &Value) -> usize {
    option(v, "page").as_u64().unwrap_or(1).clamp(1, 1_000_000) as usize
}

fn release_session(
    s: &Store,
    tid: &str,
    agent: &str,
    next: Option<&str>,
    handback: bool,
) -> Result<String> {
    let mut db = s.db()?;
    let tx = db.transaction()?;
    let (session, cwd): (Option<String>, String) = tx.query_row(
        "SELECT session,cwd FROM threads WHERE id=? AND owner=?",
        params![tid, s.owner],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let peer: Option<String> = tx
        .query_row("SELECT session FROM peers WHERE tid=?", [tid], |r| r.get(0))
        .optional()?;
    let mut commands = vec![];
    if handback {
        for (a, id) in [
            (agent, session),
            (if agent == "codex" { "claude" } else { "codex" }, peer),
        ] {
            if let Some(sid) = id {
                ensure!(
                    history::valid(&sid)
                        || (a == "koji"
                            && sid.len() == 32
                            && sid.bytes().all(|c| c.is_ascii_hexdigit()))
                );
                let prefix = match a {
                    "koji" => &format!("{} resume", koji::EXE),
                    "codex" => "codex resume",
                    _ => "claude --resume",
                };
                commands.push(format!("`{prefix} {sid}`"));
            }
        }
        if commands.is_empty() {
            return Ok("No completed session to release yet.".into());
        }
    }
    for table in [
        "transcript_cursor",
        "quota_resume",
        "schedules",
        "undelivered",
        "staged_files",
        "peers",
        "native_answers",
    ] {
        tx.execute(&format!("DELETE FROM {table} WHERE tid=?"), [tid])?;
    }
    tx.execute(
        "UPDATE threads SET session=NULL,agent=coalesce(?,agent) WHERE id=?",
        params![next, tid],
    )?;
    if next.is_some() {
        tx.execute("UPDATE prefs SET model=NULL,effort=NULL WHERE tid=?", [tid])?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO activity VALUES(?,'Idle',unixepoch())",
        [tid],
    )?;
    let boundary = (((std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64)
        - 1420070400000)
        << 22)
        | 0x3fffff;
    tx.execute(
        "INSERT OR REPLACE INTO discord_cursor VALUES (?,?,?,?)",
        params![tid, s.guild, s.parent, boundary],
    )?;
    tx.execute(
        "DELETE FROM discord_receipts WHERE tid=? AND mid<=?",
        params![tid, boundary],
    )?;
    tx.commit()?;
    Ok(if handback {
        format!(
            "Released. From `{cwd}` run {}. Schedule cleared.",
            commands.join(" or ")
        )
    } else {
        "Fresh session. Schedule, staged files and saved answer cleared. Thread history remains visible.".into()
    })
}
use crate::providers::other;
pub(crate) fn files() -> Result<Vec<(std::time::SystemTime, String, PathBuf)>> {
    let mut dirs = vec![history::home()?.join("sessions")];
    for length in [4, 2, 2] {
        let mut next = vec![];
        for dir in dirs {
            for e in fs::read_dir(dir).into_iter().flatten().flatten() {
                let name = e.file_name();
                if name.len() == length
                    && name.as_encoded_bytes().iter().all(u8::is_ascii_digit)
                    && history::regular(&e.path(), true)
                {
                    next.push(e.path());
                }
            }
        }
        dirs = next;
    }
    let mut rows = vec![];
    for dir in dirs {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = e.path();
            if path.extension().is_some_and(|ext| ext == "jsonl")
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                && stem.starts_with("rollout-")
                && let Some(id) = stem.get(stem.len().saturating_sub(36)..)
                && history::valid(id)
                && history::regular(&path, false)
                && let Ok(time) = e.metadata().and_then(|m| m.modified())
            {
                rows.push((time, id.to_owned(), path));
            }
        }
    }
    rows.sort_unstable_by(|a, b| b.cmp(a));
    Ok(rows)
}
fn snapshot(path: &Path, detail: bool) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let offset = file.metadata().ok()?.len().saturating_sub(1 << 21);
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut data = vec![];
    file.take(1 << 21).read_to_end(&mut data).ok()?;
    let mut info = None;
    let mut model = "Codex".to_string();
    for line in data
        .split(|&b| b == b'\n')
        .skip(usize::from(offset > 0))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        if line.len() > 131072 {
            continue;
        }
        let Ok(ev) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let p = &ev["payload"];
        if ev["type"] == "compacted" {
            break;
        }
        if ev["type"] == "turn_context" && info.is_some() {
            if let Some(m) = p["model"].as_str().filter(|m| valid_model(m)) {
                model = format!("Codex · {m}");
            }
            break;
        }
        if info.is_none()
            && ev["type"] == "event_msg"
            && p["type"] == "token_count"
            && p["info"]["last_token_usage"]["total_tokens"].is_u64()
        {
            info = Some(p["info"].clone());
        }
    }
    let i = info?;
    let last = &i["last_token_usage"];
    let used = last["total_tokens"].as_u64()?;
    let Some(window) = i["model_context_window"].as_u64().filter(|n| *n > 0) else {
        return Some(format!("{model} · {used} tokens · window unknown"));
    };
    let pct = used as f64 * 100. / window as f64;
    let fill = (pct / 10.).round().min(10.) as usize;
    let mut body = format!(
        "{model} · {}{} {pct:.1}% used · {:.1}% left",
        "█".repeat(fill),
        "░".repeat(10 - fill),
        (100. - pct).max(0.)
    );
    if detail {
        body += &format!(
            "\n{used} / {window} tokens · {} free",
            window.saturating_sub(used)
        );
        for (key, label) in [
            ("input_tokens", "input"),
            ("cached_input_tokens", "cached"),
            ("output_tokens", "output"),
            ("reasoning_output_tokens", "reasoning"),
        ] {
            if let Some(n) = last[key].as_u64() {
                body += &format!(" · {n} {label}");
            }
        }
        if let Some(total) = i["total_token_usage"]["total_tokens"].as_u64() {
            body += &format!("\nSession total · {total} tokens including repeated context");
        }
    }
    Some(body)
}
fn inspect(s: &Store, tid: &str, page: usize) -> Result<String> {
    let parent = tid == s.parent;
    let db = s.db()?;
    let mut query=db.prepare("SELECT t.id,t.agent,t.session,t.cwd FROM threads t LEFT JOIN activity a ON a.tid=t.id WHERE owner=? AND (? OR t.id=?) ORDER BY a.updated DESC,t.id LIMIT 8 OFFSET ?")?;
    let rows = query
        .query_map(
            params![
                s.owner,
                parent,
                tid,
                if parent { (page - 1) * 8 } else { 0 }
            ],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let paths = if rows.iter().any(|r| r.1 == "codex") {
        files()?
    } else {
        vec![]
    };
    let mut lines = vec![];
    for (id, agent, sid, cwd) in rows {
        let body = match sid {
            None => format!("{agent} · Context pending the first saved turn."),
            Some(sid) => if agent == "codex" {
                paths
                    .iter()
                    .find(|(_, key, p)| {
                        key == &sid && history::metadata(p, key).as_deref() == Some(Path::new(&cwd))
                    })
                    .and_then(|(_, _, p)| snapshot(p, !parent))
            } else {
                other(&[&agent, &sid, &cwd])
                    .ok()
                    .and_then(|v| v.as_str().map(String::from))
            }
            .unwrap_or_else(|| format!("{agent} · No recent context snapshot.")),
        };
        lines.push(if parent {
            format!("<#{id}> · {}", clip(&body, 190))
        } else {
            body
        });
    }
    Ok(if lines.is_empty() {
        "No sessions on this page.".into()
    } else {
        lines.join("\n")
    })
}

pub async fn handle(app: &Arc<App>, v: &Value, tid: &str, cmd: &str) -> Result<String> {
    let s = &app.store;
    match cmd {
        "board" => return board(app, v),
        "status" | "context" => {
            let a = app.clone();
            let id = tid.to_owned();
            let page = page_number(v);
            let context =
                tokio::task::spawn_blocking(move || inspect(&a.store, &id, page)).await??;
            if cmd == "context" {
                return Ok(context);
            }
            let scope = if let Ok(turn) = s.turn(tid, String::new()) {
                card::summary(&turn.request, turn.approval)
            } else {
                s.mode(tid, None)?
            };
            let agent = s.agent(tid)?;
            let cat = if agent == "claude" {
                catalog::load(&agent).await
            } else {
                Default::default()
            };
            let db = s.db()?;
            let (state, age): (String, u64) = db
                .query_row(
                    "SELECT state,max(0,unixepoch()-updated) FROM activity WHERE tid=?",
                    [tid],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
                .unwrap_or(("Idle".into(), 0));
            let status = if app.live.lock().unwrap().contains_key(tid) {
                if app.waiting(tid) {
                    "Waiting for your decision".into()
                } else {
                    format!("Running for {age}s")
                }
            } else if state == "Idle" {
                state
            } else {
                format!("Idle · {state}")
            };
            return Ok(format!(
                "**{}** · {scope} · {status} · {} queued\n{}\n{context}",
                card::label(&s.agent(tid)?),
                s.pending(tid)?,
                display_settings(&db, tid, &agent, &cat)?
            ));
        }
        _ => {}
    }
    if cmd == "tune"
        && let Some(on) = option(v, "autoresume").as_bool()
    {
        if v["data"]["options"].as_array().is_some_and(|a| a.len() > 1) {
            return Ok("Set autoresume separately from the other settings.".into());
        }
        return crate::quota::setting(s, tid, Some(on));
    }
    let agent = s.agent(tid)?;
    let catalog = if cmd == "tune" {
        catalog::load(&agent).await
    } else {
        Default::default()
    };
    let live = app.live.lock().unwrap();
    if live.contains_key(tid)
        || s.queued(tid)? > 0
        || s.db()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM backlog WHERE tid=?)",
            [tid],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Ok("Wait for queued or active turns to finish first.".into());
    }
    match cmd {
        "tune" => tune(&s.db()?, v, tid, &agent, &catalog),
        "reset" | "handback" => release_session(s, tid, &agent, None, cmd == "handback"),
        "switch" => {
            let next = option(v, "agent").as_str().unwrap_or("");
            let brief = option(v, "brief").as_str().unwrap_or("").trim();
            ensure!(
                next != agent
                    && !brief.is_empty()
                    && match next {
                        "codex" => true,
                        "koji" => koji::installed(),
                        "claude" => claude::installed(),
                        _ => false,
                    }
            );
            ensure!(!app.draining.load(Ordering::Acquire));
            release_session(s, tid, &agent, Some(next), false)?;
            drop(live);
            app.submit(tid.into(), brief.into(), None)?;
            Ok(format!(
                "Switched to {next} and submitted your brief. Schedule cleared."
            ))
        }
        _ => anyhow::bail!("Unknown command"),
    }
}
struct Entry {
    id: String,
    folder: String,
    title: String,
    updated: Option<u64>,
}
type Rows = Vec<Entry>;
fn discover(s: &Store, agent: &str, query: &str, max: usize) -> Result<Rows> {
    ensure!(matches!(agent, "codex" | "koji" | "claude"));
    let db = s.db()?;
    let linked = db
        .prepare("SELECT session FROM threads UNION SELECT session FROM peers")?
        .query_map([], |r| r.get::<_, Option<String>>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut seen = linked
        .into_iter()
        .flatten()
        .collect::<std::collections::HashSet<_>>();
    if max == usize::MAX {
        // Include linked sessions when browsing. Selecting one jumps to its thread.
        seen.clear();
    }
    let query = query.trim().to_lowercase();
    let mut rows = Rows::new();
    if agent != "codex" {
        let saved = other(&[agent])?;
        for row in saved.as_array().context("Invalid history")? {
            if let (Some(id), Some(folder)) = (row[0].as_str(), row[1].as_str())
                && seen.insert(id.to_owned())
                && format!("{id} {folder}").to_lowercase().contains(&query)
            {
                rows.push(Entry {
                    id: id.into(),
                    folder: folder.into(),
                    title: String::new(),
                    updated: row[2].as_u64(),
                });
            }
        }
        rows.truncate(max);
        return Ok(rows);
    }
    let mut titles = HashMap::new();
    let index = history::home()?.join("session_index.jsonl");
    if history::regular(&index, false)
        && let Ok(f) = fs::File::open(index)
    {
        for line in BufReader::new(f).lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str::<Value>(&line)
                && let (Some(id), Some(name)) = (v["id"].as_str(), v["thread_name"].as_str())
            {
                titles.insert(
                    id.to_owned(),
                    name.split_whitespace().collect::<Vec<_>>().join(" "),
                );
            }
        }
    }
    for (updated, id, path) in files()? {
        if seen.contains(&id) {
            continue;
        }
        let Some(cwd) = history::metadata(&path, &id) else {
            continue;
        };
        if cwd.starts_with(s.file.parent().unwrap()) {
            continue;
        }
        let title = titles.get(&id).map(String::as_str).unwrap_or("");
        let folder = cwd
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Projects");
        if !format!("{id} {folder} {title}")
            .to_lowercase()
            .contains(&query)
        {
            continue;
        }
        seen.insert(id.clone());
        rows.push(Entry {
            id,
            folder: folder.into(),
            title: title.into(),
            updated: updated
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .map(|d| d.as_secs()),
        });
        if rows.len() >= max {
            break;
        }
    }
    Ok(rows)
}
struct Picker {
    start: Instant,
    agent: String,
    name: Option<String>,
    rows: Rows,
    linked: HashMap<String, String>,
}
static PICKERS: LazyLock<Mutex<HashMap<String, Picker>>> = LazyLock::new(Mutex::default);
impl Picker {
    fn page(&self, key: &str, page: usize) -> Result<Value> {
        let count = self.rows.len().div_ceil(5);
        ensure!(page < count);
        let mut options = vec![];
        let mut lines = vec![];
        for (index, entry) in self.rows.iter().enumerate().skip(page * 5).take(5) {
            let n = index % 5 + 1;
            let sid = &entry.id;
            let thread = self.linked.get(sid);
            let status = if let Some(t) = thread {
                format!(" · <#{t}>")
            } else if history::occupied(&self.agent, sid) {
                let provider = if self.agent == "claude" {
                    "Claude"
                } else {
                    "Codex"
                };
                format!(" \u{b7} Open in {provider}")
            } else {
                String::new()
            };
            let time = entry
                .updated
                .map(|t| format!(" · <t:{t}:R>"))
                .unwrap_or_default();
            let title = if entry.title.is_empty() {
                "Untitled"
            } else {
                &entry.title
            };
            lines.push(format!(
                "**{n}**  `{}`{time}{status}\n`{}`\n`{sid}`",
                clip(&entry.folder, 32).replace('`', "ˋ"),
                clip(title, 60).replace('`', "ˋ")
            ));
            let action = if thread.is_some() { "Open" } else { "Resume" };
            options.push(json!({"type":2,"style":if thread.is_some(){2}else{1},"custom_id":format!("sessions:{key}:pick-{index}"),"label":format!("{action} {n}")}));
        }
        let mut parts = vec![json!({"type":1,"components":options})];
        if count > 1 {
            parts.push(json!({"type":1,"components":[{"type":2,"style":2,"label":"Previous","custom_id":format!("sessions:{key}:{}",page.saturating_sub(1)),"disabled":page==0},{"type":2,"style":2,"label":"Next","custom_id":format!("sessions:{key}:{}",page+1),"disabled":page+1==count}]}));
        }
        Ok(
            json!({"content":format!("**{} · {} saved sessions**  ·  Page {}/{count}\n\n{}\n\nExit the terminal agent before resuming. Choose the matching number below.",card::label(&self.agent),self.rows.len(),page+1,lines.join("\n\n")),"components":parts,"allowed_mentions":{"parse":[]}}),
        )
    }
}
async fn edit(app: &App, v: &Value, data: Value) -> Result<()> {
    app.api
        .api(
            Method::PATCH,
            &format!(
                "webhooks/{}/{}/messages/@original",
                field(v, "application_id")?,
                field(v, "token")?
            ),
            data,
        )
        .await?;
    Ok(())
}
async fn load(app: &Arc<App>, v: &Value, autocomplete: bool) -> Result<(String, Rows)> {
    let agent = option(v, "agent").as_str().unwrap_or("codex").to_owned();
    let query = option(v, if autocomplete { "session" } else { "query" })
        .as_str()
        .unwrap_or("")
        .to_owned();
    let a = app.clone();
    tokio::task::spawn_blocking(move || {
        let rows = discover(
            &a.store,
            &agent,
            &query,
            if autocomplete { 25 } else { usize::MAX },
        )?;
        Ok((agent, rows))
    })
    .await?
}
pub async fn browser(app: &Arc<App>, v: &Value, tid: &str) -> Result<()> {
    ensure!(owner(v, &app.store));
    if tid != app.store.parent {
        return app
            .respond(v, "Use /sessions in the private parent channel.".into())
            .await;
    }
    let Ok((agent, rows)) = load(app, v, false).await else {
        return app
            .respond(
                v,
                "Cannot read the local session index. Check the agent installation.".into(),
            )
            .await;
    };
    if rows.is_empty() {
        return app
            .respond(
                v,
                "No matching sessions. Try another filter or /resume with a full ID.".into(),
            )
            .await;
    }
    let key = field(v, "id")?.to_owned();
    let cleanup = key.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(900)).await;
        PICKERS.lock().unwrap().remove(&cleanup);
    });
    let linked = app
        .store
        .db()?
        .prepare("SELECT session,id FROM threads WHERE owner=? AND session IS NOT NULL")?
        .query_map([&app.store.owner], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let picker = Picker {
        linked,
        start: Instant::now(),
        agent,
        name: option(v, "name").as_str().map(String::from),
        rows,
    };
    let body = picker.page(&key, 0)?;
    {
        let mut map = PICKERS.lock().unwrap();
        map.retain(|_, p| p.start.elapsed() < Duration::from_secs(900));
        map.insert(key, picker);
    }
    edit(app, v, body).await
}
async fn callback(app: &App, v: &Value, data: Value) -> Result<()> {
    app.api
        .api(
            Method::POST,
            &format!(
                "interactions/{}/{}/callback",
                field(v, "id")?,
                field(v, "token")?
            ),
            data,
        )
        .await?;
    Ok(())
}
pub async fn autocomplete(app: &Arc<App>, v: &Value, tid: &str) -> Result<()> {
    if v["data"]["name"] == "tune" {
        ensure!(owner(v, &app.store));
        app.api.check(&app.store, tid).await?;
        let mut choices = vec![];
        if let Ok(agent) = app.store.agent(tid) {
            let saved: Option<String> =
                app.store
                    .db()?
                    .query_row("SELECT model FROM prefs WHERE tid=?", [tid], |r| r.get(0))?;
            let catalog = catalog::load(&agent).await;
            choices = catalog.choices(&agent, v, saved.as_deref());
        }
        return callback(app, v, json!({"type":8,"data":{"choices":choices}})).await;
    }
    ensure!(owner(v, &app.store) && tid == app.store.parent);
    app.api.check(&app.store, tid).await?;
    let mut choices = vec![];
    if let Ok(Ok((_, rows))) =
        tokio::time::timeout(Duration::from_millis(1750), load(app, v, true)).await
    {
        for entry in rows {
            let sid = entry.id;
            let label = format!("{} {}", entry.folder, entry.title);
            choices
                .push(json!({"name":format!("{} · {}",clip(&label,80),clip(&sid,12)),"value":sid}));
        }
    }
    callback(app, v, json!({"type":8,"data":{"choices":choices}})).await
}
pub async fn component(app: &Arc<App>, v: &Value, tid: &str) -> Result<()> {
    ensure!(owner(v, &app.store) && tid == app.store.parent);
    callback(app, v, json!({"type":6})).await?;
    app.api.check(&app.store, tid).await?;
    let (key, action) = field(&v["data"], "custom_id")?
        .strip_prefix("sessions:")
        .and_then(|x| x.split_once(':'))
        .context("Invalid picker")?;
    let mut request = None;
    let mut body =
        json!({"content":"Session picker expired. Use /sessions again.","components":[]});
    {
        let mut map = PICKERS.lock().unwrap();
        if let Some(p) = map
            .get(key)
            .filter(|p| p.start.elapsed() < Duration::from_secs(900))
        {
            if let Some(index) = action.strip_prefix("pick-") {
                let id = &p
                    .rows
                    .get(index.parse::<usize>()?)
                    .context("Missing session")?
                    .id;
                request = Some(
                    json!({"data":{"options":[{"name":"agent","value":p.agent},{"name":"session","value":id},{"name":"name","value":p.name}]}}),
                );
                map.remove(key);
            } else {
                body = p.page(key, action.parse()?)?;
            }
        }
    }
    if let Some(req) = request {
        let reply = app.launch(&req, "resume").await.unwrap_or_else(|_| {
            "Cannot resume this session. Check its directory and access.".into()
        });
        body = json!({"content":reply,"components":[]});
    }
    edit(app, v, body).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn context_skips_partial_lines_and_respects_compaction() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let p = temp.path().join("sample");
        let ev = json!({"type":"event_msg","payload":{"type":"token_count","info":{"model_context_window":2000,"last_token_usage":{"total_tokens":500},"total_token_usage":{"total_tokens":10000}}}});
        let model = json!({"type":"turn_context","payload":{"model":"sample-model"}});
        fs::write(&p, format!("{model}\n{ev}\nincomplete"))?;
        let body = snapshot(&p, true).unwrap();
        assert!(
            body.contains("sample-model")
                && body.contains("25.0% used")
                && body.contains("1500 free")
                && body.contains("10000 tokens")
        );
        fs::write(&p, format!("{ev}\n{}", json!({"type":"compacted"})))?;
        assert!(snapshot(&p, false).is_none());
        Ok(())
    }
    #[test]
    fn session_picker_pages_fit_and_have_unique_controls() -> Result<()> {
        let picker = Picker {
            agent: "codex".into(),
            start: Instant::now(),
            name: None,
            linked: HashMap::from([(format!("{:036}", 0), "123".into())]),
            rows: (0..11)
                .map(|i| Entry {
                    id: format!("{i:036}"),
                    folder: "Projects".into(),
                    title: "🦆".repeat(80),
                    updated: Some(100),
                })
                .collect(),
        };
        for page in 0..3 {
            let body = picker.page("42", page)?;
            assert!(body["content"].as_str().unwrap().encode_utf16().count() < 2000);
            let choices = body["components"][0]["components"].as_array().unwrap();
            assert_eq!(choices.len(), if page == 2 { 1 } else { 5 });
            assert_eq!(
                choices[0]["label"],
                if page == 0 { "Open 1" } else { "Resume 1" }
            );
            assert_eq!(
                choices[0]["custom_id"],
                format!("sessions:42:pick-{}", page * 5)
            );
            assert_eq!(
                body["content"].as_str().unwrap().contains("<#123>"),
                page == 0
            );
            let controls = &body["components"][1]["components"];
            assert_ne!(controls[0]["custom_id"], controls[1]["custom_id"]);
            assert_eq!(controls[0]["disabled"], page == 0);
            assert_eq!(controls[1]["disabled"], page == 2);
        }
        assert!(picker.page("42", 3).is_err());
        Ok(())
    }
    #[test]
    fn settings_update_only_requested_fields() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE prefs(tid TEXT, strategy TEXT, model TEXT, effort TEXT, persona TEXT, notify INTEGER);INSERT INTO prefs VALUES('1','solo','a','high','default',0);")?;
        let v = json!({"data":{"options":[{"name":"model","value":"default"},{"name":"persona","value":"reviewer"},{"name":"notify","value":false}]}});
        let msg = tune(&db, &v, "1", "codex", &Default::default())?;
        assert!(
            msg.contains("model default")
                && msg.contains("effort high")
                && msg.contains("reviewer")
                && msg.contains("pings off")
        );
        let invalid = json!({"data":{"options":[{"name":"model","value":"--bad"}]}});
        assert!(tune(&db, &invalid, "1", "codex", &Default::default())?.contains("model ID"));
        assert_eq!(msg, settings(&db, "1")?);
        Ok(())
    }
}
