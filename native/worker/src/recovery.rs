//! Reconcile the Discord gateway against oldest-first thread history.
//! A live event gets a receipt, never a high-water mark. Only a contiguous
//! history page can advance that mark. This is also the Python worker's format.
use super::{App, State, Store, field, owner, uploads};
use anyhow::{Result, ensure};
use futures_util::{StreamExt, stream};
use reqwest::Method;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;

#[derive(Default)]
pub struct Recovery {
    pub(crate) bot: std::sync::OnceLock<String>,
    review_notices: std::sync::Mutex<HashMap<String, Instant>>,
    deferred: std::sync::Mutex<std::collections::HashSet<String>>,
    writer_waits: std::sync::Mutex<std::collections::HashSet<String>>,
    scanning: Mutex<()>,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl Recovery {
    // One local poller per blocked thread. The normal history scan remains the
    // fallback after restarts or an unavailable Discord channel.
    pub(crate) fn watch_writer(app: &Arc<App>, tid: &str) {
        if !app.recovery.writer_waits.lock().unwrap().insert(tid.into()) {
            return;
        }
        let tid = tid.to_owned();
        let weak = Arc::downgrade(app);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let Some(app) = weak.upgrade() else { return };
                if crate::queue::writer_busy(&app, &tid).unwrap_or(false) {
                    continue;
                }
                let _guard = app.recovery.lock(&tid).await;
                app.recovery.writer_waits.lock().unwrap().remove(&tid);
                let Ok(_launch) = app.launches.try_read() else {
                    return;
                };
                if !app.draining.load(Ordering::Acquire)
                    && !active(&app, &tid)
                    && crate::queue::waiting(&app.store, &tid).unwrap_or(false)
                    && app.api.check(&app.store, &tid).await.is_ok()
                    && crate::queue::advance_locked(&app, &tid).await.is_err()
                {
                    crate::log_event("Session retry deferred to history scan");
                }
                return;
            }
        });
    }

    pub(crate) async fn lock(&self, tid: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = self
            .locks
            .lock()
            .await
            .entry(tid.into())
            .or_default()
            .clone();
        lock.lock_owned().await
    }
}

fn cursor(db: &Connection, s: &Store, tid: &str) -> Result<Option<i64>> {
    Ok(db
        .query_row(
            "SELECT c.last_id FROM discord_cursor c JOIN threads t ON t.id=c.tid
         WHERE c.tid=? AND c.last_id>0 AND c.guild=? AND c.channel=? AND t.owner=? AND t.agent IN ('codex','koji','claude')",
            params![tid, s.guild, s.parent, s.owner],
            |r| r.get(0),
        )
        .optional()?)
}

fn unseen(db: &Connection, s: &Store, tid: &str, mid: i64) -> Result<bool> {
    Ok(cursor(db, s, tid)?.is_some_and(|last| mid > last)
        && !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM discord_receipts WHERE tid=? AND mid=?)",
            params![tid, mid],
            |r| r.get::<_, bool>(0),
        )?)
}

fn interrupted(db: &Connection, tid: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM activity WHERE tid=? AND state NOT IN ('Done','Idle','Queued','Stopped'))",
        [tid],|r|r.get(0))?)
}

pub(crate) fn activate_desktop(s: &Store) -> Result<()> {
    let old: Option<String> = s
        .db()?
        .query_row(
            "SELECT release FROM inbox_activation WHERE owner=? AND guild=? AND channel=?",
            params![s.owner, s.guild, s.parent],
            |r| r.get(0),
        )
        .optional()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as i64;
    activate_inbox(
        s,
        &std::env::var("NIGHTWIRE_RELEASE")?,
        old.as_deref(),
        None,
        ((now - 1_420_070_400_000) << 22) | 0x3fffff,
        false,
    )
}

pub fn activate(s: &Store, rehearsal: bool) -> Result<()> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as i64;
    let boundary = ((now - 1_420_070_400_000) << 22) | 0x3fffff;
    let release = std::env::var("NIGHTWIRE_RELEASE").unwrap_or_else(|_| "native".into());
    let trial = std::env::var("NIGHTWIRE_TRIAL").as_deref() == Ok("1");
    let previous = std::env::var("NIGHTWIRE_PREVIOUS").ok();
    let prior = if trial {
        previous.clone()
    } else {
        Some(release.clone())
    };
    let prior = std::env::var("NIGHTWIRE_MIGRATED_FROM").ok().or(prior);
    // A newly accepted worker may have exited before committing its first
    // activation. The supervisor still identifies the exact preceding build.
    let retry = if !trial && prior.as_deref() == Some(&release) {
        previous.as_deref()
    } else {
        None
    };
    activate_inbox(s, &release, prior.as_deref(), retry, boundary, rehearsal)
}

#[cfg(test)]
fn activate_at(s: &Store, release: &str, prior: Option<&str>, boundary: i64) -> Result<()> {
    activate_inbox(s, release, prior, None, boundary, false)
}

pub(crate) fn automatic_schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS native_automatic(seq INTEGER PRIMARY KEY);
        CREATE TRIGGER IF NOT EXISTS clear_automatic AFTER DELETE ON native_queue
        BEGIN DELETE FROM native_automatic WHERE seq=old.seq; END;",
    )?;
    Ok(())
}

