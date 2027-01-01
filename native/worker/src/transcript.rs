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

use nightwire_transcript::record::{CodexFiles, resolve, visible_message};
fn visible(link: &Link, v: &Value) -> Option<(bool, String)> {
    visible_message(&link.agent, &link.sid, None, v)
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
        if !app.api.paused()
            && !app.draining.load(Ordering::Acquire)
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
                    let path =
                        cached.or_else(|| resolve(&link.agent, &link.sid, &link.cwd, &index))?;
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
