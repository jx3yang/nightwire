//! Session-bound continuation across five-hour limits. A client opt-in never
//! authorizes retrying a generic failure. A different provider ID, clear,
//! manual send, or later turn always displaces the original continuation.
use super::*;
use nightwire_transcript::record;
use std::{
    io::{Read, Seek, SeekFrom},
    path::Path,
};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS mesh_limit_failure(id TEXT PRIMARY KEY, reset INTEGER NOT NULL);
CREATE TRIGGER IF NOT EXISTS clear_limit_failure AFTER UPDATE OF state,sid ON sessions
WHEN NEW.state!='Failed' OR NEW.sid IS NOT OLD.sid BEGIN
    DELETE FROM mesh_limit_failure WHERE id=NEW.id;
END;
CREATE TABLE IF NOT EXISTS mesh_quota(
    id TEXT PRIMARY KEY, sid TEXT, due INTEGER, failed_at INTEGER, request TEXT
);
CREATE TRIGGER IF NOT EXISTS cancel_quota_on_send AFTER UPDATE OF state ON sessions
WHEN NEW.state='Running' BEGIN
    UPDATE mesh_quota SET due=NULL,sid=NULL,request=NULL,failed_at=NULL
    WHERE id=NEW.id AND due IS NOT NULL;
END;
CREATE TRIGGER IF NOT EXISTS cancel_quota_on_clear AFTER UPDATE OF sid ON sessions
WHEN NEW.sid IS NULL OR (OLD.sid IS NOT NULL AND OLD.sid!=NEW.sid) BEGIN
    DELETE FROM mesh_quota WHERE id=NEW.id;
END;";

struct Failed {
    id: String,
    sid: String,
    cwd: String,
    at: i64,
}
impl Failed {
    fn read(r: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: r.get(0)?,
            sid: r.get(1)?,
            cwd: r.get(2)?,
            at: r.get(3)?,
        })
    }
    fn confirmed(&self, due: i64, now: i64) -> bool {
        if self.at > now
            || self.at.abs_diff(due) > quota::MAX_WINDOW
            || history::occupied("claude", &self.sid)
        {
            return false;
        }
        let Some(path) = record::resolve(
            "claude",
            &self.sid,
            Path::new(&self.cwd),
            &record::CodexFiles::new(),
        ) else {
            return false;
        };
        confirmed_error(&path, &self.sid, self.at, due).unwrap_or(false)
    }
}

// The official API error record is distinct from a model mentioning quotas,
// a tool output, an error on a subagent, and an earlier failed attempt.
fn confirmed_error(path: &Path, sid: &str, at: i64, due: i64) -> Result<bool> {
    let mut f = fs::File::open(path)?;
    let offset = f.metadata()?.len().saturating_sub(512 * 1024);
    f.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![];
    f.take(512 * 1024 + 1).read_to_end(&mut buf)?;
    if buf.len() > 512 * 1024 {
        return Ok(false);
    }
    // If the tail starts halfway through a JSON record it cannot be proof.
    let lines = if offset > 0 {
        let Some(end) = buf.iter().position(|&b| b == b'\n') else {
            return Ok(false);
        };
        &buf[end + 1..]
    } else {
        &buf
    };
    for line in lines.rsplit(|b| *b == b'\n') {
        if line.is_empty() {
            continue;
        }
        let v: Value = serde_json::from_slice(line)?;
        if v["sessionId"] != sid
            || v["isSidechain"] == true
            || !matches!(v["type"].as_str(), Some("user" | "assistant"))
        {
            continue;
        }
        // Claude writes background task completion notices and internal reminders
        // after the API error. Only provider-tagged transcript bookkeeping can
        // be skipped. A normal user turn, regardless of its text, supersedes it.
        if v["type"] == "user"
            && v["queueTranscriptOnly"] == true
            && (v["isMeta"] == true || v["promptSource"] == "system")
        {
            continue;
        }
        let Some(time) =
            nightwire_transcript::discovery::timestamp_ms(&v["timestamp"]).map(|t| t / 1000)
        else {
            return Ok(false);
        };
        return Ok(time.abs_diff(due) <= quota::MAX_WINDOW
            && time < due
            && time <= at + 2
            && time.abs_diff(at) <= 300
            && v["type"] == "assistant"
            && v["isSidechain"] == false
            && v["isApiErrorMessage"] == true
            && v["error"] == "rate_limit"
            && v["message"]["content"].as_array().is_some_and(|a| {
                a.iter().any(|p| {
                    let Some(s) = p["text"].as_str() else {
                        return false;
                    };
                    let s = s.to_ascii_lowercase();
                    p["type"] == "text"
                        && (s.contains("5-hour") || s.contains("five-hour"))
                        && s.contains("limit")
                        && s.contains("reset")
                        && !s.contains("weekly")
                })
            }));
    }
    Ok(false)
}