fn activate_inbox(
    s: &Store,
    release: &str,
    prior: Option<&str>,
    retry: Option<&str>,
    boundary: i64,
    rehearsal: bool,
) -> Result<()> {
    let mut db = s.db()?;
    let tx = db.transaction()?;
    automatic_schema(&tx)?;
    let attached = crate::handover::discover(s)?;
    let previous: Option<String> = tx
        .query_row(
            "SELECT release FROM inbox_activation WHERE owner=? AND guild=? AND channel=?",
            params![s.owner, s.guild, s.parent],
            |r| r.get(0),
        )
        .optional()?;
    let continuous = previous
        .as_deref()
        .is_some_and(|p| prior == Some(p) || retry == Some(p));
    let tids = tx
        .prepare("SELECT id FROM threads WHERE owner=? AND agent IN ('codex','koji','claude')")?
        .query_map([&s.owner], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for tid in tids {
        let known = continuous && cursor(&tx, s, &tid)?.is_some();
        if !known {
            // Missing or stale cursors are not a mandate to replay the entire thread.
            tx.execute(
                "INSERT OR REPLACE INTO discord_cursor VALUES(?,?,?,?)",
                params![tid, s.guild, s.parent, boundary],
            )?;
            tx.execute(
                "DELETE FROM discord_receipts WHERE tid=? AND mid<=?",
                params![tid, boundary],
            )?;
        }
        let safe = known
            && (!interrupted(&tx, &tid)? || attached.iter().any(|turn| turn.data["thread"] == tid));
        if !safe {
            tx.execute(
                "DELETE FROM native_automatic WHERE seq IN
                (SELECT seq FROM native_queue WHERE tid=? AND owner=?)",
                params![tid, s.owner],
            )?;
        }
        // Move each legacy FIFO as a unit. Leave binaries, approval-gated entries
        // and mismatched Discord scopes intact for a compatible release.
        let blocked: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM backlog WHERE tid=? AND
                (guild IS NOT ? OR channel IS NOT ? OR image IS NOT NULL OR interactive IS NOT 0))",
            params![tid, s.guild, s.parent],
            |r| r.get(0),
        )?;
        if blocked {
            continue;
        }
        let pending = tx
            .prepare("SELECT seq,prompt FROM backlog WHERE tid=? ORDER BY seq")?
            .query_map([&tid], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (seq, prompt) in pending {
            tx.execute(
                "INSERT INTO native_queue(tid,owner,prompt) VALUES(?,?,?)",
                params![tid, s.owner, prompt],
            )?;
            if safe {
                tx.execute(
                    "INSERT INTO native_automatic VALUES(?)",
                    [tx.last_insert_rowid()],
                )?;
            }
            tx.execute("DELETE FROM backlog WHERE seq=?", [seq])?;
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO inbox_activation VALUES (?,?,?,?)",
        params![s.owner, s.guild, s.parent, release],
    )?;
    if rehearsal {
        tx.rollback()?;
    } else {
        tx.commit()?;
    }
    Ok(())
}

#[cfg(test)]
pub fn held(s: &Store, tid: &str) -> Result<String> {
    let count: i64 = s
        .db()?
        .query_row("SELECT count(*) FROM backlog WHERE tid=?", [tid], |r| {
            r.get(0)
        })?;
    Ok(if count > 0 {
        format!(
            " {count} legacy replies held. Use the Python release to review attachments, scope or approvals."
        )
    } else {
        String::new()
    })
}

pub fn starting(s: &Store, tid: &str) -> Result<()> {
    // The runner delivers this turn. Rebaseline after it finishes, including across restarts.
    s.db()?.execute(
        "UPDATE transcript_cursor SET pos=NULL WHERE tid=? AND owner=?",
        params![tid, s.owner],
    )?;
    // A gateway claim normally committed this exact row already. Preserve
    // the fallback for scheduled turns and for a turn that just went idle.
    s.db()?.execute(
        "INSERT OR REPLACE INTO activity SELECT ?1,'Running',unixepoch()
         WHERE NOT EXISTS (SELECT 1 FROM activity WHERE tid=?1 AND state='Running' AND updated=unixepoch())",
        [tid],
    )?;
    Ok(())
}

pub fn finish(s: &Store, tid: &str, outcome: State) -> Result<()> {
    let mut db = s.db()?;
    let tx = db.transaction()?;
    let state = match outcome {
        State::Complete => "Done",
        State::Unconfirmed => "Completed · delivery unconfirmed · use /resend",
        State::Stopped => "Stopped",
        State::Failed => "Failed",
        State::Working => anyhow::bail!("turn still running"),
    };
    tx.execute(
        "INSERT OR REPLACE INTO activity VALUES(?,?,unixepoch())",
        params![tid, state],
    )?;
    tx.execute(
        "INSERT INTO events VALUES(?,?,unixepoch())",
        params![tid, state],
    )?;
    if outcome != State::Complete {
        tx.execute(
            "DELETE FROM native_automatic WHERE seq IN
            (SELECT seq FROM native_queue WHERE tid=? AND owner=?)",
            params![tid, s.owner],
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn advance(s: &Store, tid: &str, mid: i64) -> Result<()> {
    let mut db = s.db()?;
    let tx = db.transaction()?;
    ensure!(cursor(&tx, s, tid)?.is_some());
    tx.execute(
        "UPDATE discord_cursor SET last_id=max(last_id,?) WHERE tid=?",
        params![mid, tid],
    )?;
    tx.execute(
        "DELETE FROM discord_receipts WHERE tid=? AND mid<=?",
        params![tid, mid],
    )?;
    tx.commit()?;
    Ok(())
}

// Commit the receipt and any held prompt together. Never retry a claimed turn
// after an ambiguous crash. An explicit new live message may start a fresh turn.
fn claim(s: &Store, tid: &str, mid: i64, held: Option<&str>, starting: bool) -> Result<bool> {
    claim_batch(s, tid, &[mid], held, starting)
}
fn claim_batch(
    s: &Store,
    tid: &str,
    ids: &[i64],
    held: Option<&str>,
    starting: bool,
) -> Result<bool> {
    let mut db = s.db()?;
    let tx = db.transaction()?;
    for &mid in ids {
        if !unseen(&tx, s, tid, mid)? {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO discord_receipts VALUES(?,?)",
            params![tid, mid],
        )?;
    }
    if let Some(prompt) = held {
        tx.execute(
            "INSERT INTO native_queue(tid,owner,prompt) VALUES(?,?,?)",
            params![tid, s.owner, prompt],
        )?;
    } else if starting {
        tx.execute(
            "INSERT OR REPLACE INTO activity VALUES(?,'Running',unixepoch())",
            [tid],
        )?;
    }
    tx.commit()?;
    Ok(true)
}

fn active(app: &App, tid: &str) -> bool {
    app.live.lock().unwrap().contains_key(tid) || app.runners.sessions.inherited(tid)
}

pub(crate) fn take_auto(s: &Store, tid: &str) -> Result<Option<String>> {
    let mut db = s.db()?;
    let tx = db.transaction()?;
    if interrupted(&tx, tid)? {
        return Ok(None);
    }
    let value=tx.query_row(
        "DELETE FROM native_queue WHERE seq=(SELECT min(seq) FROM native_queue WHERE tid=? AND owner=?)
         AND seq IN (SELECT seq FROM native_automatic) RETURNING prompt",
        params![tid,s.owner],|r|r.get::<_,String>(0)).optional()?;
    if value.is_some() {
        tx.execute(
            "INSERT OR REPLACE INTO activity VALUES(?,'Running',unixepoch())",
            [tid],
        )?;
    }
    tx.commit()?;
    Ok(value)
}

pub async fn incoming(app: &Arc<App>, message: &Value) -> Result<()> {
    let tid = field(message, "channel_id")?;
    // accept checks the scoped cursor under the thread lock.
    let _guard = app.recovery.lock(tid).await;
    if app.draining.load(Ordering::Acquire)
        && (!active(app, tid) || app.runners.frozen.load(Ordering::Acquire))
    {
        // Discord is the durable inbox, including attachments. Do not mark
        // delivery or move the history cursor until the next worker claims it.
        let s = &app.store;
        if owner(message, s) && unseen(&s.db()?, s, tid, field(message, "id")?.parse()?)? {
            app.api.send(s,tid,"🛠️ Maintenance in progress. I’ll pick up your message from this thread when I’m back online. No need to resend.",false).await?;
        }
        return Ok(());
    }
    accept(app, tid, message, None).await?;
    Ok(())
}

// Resolve only the direct parent. A quote must never become a file command
// or make Discord look up a message outside the verified task thread.
async fn quoted(app: &App, tid: &str, v: &Value, text: &str, files: &mut Vec<Value>) -> String {
    if v["type"] != 19 || v["message_reference"].is_null() {
        return text.to_owned();
    }
    let missing = || format!("[Replying to an unavailable Discord message]\n\n{text}");
    let r = &v["message_reference"];
    let Some(id) = r["message_id"]
        .as_str()
        .filter(|id| id.parse::<u64>().is_ok())
    else {
        return missing();
    };
    let scoped = |m: &Value| {
        (m["channel_id"].is_null() || m["channel_id"] == tid)
            && (m["guild_id"].is_null() || m["guild_id"] == app.store.guild)
    };
    if !scoped(r) || (!r["type"].is_null() && r["type"] != 0) {
        return missing();
    }
    let fetched;
    let parent = match v.get("referenced_message") {
        Some(p) => p, // Explicit null means deleted.
        None => {
            let Ok(data) = app
                .api
                .api(
                    Method::GET,
                    &format!("channels/{tid}/messages/{id}"),
                    Value::Null,
                )
                .await
            else {
                return missing();
            };
            fetched = data;
            &fetched
        }
    };
    if parent["id"] != id
        || parent["channel_id"] != tid
        || !scoped(parent)
        || !parent["webhook_id"].is_null()
    {
        return missing();
    }
    let author = &parent["author"];
    let body = parent["content"].as_str().unwrap_or("").trim();
    let label = if author["id"] == app.store.owner && author["bot"] != true {
        "your earlier message"
    } else if app
        .recovery
        .bot
        .get()
        .is_some_and(|bot| author["id"] == bot.as_str())
    {
        ["codex", "claude", "koji"]
            .into_iter()
            .map(crate::card::label)
            .find(|name| body.lines().next().unwrap_or("").contains(name))
            .unwrap_or("Nightwire")
    } else {
        return missing();
    };
    let mut quote = format!("[Replying to {label} - quoted context only]");
    for line in body.lines() {
        quote.push_str("\n> ");
        quote.push_str(line);
    }
    for file in parent["attachments"].as_array().into_iter().flatten() {
        let name = file["filename"]
            .as_str()
            .unwrap_or("attachment")
            .replace(['\r', '\n'], " ");
        quote.push_str(&format!("\n> [File: {name}]"));
        if !files.iter().any(|f| f["url"] == file["url"]) {
            files.push(file.clone());
        }
    }
    format!("{quote}\n\n{text}")
}

async fn accept(
    app: &Arc<App>,
    tid: &str,
    v: &Value,
    batch: Option<&[(i64, Value)]>,
) -> Result<bool> {
    let recovered = batch.is_some();
    let s = &app.store;
    if !owner(v, s) || v["channel_id"] != tid || !matches!(v["type"].as_u64(), Some(0 | 19)) {
        return Ok(false);
    }
    let mid = field(v, "id")?.parse::<i64>()?;
    let ids = batch.map_or_else(|| vec![mid], |items| items.iter().map(|m| m.0).collect());
    let ids = ids.as_slice();
    if !unseen(&s.db()?, s, tid, mid)? {
        return Ok(false);
    }
    ensure!(!app.draining.load(Ordering::Acquire) || (!recovered && active(app, tid)));
    let start = Instant::now();
    app.api.check(s, tid).await?;
    let verification = start.elapsed();
    let live = active(app, tid);
    let mut prompt = field(v, "content")?.trim().to_owned();
    let files = v["attachments"].as_array().filter(|a| !a.is_empty());

    let command = prompt
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if command == "!autoresume" && files.is_none() {
        let reply = match prompt.to_ascii_lowercase().as_str() {
            "!autoresume on" => crate::quota::setting(s, tid, Some(true))?,
            "!autoresume off" => crate::quota::setting(s, tid, Some(false))?,
            "!autoresume" => crate::quota::setting(s, tid, None)?,
            _ => "Use !autoresume on, !autoresume off, or !autoresume for status.".into(),
        };
        claim(s, tid, mid, None, false)?;
        app.api.send(s, tid, &reply, false).await?;
        return Ok(false);
    }
    let send = command == "!send";
    let add = command == "!add";
    let pending = recovered && !live && s.queued(tid)? > 0;
    let hold = pending || (recovered && !live && interrupted(&s.db()?, tid)?);
    let reject = if (send || command == "!clearfiles") && files.is_some() {
        Some("Use !add with your files, then !send with the instructions.")
    } else if add && files.is_none() {
        Some("Attach files with !add first.")
    } else if (send || files.is_some()) && !add && hold {
        Some("File input held after interruption. Review /queue and resend the files or !send.")
    } else if (files.is_some() || send)
        && !add
        && live
        && !matches!(s.agent(tid)?.as_str(), "codex" | "claude")
    {
        Some("Codex and Claude can accept files mid-turn. Resend when idle.")
    } else {
        None
    };
    if let Some(reason) = reject {
        app.api.send(s, tid, reason, false).await?;
        claim(s, tid, mid, None, false)?;
        return Ok(false);
    }
    if command == "!clearfiles" {
        uploads::batch(s, tid, mid, None)?;
        app.api.send(s, tid, "Staged files cleared.", false).await?;
        return Ok(false);
    }
    let mut references = Vec::new();
    if !add {
        if send {
            prompt = prompt[5..].trim().to_owned();
        }
        if let Some(group) = batch.filter(|g| g.len() > 1) {
            let mut parts = Vec::new();
            for (_, message) in group {
                let part = quoted(
                    app,
                    tid,
                    message,
                    field(message, "content")?.trim(),
                    &mut references,
                )
                .await;
                if !part.is_empty() {
                    parts.push(part);
                }
            }
            prompt = parts.join("\n\n");
        } else {
            prompt = quoted(app, tid, v, &prompt, &mut references).await;
        }
    }
    let mut inputs = if send {
        let (dir, names) = uploads::restore(s, tid, mid)?;
        if names.is_empty() {
            claim(s, tid, mid, None, false)?;
            app.api
                .send(
                    s,
                    tid,
                    "No staged files. Attach files with !add first.",
                    false,
                )
                .await?;
            return Ok(false);
        }
        Some((dir, names))
    } else if let Some(items) = files {
        let Ok(dir) = uploads::download(&app.api.http, items).await else {
            if ids.len() > 1 {
                if claim_batch(s, tid, ids, Some(&prompt), false)? {
                    app.api.send(s,tid,"File download failed. Combined text saved in /queue. Review it and resend the files.",false).await?;
                }
                return Ok(false);
            }
            app.api
                .send(s, tid, "File download failed. Please resend.", false)
                .await?;
            claim(s, tid, mid, None, false)?;
            return Ok(false);
        };
        app.api.check(s, tid).await?;
        if add {
            let count = uploads::batch(s, tid, mid, Some((&dir, items)))?;
            app.api.send(s,tid,&format!("{count} files staged. Use !add for more, !send with instructions, or !clearfiles."),false).await?;
            return Ok(false);
        }
        if items.len() == 1 && v["flags"].as_u64().is_some_and(|f| f & 8192 != 0) {
            let path = std::fs::read_dir(dir.path())?.next().unwrap()?.path();
            let Ok(transcript) =
                crate::admin::helper(s, tid, "voice", serde_json::json!({"file":path})).await
            else {
                claim(s, tid, mid, None, false)?;
                app.api.send(s,tid,"Voice transcription unavailable. Check the configured local model or send text.",false).await?;
                return Ok(false);
            };
            prompt = format!("{prompt}\n{transcript}").trim().to_owned();
            None
        } else {
            let names = items
                .iter()
                .map(|v| v["filename"].as_str().unwrap_or("attachment").to_owned())
                .collect::<Vec<_>>();
            Some((dir, names))
        }
    } else {
        None
    };
    if !references.is_empty() {
        if hold || (live && !matches!(s.agent(tid)?.as_str(), "codex" | "claude")) {
            prompt.push_str("\n[Referenced files unavailable for this turn.]");
        } else if let Ok(dir) = uploads::download(&app.api.http, &references).await {
            app.api.check(s, tid).await?;
            let names = references
                .iter()
                .map(|v| format!("Quoted: {}", v["filename"].as_str().unwrap_or("attachment")))
                .collect();
            uploads::combine(&mut inputs, dir, names)?;
        } else {
            prompt.push_str("\n[Referenced files could not be downloaded.]");
        }
    }
    let images = if let Some((dir, names)) = inputs {
        uploads::prepare(&dir, &names, &mut prompt)?;
        Some(dir)
    } else {
        None
    };
    ensure!(!app.draining.load(Ordering::Acquire) || (!recovered && active(app, tid)));
    let waiting = !live && !hold && images.is_none() && crate::queue::waiting(s, tid)?;
    if prompt.is_empty() || !claim_batch(s, tid, ids, hold.then_some(&prompt), !live && !waiting)? {
        return Ok(false);
    }
    if waiting {
        crate::queue::defer(s, tid, &prompt)?;
        if !crate::queue::advance_locked(app, tid).await? {
            app.api
                .send(
                    s,
                    tid,
                    "Added behind your earlier queued text. Check /queue for the order.",
                    false,
                )
                .await?;
        }
        return Ok(false);
    }
    if hold {
        if pending
            && app
                .recovery
                .review_notices
                .lock()
                .unwrap()
                .get(tid)
                .is_some_and(|at| at.elapsed() < Duration::from_secs(60))
        {
            return Ok(false);
        }
        let reason = if pending {
            "Earlier replies are waiting."
        } else {
            "The previous turn did not finish cleanly."
        };
        app.api.send(s, tid, &format!("{reason} Missed messages saved. Review /queue, then use /queue flush:True for one combined turn or /queue resume:True for separate turns."), false).await?;
        app.recovery
            .review_notices
            .lock()
            .unwrap()
            .insert(tid.into(), Instant::now());
        return Ok(false);
    }
    let intake = start.elapsed();
    let can_keep = images.is_none();
    if let Err(error) = app.submit_inner(
        tid.to_owned(),
        prompt.clone(),
        images,
        false,
        false,
        Some(mid),
    ) {
        if !live && error.is::<crate::SessionBusy>() {
            crate::log_event("External session busy before dispatch");
            let notice = if can_keep && s.queued(tid)? == 0 {
                crate::queue::defer(s, tid, &prompt)?;
                Recovery::watch_writer(app, tid);
                crate::queue::WAITING
            } else if can_keep {
                s.enqueue(tid, &prompt)?;
                finish(s, tid, State::Failed)?;
                "Session busy. Earlier replies need review. Use /queue resume:True when ready."
            } else {
                finish(s, tid, State::Failed)?;
                "Session busy in another client. Resend the files once it closes."
            };
            app.api.send(s, tid, notice, false).await?;
            return Ok(false);
        }
        if !live {
            finish(s, tid, State::Failed)?;
        }
        let notice = if can_keep {
            s.enqueue(tid, &prompt)?;
            "Input held. Check thread settings and use /queue resume:True."
        } else {
            "File input unavailable. Check access and resend."
        };
        app.api.send(s, tid, notice, false).await?;
        return Ok(false);
    }
    if !recovered {
        // Receipt durability is required before dispatch. Numeric telemetry
        // can wait without holding up the agent or a follow-up steer.
        let stamp = super::epoch();
        let app = app.clone();
        tokio::task::spawn_blocking(move || {
            if let Ok(db) = app.store.db() {
                let _ = db.execute(
                    "INSERT INTO metrics(stamp,name,value) VALUES(?1,'intake',?2),(?1,'intake_check',?3)",
                    params![stamp,intake.as_secs_f64(),verification.as_secs_f64()],
                );
            }
        });
    }
    if send {
        uploads::batch(s, tid, mid, None)?;
    }
    Ok(true)
}

fn ordered(page: Value, s: &Store, tid: &str, after: i64) -> Result<Vec<(i64, Value)>> {
    let Value::Array(items) = page else {
        anyhow::bail!("History page unavailable")
    };
    let mut messages = Vec::new();
    for mut item in items {
        ensure!(item["channel_id"] == tid);
        if item["guild_id"].is_null() {
            item["guild_id"] = Value::String(s.guild.clone());
        }
        ensure!(item["guild_id"] == s.guild);
        let id = field(&item, "id")?.parse::<i64>()?;
        if id > after {
            messages.push((id, item));
        }
    }
    messages.sort_unstable_by_key(|(mid, _)| *mid);
    Ok(messages)
}

async fn thread(app: &Arc<App>, tid: String) -> Result<usize> {
    let s = &app.store;
    ensure!(!app.draining.load(Ordering::Acquire));
    let Some(after) = cursor(&s.db()?, s, &tid)? else {
        return Ok(0);
    };
    app.api.check(s, &tid).await?;
    if !active(app, &tid) && s.queued(&tid)? > 0 {
        let _guard = app.recovery.lock(&tid).await;
        let Ok(_launch) = app.launches.try_read() else {
            return Ok(0);
        };
        if crate::queue::advance_locked(app, &tid).await? {
            // Check history as soon as the saved work finishes, even if it
            // finished before the next periodic scan.
            app.recovery.deferred.lock().unwrap().insert(tid);
            return Ok(1);
        }
    }
    let mut next = after;
    let mut history = Vec::new();
    loop {
        ensure!(!app.draining.load(Ordering::Acquire));
        let path = format!("channels/{tid}/messages?after={next}&limit=100");
        let page = app.api.api(Method::GET, &path, Value::Null).await?;
        let items = ordered(page, s, &tid, next)?;
        let full = items.len() == 100;
        if let Some((last, _)) = items.last() {
            next = *last;
        }
        history.extend(items);
        if !full {
            break;
        }
    }
    process_history(app, &tid, after, history).await
}

#[cfg(test)]
pub(super) async fn process_page(
    app: &Arc<App>,
    tid: &str,
    after: i64,
    page: Value,
) -> Result<usize> {
    process_history(app, tid, after, ordered(page, &app.store, tid, after)?).await
}

fn ordinary(v: &Value, held: bool) -> bool {
    let has_files = v["attachments"].as_array().is_some_and(|a| !a.is_empty());
    let Some(text) = v["content"].as_str() else {
        return false;
    };
    let command = text
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    !matches!(command.as_str(), "!send" | "!add" | "!clearfiles")
        && !v["flags"].as_u64().is_some_and(|f| f & 8192 != 0)
        && !(held && has_files)
        && (has_files || !text.trim().is_empty())
}

fn merge(messages: &[(i64, Value)]) -> Value {
    let mut v = messages[0].1.clone();
    if messages.len() > 1 {
        let text = messages
            .iter()
            .filter_map(|(_, m)| m["content"].as_str())
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        v["content"] = Value::String(text);
        v["attachments"] = Value::Array(
            messages
                .iter()
                .filter_map(|(_, m)| m["attachments"].as_array())
                .flatten()
                .cloned()
                .collect(),
        );
    }
    v
}

async fn process_history(
    app: &Arc<App>,
    tid: &str,
    after: i64,
    mut history: Vec<(i64, Value)>,
) -> Result<usize> {
    let s = &app.store;
    let _guard = app.recovery.lock(tid).await;
    let Ok(_launch) = app.launches.try_read() else {
        return Ok(0);
    };
    history.dedup_by_key(|(id, _)| *id);
    let last = history.last().map_or(after, |m| m.0);
    let mut pending = Vec::new();
    let mut through = after;
    {
        let db = s.db()?;
        for (mid, v) in history {
            if owner(&v, s)
                && matches!(v["type"].as_u64(), Some(0 | 19))
                && unseen(&db, s, tid, mid)?
            {
                pending.push((mid, v));
            } else if pending.is_empty() {
                through = mid;
            }
        }
    }
    let mut count = 0;
    let mut rest = pending.as_slice();
    while !rest.is_empty() {
        if app.draining.load(Ordering::Acquire) {
            break;
        }
        if active(app, tid) && !app.runners.resumed(tid) {
            app.recovery.deferred.lock().unwrap().insert(tid.into());
            break;
        }
        let held = !active(app, tid) && (s.queued(tid)? > 0 || interrupted(&s.db()?, tid)?);
        let n = rest
            .iter()
            .take_while(|(_, v)| ordinary(v, held))
            .count()
            .max(1);
        let (group, tail) = rest.split_at(n);
        if accept(app, tid, &merge(group), Some(group)).await? {
            count += 1;
        }
        through = group[n - 1].0;
        rest = tail;
    }
    if rest.is_empty() {
        through = last;
    }
    // Each batch commits all its receipts together. If we crash before this checkpoint,
    // their receipts deduplicate the replay of the same page.
    if through > after {
        advance(s, tid, through)?;
    }
    Ok(count)
}

pub async fn resume_deferred(app: &Arc<App>, tid: &str) {
    let deferred = {
        let _guard = app.recovery.lock(tid).await;
        app.recovery.deferred.lock().unwrap().remove(tid)
    };
    if deferred && thread(app, tid.to_owned()).await.is_err() {
        crate::log_event("Deferred thread will retry on history scan");
    }
}

pub async fn scan(app: &Arc<App>) -> Result<String> {
    let Ok(_guard) = app.recovery.scanning.try_lock() else {
        return Ok("History check already running.".into());
    };
    let s = &app.store;
    let ids = s
        .db()?
        .prepare(
            "SELECT t.id FROM threads t JOIN discord_cursor c ON c.tid=t.id
        WHERE t.owner=? AND c.guild=? AND c.channel=? AND t.agent IN ('codex','koji','claude')",
        )?
        .query_map(params![s.owner, s.guild, s.parent], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut work = stream::iter(ids)
        .map(|id| thread(app, id))
        .buffer_unordered(4);
    let (mut count, mut deferred) = (0, 0);
    while let Some(result) = work.next().await {
        match result {
            Ok(n) => count += n,
            Err(_) => deferred += 1,
        }
    }
    Ok(format!(
        "History check complete. {count} recovered, {deferred} deferred."
    ))
}

pub async fn watch(app: Arc<App>) {
    loop {
        if !app.api.paused() && !app.draining.load(Ordering::Acquire) && scan(&app).await.is_err() {
            crate::log_event("History check deferred");
        }
        let start = SystemTime::now();
        while start.elapsed().is_ok_and(|d| d < Duration::from_secs(60)) {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn fixture() -> Result<(tempfile::TempDir, Store)> {
        let root = tempfile::tempdir()?;
        let config = root.path().join("config.toml");
        std::fs::write(
            &config,
            "owner_id=10000000000000001\nguild_id=10000000000000002\nchannel_id=10000000000000003\n",
        )?;
        let store = Store::load(&config)?;
        let db = Connection::open(&store.file)?;
        db.execute_batch("
          CREATE TABLE threads(id TEXT PRIMARY KEY,owner TEXT,agent TEXT);
          CREATE TABLE discord_cursor(tid TEXT PRIMARY KEY,guild TEXT,channel TEXT,last_id INTEGER);
          CREATE TABLE discord_receipts(tid TEXT,mid INTEGER,PRIMARY KEY(tid,mid));
          CREATE TABLE inbox_activation(owner TEXT PRIMARY KEY,guild TEXT,channel TEXT,release TEXT);
          CREATE TABLE activity(tid TEXT PRIMARY KEY,state TEXT,updated INTEGER);
          CREATE TABLE events(tid TEXT,outcome TEXT,stamp INTEGER);
          CREATE TABLE backlog(seq INTEGER PRIMARY KEY,tid TEXT,guild TEXT,channel TEXT,interactive INTEGER,prompt TEXT,image BLOB);
          INSERT INTO threads VALUES ('1','10000000000000001','codex'),('2','10000000000000001','koji'),('3','other','codex'),('4','10000000000000001','other'),('6','10000000000000001','claude');")?;
        store.init()?;
        activate_at(&store, "python", None, 50)?;
        Ok((root, store))
    }

    #[test]
    fn gateway_claim_and_history_order() -> Result<()> {
        let (_dir, s) = fixture()?;
        let db = s.db()?;
        assert!(!claim(&s, "1", 50, None, false)?);
        assert!(claim(&s, "1", 53, None, true)?);
        assert!(!claim(&s, "1", 53, None, true)?);
        assert!(unseen(&db, &s, "1", 51)?);
        assert!(claim(&s, "2", 51, None, false)?);
        assert!(claim(&s, "6", 51, None, false)?);
        for tid in ["3", "4", "5"] {
            assert!(!claim(&s, tid, 51, None, false)?);
        }
        assert_eq!(cursor(&db, &s, "1")?, Some(50));
        advance(&s, "1", 51)?;
        assert_eq!(cursor(&db, &s, "1")?, Some(51));
        assert!(!unseen(&db, &s, "1", 53)?);
        advance(&s, "1", 53)?;
        assert!(!unseen(&db, &s, "1", 53)?);
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM discord_receipts WHERE tid='1'",
                [],
                |r| r.get::<_, u32>(0)
            )?,
            0
        );
        Ok(())
    }
    #[test]
    fn trial_rehearsal_and_accepted_retry_preserve_inbox() -> Result<()> {
        let (_dir, s) = fixture()?;
        let db = s.db()?;
        assert!(claim(&s, "1", 61, None, false)?);
        db.execute_batch("INSERT INTO backlog VALUES(1,'1','10000000000000002','10000000000000003',0,'pending',NULL);")?;
        activate_inbox(&s, "next", Some("python"), None, 100, true)?;
        assert_eq!(s.queued("1")?, 0);
        assert_eq!(cursor(&db, &s, "1")?, Some(50));
        assert_eq!(
            db.query_row("SELECT release FROM inbox_activation", [], |r| r
                .get::<_, String>(0))?,
            "python"
        );
        db.execute_batch("CREATE TRIGGER fault BEFORE INSERT ON inbox_activation BEGIN SELECT RAISE(ABORT,'simulated'); END;")?;
        assert!(activate_inbox(&s, "next", Some("python"), None, 110, true).is_err());
        assert_eq!(s.queued("1")?, 0);
        db.execute_batch("DROP TRIGGER fault;")?;
        activate_inbox(&s, "next", Some("next"), Some("python"), 120, false)?;
        assert!(unseen(&db, &s, "1", 60)?);
        assert!(!unseen(&db, &s, "1", 61)?);
        assert_eq!(s.queued("1")?, 1);
        activate_inbox(&s, "next", Some("next"), Some("python"), 130, false)?;
        assert_eq!(s.queued("1")?, 1);
        Ok(())
    }
    #[test]
    fn migration_preserves_only_authoritative_positions() -> Result<()> {
        let (_dir, s) = fixture()?;
        let db = s.db()?;
        db.execute("DELETE FROM discord_cursor WHERE tid='2'", [])?;
        db.execute("UPDATE discord_cursor SET last_id=0 WHERE tid='6'", [])?;
        activate_at(&s, "native", Some("python"), 90)?;
        assert_eq!(cursor(&db, &s, "6")?, Some(90));
        assert_eq!(cursor(&db, &s, "1")?, Some(50));
        assert_eq!(cursor(&db, &s, "2")?, Some(90));
        activate_at(&s, "native", Some("unrelated"), 103)?;
        assert_eq!(cursor(&db, &s, "1")?, Some(103));
        db.execute("UPDATE discord_cursor SET guild='other'", [])?;
        assert!(!claim(&s, "1", 104, None, false)?);
        Ok(())
    }
    #[test]
    fn safe_queue_moves_once_and_interruption_holds_the_tail() -> Result<()> {
        let (_dir, s) = fixture()?;
        let db = s.db()?;
        db.execute_batch("
          INSERT INTO activity VALUES('1','Queued',10);
          INSERT INTO backlog VALUES (10,'1','10000000000000002','10000000000000003',0,'first',NULL),
          (11,'1','10000000000000002','10000000000000003',0,'second',NULL),
          (12,'2','10000000000000002','10000000000000003',0,'attachment',X'0001');")?;
        activate_at(&s, "native", Some("python"), 90)?;
        assert_eq!(s.queued("1")?, 2);
        assert!(held(&s, "1")?.is_empty());
        assert!(!held(&s, "2")?.is_empty());
        assert_eq!(take_auto(&s, "1")?.as_deref(), Some("first"));
        activate_at(&s, "native", Some("native"), 200)?;
        assert_eq!(s.queued("1")?, 1);
        assert!(take_auto(&s, "1")?.is_none());
        finish(&s, "1", State::Complete)?;
        assert!(take_auto(&s, "1")?.is_none());
        assert_eq!(s.take("1")?.as_deref(), Some("second"));
        Ok(())
    }
    #[test]
    fn interrupted_legacy_text_requires_manual_resume() -> Result<()> {
        let (_dir, s) = fixture()?;
        starting(&s, "1")?;
        s.db()?.execute(
            "INSERT INTO backlog VALUES(1,'1',?,?,0,'verify first',NULL)",
            params![s.guild, s.parent],
        )?;
        activate_at(&s, "native", Some("python"), 90)?;
        finish(&s, "1", State::Complete)?;
        assert!(take_auto(&s, "1")?.is_none());
        assert_eq!(s.take("1")?.as_deref(), Some("verify first"));
        assert!(s.take("1")?.is_none());
        Ok(())
    }

    #[test]
    fn deliberate_stop_is_not_a_crash() -> Result<()> {
        let (_dir, s) = fixture()?;
        starting(&s, "2")?;
        finish(&s, "2", State::Stopped)?;
        assert!(!interrupted(&s.db()?, "2")?);
        Ok(())
    }
    #[test]
    fn unsent_followup_survives_clean_update_but_not_uncertain_delivery() -> Result<()> {
        let (_dir, s) = fixture()?;
        starting(&s, "2")?;
        crate::queue::unsent(&s, "2", "next")?;
        finish(&s, "2", State::Complete)?;
        activate_at(&s, "native", Some("python"), 100)?;
        assert_eq!(take_auto(&s, "2")?.as_deref(), Some("next"));
        crate::queue::unsent(&s, "2", "later")?;
        finish(&s, "2", State::Unconfirmed)?;
        finish(&s, "2", State::Complete)?;
        assert!(take_auto(&s, "2")?.is_none());
        assert_eq!(s.queued("2")?, 1);
        Ok(())
    }

    #[test]
    fn uncertain_recovery_is_never_replayed_or_duplicated() -> Result<()> {
        let (_dir, s) = fixture()?;
        starting(&s, "2")?;
        finish(&s, "2", State::Failed)?;
        assert!(interrupted(&s.db()?, "2")?);
        assert!(claim(&s, "2", 92, Some("follow-up"), false)?);
        assert!(!claim(&s, "2", 92, Some("follow-up"), false)?);
        assert!(take_auto(&s, "2")?.is_none());
        assert_eq!(s.queued("2")?, 1);
        Ok(())
    }
    #[test]
    fn offline_files_keep_order_and_commands_split_batches() {
        let messages = [
            (
                1,
                json!({"content":"","attachments":[{"filename":"first.png"}]}),
            ),
            (
                2,
                json!({"content":"compare","attachments":[{"filename":"second.png"}]}),
            ),
        ];
        assert!(messages.iter().all(|(_, v)| ordinary(v, false)));
        let combined = merge(&messages);
        assert_eq!(combined["content"], "compare");
        assert_eq!(
            combined["attachments"],
            json!([{"filename":"first.png"},{"filename":"second.png"}])
        );
        assert!(!ordinary(&combined, true));
        for cmd in ["!ADD", "!send now", "!clearfiles"] {
            assert!(!ordinary(&json!({"content":cmd}), false));
        }
        assert!(!ordinary(&json!({"content":"voice","flags":8192}), false));
    }

    #[test]
    fn batch_receipts_commit_together_or_roll_back() -> Result<()> {
        let (_dir, s) = fixture()?;
        assert!(claim(&s, "1", 52, None, false)?);
        assert!(!claim_batch(&s, "1", &[51, 52], Some("partial"), false)?);
        assert!(unseen(&s.db()?, &s, "1", 51)?);
        assert_eq!(s.queued("1")?, 0);
        assert!(claim_batch(&s, "1", &[51, 53], Some("combined"), false)?);
        for mid in [51, 53] {
            assert!(!unseen(&s.db()?, &s, "1", mid)?);
        }
        assert_eq!(s.queued("1")?, 1);
        Ok(())
    }

    #[test]
    fn history_pages_validate_channel_and_sort_snowflakes_numerically() -> Result<()> {
        let (_dir, s) = fixture()?;
        let msg = |id: &str| json!({"channel_id":"1","id":id,"author":{"id":s.owner}});
        let page = ordered(json!([msg("100"), msg("99"), msg("60")]), &s, "1", 60)?;
        assert_eq!(
            page.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            [99, 100]
        );
        assert!(owner(&page[0].1, &s));
        assert!(ordered(json!([msg("60")]), &s, "2", 50).is_err());
        let mut other = msg("100");
        other["guild_id"] = json!("other");
        assert!(ordered(json!([other]), &s, "1", 50).is_err());
        Ok(())
    }
}
