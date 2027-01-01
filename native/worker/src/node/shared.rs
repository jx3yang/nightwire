//! The journal contains invalidations only. Re-read through the ordinary
//! authorization and pagination path, including after a lost connection.
use super::*;
use std::collections::HashSet;

pub(super) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS mesh_library(singleton INTEGER PRIMARY KEY CHECK(singleton=1),rev INTEGER NOT NULL,body TEXT NOT NULL);
INSERT OR IGNORE INTO mesh_library VALUES(1,0,'{"folders":{},"members":{},"titles":{},"order":{}}');
CREATE TABLE IF NOT EXISTS mesh_events(seq INTEGER PRIMARY KEY AUTOINCREMENT,session TEXT,kind TEXT NOT NULL);
CREATE TRIGGER IF NOT EXISTS trim_events AFTER INSERT ON mesh_events WHEN NEW.seq%128=0 BEGIN
 DELETE FROM mesh_events WHERE seq<=NEW.seq-4096;
END;
CREATE TRIGGER IF NOT EXISTS library_event AFTER UPDATE ON mesh_library BEGIN
 INSERT INTO mesh_events(kind) VALUES('library');
END;
CREATE TRIGGER IF NOT EXISTS start_event AFTER INSERT ON mesh_runs BEGIN
 INSERT INTO mesh_events(session,kind) VALUES(NEW.public,'started');
END;
CREATE TRIGGER IF NOT EXISTS finish_event AFTER DELETE ON mesh_runs BEGIN
 INSERT INTO mesh_events(session,kind) VALUES(OLD.public,'finished');
END;
CREATE TRIGGER IF NOT EXISTS activity_event AFTER UPDATE ON mesh_runs BEGIN
 INSERT INTO mesh_events(session,kind) VALUES(NEW.public,'activity');
END;
CREATE TRIGGER IF NOT EXISTS message_event AFTER UPDATE OF answer,sid ON sessions BEGIN
 INSERT INTO mesh_events(session,kind) SELECT public,'message' FROM mesh_runs WHERE id=NEW.id;
END;
CREATE TRIGGER IF NOT EXISTS receipt_event AFTER UPDATE ON desktop_followups BEGIN
 INSERT INTO mesh_events(session,kind) SELECT public,'receipt' FROM mesh_runs WHERE id=NEW.id;
END;
"#;