fn linked_limited(s: &Store, due: i64, now: i64, apply: bool, only: Option<&str>) -> Result<usize> {
    let db = s.db()?;
    let rows = db
        .prepare(
            "SELECT t.id, t.session, t.cwd, a.updated FROM threads t
             JOIN activity a ON a.tid=t.id JOIN prefs p ON p.tid=t.id
             WHERE t.owner=?1 AND t.agent='claude' AND t.session IS NOT NULL
             AND p.strategy='solo' AND a.state='Failed' AND (?2 IS NULL OR t.id=?2)",
        )?
        .query_map(params![s.owner, only], Failed::read)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut matched = 0;
    for r in rows.into_iter().filter(|r| r.confirmed(due, now)) {
        if !apply {
            matched += 1;
            continue;
        }
        // Recheck the exact failure after reading the provider log. If this
        // came from a toggle, don't undo a concurrent opt-out.
        matched += enable_linked(&db, &s.owner, &r, due, only.is_none())?;
    }
    Ok(matched)
}

fn enable_linked(
    db: &Connection,
    owner: &str,
    r: &Failed,
    due: i64,
    opt_in: bool,
) -> Result<usize> {
    Ok(db.execute(
        "INSERT INTO quota_resume(tid,owner,session,agent,due)
         SELECT t.id,t.owner,t.session,t.agent,?1 FROM threads t
         JOIN activity a ON a.tid=t.id JOIN prefs p ON p.tid=t.id
         WHERE t.id=?2 AND t.owner=?3 AND t.session=?4 AND t.agent='claude'
         AND p.strategy='solo' AND a.state='Failed' AND a.updated=?5
         AND (?6 OR EXISTS(SELECT 1 FROM quota_resume WHERE tid=?2 AND owner=?3))
         ON CONFLICT(tid) DO UPDATE SET
            session=excluded.session, agent=excluded.agent, due=excluded.due
         WHERE quota_resume.owner=excluded.owner",
        params![due, r.id, owner, r.sid, r.at, opt_in],
    )?)
}

fn desktop_candidates(db: &Connection, only: Option<&str>) -> Result<Vec<Failed>> {
    Ok(db
        .prepare(
            "SELECT id,sid,cwd,updated FROM sessions WHERE agent='claude'
             AND sid IS NOT NULL AND state='Failed' AND id NOT LIKE 'linked:%'
             AND (?1 IS NULL OR id=?1)
             AND NOT EXISTS(SELECT 1 FROM mesh_runs m WHERE m.id=sessions.id)",
        )?
        .query_map([only], Failed::read)?
        .collect::<rusqlite::Result<_>>()?)
}

