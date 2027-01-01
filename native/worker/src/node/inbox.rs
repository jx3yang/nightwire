//! Host-owned read positions. The client can only acknowledge a revision it
//! rendered. A simultaneous reply increments the revision before the next read.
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

pub(super) fn pending(db: &Connection, id: &str) -> Result<Option<i64>> {
    Ok(db
        .query_row(
            "SELECT version FROM mesh_inbox WHERE id=? AND version>seen",
            [id],
            |r| r.get(0),
        )
        .optional()?)
}

pub(super) fn seen(db: &Connection, v: &Value) -> Result<Value> {
    let id = field(v, "id")?;
    let version = v["version"].as_i64().context("Version required")?;
    db.execute(
        "UPDATE mesh_inbox SET seen=version WHERE id=? AND version=? AND seen<version",
        params![id, version],
    )?;
    Ok(json!({"status":"ok","unread":pending(db,id)?.is_some()}))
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
        if let Ok(Some(change)) = source.changes(old, started) {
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
            row["activity_ms"] = activity
                .max(row["activity_ms"].as_i64().unwrap_or_default())
                .into();
            row["unread"] = (version > seen).into();
            row["version"] = version.into();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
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
