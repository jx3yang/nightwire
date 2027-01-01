//! /clear severs the provider continuation, never the chat. The journal is
//! also the retry receipt and the cursor for older, read-only transcripts.
use super::*;
use nightwire_transcript::Lead;

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS context_clears(
    seq INTEGER PRIMARY KEY, request TEXT UNIQUE NOT NULL, chat TEXT NOT NULL,
    agent TEXT NOT NULL, previous TEXT, cwd TEXT NOT NULL,
    stamp INTEGER NOT NULL DEFAULT (unixepoch()), fresh INTEGER NOT NULL DEFAULT 1,
    last_turn INTEGER);
CREATE INDEX IF NOT EXISTS context_by_chat ON context_clears(chat,seq);";

pub(super) fn fresh(db: &Connection, chat: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM context_clears WHERE chat=? AND fresh=1)",
        [chat],
        |r| r.get(0),
    )?)
}
fn duplicate(db: &Connection, chat: &str, key: &str) -> Result<bool> {
    let found: Option<String> = db
        .query_row(
            "SELECT chat FROM context_clears WHERE request=?",
            [key],
            |r| r.get(0),
        )
        .optional()?;
    ensure!(found.as_deref().is_none_or(|id| id == chat));
    Ok(found.is_some())
}
fn mark(
    tx: &Connection,
    chat: &str,
    key: &str,
    agent: &str,
    sid: Option<&str>,
    cwd: &str,
) -> Result<()> {
    // Two clients can clear the same idle chat before either starts a new turn.
    // Save the second receipt without hiding the original scrollback cursor.
    if sid.is_none() && fresh(tx, chat)? {
        tx.execute(
            "INSERT INTO context_clears(request,chat,agent,cwd,fresh) VALUES(?,?,?,?,0)",
            params![key, chat, agent, cwd],
        )?;
        return Ok(());
    }
    tx.execute(
        "UPDATE context_clears SET fresh=0 WHERE chat=? AND fresh=1",
        [chat],
    )?;
    tx.execute(
        "INSERT INTO context_clears(request,chat,agent,previous,cwd) VALUES(?,?,?,?,?)",
        params![key, chat, agent, sid, cwd],
    )?;
    Ok(())
}

/// The same operation serves the Discord slash command and paired clients.
pub(crate) async fn linked(app: &App, tid: &str, key: &str) -> Result<&'static str> {
    let s = &app.store;
    ensure!(tid != s.parent);
    let _thread = app.recovery.lock(tid).await;
    let live = app.live.lock().unwrap();
    ensure!(!app.draining.load(Ordering::Acquire) && !app.runners.frozen.load(Ordering::Acquire));
    // Same lock order as live input. Do not call through to the node database
    // while holding a write transaction on the Discord store.
    let running = live.contains_key(tid) || app.runners.sessions.inherited(tid);
    let mut db = s.db()?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let (agent, sid, cwd): (String, Option<String>, String) = tx.query_row(
        "SELECT agent,session,cwd FROM threads t JOIN discord_cursor c ON t.id=c.tid
         WHERE t.id=? AND t.owner=? AND c.guild=? AND c.channel=?",
        params![tid, s.owner, s.guild, s.parent],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if duplicate(&tx, tid, key)? {
        return Ok("duplicate");
    }
    let queued = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM native_queue WHERE tid=?1 UNION ALL SELECT 1 FROM backlog WHERE tid=?1)",
        [tid],
        |r| r.get::<_, bool>(0),
    )?;
    if running || queued || sid.as_ref().is_some_and(|id| app.session_busy(&agent, id)) {
        return Ok("busy");
    }
    mark(&tx, tid, key, &agent, sid.as_deref(), &cwd)?;
    tx.execute("UPDATE threads SET session=NULL WHERE id=?", [tid])?;
    // Peer and quota continuations also refer to the previous conversation.
    // Keep the recurring schedule, uploads, saved answers, cursors and preferences.
    for table in ["peers", "transcript_cursor", "quota_resume"] {
        tx.execute(&format!("DELETE FROM {table} WHERE tid=?"), [tid])?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO activity VALUES(?,'Idle',unixepoch())",
        [tid],
    )?;
    tx.commit()?;
    app.runners.sessions.notify(tid, "cleared");
    Ok("cleared")
}

