use super::*;
use rusqlite::{Connection, OptionalExtension, params};

// Present retained Python rows first. Never show prompts from another guild.
fn page(db: &Connection, s: &Store, tid: &str, number: i64) -> Result<String> {
    let total: i64 = db.query_row(
        "SELECT (SELECT count(*) FROM backlog WHERE tid=?1)
                 +(SELECT count(*) FROM native_queue WHERE tid=?1 AND owner=?2)",
        params![tid, s.owner],
        |r| r.get(0),
    )?;
    if total == 0 {
        return Ok("No pending replies.".into());
    }
    let pages = (total + 5) / 6;
    let number = number.clamp(1, pages);
    let offset = (number - 1) * 6;
    let mut text = format!("**{total} queued** · Page {number}/{pages}");
    let mut q = db.prepare(
        "SELECT 0 AS kind,seq,CASE
            WHEN guild IS NOT ?3 OR channel IS NOT ?4 THEN '[different channel]'
            WHEN image IS NOT NULL THEN '[file] '||substr(prompt,1,512)
            WHEN interactive=1 THEN '[approval] '||substr(prompt,1,512)
            ELSE substr(prompt,1,512) END
        FROM backlog WHERE tid=?1
        UNION ALL SELECT 1,seq,substr(prompt,1,512) FROM native_queue WHERE tid=?1 AND owner=?2
        ORDER BY kind,seq LIMIT 6 OFFSET ?5",
    )?;
    let rows = q.query_map(params![tid, s.owner, s.guild, s.parent, offset], |r| {
        r.get::<_, String>(2)
    })?;
    for (index, item) in rows.enumerate() {
        let preview = item?.split_whitespace().collect::<Vec<_>>().join(" ");
        let preview = preview.chars().take(125).collect::<String>();
        text += &format!("\n{}. {preview}", offset + index as i64 + 1);
    }
    Ok(text)
}

fn remove(db: &Connection, s: &Store, tid: &str, index: i64) -> Result<bool> {
    ensure!(index > 0);
    let row = db
        .query_row(
            "SELECT 0 AS kind,seq FROM backlog WHERE tid=?1
        UNION ALL SELECT 1,seq FROM native_queue WHERE tid=?1 AND owner=?2
        ORDER BY kind,seq LIMIT 1 OFFSET ?3",
            params![tid, s.owner, index - 1],
            |r| Ok((r.get::<_, bool>(0)?, r.get::<_, i64>(1)?)),
        )
        .optional()?;
    let Some((native, seq)) = row else {
        return Ok(false);
    };
    if native {
        db.execute(
            "DELETE FROM native_queue WHERE seq=? AND tid=? AND owner=?",
            params![seq, tid, s.owner],
        )?;
    } else {
        db.execute(
            "DELETE FROM backlog WHERE seq=? AND tid=?",
            params![seq, tid],
        )?;
    }
    Ok(true)
}

fn front(db: &Connection, s: &Store, tid: &str, prompt: &str) -> Result<()> {
    db.execute(
        "INSERT INTO native_queue(seq,tid,owner,prompt)
                SELECT min(coalesce(min(seq),0),0)-1,?,?,? FROM native_queue",
        params![tid, s.owner, prompt],
    )?;
    Ok(())
}

// The Python queue predates any new native submissions. Restore the original
// FIFO before claiming anything. Keep whole groups intact when a file or
// an approval that cannot be honored is present.
fn migrate(db: &Connection, s: &Store, tid: &str, ask: bool) -> Result<bool> {
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM backlog WHERE tid=? AND
        (image IS NOT NULL OR guild IS NOT ? OR channel IS NOT ? OR (interactive!=0 AND NOT ?)))",
        params![tid, s.guild, s.parent, ask],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(false);
    }
    let prompts = db
        .prepare("SELECT prompt FROM backlog WHERE tid=? ORDER BY seq DESC")?
        .query_map([tid], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for prompt in prompts {
        front(db, s, tid, &prompt)?;
    }
    db.execute("DELETE FROM backlog WHERE tid=?", [tid])?;
    Ok(true)
}

fn insert_auto(db: &Connection, s: &Store, tid: &str, body: &str) -> Result<()> {
    db.execute(
        "INSERT INTO native_queue(tid,owner,prompt) VALUES(?,?,?)",
        params![tid, s.owner, body],
    )?;
    db.execute(
        "INSERT INTO native_automatic VALUES(?)",
        [db.last_insert_rowid()],
    )?;
    Ok(())
}

