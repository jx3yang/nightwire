//! Owner-only requests from the authenticated local machine endpoint.
//! Use the same session, approval, runner and delivery paths as Discord.
use super::*;
use rusqlite::{Connection, params};

fn state(app: &App, id: &str, saved: String) -> String {
    if app.waiting(id) {
        "Needs input".into()
    } else if app.live.lock().unwrap().contains_key(id) {
        "Running".into()
    } else {
        saved
    }
}

// Reuse the current sample. Don't enumerate processes, poll GPU counters or
// calculate an hour of latency percentiles for each client refresh.
fn health(db: &Connection, active: usize) -> Result<String> {
    let mut parts = vec![format!("{active} active")];
    let mut query = db.prepare(
        "SELECT name,value FROM metrics WHERE stamp=(
         SELECT max(stamp) FROM metrics WHERE stamp>=unixepoch()-90 AND name='rust_rss')",
    )?;
    let samples = query
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)))?
        .collect::<rusqlite::Result<HashMap<_, _>>>()?;
    if let (Some(used), Some(total)) = (samples.get("host_used"), samples.get("host_total")) {
        parts.push(format!("RAM {:.1}/{:.1} GiB", used / 1024., total / 1024.));
    }
    if let Some(cpu) = samples.get("rust_cpu") {
        parts.push(format!("Nightwire CPU {cpu:.1}%"));
    }
    if let Some(rss) = samples.get("rust_rss") {
        parts.push(format!("RSS {rss:.1} MiB"));
    }
    if let Some(gpu) = samples.get("gpu") {
        parts.push(format!("Tree GPU {gpu:.1}%"));
    }
    Ok(parts.join(" | "))
}

fn list(app: &App) -> Result<Value> {
    let s = &app.store;
    let db = s.db()?;
    let mut sessions = rows(
        s,
        &db,
        |id| app.api.cached_name(id),
        |id, saved| state(app, id, saved),
    )?;
    for row in &mut sessions {
        row["linked"] = true.into();
    }
    node::lineage::append(Some(s), None, &mut sessions)?;
    let active = app.live.lock().unwrap().len();
    Ok(json!({"health":health(&db,active)?,"sessions":sessions}))
}

pub(super) fn rows(
    s: &Store,
    db: &Connection,
    name: impl Fn(&str) -> Option<String>,
    state: impl Fn(&str, String) -> String,
) -> Result<Vec<Value>> {
    let mut rows = db.prepare(
        "SELECT t.id,t.agent,coalesce(t.project,''),coalesce(a.state,'Idle'),p.model,p.effort,n.name
         FROM threads t JOIN discord_cursor c ON c.tid=t.id LEFT JOIN activity a ON a.tid=t.id
         LEFT JOIN linked_titles n ON n.tid=t.id
         LEFT JOIN prefs p ON p.tid=t.id
         WHERE t.owner=? AND c.guild=? AND c.channel=? AND t.agent IN ('codex','claude','koji')
         ORDER BY a.updated DESC,t.id DESC",
    )?;
    // Finish the SQLite read before consulting live state. Submission can hold
    // the live map while it commits the new turn to the same database.
    let items = rows
        .query_map(params![s.owner, s.guild, s.parent], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let sessions = items
        .into_iter()
        .map(|(id, agent, folder, saved, model, effort, stored)| {
            let name = stored.or_else(|| name(&id)).unwrap_or_else(|| {
                let suffix = id.get(id.len().saturating_sub(6)..).unwrap_or(&id);
                format!("{folder} #{suffix}")
            });
            let state = state(&id, saved);
            json!({"id":id,"agent":agent,"name":name,"state":state,"model":model,"effort":effort})
        })
        .collect::<Vec<_>>();
    Ok(sessions)
}

fn scoped(s: &Store, id: &str) -> Result<()> {
    ensure!(id != s.parent && id.parse::<u64>().is_ok());
    ensure!(s.db()?.query_row(
        "SELECT EXISTS(SELECT 1 FROM threads t JOIN discord_cursor c ON c.tid=t.id
         WHERE t.id=? AND t.owner=? AND c.guild=? AND c.channel=? AND t.agent IN ('codex','claude','koji'))",
        params![id,s.owner,s.guild,s.parent], |r| r.get::<_,bool>(0))?);
    Ok(())
}

fn request_key(id: &str) -> Result<String> {
    ensure!(id.len() == 32 || history::valid(&id.to_ascii_lowercase()));
    let key = id.replace('-', "").to_ascii_lowercase();
    ensure!(key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit()));
    Ok(key)
}