fn enable_failed(db: &Connection, r: &Failed, due: i64) -> Result<usize> {
    Ok(db.execute(
        "INSERT INTO mesh_quota(id,sid,failed_at,due,request)
         SELECT id,sid,updated,?1,?2 FROM sessions WHERE id=?3 AND sid=?4 AND agent='claude'
         AND state='Failed' AND updated=?5 AND id NOT LIKE 'linked:%'
         AND NOT EXISTS(SELECT 1 FROM mesh_runs m WHERE m.id=sessions.id)
         ON CONFLICT(id) DO UPDATE SET
            sid=excluded.sid, due=excluded.due, failed_at=excluded.failed_at,
            request=CASE WHEN mesh_quota.sid=excluded.sid AND mesh_quota.due=excluded.due
            AND mesh_quota.failed_at=excluded.failed_at THEN mesh_quota.request ELSE excluded.request END",
        params![due, &config::random()?[..32], r.id, r.sid, r.at],
    )?)
}

fn ready(db: &Connection, now: i64) -> Result<Vec<(String, String)>> {
    Ok(db
        .prepare(
            "SELECT s.id,q.request FROM mesh_quota q JOIN sessions s USING(id)
             WHERE q.due<=? AND q.sid=s.sid AND q.failed_at=s.updated AND s.state='Failed'
             AND s.id NOT LIKE 'linked:%' AND NOT EXISTS(SELECT 1 FROM mesh_runs m WHERE m.id=s.id)",
        )?
        .query_map([now], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

fn request(id: &str, key: &str) -> Value {
    json!({"op":"send","id":id,"prompt":quota::CONTINUE,"request_id":key,"resume_due":true})
}

pub(super) async fn cli(root: &Path, action: &str) -> Result<()> {
    let path = root.with_file_name("config.toml");
    let store = path.is_file().then(|| Store::load(&path)).transpose()?;
    let db = Connection::open_with_flags(
        root.join("node.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?;
    db.busy_timeout(Duration::from_secs(3))?;
    let now = epoch();
    match action {
        "check-claude" | "enable-claude" => {
            let due = usage::exhausted_claude_window(now)
                .context("No confirmed, unexpired five-hour Claude limit")?;
            let apply = action == "enable-claude";
            if apply {
                db.execute_batch(SCHEMA)?
            }
            let linked = store
                .as_ref()
                .map(|s| linked_limited(s, due, now, apply, None))
                .transpose()?
                .unwrap_or_default();
            let mut desktop = 0;
            for r in desktop_candidates(&db, None)?
                .into_iter()
                .filter(|r| r.confirmed(due, now))
            {
                desktop += if apply {
                    enable_failed(&db, &r, due)?
                } else {
                    1
                };
            }
            println!(
                "Claude five-hour limit · {} · {linked} linked · {desktop} desktop · reset {due}",
                if apply { "enabled" } else { "matched" }
            );
        }
        "status" => {
            let linked = if let Some(s) = store {
                s.db()?.query_row(
                    "SELECT count(*) FROM quota_resume WHERE owner=? AND due IS NOT NULL",
                    [s.owner],
                    |r| r.get::<_, usize>(0),
                )?
            } else {
                0
            };
            let supported = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='mesh_quota')",
                [],
                |r| r.get::<_,bool>(0),
            )?;
            let desktop = if supported {
                db.query_row(
                    "SELECT count(*) FROM mesh_quota WHERE due IS NOT NULL",
                    [],
                    |r| r.get::<_, usize>(0),
                )?
            } else {
                0
            };
            println!("Pending five-hour continuations · {linked} linked · {desktop} desktop");
        }
        "run-due" => {
            // One-shot support for a local API which predates desktop quota
            // handling. Use its normal session API, controls and deduplication.
            let mut accepted = 0;
            for (id, key) in ready(&db, now)? {
                let response = nightwire_mesh::request(
                    &format!("http://{ADDR}"),
                    &config::host()?,
                    request(&id, &key),
                )
                .await?;
                if matches!(
                    response["status"].as_str(),
                    Some("accepted" | "duplicate" | "started")
                ) {
                    accepted += 1
                }
            }
            println!("Due desktop continuations received · {accepted}");
        }
        _ => anyhow::bail!("Use mesh autoresume check-claude|enable-claude|status|run-due"),
    }
    Ok(())
}

pub(crate) fn arm_prior(s: &Store, tid: &str) -> Result<()> {
    let now = epoch();
    if let Some(due) = usage::exhausted_claude_window(now) {
        linked_limited(s, due, now, true, Some(tid))?;
    }
    Ok(())
}

fn enabled_state(db: &Connection, id: &str) -> Result<Option<Value>> {
    let state = db.query_row(
        "SELECT q.id IS NOT NULL,q.due FROM sessions s LEFT JOIN mesh_quota q USING(id)
         WHERE s.id=? AND s.agent IN ('claude','codex') AND s.id NOT LIKE 'linked:%' AND s.sid IS NOT NULL",
        [id],
        |r| Ok(json!({"enabled":r.get::<_,bool>(0)?,"due":r.get::<_,Option<i64>>(1)?})),
    ).optional()?;
    Ok(state)
}

pub(super) fn status(host: &Node, id: &str) -> Result<Option<Value>> {
    if id.starts_with("new:")
        || id.starts_with("child:")
        || (id.starts_with(PREFIX) && !host.inventory.is_external_lead(id))
    {
        return Ok(None);
    }
    if let Some(tid) = id.strip_prefix("linked:") {
        let Some(link) = host.linked.as_ref().filter(|_| host.service.is_some()) else {
            return Ok(None);
        };
        return Ok(link
            .store
            .db()?
            .query_row(
                "SELECT q.tid IS NOT NULL,q.due FROM threads t
            JOIN prefs p ON p.tid=t.id LEFT JOIN quota_resume q ON t.id=q.tid AND t.owner=q.owner
            WHERE t.id=? AND t.owner=? AND p.strategy='solo' AND t.agent IN ('codex','claude')",
                params![tid, link.store.owner],
                |r| Ok(json!({"enabled":r.get::<_,bool>(0)?,"due":r.get::<_,Option<i64>>(1)?})),
            )
            .optional()?);
    }
    enabled_state(&host.db.lock().unwrap(), id)
}

pub(super) async fn set(host: &Arc<Node>, v: &Value) -> Result<Value> {
    let id = field(v, "id")?;
    let enabled = v["enabled"]
        .as_bool()
        .context("Missing auto-resume setting")?;
    if let Some(tid) = id.strip_prefix("linked:") {
        let link = host.linked.as_ref().context("No linked chats")?;
        dispatch::check(link, tid).await?;
    }
    let node = host.clone();
    let target = id.to_owned();
    tokio::task::spawn_blocking(move || -> Result<Value> {
        ensure!(status(&node, &target)?.is_some());
        if let Some(tid) = target.strip_prefix("linked:") {
            let link = node.linked.as_ref().context("No linked chats")?;
            quota::setting(&link.store, tid, Some(enabled))?;
        } else {
            set_desktop(&node, &target, enabled)?;
        }
        Ok(json!({"status":"saved","autoresume":status(&node, &target)?}))
    })
    .await?
}

fn set_desktop(node: &Node, id: &str, enabled: bool) -> Result<()> {
    // Reading the tail of a potentially large provider transcript must not
    // block live steering or any other session's database work.
    let now = epoch();
    let due = enabled
        .then(|| usage::exhausted_claude_window(now))
        .flatten();
    let prior = if let Some(at) = due {
        let rows = desktop_candidates(&node.db.lock().unwrap(), Some(id))?;
        rows.into_iter()
            .find(|r| r.confirmed(at, now))
            .map(|r| (r, at))
    } else {
        None
    };
    let mut db = node.db.lock().unwrap();
    ensure!(!node.draining.load(Ordering::Acquire));
    let tx = db.transaction()?;
    if enabled {
        tx.execute(
            "INSERT OR IGNORE INTO mesh_quota(id) SELECT id FROM sessions
             WHERE id=? AND sid IS NOT NULL AND agent IN ('codex','claude')
             AND id NOT LIKE 'linked:%'",
            [id],
        )?;
        if let Some((row, due)) = prior {
            enable_failed(&tx, &row, due)?;
        }
    } else {
        tx.execute("DELETE FROM mesh_quota WHERE id=?", [id])?;
    }
    tx.commit()?;
    Ok(())
}

pub(super) fn arm(db: &Connection, id: &str, reset: u64, now: i64) -> Result<bool> {
    let due = i64::try_from(reset)?;
    if due <= now || due.abs_diff(now) > quota::MAX_WINDOW {
        return Ok(false);
    }
    // Keep the provider's reason independently of the user's retry preference.
    db.execute(
        "INSERT OR REPLACE INTO mesh_limit_failure(id,reset)
        SELECT id,?2 FROM sessions WHERE id=?1 AND state='Failed'",
        params![id, due],
    )?;
    Ok(db.execute(
        "UPDATE mesh_quota SET sid=s.sid,due=?2,failed_at=s.updated,request=?3 FROM sessions s
        WHERE mesh_quota.id=?1 AND s.id=?1 AND s.sid IS NOT NULL AND s.state='Failed'
        AND s.agent IN ('codex','claude') AND s.id NOT LIKE 'linked:%'",
        params![id, due, &config::random()?[..32]],
    )? == 1)
}

pub(super) fn due_now(db: &Connection, id: &str, key: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM mesh_quota q JOIN sessions s USING(id)
        WHERE s.id=? AND q.request=? AND q.due<=unixepoch() AND q.sid=s.sid
        AND q.failed_at=s.updated AND s.state='Failed')",
        params![id, key],
        |r| r.get(0),
    )?)
}