pub(super) async fn handle(host: &Arc<Node>, v: &Value) -> Result<Value> {
    let id = field(v, "id")?;
    let key = field(v, "request_id")?;
    ensure!(key.len() == 32 && key.bytes().all(|c| c.is_ascii_hexdigit()));
    let status = if let Some(tid) = id.strip_prefix("linked:") {
        let link = host.linked.as_ref().context("No linked chats")?;
        dispatch::check(link, tid).await?;
        if let Some(app) = &host.service {
            linked(app, tid, key).await?
        } else {
            "service required"
        }
    } else {
        ensure!(!id.starts_with("child:") && !id.starts_with("new:"));
        let host = host.clone();
        let (id, key) = (id.to_owned(), key.to_owned());
        tokio::task::spawn_blocking(move || local(&host, &id, &key)).await??
    };
    Ok(json!({"status":status,"id":id}))
}

fn local(host: &Node, id: &str, key: &str) -> Result<&'static str> {
    let outside = if id.starts_with(PREFIX) {
        Some(host.inventory.resume(id)?)
    } else {
        None
    };
    let mut db = host.db.lock().unwrap();
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure!(!host.draining.load(Ordering::Acquire));
    if duplicate(&tx, id, key)? {
        return Ok("duplicate");
    }
    if durable::active(&tx, id)? || host.turns.lock().unwrap().contains_key(id) {
        return Ok("busy");
    }
    if let Some((l, name)) = &outside {
        tx.execute("INSERT OR IGNORE INTO sessions(id,agent,cwd,sid,name,state,prompt,answer,updated) VALUES(?,?,?,?,?,'Saved','','',unixepoch())",
            params![id,l.agent,l.cwd.to_str(),l.sid,name])?;
    }
    let cwd = outside
        .as_ref()
        .map_or(&host.cwd, |(lead, _)| &lead.cwd)
        .to_str()
        .context("Missing cwd")?;
    let (agent, sid): (String, Option<String>) = tx.query_row(
        "SELECT agent,sid FROM sessions WHERE id=? AND cwd=? AND id NOT LIKE 'linked:%'",
        params![id, cwd],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if sid.as_ref().is_some_and(|s| history::occupied(&agent, s)) {
        return Ok("busy");
    }
    mark(&tx, id, key, &agent, sid.as_deref(), cwd)?;
    // The desktop keeps its own copy of submitted turns. Retain an exact
    // boundary for providers whose original transcript may be unavailable.
    tx.execute("UPDATE context_clears SET last_turn=(SELECT coalesce(max(seq),0) FROM desktop_history WHERE id=?) WHERE request=? AND fresh=1",params![id,key])?;
    tx.execute(
        "UPDATE sessions SET sid=NULL,state='Idle',updated=unixepoch() WHERE id=?",
        [id],
    )?;
    tx.execute("DELETE FROM desktop_followups WHERE id=?", [id])?;
    tx.execute(
        "INSERT INTO mesh_events(session,kind) VALUES(?,'cleared')",
        [id],
    )?;
    tx.commit()?;
    Ok("cleared")
}

pub(super) fn managed(db: &Connection, id: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM context_clears WHERE chat=?)",
        [id],
        |r| r.get(0),
    )?)
}
pub(super) fn external(db: &Connection, id: &str, lead: &mut Lead) -> Result<()> {
    if managed(db, id)? {
        lead.sid = db.query_row(
            "SELECT sid FROM sessions WHERE id=? AND agent=? AND cwd=?",
            params![id, lead.agent, lead.cwd.to_str()],
            |r| r.get(0),
        )?;
    }
    Ok(())
}

fn has_journal(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='context_clears')",
        [],
        |r| r.get(0),
    )?)
}