pub(super) fn snapshot(db: &Connection) -> Result<Value> {
    let (rev,body,cursor):(i64,String,i64)=db.query_row(
        "SELECT rev,body,(SELECT coalesce(max(seq),0) FROM mesh_events) FROM mesh_library WHERE singleton=1",[],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    Ok(json!({"revision":rev,"library":serde_json::from_str::<Value>(&body)?,"cursor":cursor}))
}

/// Called inside the first send's transaction. Merge just the new membership
/// into the current library so a stale sidebar cannot overwrite another edit.
pub(super) fn place_new(db: &Connection, id: &str, folder: &str) -> Result<bool> {
    if folder.is_empty() {
        return Ok(true);
    }
    let mut book = snapshot(db)?["library"].take();
    if book["folders"].get(folder).is_none() {
        return Ok(false);
    }
    book["members"][id] = folder.into();
    validate(&book)?;
    db.execute(
        "UPDATE mesh_library SET body=?,rev=rev+1 WHERE singleton=1",
        [book.to_string()],
    )?;
    Ok(true)
}

fn validate(book: &Value) -> Result<()> {
    let valid = |s: &str| !s.trim().is_empty() && !s.chars().any(char::is_control);
    ensure!(
        book.as_object()
            .is_some_and(|m| m.len() == 4 + usize::from(m.contains_key("folder_order")))
    );
    let folders = book["folders"].as_object().context("folders")?;
    let mut names = HashSet::new();
    for (k, v) in folders {
        ensure!(
            valid(k)
                && !k.eq_ignore_ascii_case("Default")
                && names.insert(k.to_ascii_lowercase())
                && v == false
        );
    }
    if let Some(order) = book.get("folder_order") {
        let order = order.as_array().context("folder_order")?;
        let mut listed = HashSet::new();
        ensure!(order.len() == folders.len() + 1);
        for item in order {
            let name = item.as_str().context("folder")?;
            ensure!((name.is_empty() || folders.contains_key(name)) && listed.insert(name));
        }
    }
    let members = book["members"].as_object().context("members")?;
    for (k, v) in members {
        ensure!(valid(k) && v.as_str().is_some_and(|s| folders.contains_key(s)));
    }
    for (k, v) in book["titles"].as_object().context("titles")? {
        ensure!(valid(k) && v.as_str().is_some_and(valid));
    }
    let mut ids = HashSet::new();
    for (folder, rows) in book["order"].as_object().context("order")? {
        ensure!(folder.is_empty() || folders.contains_key(folder));
        for id in rows.as_array().context("rows")? {
            let key = id.as_str().context("key")?;
            ensure!(
                valid(key)
                    && ids.insert(key)
                    && members.get(key).and_then(Value::as_str).unwrap_or_default() == folder
            );
        }
    }
    Ok(())
}

fn changes(db: &Connection, after: i64) -> Result<Value> {
    let tx = db.unchecked_transaction()?;
    let (min, max): (i64, i64) = tx.query_row(
        "SELECT coalesce((SELECT min(seq) FROM mesh_events),0),coalesce((SELECT max(seq) FROM mesh_events),0)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if after < min - 1 || after > max {
        return Ok(json!({"reset":true,"cursor":max,"events":[]}));
    }
    let mut cursor = after;
    let mut events = vec![];
    if after != max {
        let mut statement = tx.prepare(
            "SELECT seq,session,kind FROM mesh_events WHERE seq>? ORDER BY seq LIMIT 128",
        )?;
        let mut rows = statement.query([after])?;
        while let Some(row) = rows.next()? {
            cursor = row.get(0)?;
            events.push(json!({"seq":cursor,"id":row.get::<_,Option<String>>(1)?,"kind":row.get::<_,String>(2)?}));
        }
    }
    Ok(json!({"cursor":cursor,"events":events}))
}

pub(super) async fn handle(node: &Node, v: &Value) -> Result<Value> {
    if v["op"] == "organize" {
        let rev = v["revision"].as_i64().context("revision")?;
        validate(&v["library"])?;
        let db = node.db.lock().unwrap();
        ensure!(!node.draining.load(Ordering::Acquire));
        // Older clients do not know about folder order. Preserve the
        // existing positions of folders that still exist on their edit.
        let mut book = v["library"].clone();
        if book.get("folder_order").is_none()
            && let Some(order) = snapshot(&db)?["library"]["folder_order"].as_array()
        {
            let mut names = order
                .iter()
                .filter_map(Value::as_str)
                .filter(|&s| s.is_empty() || book["folders"].get(s).is_some())
                .collect::<Vec<_>>();
            for name in book["folders"].as_object().unwrap().keys() {
                if !names.contains(&name.as_str()) {
                    names.push(name);
                }
            }
            book["folder_order"] = json!(names);
        }
        let saved = db.execute(
            "UPDATE mesh_library SET body=?,rev=rev+1 WHERE singleton=1 AND rev=?",
            params![book.to_string(), rev],
        )?;
        let mut result = snapshot(&db)?;
        result["status"] = if saved == 1 { "saved" } else { "conflict" }.into();
        return Ok(result);
    }
    let after = v["after"].as_i64().context("cursor")?;
    let deadline =
        Instant::now() + Duration::from_millis(v["wait_ms"].as_u64().unwrap_or(0).min(15000));
    loop {
        let batch = changes(&node.db.lock().unwrap(), after)?;
        if batch["cursor"] != after || batch["reset"] == true || Instant::now() >= deadline {
            return Ok(batch);
        }
        tokio::time::sleep(Duration::from_millis(180)).await;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn new_session_and_folder_are_committed_once_even_after_a_retry() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let n = Arc::new(Node::open(
            Connection::open_in_memory()?,
            tmp.path().into(),
            false,
        )?);
        let body = json!({"op":"organize","revision":0,"library":{"folders":{"Games":false},"titles":{"x":"Renamed"},"members":{"x":"Games"},"order":{"Games":["x"]},"folder_order":["","Games"]}});
        n.handle(body.clone()).await?;
        let mut input = json!({"op":"send","id":"new:codex","prompt":"test","folder":"Deleted","request_id":"a".repeat(32)});
        assert_eq!(
            n.handle(input.clone()).await?["status"],
            "folder unavailable"
        );
        assert_eq!(
            n.db.lock()
                .unwrap()
                .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get::<_, i64>(0))?,
            0
        );
        assert!(n.turns.lock().unwrap().is_empty());
        input["folder"] = "Games".into();
        let result = n.handle(input.clone()).await?;
        assert_eq!(result["status"], "accepted");
        let id = field(&result, "id")?;
        assert_eq!(n.handle(input.clone()).await?["status"], "duplicate");
        let list = n.handle(json!({"op":"list"})).await?;
        assert_eq!(list["session_folders"], 1);
        assert_eq!(list["revision"], 2);
        assert_eq!(list["library"]["members"][id], "Games");
        assert_eq!(list["library"]["order"], body["library"]["order"]);
        assert_eq!(list["library"]["titles"], body["library"]["titles"]);
        assert_eq!(
            list["library"]["folder_order"],
            body["library"]["folder_order"]
        );
        input["id"] = id.into();
        input["request_id"] = "b".repeat(32).into();
        assert!(n.handle(input).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn simultaneous_folder_edits_conflict_and_late_subscribers_resync() -> Result<()> {
        let node = Node::open(Connection::open_in_memory()?, PathBuf::new(), false)?;
        let body = json!({"op":"organize","revision":0,"library":{"folders":{"Games":false},"titles":{"1":"Feature"},"members":{"1":"Games"},"order":{"Games":["1"]}}});
        let a = handle(&node, &body).await?;
        assert_eq!(a["revision"], 1);
        let mut stale = body.clone();
        stale["library"]["titles"]["1"] = "Stale".into();
        let b = handle(&node, &stale).await?;
        assert_eq!(b["status"], "conflict");
        assert_eq!(b["library"], body["library"]);
        stale["library"]["order"]["Games"] = json!(["1", "1"]);
        assert!(handle(&node, &stale).await.is_err());
        let db = node.db.lock().unwrap();
        assert_eq!(changes(&db, 0)?["events"][0]["kind"], "library");
        db.execute_batch(
            "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<4500)
            INSERT INTO mesh_events(kind) SELECT 'activity' FROM n;",
        )?;
        assert_eq!(changes(&db, 0)?["reset"], true);
        assert_eq!(changes(&db, 9999)?["reset"], true);
        assert_eq!(changes(&db, 2000)?["cursor"], 2128);
        assert_eq!(changes(&db, 4501)?["events"], json!([]));
        Ok(())
    }
}