// Only for confirmed unsent input. The current turn's finish transaction
// removes automatic flags on failure, cancellation or uncertain delivery.
pub fn unsent(s: &Store, tid: &str, prompt: &str) -> Result<()> {
    let mut db = s.db()?;
    let tx = db.transaction()?;
    insert_auto(&tx, s, tid, prompt)?;
    tx.commit()?;
    Ok(())
}

enum Start {
    Idle,
    Started,
    Busy,
    Failed,
}

pub const WAITING: &str = "Session busy in another client. Text queued. Checking every second until release. Use /queue drop_all:True to clear pending replies.";

fn mark_queued(db: &Connection, tid: &str) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO activity VALUES(?,'Queued',unixepoch())",
        [tid],
    )?;
    Ok(())
}

pub fn waiting(s: &Store, tid: &str) -> Result<bool> {
    Ok(s.db()?.query_row("SELECT EXISTS(SELECT 1 FROM activity WHERE tid=?1 AND state='Queued'
        AND (SELECT min(seq) FROM native_queue WHERE tid=?1 AND owner=?2) IN (SELECT seq FROM native_automatic))",
        params![tid,s.owner], |r| r.get(0))?)
}

pub fn defer(s: &Store, tid: &str, prompt: &str) -> Result<()> {
    let mut db = s.db()?;
    let tx = db.transaction()?;
    insert_auto(&tx, s, tid, prompt)?;
    mark_queued(&tx, tid)?;
    tx.commit()?;
    Ok(())
}

pub(super) fn writer_busy(app: &App, tid: &str) -> Result<bool> {
    let s = &app.store;
    let link = s.db()?.query_row(
        "SELECT agent,session FROM threads JOIN activity ON activity.tid=threads.id
         WHERE id=?1 AND owner=?2 AND state='Queued' AND session IS NOT NULL
         AND (SELECT min(seq) FROM native_queue WHERE tid=?1 AND owner=?2) IN (SELECT seq FROM native_automatic)",
        params![tid,s.owner], |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?;
    Ok(link.is_some_and(|(agent, id)| app.session_busy(&agent, &id)))
}

fn start(app: &Arc<App>, tid: &str) -> Result<Start> {
    let s = &app.store;
    if app.draining.load(Ordering::Acquire)
        || app.live.lock().unwrap().contains_key(tid)
        || s.queued(tid)? == 0
    {
        return Ok(Start::Idle);
    }
    // Leave the durable queue untouched during long external sessions.
    if writer_busy(app, tid)? {
        recovery::Recovery::watch_writer(app, tid);
        return Ok(Start::Busy);
    }
    if let Some(prompt) = recovery::take_auto(s, tid)? {
        let Err(error) = app.submit(tid.into(), prompt.clone(), None) else {
            return Ok(Start::Started);
        };
        let mut db = s.db()?;
        let tx = db.transaction()?;
        front(&tx, s, tid, &prompt)?;
        if error.is::<SessionBusy>() {
            tx.execute(
                "INSERT INTO native_automatic VALUES(?)",
                [tx.last_insert_rowid()],
            )?;
            mark_queued(&tx, tid)?;
            tx.commit()?;
            recovery::Recovery::watch_writer(app, tid);
            return Ok(Start::Busy);
        }
        tx.commit()?;
        recovery::finish(s, tid, State::Failed)?;
        return Ok(Start::Failed);
    }
    Ok(Start::Idle)
}

pub async fn advance(app: &Arc<App>, tid: &str) -> Result<bool> {
    let _guard = app.recovery.lock(tid).await;
    advance_locked(app, tid).await
}

pub(super) async fn advance_locked(app: &Arc<App>, tid: &str) -> Result<bool> {
    match start(app, tid)? {
        Start::Started => Ok(true),
        Start::Idle | Start::Busy => Ok(false),
        Start::Failed => {
            app.api.send(&app.store,tid,"Couldn’t start the queued reply. It’s still first in /queue. Check /status and retry with /queue resume:True.",false).await?;
            Ok(false)
        }
    }
}

fn flush(app: &App, tid: &str, tx: UnboundedSender<Command>) -> Result<String> {
    let s = &app.store;
    let mut count = 0;
    if !matches!(s.agent(tid)?.as_str(), "codex" | "claude")
        || s.mode(tid, None)? == "ask"
        || !s.db()?.query_row(
            "SELECT strategy='solo' FROM prefs WHERE tid=?",
            [tid],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Ok(
            "Live flush requires a solo Codex or Claude turn without a pending approval. Queue unchanged."
                .into(),
        );
    }
    let db = s.db()?;
    let limit = s.queued(tid)?;
    let last: Option<i64> = db.query_row(
        "SELECT max(seq) FROM native_queue WHERE tid=? AND owner=?",
        params![tid, s.owner],
        |r| r.get(0),
    )?;
    let Some(last) = last else {
        return Ok("No pending replies.".into());
    };
    while count < limit
        && let Some(prompt) = db
            .query_row(
                "DELETE FROM native_queue WHERE seq=(
        SELECT min(seq) FROM native_queue WHERE tid=? AND owner=? AND seq<=?) RETURNING prompt",
                params![tid, s.owner, last],
                |r| r.get::<_, String>(0),
            )
            .optional()?
    {
        if tx.send(Command::Steer(prompt.clone(), None)).is_err() {
            front(&db, s, tid, &prompt)?;
            return Ok(format!(
                "{count} forwarded. Turn ended. Remaining replies saved."
            ));
        }
        count += 1;
    }
    Ok(format!(
        "{count} follow-up(s) sent to the live turn for steering. Watch for receipts."
    ))
}