pub(super) fn watch(node: &Arc<Node>) {
    let node = Arc::downgrade(node);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let Some(node) = node.upgrade() else { return };
            if node.draining.load(Ordering::Acquire) {
                return;
            }
            let pending = ready(&node.db.lock().unwrap(), epoch());
            let Ok(items) = pending else { continue };
            for (id, key) in items {
                let _guard = if let Some(app) = &node.service {
                    let Ok(guard) = app.launches.try_read() else {
                        continue;
                    };
                    if app.draining.load(Ordering::Acquire) {
                        continue;
                    }
                    Some(guard)
                } else {
                    None
                };
                if node.handle(request(&id, &key)).await.is_err() {
                    log_event("Desktop quota resume deferred")
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn desktop_limit_follows_exact_session_and_one_request_across_restarts() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("test.sqlite");
        let open =
            || Node::open(Connection::open(&path)?, tmp.path().to_owned(), true).map(Arc::new);
        let node = open()?;
        let id = "4".repeat(32);
        let now = epoch();
        let read = json!({"op":"read","id":id});
        let set = |enabled: bool| json!({"op":"autoresume","id":id,"enabled":enabled});
        {
            let db = node.db.lock().unwrap();
            db.execute("INSERT INTO sessions(id,sid,cwd,name,agent,state,updated) VALUES(?,'a',?,'Synthetic','claude','Failed',?)",
                params![id,tmp.path().to_str(),now-5])?;
            assert!(!arm(&db, &id, (now + 30) as u64, now)?);
        }
        assert_eq!(
            node.handle(read.clone()).await?["autoresume"]["enabled"],
            false
        );
        assert_eq!(node.handle(set(true)).await?["autoresume"]["enabled"], true);
        let scheduled = || -> Result<Value> {
            let db = node.db.lock().unwrap();
            assert!(!arm(&db, &id, now as u64, now)?);
            assert!(arm(&db, &id, (now - 1) as u64, now - 10)?);
            let pairs = ready(&db, now)?;
            assert_eq!(pairs.len(), 1);
            Ok(request(&id, &pairs[0].1))
        };
        let stale = scheduled()?;
        assert_eq!(
            node.handle(set(false)).await?["autoresume"]["enabled"],
            false
        );
        assert_eq!(node.handle(stale).await?["status"], "cancelled");
        node.handle(set(true)).await?;
        let due = scheduled()?;
        drop(node);
        let node = open()?;
        assert_eq!(
            node.handle(read.clone()).await?["autoresume"]["due"],
            now - 1
        );
        assert_eq!(node.handle(due.clone()).await?["status"], "accepted");
        assert_eq!(node.handle(due).await?["status"], "duplicate");
        tokio::time::timeout(Duration::from_secs(3), async {
            while !node.turns.lock().unwrap().is_empty() {
                tokio::task::yield_now().await
            }
        })
        .await?;
        let result = node.handle(read).await?;
        assert!(result["autoresume"]["due"].is_null());
        assert_eq!(result["autoresume"]["enabled"], true);
        assert_eq!(result["answer"], format!("claude {}", quota::CONTINUE));
        assert!(ready(&node.db.lock().unwrap(), now + 1)?.is_empty());
        Ok(())
    }
    #[test]
    fn linked_confirmation_respects_the_exact_failure_and_concurrent_opt_out() -> Result<()> {
        let (dir, store) = crate::tests::fixture();
        let sid = "11111111-1111-4111-8111-111111111111";
        store.bind_agent("claude", "100", dir.path(), Some(sid), ("read", true), None)?;
        let db = store.db()?;
        db.execute(
            "INSERT OR REPLACE INTO activity VALUES('100','Failed',100)",
            [],
        )?;
        let failed = Failed {
            id: "100".into(),
            sid: sid.into(),
            cwd: String::new(),
            at: 100,
        };
        assert_eq!(enable_linked(&db, "wrong-owner", &failed, 300, true)?, 0);
        assert_eq!(enable_linked(&db, &store.owner, &failed, 300, false)?, 0);
        assert_eq!(enable_linked(&db, &store.owner, &failed, 300, true)?, 1);
        assert_eq!(enable_linked(&db, &store.owner, &failed, 300, true)?, 1);
        assert!(quota::setting(&store, "100", None)?.contains("Waiting until"));
        quota::setting(&store, "100", Some(false))?;
        assert_eq!(enable_linked(&db, &store.owner, &failed, 300, false)?, 0);
        db.execute("UPDATE activity SET updated=101 WHERE tid='100'", [])?;
        assert_eq!(enable_linked(&db, &store.owner, &failed, 300, true)?, 0);
        Ok(())
    }

    #[test]
    fn independent_runner_records_only_rejected_windows_for_opted_in_leads() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let node = Node::open(Connection::open_in_memory()?, tmp.path().into(), false)?;
        let db = node.db.lock().unwrap();
        let reset = epoch() + 3600;
        for (id, agent, enabled, state, due) in [
            ("a", "claude", true, "Failed", Some(reset as u64)),
            ("b", "codex", true, "Failed", Some(reset as u64)),
            ("c", "claude", false, "Failed", Some(reset as u64)),
            ("d", "claude", true, "Stopped", Some(reset as u64)),
            ("e", "claude", true, "Failed", None),
            ("f", "claude", true, "Failed", Some((reset + 20_000) as u64)),
        ] {
            db.execute(
                "INSERT INTO sessions(id,agent,sid,state) VALUES(?1,?2,?1,'Running')",
                [id, agent],
            )?;
            db.execute(
                "INSERT INTO mesh_runs(id, public, run) VALUES(?1,?1,?1)",
                [id],
            )?;
            if enabled {
                db.execute("INSERT INTO mesh_quota(id) VALUES(?)", [id])?;
            }
            durable::finish_limit(&db, id, state, None, due)?;
        }
        assert!(ready(&db, reset - 1)?.is_empty());
        let mut ids: Vec<_> = ready(&db, reset)?.into_iter().map(|(id, _)| id).collect();
        ids.sort();
        assert_eq!(ids, ["a", "b"]);
        assert!(!due_now(&db, "a", "wrong-key")?);
        Ok(())
    }

    #[test]
    fn only_the_latest_matching_provider_error_can_arm() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("test.jsonl");
        let event = json!({"type":"assistant","sessionId":"a","isSidechain":false,"timestamp":"2027-01-01T05:00:00Z",
            "error":"rate_limit","isApiErrorMessage":true,"message":{"content":[{"type":"text","text":"5-hour limit · resets soon"}]}});
        let at = nightwire_transcript::discovery::timestamp_ms(&event["timestamp"]).unwrap() / 1000;
        fs::write(&file, event.to_string())?;
        assert!(confirmed_error(&file, "a", at, at + 100)?);
        assert!(!confirmed_error(&file, "b", at, at + 100)?);
        assert!(!confirmed_error(&file, "a", at + 600, at + 900)?);
        assert!(!confirmed_error(&file, "a", at, at + 20_000)?);
        let mut notice = json!({"type":"user","sessionId":"a","isSidechain":false,
            "queueTranscriptOnly":true,"promptSource":"system","message":{"content":"<task-notification>"}});
        fs::write(&file, format!("{event}\n{notice}\n"))?;
        assert!(confirmed_error(&file, "a", at, at + 100)?);
        notice["queueTranscriptOnly"] = false.into();
        fs::write(&file, format!("{event}\n{notice}\n"))?;
        assert!(!confirmed_error(&file, "a", at, at + 100)?);
        for (key, value) in [
            ("error", json!("other")),
            ("isApiErrorMessage", json!(false)),
            ("type", json!("user")),
            (
                "message",
                json!({"content":[{"type":"text","text":"weekly limit reached"}]}),
            ),
        ] {
            let mut newer = event.clone();
            newer[key] = value;
            fs::write(&file, format!("{event}\n{newer}\n"))?;
            assert!(!confirmed_error(&file, "a", at, at + 100)?)
        }
        Ok(())
    }

    #[test]
    fn enabling_after_interruption_is_idempotent_and_manual_sends_and_clear_disarm() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let host = Node::open(Connection::open_in_memory()?, temp.path().to_owned(), false)?;
        let db = host.db.lock().unwrap();
        let mut r = Failed {
            id: "only".into(),
            sid: "sid".into(),
            cwd: "here".into(),
            at: 100,
        };
        db.execute("INSERT INTO sessions(id,sid,agent,state,updated) VALUES('only','sid','claude','Failed',100)",[])?;
        assert!(!arm(&db, "only", 200, 100)?);
        assert_eq!(
            db.query_row("SELECT reset FROM mesh_limit_failure", [], |r| r
                .get::<_, i64>(0))?,
            200
        );
        assert_eq!(enable_failed(&db, &r, 200)?, 1);
        assert!(ready(&db, 199)?.is_empty());
        let once = ready(&db, 200)?;
        assert_eq!(once.len(), 1);
        assert_eq!(enable_failed(&db, &r, 200)?, 1);
        assert_eq!(ready(&db, 200)?, once);
        db.execute("UPDATE sessions SET state='Running'", [])?;
        assert_eq!(
            db.query_row("SELECT count(*) FROM mesh_limit_failure", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
        db.execute("UPDATE sessions SET state='Failed'", [])?;
        assert!(ready(&db, 200)?.is_empty());
        r.at = 101;
        assert_eq!(enable_failed(&db, &r, 200)?, 0);
        r.at = 100;
        assert_eq!(enable_failed(&db, &r, 200)?, 1);
        db.execute("UPDATE sessions SET sid=NULL", [])?;
        assert!(ready(&db, 200)?.is_empty());
        assert_eq!(enable_failed(&db, &r, 200)?, 0);
        Ok(())
    }
}