fn claim(s: &Store, request: &Value, profiles: &commands::catalog::Profiles) -> Result<bool> {
    let key = request_key(field(request, "request_id")?)?;
    // Claim before dispatch. A crash or lost HTTP response must not replay work.
    // Store only the random key, never the prompt or the machine credential.
    let mut db = s.db()?;
    let db = db.transaction()?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS machine_receipts(request_id TEXT PRIMARY KEY) WITHOUT ROWID",
    )?;
    if db.execute("INSERT OR IGNORE INTO machine_receipts VALUES(?)", [&key])? != 1 {
        return Ok(false);
    }
    if request["op"] == "send"
        && (request.get("model").is_some() || request.get("effort").is_some())
    {
        let id = field(request, "id")?;
        let (agent,model,effort):(String,Option<String>,Option<String>)=db.query_row(
            "SELECT t.agent,p.model,p.effort FROM threads t JOIN prefs p ON p.tid=t.id WHERE t.id=? AND t.owner=?",
            params![id,s.owner],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        let (model, effort) = profiles.resolve(&agent, request, (model, effort))?;
        ensure!(
            db.execute(
                "UPDATE prefs SET model=?,effort=? WHERE tid=?",
                params![model, effort, id]
            )? == 1
        );
    }
    db.commit()?;
    Ok(true)
}

fn send(app: &Arc<App>, id: &str, text: &str) -> Result<Value> {
    let s = &app.store;
    let live = app.live.lock().unwrap().contains_key(id);
    if !live && s.pending(id)? > 0 {
        if queue::waiting(s, id)? {
            queue::defer(s, id, text)?;
            recovery::Recovery::watch_writer(app, id);
            return Ok(json!({"status":"queued"}));
        }
        s.enqueue(id, text)?;
        return Ok(json!({"status":"held"}));
    }
    match app.submit(id.into(), text.into(), None) {
        Ok(()) => Ok(json!({"status":"accepted"})),
        Err(e) if e.is::<SessionBusy>() => {
            queue::defer(s, id, text)?;
            recovery::Recovery::watch_writer(app, id);
            Ok(json!({"status":"queued"}))
        }
        Err(e) => Err(e),
    }
}

