//! Desktop sessions keep their own receipts and pages in node.sqlite. A linked
//! provider session is resumable only while its original binding still exists.
use super::*;

pub(super) struct Binding {
    pub key: String,
    pub agent: String,
    pub sid: Option<String>,
    pub busy: bool,
    pub state: String,
    pub(super) updated: i64,
}

pub(super) fn bindings(s: &Store) -> Result<HashMap<String, Binding>> {
    let db = Connection::open_with_flags(&s.file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut query = db.prepare(
        "SELECT t.id,t.agent,t.session,coalesce(a.state,'Idle'),coalesce(a.updated,0)
         FROM threads t JOIN discord_cursor c ON c.tid=t.id LEFT JOIN activity a ON a.tid=t.id
         WHERE t.owner=? AND c.guild=? AND c.channel=? AND t.agent IN ('codex','claude','koji')",
    )?;
    Ok(query
        .query_map(params![s.owner, s.guild, s.parent], |r| {
            let tid: String = r.get(0)?;
            let agent: String = r.get(1)?;
            let sid: Option<String> = r.get(2)?;
            let state: String = r.get(3)?;
            let key = format!(
                "linked:{}:{}:{}:{tid}:{agent}:{}",
                s.owner,
                s.guild,
                s.parent,
                sid.as_deref().unwrap_or_default()
            );
            Ok((
                tid,
                Binding {
                    key,
                    agent,
                    sid,
                    busy: matches!(state.as_str(), "Running" | "Queued" | "Working"),
                    state,
                    updated: r.get(4)?,
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub(super) fn binding(s: &Store, tid: &str) -> Result<Binding> {
    bindings(s)?.remove(tid).context("Thread unavailable")
}

pub(super) async fn check(linked: &linked::Linked, id: &str) -> Result<()> {
    ensure!(id != linked.store.parent && !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
    binding(&linked.store, id)?;
    // Paired clients retain local owner, guild and channel binding checks.
    // A Discord event never reaches this path when the adapter is disabled.
    if linked.api.paused() {
        return Ok(());
    }
    linked.api.check(&linked.store, id).await
}

fn role(agent: &str) -> &str {
    match agent {
        "claude" => "Claude",
        "koji" => "Koji",
        "qwen" => "Qwen Code",
        _ => "Codex",
    }
}

pub(super) fn caption(message: &mut Value, text: String) {
    if let Some((caption, files)) = pictures::unpack(&text) {
        message["text"] = caption.into();
        message["pictures"] = files
            .iter()
            .map(|f| json!({"stored":f["nightwire_picture"]}))
            .collect::<Vec<_>>()
            .into();
    } else {
        message["text"] = text.into();
    }
}
fn turn(row: &rusqlite::Row<'_>, agent: &str) -> rusqlite::Result<Vec<Value>> {
    let seq: i64 = row.get(0)?;
    let mut messages = Vec::new();
    for (i, label) in [(1usize, "You"), (2, role(agent))] {
        let text: String = row.get(i)?;
        let time: i64 = row.get(i + 2)?;
        if !text.is_empty() {
            let mut message = json!({"mid":format!("desktop:{seq}:{i}"),"role":label,"unix":time});
            if i == 1 {
                caption(&mut message, text);
            } else {
                message["text"] = text.into();
            }
            messages.push(message);
        }
    }
    Ok(messages)
}

pub(super) fn page(db: &Connection, id: &str, cwd: &str, before: Option<&str>) -> Result<Value> {
    history_page(db, id, cwd, before, 0, i64::MAX)
}

pub(super) fn history_page(
    db: &Connection,
    id: &str,
    cwd: &str,
    before: Option<&str>,
    after_turn: i64,
    last_turn: i64,
) -> Result<Value> {
    let (agent, state): (String, String) = db.query_row(
        "SELECT agent,state FROM sessions WHERE id=? AND cwd=?",
        params![id, cwd],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let cursor = before
        .map(str::parse::<i64>)
        .transpose()?
        .unwrap_or(i64::MAX);
    let mut q = db.prepare(
        "SELECT seq,coalesce(prompt,''),coalesce(answer,''),coalesce(created,0),coalesce(updated,0)
         FROM desktop_history WHERE id=? AND seq<? AND seq>? AND seq<=? ORDER BY seq DESC LIMIT 51",
    )?;
    let mut rows = q.query(params![id, cursor, after_turn, last_turn])?;
    let mut turns = Vec::new();
    let mut last = None;
    let mut bytes = 0;
    let mut next = None;
    while let Some(r) = rows.next()? {
        let pair = turn(r, &agent)?;
        bytes += serde_json::to_vec(&pair)?.len();
        if !turns.is_empty() && (turns.len() == 50 || bytes > 3 * 1024 * 1024) {
            next = last;
            break;
        }
        last = Some(r.get::<_, i64>(0)?.to_string());
        turns.push(pair);
    }
    let messages: Vec<_> = turns.into_iter().rev().flatten().collect();
    let mut reply =
        json!({"messages":messages,"before":next,"state":state,"owned":state=="Running","cwd":cwd});
    // Preserve the single-turn fields for already running older clients.
    if before.is_none() && last_turn == i64::MAX && (after_turn == 0 || !messages.is_empty()) {
        let (prompt, answer): (String, String) = db.query_row(
            "SELECT coalesce(prompt,''),coalesce(answer,'') FROM sessions WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        reply["prompt"] = match pictures::unpack(&prompt) {
            Some(("", _)) => "Image".into(),
            Some((caption, _)) => caption.into(),
            None => prompt.into(),
        };
        reply["answer"] = answer.into();
    }
    Ok(reply)
}

const DISCORD_EPOCH_MS: i64 = 1_420_070_400_000;
fn discord_time(mid: &str) -> Option<i64> {
    Some(((mid.parse::<u64>().ok()? >> 22) as i64 + DISCORD_EPOCH_MS) / 1000)
}

// Usually we just page Discord. If a page contains too many local turns, resume
// both sources at the same second with an extra sequence for timestamp ties.
pub(super) fn cursor(before: Option<&str>) -> Result<(Option<&str>, Option<i64>)> {
    if let Some(raw) = before.and_then(|v| v.strip_prefix("desktop:")) {
        let (seq, mid) = raw.split_once(':').context("Missing page boundary")?;
        ensure!(discord_time(mid).is_some());
        return Ok((Some(mid), Some(seq.parse()?)));
    }
    Ok((before, None))
}

fn time(row: &Value) -> i64 {
    row["unix"]
        .as_i64()
        .or_else(|| row["mid"].as_str().and_then(discord_time))
        .unwrap_or(0)
}

pub(super) fn decorate(db: &Connection, b: &Binding, row: &mut Value) -> Result<()> {
    let mut q=db.prepare_cached("SELECT state,updated,model,effort FROM sessions LEFT JOIN preferences USING(id) WHERE id=?")?;
    let mut local = q.query([&b.key])?;
    row["activity_ms"] = (b.updated * 1000).into();
    row["owned"] = false.into();
    if let Some(r) = local.next()? {
        row["activity_ms"] = (b.updated.max(r.get::<_, i64>(1)?) * 1000).into();
        let state: String = r.get(0)?;
        if state == "Running" || (!b.busy && r.get::<_, i64>(1)? >= b.updated) {
            row["owned"] = (state == "Running").into();
            row["state"] = state.into();
        }
        row["model"] = r.get::<_, Option<String>>(2)?.into();
        row["effort"] = r.get::<_, Option<String>>(3)?.into();
    }
    Ok(())
}

impl Node {
    pub(super) fn overlay(&self, s: &Store, rows: &mut [Value]) -> Result<()> {
        let links = bindings(s)?;
        let db = self.db.lock().unwrap();
        for row in rows {
            if let Some(b) = field(row, "id")?
                .strip_prefix("linked:")
                .and_then(|id| links.get(id))
            {
                decorate(&db, b, row)?;
            }
        }
        Ok(())
    }

    pub(super) fn merge(
        &self,
        s: &Store,
        tid: &str,
        mut page: Value,
        before: Option<&str>,
    ) -> Result<Value> {
        let b = binding(s, tid)?;
        let db = self.db.lock().unwrap();
        if self.service.is_none() {
            decorate(&db, &b, &mut page)?;
        }
        let start = page["before"].as_str().and_then(discord_time).unwrap_or(0);
        let (remote, seq) = cursor(before)?;
        let end = remote
            .and_then(discord_time)
            .unwrap_or(i64::MAX)
            .saturating_add(i64::from(seq.is_some()));
        let mut q=db.prepare("SELECT seq,prompt,answer,created,updated FROM desktop_history WHERE id=? AND updated>=? AND created<? AND seq<? ORDER BY seq DESC LIMIT 51")?;
        let mut rows = q.query(params![b.key, start, end, seq.unwrap_or(i64::MAX)])?;
        let mut local = Vec::new();
        let mut bytes = 0;
        let mut boundary: Option<(i64, i64)> = None;
        while let Some(r) = rows.next()? {
            let pair = turn(r, &b.agent)?;
            bytes += serde_json::to_vec(&pair)?.len();
            if let Some((last, at)) = boundary
                && (local.len() == 50 || bytes > 3 * 1024 * 1024)
            {
                let mid = ((at * 1000 - DISCORD_EPOCH_MS).max(0) as u64) << 22;
                page["before"] = format!("desktop:{last}:{mid}").into();
                if let Some(messages) = page["messages"].as_array_mut() {
                    messages.retain(|m| time(m) >= at);
                }
                break;
            }
            boundary = Some((r.get::<_, i64>(0)?, r.get::<_, i64>(3)?));
            local.push(pair);
        }
        let messages = page["messages"]
            .as_array_mut()
            .context("Missing messages")?;
        // A provider transcript may already have been mirrored by the Discord
        // process. Match each occurrence once so repeated prompts stay distinct.
        let mut seen = vec![false; messages.len()];
        let mut pending = Vec::new();
        for msg in local.into_iter().rev().flatten() {
            let at = time(&msg);
            if at < start || at >= end {
                continue;
            }
            if let Some(i) = messages.iter().enumerate().position(|(i, m)| {
                !seen[i]
                    && m["role"] == msg["role"]
                    && m["text"] == msg["text"]
                    && time(m) >= at - 1
            }) {
                seen[i] = true;
            } else {
                pending.push(msg);
            }
        }
        if !pending.is_empty() {
            messages.extend(pending);
            messages.sort_by_key(time);
        }
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Result<(tempfile::TempDir, Arc<Node>)> {
        let (dir, s) = crate::tests::fixture();
        s.bind_agent(
            "codex",
            "100",
            dir.path(),
            Some("fixture-sid"),
            ("write", true),
            None,
        )?;
        s.bind_agent(
            "claude",
            "200",
            dir.path(),
            Some("other-sid"),
            ("ask", true),
            None,
        )?;
        let (tx, _) = mpsc::unbounded_channel();
        let app = crate::tests::test_app(s, dir.path(), "100", tx);
        let mut node = Node::open(
            Connection::open_in_memory()?,
            dir.path().join("other"),
            false,
        )?;
        node.linked = Some(linked::Linked {
            store: app.store,
            api: app.api,
            bot: "mock".into(),
            names: tokio::sync::Mutex::new((Instant::now(), HashMap::new())),
        });
        Ok((dir, Arc::new(node)))
    }

    fn send() -> Value {
        json!({"op":"send","id":"linked:100","prompt":"review","request_id":"a".repeat(32),"model":"test-model","effort":"high"})
    }

    #[tokio::test]
    async fn live_linked_steering_keeps_the_original_binding_and_never_submits_to_a_second_process()
    -> Result<()> {
        let (_dir, node) = fixture()?;
        let s = &node.linked.as_ref().unwrap().store;
        let original = fs::read(&s.file)?;
        let (input, mut rx) = mpsc::unbounded_channel();
        let b = binding(s, "100")?;
        node.db.lock().unwrap().execute(
            "INSERT INTO sessions(id,state,updated) VALUES(?,'Running',unixepoch())",
            [&b.key],
        )?;
        node.turns.lock().unwrap().insert(
            b.key,
            Turn {
                input,
                steer: Some("active".into()),
                question: None,
                progress: None,
            },
        );
        let mut body = send();
        body["op"] = "steer".into();
        body["steer"] = "active".into();
        let result = node.handle(body.clone()).await?;
        assert_eq!(result["status"], "steering");
        assert!(matches!(rx.try_recv(),Ok(Command::Steer(text,Some(_))) if text=="review"));
        body["request_id"] = "f".repeat(32).into();
        body["id"] = "linked:200".into();
        let response = node.handle(body).await;
        assert!(response.is_err() || response?["status"] == "turn ended");
        assert!(rx.try_recv().is_err());
        assert_eq!(node.turns.lock().unwrap().len(), 1);
        assert_eq!(fs::read(&s.file)?, original);
        Ok(())
    }

    #[tokio::test]
    async fn linked_resume_uses_bound_provider_once_without_service_writes() -> Result<()> {
        let (dir, node) = fixture()?;
        let s = &node.linked.as_ref().unwrap().store;
        let original = fs::read(&s.file)?;
        let (first, second) = tokio::try_join!(node.handle(send()), node.handle(send()))?;
        assert!(matches!(
            (first["status"].as_str(), second["status"].as_str()),
            (Some("accepted"), Some("duplicate")) | (Some("duplicate"), Some("accepted"))
        ));
        assert_eq!(first["id"], "linked:100");
        assert_eq!(second["id"], "linked:100");
        tokio::time::timeout(Duration::from_secs(5), async {
            while !node.turns.lock().unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert_eq!(node.handle(send()).await?["status"], "duplicate");
        let page = node.merge(s, "100", json!({"messages":[]}), None)?;
        assert_eq!(page["messages"].as_array().unwrap().len(), 2);
        assert_eq!(page["messages"][0]["text"], "review");
        assert_eq!(page["messages"][1]["text"], "codex review");
        assert_eq!(page["state"], "Done");
        assert_eq!(page["model"], "test-model");
        assert_eq!(page["owned"], false);
        let mirrored = node.merge(s, "100", page, None)?;
        assert_eq!(mirrored["messages"].as_array().unwrap().len(), 2);
        let db = node.db.lock().unwrap();
        let (sid, cwd): (String, String) =
            db.query_row("SELECT sid,cwd FROM sessions", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        assert_eq!(sid, "fixture-sid");
        assert_eq!(PathBuf::from(cwd), dir.path());
        assert_eq!(fs::read(&s.file)?, original);
        Ok(())
    }

    #[tokio::test]
    async fn busy_or_unauthorized_never_claims_a_prompt_or_stops_discord() -> Result<()> {
        let (_dir, node) = fixture()?;
        let s = &node.linked.as_ref().unwrap().store;
        let db = s.db()?;
        db.execute(
            "INSERT INTO activity VALUES('100','Running',unixepoch())",
            [],
        )?;
        let original = fs::read(&s.file)?;
        assert_eq!(node.handle(send()).await?["status"], "busy");
        let stop = json!({"op":"stop","id":"linked:100","request_id":"b".repeat(32)});
        assert_eq!(node.handle(stop).await?["status"], "idle");
        assert_eq!(fs::read(&s.file)?, original);
        db.execute("DELETE FROM activity", [])?;
        s.enqueue("100", "prior")?;
        assert_eq!(node.handle(send()).await?["status"], "busy");
        assert_eq!(s.take("100")?.as_deref(), Some("prior"));
        let mut ask = send();
        ask["id"] = "linked:200".into();
        assert_eq!(node.handle(ask).await?["status"], "approval required");
        db.execute(
            "UPDATE discord_cursor SET channel='outside' WHERE tid='100'",
            [],
        )?;
        assert!(node.handle(send()).await.is_err());
        assert!(node.turns.lock().unwrap().is_empty());
        let db = node.db.lock().unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM desktop_history", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM sent", [], |r| r.get::<_, i64>(0))?,
            1
        );
        Ok(())
    }

    #[test]
    fn linked_pages_include_desktop_only_history_with_same_second_ties() -> Result<()> {
        let (_dir, node) = fixture()?;
        let s = &node.linked.as_ref().unwrap().store;
        let b = binding(s, "100")?;
        for i in 0..51 {
            node.db.lock().unwrap().execute("INSERT INTO desktop_history(id,prompt,answer,created,updated) VALUES(?,?,'reply',1780000000,1780000000)",params![b.key,i.to_string()])?;
        }
        let current = node.merge(s, "100", json!({"messages":[]}), None)?;
        assert_eq!(current["messages"].as_array().unwrap().len(), 100);
        let older = node.merge(s, "100", json!({"messages":[]}), current["before"].as_str())?;
        assert_eq!(older["messages"].as_array().unwrap().len(), 2);
        assert_eq!(older["messages"][0]["text"], "0");
        assert!(older["before"].is_null());
        Ok(())
    }

    #[test]
    fn standalone_pages_have_stable_boundaries_when_a_new_turn_arrives() -> Result<()> {
        let node = Node::open(Connection::open_in_memory()?, "workspace".into(), false)?;
        let db = node.db.lock().unwrap();
        db.execute("INSERT INTO sessions(id,cwd,agent,prompt,answer,state) VALUES('s','workspace','koji','p','a','Done')",[])?;
        for i in 0..51 {
            db.execute("INSERT INTO desktop_history(id,prompt,answer,created,updated) VALUES('s',?,'reply',1,1)",[i.to_string()])?;
        }
        assert!(page(&db, "s", "other", None).is_err());
        let current = page(&db, "s", "workspace", None)?;
        assert_eq!(current["messages"].as_array().unwrap().len(), 100);
        assert_eq!(current["messages"][0]["text"], "1");
        assert_eq!(current["messages"][99]["role"], "Koji");
        db.execute("INSERT INTO desktop_history(id,prompt,answer,created,updated) VALUES('s','new','answer',1,1)",[])?;
        let older = page(&db, "s", "workspace", current["before"].as_str())?;
        assert!(older["before"].is_null());
        assert_eq!(older["messages"].as_array().unwrap().len(), 2);
        assert_eq!(older["messages"][0]["text"], "0");
        Ok(())
    }
}