fn merge_idle(db: &Connection, s: &Store, tid: &str) -> Result<usize> {
    let prompts = db
        .prepare("SELECT prompt FROM native_queue WHERE tid=? AND owner=? ORDER BY seq")?
        .query_map(params![tid, s.owner], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if prompts.len() > 1 {
        db.execute(
            "DELETE FROM native_queue WHERE tid=? AND owner=?",
            params![tid, s.owner],
        )?;
        front(db, s, tid, &prompts.join("\n\n"))?;
    }
    Ok(prompts.len())
}

pub async fn handle(app: &Arc<App>, v: &Value, tid: &str) -> Result<String> {
    let s = &app.store;
    let _guard = app.recovery.lock(tid).await;
    s.agent(tid)?;
    let prompt = option(v, "prompt").as_str();
    let drop_no = option(v, "drop").as_i64();
    let drop_all = option(v, "drop_all") == true;
    let resume = option(v, "resume") == true;
    let flush_now = option(v, "flush") == true;
    let number = option(v, "page").as_i64().unwrap_or(1);
    if [
        prompt.is_some(),
        drop_no.is_some(),
        drop_all,
        resume,
        flush_now,
    ]
    .into_iter()
    .filter(|x| *x)
    .count()
        > 1
    {
        return Ok("Choose only one of prompt, drop, drop_all, resume or flush.".into());
    }
    let mut db = s.db()?;
    if !resume && !flush_now && prompt.is_none() {
        let tx = db.transaction()?;
        if drop_all {
            let count = tx.execute(
                "DELETE FROM native_queue WHERE tid=? AND owner=?",
                params![tid, s.owner],
            )? + tx.execute("DELETE FROM backlog WHERE tid=?", [tid])?;
            tx.execute("UPDATE activity SET state='Idle', updated=unixepoch() WHERE tid=? AND state='Queued'",[tid])?;
            tx.commit()?;
            return Ok(match count {
                0 => "No pending replies.".into(),
                1 => "Dropped 1 pending reply.".into(),
                n => format!("Dropped {n} pending replies."),
            });
        }
        if let Some(index) = drop_no
            && !remove(&tx, s, tid, index)?
        {
            return Ok("No such queued reply.".into());
        }
        let text = page(&tx, s, tid, number)?;
        tx.commit()?;
        return Ok(text);
    }
    // Pin the intended turn without holding the global map during SQLite I/O.
    let sender = app.live.lock().unwrap().get(tid).cloned();
    let live = sender.is_some();
    if app.draining.load(Ordering::Acquire) && !(live && flush_now) {
        return Ok(
            "Maintenance pending. Steer an active turn or wait for the online notice.".into(),
        );
    }
    if live && flush_now && app.waiting(tid) {
        return Ok("Answer the pending decision before flushing. Queue unchanged.".into());
    }
    if resume && live {
        return Ok("A turn is running. Use /queue flush:True to steer it.".into());
    }
    let ask = s.mode(tid, None)? == "ask";
    let tx = db.transaction()?;
    if !migrate(&tx, s, tid, ask)? {
        return Ok("Queue held for a file, changed channel or approval. Review /queue and drop the affected items or use the Python release.".into());
    }
    let merged = if flush_now && !live {
        merge_idle(&tx, s, tid)?
    } else {
        0
    };
    if let Some(body) = prompt {
        ensure!(!body.trim().is_empty());
        insert_auto(&tx, s, tid, body)?;
        if !live
            && tx.query_row(
                "SELECT count(*) FROM native_queue WHERE tid=? AND owner=?",
                params![tid, s.owner],
                |r| r.get::<_, i64>(0),
            )? == 1
        {
            tx.execute(
                "INSERT OR REPLACE INTO activity VALUES(?,'Queued',unixepoch())",
                [tid],
            )?;
        }
    } else if !live {
        let count = tx.execute(
            "INSERT OR IGNORE INTO native_automatic
            SELECT seq FROM native_queue WHERE tid=? AND owner=?",
            params![tid, s.owner],
        )?;
        if count == 0
            && !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM native_queue WHERE tid=? AND owner=?)",
                params![tid, s.owner],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Ok("No pending replies.".into());
        }
        tx.execute(
            "INSERT OR REPLACE INTO activity VALUES(?,'Queued',unixepoch())",
            [tid],
        )?;
    }
    tx.commit()?;
    if flush_now && let Some(sender) = sender {
        return flush(app, tid, sender);
    }
    let outcome = start(app, tid)?;
    if matches!(outcome, Start::Busy) {
        return Ok(WAITING.into());
    }
    if matches!(outcome, Start::Started) {
        if merged > 1 {
            return Ok(format!(
                "Started one turn with {merged} queued replies in order."
            ));
        }
        return Ok(
            "Started the next queued turn. Remaining replies run in order after success.".into(),
        );
    }
    Ok(if live {
        "Queued as a separate turn."
    } else {
        "Saved. Check thread access and /queue resume:True."
    }
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn profile() -> Result<(Connection, Store)> {
        let s = Store {
            file: PathBuf::new(),
            hourly: false,
            owner: "1".into(),
            guild: "2".into(),
            parent: "3".into(),
        };
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE native_queue(seq INTEGER PRIMARY KEY,tid TEXT,owner TEXT,prompt TEXT);
        CREATE TABLE backlog(seq INTEGER PRIMARY KEY,tid TEXT,guild TEXT,channel TEXT,interactive INTEGER,prompt TEXT,image BLOB);
        INSERT INTO native_queue VALUES(1,'t','1','third'),(2,'t','8','private'),(3,'x','1','private');
        INSERT INTO backlog VALUES(1,'t','2','3',0,'first',NULL),(2,'t','2','3',1,'second',NULL);")?;
        Ok((db, s))
    }
    #[test]
    fn idle_flush_combines_only_this_owners_thread() -> Result<()> {
        let (db, s) = profile()?;
        assert!(migrate(&db, &s, "t", true)?);
        assert_eq!(merge_idle(&db, &s, "t")?, 3);
        assert_eq!(
            db.query_row(
                "SELECT prompt FROM native_queue WHERE tid='t' AND owner='1'",
                [],
                |r| r.get::<_, String>(0)
            )?,
            "first\n\nsecond\n\nthird"
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM native_queue WHERE prompt='private'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            2
        );
        Ok(())
    }
    #[test]
    fn guarded_legacy_queue_keeps_order() -> Result<()> {
        let (db, s) = profile()?;
        assert!(!migrate(&db, &s, "t", false)?);
        let before = page(&db, &s, "t", 1)?;
        assert!(before.contains("2. [approval] second") && !before.contains("private"));
        assert!(migrate(&db, &s, "t", true)?);
        let after = page(&db, &s, "t", 1)?;
        assert!(after.contains("1. first\n2. second\n3. third"));
        assert!(remove(&db, &s, "t", 2)?);
        assert!(!remove(&db, &s, "t", 3)?);
        assert!(page(&db, &s, "t", 1)?.contains("2. third"));
        Ok(())
    }
    #[test]
    fn mismatched_scope_and_files_remain_held() -> Result<()> {
        let (db, s) = profile()?;
        db.execute_batch(
            "UPDATE backlog SET guild='4' WHERE seq=1; UPDATE backlog SET image=X'AA' WHERE seq=2;",
        )?;
        assert!(!page(&db, &s, "t", 1)?.contains("first"));
        assert!(!migrate(&db, &s, "t", true)?);
        assert!(remove(&db, &s, "t", 1)?);
        assert!(!migrate(&db, &s, "t", true)?);
        assert!(page(&db, &s, "t", 1)?.contains("[file]"));
        Ok(())
    }
    #[test]
    fn pagination_and_unicode_fit_discord() -> Result<()> {
        let (db, s) = profile()?;
        for _ in 0..10 {
            front(&db, &s, "t", &"\u{1f600}".repeat(300))?;
        }
        assert!(page(&db, &s, "t", 2)?.encode_utf16().count() <= 2000);
        assert!(page(&db, &s, "t", 100)?.contains("13. third"));
        Ok(())
    }
}