pub(crate) async fn handle(app: Arc<App>, request: Value) -> Result<Value> {
    let s = &app.store;
    let op = field(&request, "op")?;
    if op == "list" {
        let profiles = commands::catalog::profiles().await;
        app.api.check(s, &s.parent).await?;
        let mut response = tokio::task::spawn_blocking(move || list(&app)).await??;
        response["catalog"] = profiles.menu.clone();
        response["pictures"] = 1.into();
        return Ok(response);
    }
    ensure!(matches!(
        op,
        "read" | "send" | "send_images" | "picture" | "stop" | "clear"
    ));
    let id = field(&request, "id")?;
    if op == "picture" {
        let tid = if let Some(child) = id.strip_prefix("child:") {
            child.split_once(':').context("Invalid child")?.0
        } else {
            id
        };
        scoped(s, tid)?;
        app.api.check(s, tid).await?;
        return tokio::task::spawn_blocking(move || {
            node::lineage::picture(Some(&app.store), None, &request)
        })
        .await?;
    }
    if let Some(child) = id.strip_prefix("child:") {
        ensure!(op == "read");
        let tid = child.split_once(':').context("Invalid child")?.0;
        scoped(s, tid)?;
        app.api.check(s, tid).await?;
        let mut page = tokio::task::spawn_blocking(move || {
            node::lineage::read(
                Some(&app.store),
                None,
                field(&request, "id")?,
                request["before"].as_str(),
                request["timeline"] == true,
            )
        })
        .await??;
        if page["context"].is_object() {
            commands::catalog::profiles()
                .await
                .context(&mut page["context"]);
        }
        return Ok(page);
    }
    scoped(s, id)?;
    app.api.check(s, id).await?;
    if op == "clear" {
        let key = request_key(field(&request, "request_id")?)?;
        let status = node::clear::linked(&app, id, &key).await?;
        return Ok(json!({"id":id,"status":status}));
    }
    if op == "read"
        && let Some(source) = request["source"].as_str()
    {
        let before = request["before"].as_str();
        let indexed = before.is_some_and(|v| {
            v.starts_with("line:") || v.starts_with("item:") || v.starts_with("past:")
        });
        let mut transcript = None;
        if source == "provider" && (before.is_none() || indexed) {
            let host = app.clone();
            let query = request.clone();
            let result = tokio::task::spawn_blocking(move || {
                node::lineage::lead(
                    &host.store,
                    field(&query, "id")?,
                    query["before"].as_str(),
                    query["timeline"] == true,
                )
            })
            .await?;
            if let Ok((mut page, _)) = result {
                page["source"] = "provider".into();
                transcript = Some(page);
            }
            ensure!(!indexed || transcript.is_some());
        }
        let (agent,saved):(String,String)=s.db()?.query_row("SELECT agent,coalesce(a.state,'Idle') FROM threads t LEFT JOIN activity a ON a.tid=t.id WHERE t.id=? AND t.owner=?",params![id,s.owner],|r|Ok((r.get(0)?,r.get(1)?)))?;
        let mut page = match transcript {
            Some(p) => p,
            None => {
                node::linked::discord_page(
                    &app.api,
                    s,
                    app.recovery.bot.get().context("Gateway unavailable")?,
                    id,
                    &agent,
                    before,
                )
                .await?
            }
        };
        scoped(s, id)?;
        page["state"] = state(&app, id, saved).into();
        if page["context"].is_object() {
            commands::catalog::profiles()
                .await
                .context(&mut page["context"]);
        }
        return Ok(page);
    }
    let owned_id = id.to_owned();
    let id = owned_id.as_str();
    let (received, uploads) = if op == "send_images" {
        request_key(field(&request, "request_id")?)?;
        let mut body = request;
        let (body, dir) = tokio::task::spawn_blocking(move || {
            let dir = uploads::desktop(&mut body)?;
            Ok::<_, anyhow::Error>((body, dir))
        })
        .await??;
        (body, Some(dir))
    } else {
        (request, None)
    };
    let request = &received;
    let op = field(request, "op")?;
    let profiles = commands::catalog::profiles().await;
    let _guard = app.recovery.lock(id).await;
    scoped(s, id)?;
    if op == "read" {
        let (answer, saved): (String, String) = s.db()?.query_row(
            "SELECT coalesce((SELECT answer FROM native_answers WHERE tid=?1 AND owner=?2),''),
            coalesce((SELECT state FROM activity WHERE tid=?1),'Idle')",
            params![id, s.owner],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        return Ok(json!({"answer":answer,"state":state(&app,id,saved)}));
    }
    let _launch = app.launches.try_read()?;
    ensure!(!app.draining.load(Ordering::Acquire));
    if op == "stop" {
        if !claim(s, request, &profiles)? {
            return Ok(json!({"status":"duplicate"}));
        }
        let sent = admin::request_stop(&app, id, None)?;
        return Ok(json!({"status": if sent {"stop requested"} else {"queue cleared"}}));
    }
    let text = field(request, "prompt")?;
    ensure!(!text.trim().is_empty() && !text.contains('\0'));
    if uploads.is_some() {
        let live = app.live.lock().unwrap().contains_key(id);
        let agent = s.agent(id)?;
        if (live && agent == "koji") || (!live && s.pending(id)? > 0) {
            return Ok(json!({"status":"busy"}));
        }
        if !live
            && let Some(sid) = s.turn(id, text.to_owned())?.request.session
            && app.session_busy(&agent, &sid)
        {
            return Ok(json!({"status":"busy"}));
        }
    }
    if !claim(s, request, &profiles)? {
        return Ok(json!({"status":"duplicate"}));
    }
    if let Some(dir) = uploads {
        app.submit(id.to_owned(), text.to_owned(), Some(dir))?;
        return Ok(json!({"status":"accepted"}));
    }
    send(&app, id, text)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn linked_names_survive_cold_start_rename_and_empty_refresh() -> Result<()> {
        let (dir, s) = crate::tests::fixture();
        s.bind_named(
            ("codex", "100", dir.path(), None),
            Some("Original"),
            ("read", true),
            None,
        )?;
        let offline = || rows(&s, &s.db()?, |_| None, |_, state| state);
        assert_eq!(offline()?[0]["name"], "Original");
        s.remember_names([("100", "Renamed"), ("999", "Unknown")])?;
        s.remember_names([("100", " ")])?;
        s.init()?;
        assert_eq!(offline()?[0]["name"], "Renamed");
        assert_eq!(
            s.db()?
                .query_row("SELECT count(*) FROM linked_titles", [], |r| r
                    .get::<_, i64>(0))?,
            1
        );
        Ok(())
    }
    #[tokio::test]
    async fn machine_preserves_image_only_steers_and_never_replays_them() -> Result<()> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let (dir, store) = crate::tests::fixture();
        store.bind_agent("codex", "100", dir.path(), None, ("read", true), None)?;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let app = Arc::new(crate::tests::test_app(store, dir.path(), "100", tx));
        let bytes = b"\x89PNG\r\n\x1a\npixels";
        let body = json!({"op":"send_images","id":"100","request_id":"a".repeat(32),"prompt":"","images":[{"name":"photo.png","data":STANDARD.encode(bytes)}]});
        assert_eq!(
            handle(app.clone(), body.clone()).await?["status"],
            "accepted"
        );
        assert_eq!(handle(app.clone(), body).await?["status"], "duplicate");
        let Command::Images(prompt, paths, None) = rx.try_recv()? else {
            panic!("expected image steer")
        };
        assert!(prompt.contains("photo.png"));
        assert_eq!(paths.len(), 1);
        assert_eq!(std::fs::read(&paths[0])?, bytes);
        assert!(rx.try_recv().is_err());
        Ok(())
    }

    #[tokio::test]
    async fn machine_limits_scope_and_claims_a_followup_once() -> Result<()> {
        let (dir, s) = crate::tests::fixture();
        for id in ["100", "200", "300"] {
            s.bind_agent("codex", id, dir.path(), None, ("read", true), None)?;
        }
        s.save("100", "latest")?;
        s.db()?.execute_batch(
            "UPDATE threads SET owner='other' WHERE id='200';
            UPDATE discord_cursor SET channel='other' WHERE tid='300';
            CREATE TABLE metrics(stamp REAL,name TEXT,value REAL);
            INSERT INTO metrics VALUES(unixepoch(),'rust_rss',48);",
        )?;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let app = Arc::new(crate::tests::test_app(s, dir.path(), "100", tx));
        let list = handle(app.clone(), json!({"op":"list"})).await?;
        assert_eq!(list["sessions"].as_array().unwrap().len(), 1);
        assert!(list["health"].as_str().unwrap().contains("48.0 MiB"));
        assert_eq!(
            handle(app.clone(), json!({"op":"read","id":"100"})).await?["answer"],
            "latest"
        );
        for id in ["200", "300", "400", "../100"] {
            assert!(
                handle(app.clone(), json!({"op":"read","id":id}))
                    .await
                    .is_err()
            );
        }
        let mut request =
            json!({"op":"send","id":"100","request_id":"not-valid","prompt":"change"});
        assert!(handle(app.clone(), request.clone()).await.is_err());
        request["request_id"] = json!("11111111-1111-4111-8111-111111111111");
        request["model"] = json!("claude-invalid");
        assert!(handle(app.clone(), request.clone()).await.is_err());
        request["model"] = json!("test-model");
        request["effort"] = json!("high");
        let (a, b) = tokio::try_join!(
            handle(app.clone(), request.clone()),
            handle(app.clone(), request.clone())
        )?;
        assert!(a["status"] == "accepted" || b["status"] == "accepted");
        assert!(a["status"] == "duplicate" || b["status"] == "duplicate");
        request["request_id"] = json!("11111111111141118111111111111111");
        request["effort"] = json!("low");
        assert_eq!(handle(app.clone(), request).await?["status"], "duplicate");
        let list = handle(app.clone(), json!({"op":"list"})).await?;
        assert_eq!(list["sessions"][0]["model"], "test-model");
        assert_eq!(list["sessions"][0]["effort"], "high");
        assert!(matches!(rx.try_recv(),Ok(Command::Steer(text,None)) if text=="change"));
        app.store.enqueue("100", "later")?;
        app.store.enqueue("200", "unrelated")?;
        let stop =
            json!({"op":"stop","id":"100","request_id":"22222222-2222-4222-8222-222222222222"});
        assert_eq!(
            handle(app.clone(), stop.clone()).await?["status"],
            "stop requested"
        );
        assert_eq!(app.store.queued("100")?, 0);
        assert_eq!(app.store.queued("200")?, 1);
        app.store.enqueue("100", "new work")?;
        assert_eq!(handle(app.clone(), stop).await?["status"], "duplicate");
        assert_eq!(app.store.queued("100")?, 1);
        assert!(matches!(rx.try_recv(), Ok(Command::Stop)));
        assert!(rx.try_recv().is_err());
        Ok(())
    }
}