pub(super) fn continuations(
    store: Option<&Store>,
    node: &Node,
) -> Result<nightwire_transcript::discovery::Continuations> {
    let mut saved = nightwire_transcript::discovery::Continuations::default();
    if let Some(s) = store {
        let db = Connection::open_with_flags(&s.file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        if has_journal(&db)? {
            let mut q = db.prepare("SELECT h.agent,h.previous FROM context_clears h JOIN threads t ON h.chat=t.id AND h.cwd=t.cwd JOIN discord_cursor c ON c.tid=t.id WHERE t.owner=? AND c.guild=? AND c.channel=? AND h.previous IS NOT NULL")?;
            for row in q.query_map(params![s.owner, s.guild, s.parent], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })? {
                saved.archived.insert(row?);
            }
        }
    }
    let db = node.db.lock().unwrap();
    let mut q = db.prepare("SELECT s.id,s.agent,s.sid,h.previous FROM context_clears h JOIN sessions s ON h.chat=s.id AND h.cwd=s.cwd WHERE (s.cwd=? OR s.id LIKE 'external-%') AND s.id NOT LIKE 'linked:%'")?;
    let mut rows = q.query([node.cwd.to_str()])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        if let Some(previous) = row.get::<_, Option<String>>(3)? {
            saved.archived.insert((row.get(1)?, previous));
        }
        if id.starts_with(PREFIX) {
            saved.external.insert(id, row.get(2)?);
        }
    }
    Ok(saved)
}

struct Past {
    seq: i64,
    agent: String,
    previous: Option<String>,
    cwd: PathBuf,
    stamp: i64,
    fresh: bool,
    last_turn: Option<i64>,
}

// A cursor contains only an index and the provider's normal page cursor.
// Resolve the actual session on the host, scoped to the authorized chat.
fn previous(
    store: Option<&Store>,
    node: Option<&Node>,
    id: &str,
    before: i64,
) -> Result<Option<Past>> {
    let lookup = |db: &Connection, cwd: &std::path::Path| -> Result<Option<Past>> {
        Ok(db.query_row(
            "SELECT seq,agent,previous,cwd,stamp,fresh,last_turn FROM context_clears
             WHERE chat=? AND cwd=? AND seq<? AND (previous IS NOT NULL OR fresh=1 OR last_turn IS NOT NULL)
             ORDER BY seq DESC LIMIT 1",
            params![id,cwd.to_str(),before],
            |r| Ok(Past {
                seq:r.get(0)?,agent:r.get(1)?,previous:r.get(2)?,
                cwd:PathBuf::from(r.get::<_,String>(3)?),stamp:r.get(4)?,fresh:r.get(5)?,
                last_turn:r.get(6)?,
            })
        ).optional()?)
    };
    if let Some(s) = store {
        let db = Connection::open_with_flags(&s.file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let cwd: String = db.query_row(
            "SELECT t.cwd FROM threads t JOIN discord_cursor c ON c.tid=t.id
            WHERE t.id=? AND t.owner=? AND c.guild=? AND c.channel=?",
            params![id, s.owner, s.guild, s.parent],
            |r| r.get(0),
        )?;
        // A standalone desktop can still be paired with a pre-clear Discord service.
        if !has_journal(&db)? {
            return Ok(None);
        }
        return lookup(&db, std::path::Path::new(&cwd));
    }
    let host = node.context("Host missing")?;
    let cwd = if id.starts_with(PREFIX) {
        host.inventory
            .lookup(id)
            .context("External session missing")?
            .cwd
    } else {
        host.cwd.clone()
    };
    lookup(&host.db.lock().unwrap(), &cwd)
}

fn archived<'a>(
    store: Option<&Store>,
    node: Option<&Node>,
    id: &str,
    cursor: &'a str,
) -> Result<(Past, &'a str)> {
    let (seq, inner) = cursor
        .strip_prefix("past:")
        .and_then(|s| s.split_once(':'))
        .context("Bad history cursor")?;
    let seq = seq.parse::<i64>()?;
    let entry = previous(store, node, id, seq.saturating_add(1))?
        .filter(|p| p.seq == seq)
        .context("Unknown history")?;
    Ok((entry, inner))
}

impl Past {
    fn lead(&self, tid: &str) -> Result<Lead> {
        Ok(Lead {
            tid: tid.to_owned(),
            agent: self.agent.clone(),
            sid: self.previous.clone().context("Empty context")?,
            cwd: self.cwd.clone(),
        })
    }
}

fn saved_page(
    node: &Node,
    id: &str,
    entry: &Past,
    older: bool,
    cursor: Option<&str>,
) -> Result<Value> {
    let boundary = entry.last_turn.context("No desktop receipt")?;
    let (first, last) = if older {
        let start = previous(None, Some(node), id, entry.seq)?
            .and_then(|p| p.last_turn)
            .unwrap_or_default();
        (start, boundary)
    } else {
        (boundary, i64::MAX)
    };
    let cwd = entry.cwd.to_str().context("Missing workspace")?;
    let mut page = dispatch::history_page(&node.db.lock().unwrap(), id, cwd, cursor, first, last)?;
    if let Some(next) = page["before"].as_str() {
        page["before"] = format!("saved:{next}").into();
    }
    Ok(page)
}

