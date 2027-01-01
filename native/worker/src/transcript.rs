//! One-way mirroring of visible turns started outside Nightwire.
//! The cursor stores no transcript content. Native turns own their own delivery.
use super::*;
use rusqlite::params;
use std::{
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
};

pub(super) struct Link {
    tid: String,
    sid: String,
    agent: String,
    cwd: PathBuf,
    offset: Option<u64>,
}

pub(super) fn links(s: &Store) -> Result<Vec<Link>> {
    Ok(s.db()?
        .prepare(
            "SELECT t.id,t.session,t.agent,t.cwd,c.pos FROM threads t
        LEFT JOIN transcript_cursor c ON c.tid=t.id AND c.owner=t.owner AND c.sid=t.session
        WHERE t.owner=? AND t.agent IN ('codex','claude') AND t.session IS NOT NULL",
        )?
        .query_map([&s.owner], |r| {
            Ok(Link {
                tid: r.get(0)?,
                sid: r.get(1)?,
                agent: r.get(2)?,
                cwd: PathBuf::from(r.get::<_, String>(3)?),
                offset: r.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

type CodexFiles = std::sync::OnceLock<Vec<(std::time::SystemTime, String, PathBuf)>>;

pub(super) fn session_path(agent: &str, sid: &str, cwd: &Path) -> Option<PathBuf> {
    let link = Link {
        agent: agent.into(),
        sid: sid.into(),
        cwd: cwd.into(),
        tid: String::new(),
        offset: None,
    };
    resolve(&link, &CodexFiles::new())
}

fn resolve(link: &Link, index: &CodexFiles) -> Option<PathBuf> {
    if !history::valid(&link.sid) {
        return None;
    }
    if link.agent == "codex" {
        let mut paths = index
            .get_or_init(|| commands::files().unwrap_or_default())
            .iter()
            .filter(|(_, id, _)| *id == link.sid);
        let path = &paths.next()?.2;
        return (paths.next().is_none() && history::metadata(path, &link.sid)? == link.cwd)
            .then(|| path.clone());
    }
    let root = PathBuf::from(env::var_os("USERPROFILE")?).join(".claude/projects");
    let mut paths = fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| history::regular(p, true))
        .map(|p| p.join(format!("{}.jsonl", link.sid)))
        .filter(|p| history::regular(p, false));
    let path = paths.next()?;
    if paths.next().is_some() {
        return None;
    }
    for line in BufReader::new(fs::File::open(&path).ok()?.take(2097152))
        .lines()
        .take(64)
    {
        let v: Value = serde_json::from_str(&line.ok()?).ok()?;
        if let Some(raw) = v["cwd"].as_str() {
            return (v["sessionId"] == link.sid
                && v["isSidechain"] == false
                && history::workspace(raw)? == link.cwd)
                .then_some(path);
        }
    }
    None
}

fn visible(link: &Link, v: &Value) -> Option<(bool, String)> {
    visible_message(&link.agent, &link.sid, None, v)
}

pub(super) fn visible_message(
    agent: &str,
    sid: &str,
    sidechain: Option<&str>,
    v: &Value,
) -> Option<(bool, String)> {
    if agent == "codex" {
        // response_item duplicates event_msg and also carries system context.
        if v["type"] != "event_msg" {
            return None;
        }
        let p = &v["payload"];
        if p["type"] == "item_completed" {
            if p["thread_id"] != sid {
                return None;
            }
            let item = &p["item"];
            let user = match item["type"].as_str()? {
                "UserMessage" => true,
                "AgentMessage" => false,
                _ => return None,
            };
            let text = item["content"]
                .as_array()?
                .iter()
                .filter(|c| matches!(c["type"].as_str(), Some("text" | "Text")))
                .filter_map(|c| c["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n");
            return Some((user, text.trim().to_owned()));
        }
        let user = match p["type"].as_str()? {
            "user_message" => true,
            "agent_message" => false,
            _ => return None,
        };
        return Some((user, p["message"].as_str()?.trim().to_owned()));
    }
    if v["sessionId"] != sid
        || v["isSidechain"] != sidechain.is_some()
        || sidechain.is_some_and(|id| v["agentId"] != id)
        || v["isMeta"] == true
        || v["isCompactSummary"] == true
        || v["isApiErrorMessage"] == true
        || !v["parent_tool_use_id"].is_null()
    {
        return None;
    }
    let m = &v["message"];
    let (user, content) = match v["type"].as_str()? {
        "user" if m["role"] == "user" && v["toolUseResult"].is_null() => (true, &m["content"]),
        "assistant"
            if m["role"] == "assistant" && (v["madeBy"].is_null() || v["madeBy"] == "model") =>
        {
            (false, &m["content"])
        }
        // Mid-turn Claude prompts are stored here instead of in a user row.
        // Queue bookkeeping can repeat the text, and task notifications share
        // this attachment type. Neither is a user message.
        "attachment"
            if agent == "claude" && sidechain.is_none() && v["toolUseResult"].is_null() =>
        {
            let a = &v["attachment"];
            if a["type"] != "queued_command"
                || a["commandMode"] != "prompt"
                || a["rowSource"] != "local"
                || a["isMeta"] == true
                || !a["origin"].is_null()
            {
                return None;
            }
            (true, &a["prompt"])
        }
        _ => return None,
    };
    let text = if let Some(s) = content.as_str() {
        s.to_owned()
    } else {
        let blocks = content.as_array()?;
        if user && blocks.iter().any(|b| b["type"] == "tool_result") {
            return None;
        }
        blocks
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    let text = text.trim();
    if user
        && [
            "<system-reminder>",
            "<task-notification>",
            "<local-command-",
            "<command-name>",
            "<teammate-message",
        ]
        .iter()
        .any(|start| text.starts_with(start))
    {
        return None;
    }
    Some((user, text.into()))
}

#[test]
fn only_local_claude_prompts_are_visible_steers() {
    let row = json!({
        "type":"attachment","sessionId":"root","isSidechain":false,
        "attachment":{"type":"queued_command","commandMode":"prompt","rowSource":"local",
            "prompt":[{"type":"text","text":"hello"},{"type":"text","text":"world"}]}
    });
    let read = |v: &Value| visible_message("claude", "root", None, v);
    assert_eq!(read(&row), Some((true, "hello\n\nworld".into())));
    for (path, value) in [
        ("/type", json!("queue-operation")),
        ("/sessionId", json!("another")),
        ("/isSidechain", json!(true)),
        ("/attachment/type", json!("environment")),
        ("/attachment/commandMode", json!("task-notification")),
        ("/attachment/rowSource", json!("recorded")),
        ("/attachment/prompt", json!("<system-reminder>hidden")),
        (
            "/attachment/prompt",
            json!([{"type":"tool_result"},{"type":"text","text":"hidden"}]),
        ),
    ] {
        let mut changed = row.clone();
        *changed.pointer_mut(path).unwrap() = value;
        assert!(read(&changed).is_none(), "{path}");
    }
    for key in ["origin", "isMeta"] {
        let mut changed = row.clone();
        changed["attachment"][key] = true.into();
        assert!(read(&changed).is_none());
    }
    let mut child = row;
    child["agentId"] = "child".into();
    child["isSidechain"] = true.into();
    assert!(visible_message("claude", "root", Some("child"), &child).is_none());
}

pub(super) struct Batch {
    end: u64,
    entries: Vec<(u64, bool, String)>,
}
pub(super) fn read(path: &Path, link: &Link) -> Result<Batch> {
    ensure!(history::regular(path, false));
    let file = fs::File::open(path)?;
    let size = file.metadata()?.len();
    let mut batch = Batch {
        end: size,
        entries: vec![],
    };
    let Some(pos) = link.offset.filter(|p| *p < size) else {
        return Ok(batch);
    };
    batch.end = pos;
    let mut reader = BufReader::new(file);
    reader.seek(SeekFrom::Start(pos))?;
    let mut line = Vec::new();
    while batch.end < size && batch.entries.len() < 12 && batch.end - pos < 8 * 1024 * 1024 {
        line.clear();
        let n = reader
            .by_ref()
            .take(2 * 1024 * 1024)
            .read_until(b'\n', &mut line)?;
        if line.last() != Some(&b'\n') {
            if n < 2 * 1024 * 1024 {
                break;
            }
            // Skip oversized binary/tool records without allocating the full line.
            let rest = reader.skip_until(b'\n')?;
            if rest == 0 {
                break;
            }
            batch.end += (n + rest) as u64;
            continue;
        }
        batch.end += n as u64;
        if let Ok(v) = serde_json::from_slice::<Value>(&line)
            && let Some((user, text)) = visible(link, &v)
            && !text.is_empty()
        {
            batch.entries.push((batch.end, user, text));
        }
    }
    Ok(batch)
}

fn advance(app: &App, link: &mut Link, to: u64) -> Result<bool> {
    let live = app.live.lock().unwrap();
    if live.contains_key(&link.tid) {
        return Ok(false);
    }
    let changed = app.store.db()?.execute(
        "INSERT INTO transcript_cursor(tid,owner,sid,pos)
        SELECT id,owner,session,?4 FROM threads WHERE id=?1 AND owner=?2 AND session=?3 AND agent=?6
        ON CONFLICT(tid) DO UPDATE SET sid=excluded.sid,pos=excluded.pos,owner=excluded.owner
        WHERE transcript_cursor.sid!=excluded.sid OR transcript_cursor.pos IS ?5",
        params![
            link.tid,
            app.store.owner,
            link.sid,
            to,
            link.offset,
            link.agent
        ],
    )?;
    link.offset = Some(to);
    Ok(changed == 1)
}

fn quoted_prompt(text: &str) -> Vec<String> {
    let mut part = String::from("**You / External session**\n> ");
    let mut units = part.encode_utf16().count();
    let mut parts = Vec::new();
    // Keep every continuation quoted, even when a single line spans messages.
    for c in text.replace("\r\n", "\n").chars() {
        let width = if c == '\n' { 3 } else { c.len_utf16() };
        if units + width > 1996 {
            parts.push(part);
            part = String::from("> ");
            units = 2;
            if c == '\n' {
                continue;
            }
        }
        if c == '\n' {
            part.push_str("\n> ");
        } else {
            part.push(c);
        }
        units += width;
    }
    parts.push(part);
    parts
}

#[test]
fn long_prompts_stay_quoted_across_discord_messages() {
    let text = "🌙".repeat(2100);
    let parts = quoted_prompt(&text);
    assert_eq!(parts.len(), 3);
    assert!(parts.iter().all(|p| p.encode_utf16().count() <= 1996));
    assert!(parts[1..].iter().all(|p| p.starts_with("> ")));
    assert_eq!(parts.concat().matches('🌙').count(), 2100);
}

pub(super) async fn deliver(app: &App, mut link: Link, batch: Batch) -> Result<()> {
    for (end, user, text) in batch.entries {
        let _guard = app.launches.try_read()?;
        if app.draining.load(Ordering::Acquire) {
            return Ok(());
        }
        app.api.check(&app.store, &link.tid).await?;
        // Claim before sending. Never feed the mirrored prompt into submit().
        if !advance(app, &mut link, end)? {
            return Ok(());
        }
        if user {
            for part in quoted_prompt(&text) {
                app.api.send(&app.store, &link.tid, &part, false).await?;
            }
        } else {
            let label = card::label(&link.agent);
            let body = format!("**{label} / External session**\n{text}");
            app.api.send(&app.store, &link.tid, &body, false).await?;
        }
    }
    if link.offset != Some(batch.end) {
        advance(app, &mut link, batch.end)?;
    }
    Ok(())
}

pub async fn watch(app: Arc<App>) {
    let mut paths = HashMap::new();
    let mut missing = HashMap::<String, Instant>::new();
    loop {
        if !app.draining.load(Ordering::Acquire)
            && let Ok(rows) = links(&app.store)
        {
            let index = Arc::new(CodexFiles::new());
            for link in rows {
                if missing
                    .get(&link.sid)
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(300))
                {
                    continue;
                }
                let index = index.clone();
                if app.live.lock().unwrap().contains_key(&link.tid) {
                    continue;
                }
                let sid = link.sid.clone();
                let key = (link.agent.clone(), link.cwd.clone(), sid.clone());
                let cached = paths.get(&key).cloned();
                let result = tokio::task::spawn_blocking(move || {
                    let path = cached.or_else(|| resolve(&link, &index))?;
                    let batch = read(&path, &link);
                    Some((link, path, batch))
                })
                .await;
                if let Ok(Some((link, path, batch))) = result {
                    if let Ok(batch) = batch {
                        missing.remove(&sid);
                        paths.insert(key, path);
                        if deliver(&app, link, batch).await.is_err() {
                            log_event("External transcript delivery unconfirmed");
                        }
                    } else {
                        paths.remove(&key);
                    }
                } else {
                    missing.insert(sid, Instant::now());
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}
