//! Host-owned read positions for leads. Subagents contribute activity only.
//! A client can only acknowledge a revision it rendered. A simultaneous reply
//! increments the revision before the next read.
use super::*;
use nightwire_transcript::discovery::Sources;

pub(super) const SCHEMA:&str="
CREATE TABLE IF NOT EXISTS mesh_addresses(id TEXT PRIMARY KEY,public TEXT NOT NULL);
INSERT OR IGNORE INTO mesh_addresses SELECT id,public FROM mesh_runs;
CREATE TABLE IF NOT EXISTS mesh_inbox(
 id TEXT PRIMARY KEY, activity INTEGER DEFAULT 0, version INTEGER DEFAULT 0,
 seen INTEGER DEFAULT 0, local_ms INTEGER DEFAULT 0);
CREATE TABLE IF NOT EXISTS mesh_log_offsets(id TEXT PRIMARY KEY,pos INTEGER,modified INTEGER);
CREATE TABLE IF NOT EXISTS mesh_epoch(singleton INTEGER PRIMARY KEY,started INTEGER);
INSERT OR IGNORE INTO mesh_epoch VALUES(1,cast(unixepoch('subsec')*1000 as integer));
CREATE TRIGGER IF NOT EXISTS mesh_sent_activity AFTER INSERT ON desktop_history BEGIN
 INSERT INTO mesh_inbox(id,activity,local_ms)
 SELECT public,cast(unixepoch('subsec')*1000 as integer),cast(unixepoch('subsec')*1000 as integer)
 FROM mesh_addresses WHERE id=NEW.id
 ON CONFLICT(id) DO UPDATE SET activity=excluded.activity,local_ms=excluded.local_ms;
END;
CREATE TRIGGER IF NOT EXISTS mesh_reply_activity AFTER UPDATE OF answer ON sessions
 WHEN NEW.answer!='' AND (OLD.answer IS NOT NEW.answer OR NEW.state='Done' AND OLD.state='Running') BEGIN
 INSERT INTO mesh_inbox(id,activity,local_ms,version)
 SELECT public,cast(unixepoch('subsec')*1000 as integer),cast(unixepoch('subsec')*1000 as integer),1
 FROM mesh_addresses WHERE id=NEW.id
 ON CONFLICT(id) DO UPDATE SET activity=excluded.activity,local_ms=excluded.local_ms,version=version+1;
END;
CREATE TRIGGER IF NOT EXISTS mesh_new_message AFTER INSERT ON mesh_inbox WHEN NEW.version>0 BEGIN
 INSERT INTO mesh_events(session,kind) VALUES(NEW.id,'inbox');
END;
CREATE TRIGGER IF NOT EXISTS mesh_changed_message AFTER UPDATE OF version ON mesh_inbox WHEN NEW.version!=OLD.version BEGIN
 INSERT INTO mesh_events(session,kind) VALUES(NEW.id,'inbox');
END;
CREATE TRIGGER IF NOT EXISTS mesh_seen_message AFTER UPDATE OF seen ON mesh_inbox WHEN NEW.seen!=OLD.seen BEGIN
 INSERT INTO mesh_events(session,kind) VALUES(NEW.id,'seen');
END;";

fn tracks_reads(node: &Node, id: &str) -> bool {
    if id.starts_with(PREFIX) {
        return node.inventory.is_external_lead(id);
    }
    !id.starts_with("child:") && !id.starts_with("new:")
}

pub(super) fn pending(node: &Node, id: &str) -> Result<Option<i64>> {
    if !tracks_reads(node, id) {
        return Ok(None);
    }
    pending_version(&node.db.lock().unwrap(), id)
}

fn pending_version(db: &Connection, id: &str) -> Result<Option<i64>> {
    Ok(db
        .query_row(
            "SELECT version FROM mesh_inbox WHERE id=? AND version>seen",
            [id],
            |r| r.get(0),
        )
        .optional()?)
}

pub(super) fn seen(node: &Node, v: &Value) -> Result<Value> {
    let id = field(v, "id")?;
    if !tracks_reads(node, id) {
        // Older clients can still have a child receipt from before an update.
        return Ok(json!({"status":"ok"}));
    }
    let version = v["version"].as_i64().context("Version required")?;
    let db = node.db.lock().unwrap();
    db.execute(
        "UPDATE mesh_inbox SET seen=version WHERE id=? AND version=? AND seen<version",
        params![id, version],
    )?;
    Ok(json!({"status":"ok","unread":pending_version(&db,id)?.is_some()}))
}