pub(super) fn picture<'a>(
    store: Option<&Store>,
    node: Option<&Node>,
    root: &str,
    mid: &'a str,
) -> Result<(Lead, &'a str)> {
    let (entry, inner) = if let Some(id) = root.strip_prefix("local-") {
        archived(None, node, id, mid)?
    } else {
        archived(store, None, root, mid)?
    };
    Ok((entry.lead(root)?, inner))
}

pub(super) fn page(
    store: Option<&Store>,
    node: Option<&Node>,
    id: &str,
    before: Option<&str>,
    timeline: bool,
    current: impl FnOnce() -> Result<Value>,
) -> Result<Value> {
    let (mut page, limit) = if let Some(cursor) = before.filter(|v| v.starts_with("past:")) {
        let (entry, inner) = archived(store, node, id, cursor)?;
        let seq = entry.seq;
        let mut page = if let Some(offset) = inner.strip_prefix("saved:") {
            saved_page(
                node.context("Missing desktop")?,
                id,
                &entry,
                true,
                Some(offset),
            )?
        } else {
            let tid = if store.is_some() {
                id.to_owned()
            } else {
                format!("local-{id}")
            };
            let result = entry.lead(&tid).and_then(|lead| {
                nightwire_transcript::lead_page(
                    lead,
                    (!inner.is_empty()).then_some(inner),
                    timeline,
                )
            });
            match (result, node) {
                (Ok(page), _) => page,
                (Err(_), Some(n)) if inner.is_empty() => saved_page(n, id, &entry, true, None)?,
                (Err(error), _) => return Err(error),
            }
        };
        if let Some(next) = page["before"].as_str() {
            page["before"] = format!("past:{seq}:{next}").into();
        }
        for row in page["messages"].as_array_mut().into_iter().flatten() {
            if let Some(message) = row.as_object_mut() {
                message.remove("questions");
            }
            if let Some(mid) = row["mid"].as_str() {
                row["mid"] = format!("past:{seq}:{mid}").into();
            }
        }
        page.as_object_mut().unwrap().remove("context");
        (page, seq)
    } else {
        let result = if let Some(cursor) = before.and_then(|s| s.strip_prefix("saved:")) {
            let entry = previous(store, node, id, i64::MAX)?.context("No clear boundary")?;
            saved_page(
                node.context("Missing desktop")?,
                id,
                &entry,
                false,
                Some(cursor),
            )
        } else {
            current()
        };
        if result.as_ref().is_ok_and(|p| p["before"].is_string()) {
            return result;
        }
        (result.unwrap_or(Value::Null), i64::MAX)
    };
    if page["before"].is_null()
        && let Some(entry) = previous(store, node, id, limit)?
    {
        if page.is_null() && before.is_none() {
            if let Some(node) = node {
                page = saved_page(node, id, &entry, false, None)?;
                if page["before"].is_string() {
                    return Ok(page);
                }
            } else if entry.fresh {
                page = json!({"source":"provider","state":"Idle","cwd":entry.cwd,"messages":[]});
            }
            if entry.fresh && page["owned"] != true {
                page["context"] = json!({"agent":entry.agent,"cleared":true,"used":0,"percent":0.});
            }
        }
        if let Some(rows) = page["messages"].as_array_mut() {
            rows.insert(0,json!({"mid":format!("clear:{}",entry.seq),"kind":"clear","text":"Context cleared","unix":entry.stamp}));
            if entry.previous.is_some() || entry.last_turn.is_some_and(|n| n > 0) {
                page["before"] = format!("past:{}:", entry.seq).into();
            }
        }
    }
    ensure!(page.is_object(), "Transcript unavailable");
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn clear_keeps_the_chat_settings_and_history_and_next_send_has_no_provider_id()
    -> Result<()> {
        for agent in ["codex", "koji"] {
            let tmp = tempfile::tempdir()?;
            let node = Arc::new(Node::open(
                Connection::open_in_memory()?,
                tmp.path().into(),
                false,
            )?);
            let id = "a".repeat(32);
            {
                let db = node.db.lock().unwrap();
                db.execute("INSERT INTO sessions VALUES(?,?,?,'old','My chat','old prompt','previous answer','Done',1)",params![id,agent,tmp.path().to_str()])?;
                db.execute("INSERT INTO preferences VALUES(?,'local','high')", [&id])?;
                db.execute("INSERT INTO desktop_history(id,prompt,answer) VALUES(?,'old prompt','previous answer')",[&id])?;
            }
            let cmd = json!({"op":"clear","id":id,"request_id":"b".repeat(32)});
            assert_eq!(node.handle(cmd.clone()).await?["status"], "cleared");
            assert!(node.turns.lock().unwrap().is_empty());
            let page = node
                .handle(json!({"op":"read","id":id,"timeline":true}))
                .await?;
            assert_eq!(page["context"]["cleared"], true);
            assert_eq!(page["messages"][0]["kind"], "clear");
            assert_eq!(page["before"], "past:1:");
            assert_eq!(page["context"]["percent"], 0.);
            assert!(!page.to_string().contains("old prompt"));
            let older = node
                .handle(json!({"op":"read","id":id,"timeline":true,"before":page["before"]}))
                .await?;
            assert_eq!(older["messages"][0]["text"], "old prompt");
            assert_eq!(older["messages"][1]["text"], "previous answer");
            assert!(older.get("context").is_none());
            assert!(older["before"].is_null());
            assert!(archived(None, Some(&node), "another", "past:1:").is_err());
            {
                let db = node.db.lock().unwrap();
                assert!(fresh(&db, &id)?);
                assert!(db.query_row("SELECT sid IS NULL AND name='My chat' AND model='local' AND effort='high' FROM sessions JOIN preferences USING(id) WHERE id=?",[&id],|r|r.get::<_,bool>(0))?);
                assert_eq!(
                    db.query_row(
                        "SELECT answer FROM desktop_history WHERE id=?",
                        [&id],
                        |r| r.get::<_, String>(0)
                    )?,
                    "previous answer"
                );
            }
            let mut send =
                json!({"op":"send","id":id,"request_id":"c".repeat(32),"prompt":"new prompt"});
            send["model"] = "default".into();
            send["effort"] = "default".into();
            assert_eq!(node.handle(send).await?["status"], "accepted");
            tokio::time::timeout(Duration::from_secs(5), async {
                while !node.turns.lock().unwrap().is_empty() {
                    tokio::task::yield_now().await;
                }
            })
            .await?;
            assert_eq!(node.handle(cmd).await?["status"], "duplicate");
            let latest = node
                .handle(json!({"op":"read","id":id,"timeline":true}))
                .await?;
            assert_eq!(latest["messages"][0]["kind"], "clear");
            assert_eq!(latest["messages"][1]["text"], "new prompt");
            assert!(!latest.to_string().contains("old prompt"));
            assert_eq!(latest["before"], "past:1:");
            let db = node.db.lock().unwrap();
            assert!(!fresh(&db, &id)?);
            assert_eq!(
                db.query_row("SELECT sid FROM sessions WHERE id=?", [&id], |r| r
                    .get::<_, String>(0))?,
                "fake-session"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn cannot_clear_a_durable_turn_a_child_or_wrong_workspace() -> Result<()> {
        let t = tempfile::tempdir()?;
        let mut host = Node::open(Connection::open_in_memory()?, t.path().into(), false)?;
        let pool = t.path().join("runtime/runners");
        fs::create_dir_all(&pool)?;
        host.runtime = Some(durable::Runtime::service(pool, t.path().join("boot")));
        let node = Arc::new(host);
        let result = node
            .handle(
                json!({"op":"send","id":"new:codex","request_id":"1".repeat(32),"prompt":"start"}),
            )
            .await?;
        let mut clear = json!({"op":"clear","id":result["id"],"request_id":"2".repeat(32)});
        assert_eq!(node.handle(clear.clone()).await?["status"], "busy");
        assert!(durable::active(
            &node.db.lock().unwrap(),
            field(&result, "id")?
        )?);
        for invalid in ["new:codex", "child:local-x:y", "missing"] {
            clear["id"] = invalid.into();
            assert!(node.handle(clear.clone()).await.is_err());
        }
        let db = node.db.lock().unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM context_clears", [], |r| r
                .get::<_, u32>(0))?,
            0
        );
        Ok(())
    }
}