// Check only bytes appended since the last scan, outside the database lock.
// Provider mirrors of desktop messages must not cause a second notification.
pub(super) fn decorate(node: &Node, rows: &mut [Value], sources: Sources) -> Result<()> {
    let (started, offsets) = {
        let db = node.db.lock().unwrap();
        let started: i64 = db.query_row("SELECT started FROM mesh_epoch", [], |r| r.get(0))?;
        let mut q = db.prepare("SELECT id,pos,modified FROM mesh_log_offsets")?;
        let offsets = q
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    (r.get::<_, u64>(1)?, r.get::<_, i64>(2)?),
                ))
            })?
            .collect::<rusqlite::Result<HashMap<_, _>>>()?;
        (started, offsets)
    };
    let mut updates = Vec::new();
    for (id, source) in sources {
        let old = offsets.get(&id).copied();
        if let Ok(Some(mut change)) = source.changes(old, started) {
            if !tracks_reads(node, &id) {
                change.reply = 0;
            }
            updates.push((id, old, change));
        }
    }
    let mut db = node.db.lock().unwrap();
    if !updates.is_empty() {
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for (id, old, c) in updates {
            // Ignore a stale concurrent list response.
            if tx.execute("INSERT INTO mesh_log_offsets VALUES(?,?,?) ON CONFLICT(id) DO UPDATE SET pos=excluded.pos,modified=excluded.modified WHERE pos=? AND modified=?",
                params![id,c.position,c.modified,old.map(|p|p.0),old.map(|p|p.1)])?==0 {continue}
            if c.activity == 0 {
                continue;
            }
            tx.execute("INSERT INTO mesh_inbox(id,activity,version) VALUES(?1,?2,?3>?4)
                ON CONFLICT(id) DO UPDATE SET activity=max(activity,?2),
                version=version+(?3>max(local_ms,?4) AND NOT EXISTS(SELECT 1 FROM mesh_runs WHERE public=?1))",
                params![id,c.activity,c.reply,started])?;
        }
        tx.commit()?;
    }
    let mut q = db.prepare("SELECT id,activity,version,seen FROM mesh_inbox")?;
    let mut lookup = q
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                (
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ),
            ))
        })?
        .collect::<rusqlite::Result<HashMap<_, _>>>()?;
    for row in rows {
        let id = field(row, "id")?;
        if let Some((activity, version, seen)) = lookup.remove(id) {
            let lead = row["parent"].is_null() && !id.starts_with("child:");
            row["activity_ms"] = activity
                .max(row["activity_ms"].as_i64().unwrap_or_default())
                .into();
            if lead {
                row["unread"] = (version > seen).into();
                row["version"] = version.into();
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direct_and_indirect_children_have_activity_but_no_read_receipts() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let root = home.join(".claude/projects/sample");
        let lead = "10000000-0000-4000-8000-000000000001";
        let nested = "20000000-0000-4000-8000-000000000002";
        let side = root.join(lead).join("subagents");
        fs::create_dir_all(&side)?;
        let intro = |sid, at| {
            json!({"type":"user","sessionId":sid,"cwd":home,"isSidechain":false,
            "timestamp":at,"message":{"role":"user","content":"Start"}})
        };
        let answer = |sid, agent: Option<&str>, at| {
            json!({"type":"assistant","sessionId":sid,
            "agentId":agent,"isSidechain":agent.is_some(),"timestamp":at,
            "message":{"role":"assistant","content":[{"type":"text","text":"Finished"}]}})
        };
        for (sid, at) in [
            (lead, "2026-01-01T00:00:00Z"),
            (nested, "2026-01-01T00:00:02Z"),
        ] {
            fs::write(
                root.join(format!("{sid}.jsonl")),
                format!("{}\n{}\n", intro(sid, at), answer(sid, None, at)),
            )?;
        }
        let call = json!({"type":"assistant","timestamp":"2026-01-01T00:00:01Z","sessionId":lead,"agentId":"aabbcc","isSidechain":true,
            "message":{"content":[{"type":"tool_use","name":"Bash","id":"test","input":{"command":"python spawnterm.py claude"}}]}});
        let result = json!({"type":"user","timestamp":"2026-01-01T00:00:03Z","sessionId":lead,"agentId":"aabbcc","isSidechain":true,
            "message":{"content":[{"type":"tool_result","tool_use_id":"test","content":format!("created claude:{nested} in {}",home.display())}]}});
        fs::write(
            side.join("agent-aabbcc.jsonl"),
            format!(
                "{call}\n{result}\n{}\n",
                answer(lead, Some("aabbcc"), "2026-01-01T00:00:04Z")
            ),
        )?;

        let mut node = Node::open(Connection::open_in_memory()?, home.into(), false)?;
        node.inventory = Inventory::for_profile(home.into());
        node.db
            .lock()
            .unwrap()
            .execute("UPDATE mesh_epoch SET started=1", [])?;
        let list = node.list(vec![], Value::Null)?;
        let rows = list["sessions"].as_array().unwrap();
        let parent = rows
            .iter()
            .find(|r| r["external"] == true && r["parent"].is_null())
            .unwrap();
        assert_eq!(parent["unread"], true);
        let id = field(parent, "id")?;
        assert_eq!(pending(&node, id)?, Some(1));
        let child = rows.iter().find(|r| r["parent"] == id).unwrap();
        let indirect = rows.iter().find(|r| r["parent"] == child["id"]).unwrap();
        assert!(field(child, "id")?.starts_with("child:"));
        assert!(field(indirect, "id")?.starts_with(PREFIX));
        for row in [child, indirect] {
            let branch = field(row, "id")?;
            assert!(row["activity_ms"].as_i64() > parent["activity_ms"].as_i64());
            assert!(row.get("unread").is_none() && row.get("version").is_none());
            let db = node.db.lock().unwrap();
            assert_eq!(pending_version(&db, branch)?, None);
            // An earlier release left this version in the database.
            db.execute("UPDATE mesh_inbox SET version=7 WHERE id=?", [branch])?;
            drop(db);
            assert_eq!(pending(&node, branch)?, None);
            assert_eq!(
                seen(&node, &json!({"id":branch,"version":7}))?,
                json!({"status":"ok"})
            );
            assert_eq!(pending_version(&node.db.lock().unwrap(), branch)?, Some(7));
        }
        let refreshed = node.list(vec![], Value::Null)?;
        assert!(
            refreshed["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["parent"].is_string())
                .all(|row| row.get("unread").is_none() && row.get("version").is_none())
        );
        assert_eq!(seen(&node, &json!({"id":id,"version":1}))?["unread"], false);
        Ok(())
    }
    #[tokio::test]
    async fn reads_do_not_ack_and_old_clients_cannot_clear_newer_messages() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let open = || {
            Node::open(
                Connection::open(tmp.path().join("test.sqlite"))?,
                tmp.path().into(),
                false,
            )
            .map(Arc::new)
        };
        let node = open()?;
        let id = node
            .handle(
                json!({"op":"send","id":"new:codex","request_id":"d".repeat(32),"prompt":"test"}),
            )
            .await?["id"]
            .clone();
        while !node.turns.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        let read = json!({"op":"read","id":id});
        let first = node.handle(read.clone()).await?;
        assert_eq!(first["unread_version"], 1);
        let peer = open()?;
        assert_eq!(peer.handle(read.clone()).await?["unread_version"], 1);
        node.db.lock().unwrap().execute(
            "UPDATE sessions SET answer='second' WHERE id=?",
            [id.as_str()],
        )?;
        let mut ack = json!({"op":"seen","id":id,"version":1});
        assert_eq!(peer.handle(ack.clone()).await?["unread"], true);
        ack["version"] = 2.into();
        assert_eq!(peer.handle(ack.clone()).await?["unread"], false);
        assert_eq!(peer.handle(ack).await?["unread"], false);
        assert!(node.handle(read.clone()).await?["unread_version"].is_null());
        let events = node.handle(json!({"op":"events","after":0})).await?;
        assert_eq!(
            events["events"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|e| e["kind"] == "seen")
                .count(),
            1
        );
        assert!(open()?.handle(read).await?["unread_version"].is_null());
        Ok(())
    }
}
