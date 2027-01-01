//! One service supervisor and one launch pool. The Discord gateway and the
//! authenticated API submit linked turns to the same per-thread controller.
use super::*;
use std::sync::{OnceLock, Weak};
use tokio::net::TcpListener;

pub(crate) struct Endpoint {
    node: Arc<Node>,
    listener: TcpListener,
    secret: String,
    locks: [fs::File; 2],
}

pub(super) fn lock(path: PathBuf) -> Result<fs::File> {
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    file.try_lock().context("Another Session API is active")?;
    Ok(file)
}

pub(crate) async fn prepare(app: &Arc<App>) -> Result<Option<Endpoint>> {
    let root = config::root()?;
    let setting = root.join("unified.json");
    if !setting.try_exists()? {
        return Ok(None);
    }
    let cwd: PathBuf = serde_json::from_slice(&fs::read(setting)?)?;
    ensure!(cwd.is_absolute() && cwd.is_dir());
    let pool =
        PathBuf::from(env::var_os("NIGHTWIRE_RUNNERS").context("Independent runners required")?);
    ensure!(pool == root.with_file_name("runtime").join("runners"));
    let secret = config::host()?;
    fs::create_dir_all(root.join("runtime"))?;
    let locks = [
        lock(root.join("runtime/supervisor.lock"))?,
        lock(root.join("node.lock"))?,
    ];
    let listener = TcpListener::bind(ADDR).await?;
    let mut node = Node::open(Connection::open(root.join("node.sqlite"))?, cwd, false)?;
    node.inventory = Inventory::local();
    node.runtime = Some(durable::Runtime::service(pool, app.control.clone()));
    let node = connect_service(app, node)?;
    Ok(Some(Endpoint {
        node,
        listener,
        secret,
        locks,
    }))
}
pub(super) fn connect_service(app: &Arc<App>, mut node: Node) -> Result<Arc<Node>> {
    node.linked = Some(linked::Linked {
        store: app.store.clone(),
        api: Discord {
            channels: app.api.channels.clone(),
            http: app.api.http.clone(),
            token: app.api.token.clone(),
            #[cfg(test)]
            mock: Some(crate::tests::MockDiscord::new(&app.store)),
        },
        bot: app
            .recovery
            .bot
            .get()
            .context("Gateway unavailable")?
            .clone(),
        names: tokio::sync::Mutex::new((Instant::now(), HashMap::new())),
    });
    node.service = Some(app.clone());
    let node = Arc::new(node);
    app.runners.sessions.bind(&node)?;
    Ok(node)
}

impl Endpoint {
    pub(crate) fn start(self, app: &Arc<App>) -> Result<()> {
        let Self {
            node,
            listener,
            secret,
            locks,
        } = self;
        node.runtime.as_ref().unwrap().watch(&node)?;
        let shutdown = app.clone();
        tokio::spawn(async move {
            let _locks = locks;
            let _ = nightwire_mesh::listen_sessions(listener, secret, move |v| {
                let host = node.clone();
                async move {
                    let app = host.service.as_ref().unwrap();
                    let _guard = if matches!(
                        v["op"].as_str(),
                        Some("list" | "read" | "events" | "picture" | "home")
                    ) {
                        None
                    } else {
                        let guard = app.launches.try_read()?;
                        ensure!(!app.draining.load(Ordering::Acquire));
                        Some(guard)
                    };
                    host.handle(v).await
                }
            })
            .await;
            log_event("Session API listener stopped");
            shutdown.shutdown.notify_one();
        });
        log_event("Unified Session API online");
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Sessions {
    host: OnceLock<Weak<Node>>,
    active: Mutex<HashMap<String, Active>>,
}
struct Active {
    key: String,
    text_only: bool,
    stopping: bool,
    progress: Option<(Instant, String)>,
    question: Option<Value>,
}

impl Sessions {
    fn bind(&self, node: &Arc<Node>) -> Result<()> {
        ensure!(self.host.set(Arc::downgrade(node)).is_ok());
        Ok(())
    }
    pub(crate) fn status(&self) -> &'static str {
        if self.host.get().is_some() {
            " · Unified Session API"
        } else {
            ""
        }
    }
    fn node(&self) -> Option<Arc<Node>> {
        self.host.get()?.upgrade()
    }
    pub(super) fn notify(&self, tid: &str, kind: &str) {
        if let Some(node) = self.node() {
            let _ = node.db.lock().unwrap().execute(
                "INSERT INTO mesh_events(session,kind) VALUES(?,?)",
                params![format!("linked:{tid}"), kind],
            );
        }
    }
    pub(crate) fn inherited(&self, tid: &str) -> bool {
        self.node()
            .is_some_and(|n| n.old_binding(tid).ok().flatten().is_some())
    }
    pub(crate) fn forward(
        &self,
        tid: &str,
        prompt: Option<&str>,
        paths: Vec<PathBuf>,
    ) -> Result<bool> {
        let Some(n) = self.node() else {
            return Ok(false);
        };
        let Some(id) = n.old_binding(tid)? else {
            return Ok(false);
        };
        let mut db = n.db.lock().unwrap();
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let public = format!("linked:{tid}");
        let token: Option<String> = tx.query_row(
            "SELECT token FROM mesh_runs WHERE id=? AND public=?",
            params![id, public],
            |r| r.get(0),
        )?;
        let mut req = json!({"id":public,"request_id":&config::random()?[..32],"op":"stop"});
        if let Some(text) = prompt {
            req["op"] = "steer".into();
            req["steer"] = token.context("Turn cannot be steered")?.into();
            req["prompt"] = text.into();
        }
        ensure!(matches!(
            durable::input(tx, &req, &id, paths)?["status"].as_str(),
            Some("steering" | "stopping")
        ));
        Ok(true)
    }
    pub(crate) fn token(&self, tid: &str) -> Option<String> {
        self.active.lock().unwrap().get(tid).map(|s| s.key.clone())
    }
    pub(crate) fn started(&self, tid: &str, agent: &str, saved: Option<&handover::Saved>) {
        if self.host.get().is_none() {
            return;
        }
        let Some(key) = saved
            .and_then(|s| s.data["turn_key"].as_str())
            .map(str::to_owned)
            .or_else(|| config::random().ok().map(|s| s[..32].to_owned()))
        else {
            return;
        };
        self.active.lock().unwrap().insert(
            tid.into(),
            Active {
                key,
                text_only: agent == "koji",
                stopping: false,
                progress: None,
                question: None,
            },
        );
        self.notify(tid, "started");
    }
    fn binding(&self, tid: &str) -> Option<String> {
        let node = self.node()?;
        dispatch::binding(&node.service.as_ref()?.store, tid)
            .ok()
            .map(|b| b.key)
    }
    // A Discord-created turn can be steered before the provider assigns
    // its first session ID. Move only receipts for that exact new binding.
    pub(crate) fn session(&self, app: &App, tid: &str, sid: &str) -> Result<()> {
        let Some(node) = self.node() else {
            return app.store.session(tid, sid);
        };
        let _live = app.live.lock().unwrap();
        let before = dispatch::binding(&app.store, tid)?;
        app.store.session(tid, sid)?;
        if before.sid.is_none() {
            let after = dispatch::binding(&app.store, tid)?;
            let mut db = node.db.lock().unwrap();
            let tx = db.transaction()?;
            for table in ["desktop_followups", "desktop_history"] {
                tx.execute(
                    &format!("UPDATE {table} SET id=? WHERE id=?"),
                    params![after.key, before.key],
                )?;
            }
            tx.commit()?;
        }
        Ok(())
    }
    pub(crate) fn finished(&self, tid: &str) {
        let Some(node) = self.node() else { return };
        self.active.lock().unwrap().remove(tid);
        let key = self.binding(tid);
        let _ = node.db.lock().unwrap().execute(
            "UPDATE desktop_followups SET state='unconfirmed' WHERE id=? AND state='sending'",
            [key],
        );
        self.notify(tid, "finished");
    }
    pub(super) fn decorate(&self, tid: &str, page: &mut Value) {
        let turns = self.active.lock().unwrap();
        page["owned"] = turns.contains_key(tid).into();
        if let Some(active) = turns.get(tid) {
            page["state"] = "Running".into();
            page["stopping"] = active.stopping.into();
            if !active.stopping {
                page["steer"] = active.key.clone().into();
                if let Some(q) = &active.question {
                    page["question"] = q.clone();
                }
            }
            if let Some((at, label)) = &active.progress {
                page["progress"] = json!({"text":label,"age":at.elapsed().as_secs()});
            }
        }
    }
    pub(crate) fn event(&self, tid: &str, event: &Event) {
        let Some(host) = self.node() else { return };
        let kind = match event {
            Event::Steered(r) if r.message.is_some_and(|n| n < 0) => {
                let Some(public) = self.binding(tid) else {
                    return;
                };
                if steering::receipt(&host.db.lock().unwrap(), &public, r).is_err() {
                    log_event("Linked receipt unavailable")
                }
                "receipt"
            }
            Event::SteerRejected(mid) if *mid < 0 => {
                let Some(public) = self.binding(tid) else {
                    return;
                };
                if steering::rejected(&host.db.lock().unwrap(), &public, *mid).is_err() {
                    log_event("Linked rejection unavailable")
                }
                "receipt"
            }
            Event::Progress(label) => {
                let mut turns = self.active.lock().unwrap();
                let Some(turn) = turns.get_mut(tid) else {
                    return;
                };
                let text = label.chars().take(100).collect::<String>();
                if turn
                    .progress
                    .as_ref()
                    .is_some_and(|(at, last)| *last == text && at.elapsed().as_secs() < 5)
                {
                    return;
                }
                turn.progress = Some((Instant::now(), text));
                "activity"
            }
            Event::Question(text) => {
                if let Some(t) = self.active.lock().unwrap().get_mut(tid) {
                    t.question = config::random()
                        .ok()
                        .map(|k| json!({"text":text,"key":k,"options":[]}));
                }
                "activity"
            }
            Event::Commentary(_) | Event::Answer(_) | Event::Stopped | Event::FiveHourLimit(_) => {
                if let Some(t) = self.active.lock().unwrap().get_mut(tid) {
                    t.progress = None;
                    // An asynchronous update does not consume a live choice.
                    // Its explicit answer or close event will remove the key.
                    if t.question
                        .as_ref()
                        .is_some_and(|q| q["options"].as_array().is_none_or(Vec::is_empty))
                    {
                        t.question = None;
                    }
                    if !matches!(event, Event::Commentary(_)) {
                        t.question = None;
                        t.stopping = true;
                    }
                }
                "message"
            }
            _ => return,
        };
        self.notify(tid, kind);
    }
    pub(crate) fn choice(&self, tid: &str, key: &str, text: &str, options: &[String]) {
        if let Some(t) = self.active.lock().unwrap().get_mut(tid) {
            t.question = Some(json!({"key":key,"text":text,"options":options}));
        }
        self.notify(tid, "activity");
    }
    pub(crate) fn close_question(&self, tid: &str, key: &str) {
        if let Some(t) = self.active.lock().unwrap().get_mut(tid)
            && t.question.as_ref().is_some_and(|q| q["key"] == key)
        {
            t.question = None;
        }
        self.notify(tid, "activity");
    }
}

pub(super) async fn input(host: &Node, app: &Arc<App>, tid: &str, v: Value) -> Result<Value> {
    let key = field(&v, "request_id")?.to_owned();
    ensure!(key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit()));
    let (v, paths) = if matches!(v["op"].as_str(), Some("send_images" | "steer_images")) {
        let dir = host.picture_dir()?;
        tokio::task::spawn_blocking(move || {
            let mut body = v;
            let paths = pictures::prepare(&dir, &mut body, false)?;
            Ok::<_, anyhow::Error>((body, paths))
        })
        .await??
    } else {
        (v, vec![])
    };
    let op = field(&v, "op")?;
    let public = field(&v, "id")?;
    let text = if op == "stop" {
        ""
    } else {
        let prompt = field(&v, "prompt")?;
        ensure!(!prompt.trim().is_empty() && !prompt.contains('\0'));
        prompt
    };
    let profiles = if op == "send" {
        Some(commands::catalog::profiles().await)
    } else {
        None
    };
    let _thread = app.recovery.lock(tid).await;
    let mut live = app.live.lock().unwrap();
    ensure!(!app.draining.load(Ordering::Acquire) && !app.runners.frozen.load(Ordering::Acquire));
    let s = &app.store;
    let binding = dispatch::binding(s, tid)?;
    let sessions = &app.runners.sessions;
    // Lock order: live -> active -> node DB. Never hold a lock across network I/O.
    let mut turns = sessions.active.lock().unwrap();
    let mut db = host.db.lock().unwrap();
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if let Some(id) = tx
        .query_row("SELECT id FROM sent WHERE key=?", [&key], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
    {
        return Ok(json!({"status":"duplicate","id":id}));
    }
    if durable::active(&tx, &binding.key)? {
        return durable::input(tx, &v, &binding.key, paths);
    }
    tx.execute("INSERT INTO sent VALUES(?,?)", params![key, public])?;
    if op == "send" {
        ensure!(v.get("steer").is_none());
        if binding.sid.is_none() && !clear::fresh(&s.db()?, tid)? {
            return Ok(json!({"status":"missing session, start a new one"}));
        }
        if live.contains_key(tid) || binding.busy || s.pending(tid)? > 0 {
            return Ok(json!({"status":"busy"}));
        }
        let mut settings = s.turn(tid, text.into())?;
        if settings.approval && app.api.paused() {
            return Ok(json!({"status":"approval required"}));
        }
        ensure!(settings.agent == binding.agent && settings.request.session == binding.sid);
        if binding
            .sid
            .as_ref()
            .is_some_and(|id| app.session_busy(&binding.agent, id))
        {
            return Ok(json!({"status":"busy"}));
        }
        let req = &mut settings.request;
        (req.model, req.effort) =
            profiles
                .unwrap()
                .resolve(&binding.agent, &v, (req.model.take(), req.effort.take()))?;
        req.images = paths;
        // Keep the original binding, cwd, persona, approval and workflow. A
        // linked client participates in the same channel delivery as Discord.
        tx.execute("DELETE FROM desktop_followups WHERE id=?", [&binding.key])?;
        tx.execute("INSERT INTO desktop_history(id,prompt,answer,created,updated) VALUES(?,?,'',unixepoch(),unixepoch())",params![binding.key,text])?;
        tx.commit()?;
        drop(db);
        drop(turns);
        if v.get("model").is_some() || v.get("effort").is_some() {
            ensure!(
                s.db()?.execute(
                    "UPDATE prefs SET model=?,effort=? WHERE tid=?",
                    params![req.model, req.effort, tid]
                )? == 1
            );
        }
        app.launch_locked(&mut live, tid.into(), settings, None, false, false)?;
        let steer = sessions.token(tid);
        return Ok(json!({"status":"accepted","id":public,"steer":steer}));
    }
    let Some(turn) = turns.get_mut(tid).filter(|t| !t.stopping) else {
        return Ok(json!({"status":"turn ended"}));
    };
    let sender = live
        .get(tid)
        .filter(|tx| !tx.is_closed())
        .context("Turn ended")?;
    if op == "stop" {
        if v.get("target_turn").is_some() && v["target_turn"] != turn.key {
            return Ok(json!({"status":"idle"}));
        }
        tx.commit()?;
        sender
            .send(Command::Stop)
            .map_err(|_| anyhow::anyhow!("Turn ended"))?;
        turn.stopping = true;
        return Ok(json!({"status":"stopping"}));
    }
    if v["steer"] != turn.key {
        return Ok(json!({"status":"turn ended"}));
    }
    if op == "answer" {
        let question = field(&v, "question")?;
        let Some(q) = turn.question.as_ref().filter(|q| q["key"] == question) else {
            return Ok(json!({"status":"question ended"}));
        };
        let options = q["options"].as_array().context("Missing options")?;
        let sent = if options.is_empty() {
            tx.commit()?;
            sender.send(Command::Steer(text.into(), None)).is_ok()
        } else {
            let index = options
                .iter()
                .position(|s| s == text)
                .context("Choose an offered answer")?;
            let mut choices = app.choices.lock().unwrap();
            if !choices
                .get(question)
                .is_some_and(|(thread, n, _)| thread == tid && index < *n)
            {
                return Ok(json!({"status":"question ended"}));
            }
            tx.commit()?;
            choices.remove(question).unwrap().2.send(index).is_ok()
        };
        turn.question = None;
        return Ok(json!({"status":if sent{"answered"}else{"question ended"}}));
    }
    ensure!(op == "steer" && v.get("question").is_none());
    ensure!(
        !turn.text_only || paths.is_empty(),
        "Koji only accepts text during a turn"
    );
    tx.execute(
        "INSERT INTO desktop_followups(id,key,prompt,state) VALUES(?,?,?,'sending')",
        params![binding.key, key, text],
    )?;
    let mid = -tx.last_insert_rowid();
    tx.commit()?;
    let cmd = if paths.is_empty() {
        Command::Steer(text.into(), Some(mid))
    } else {
        Command::Images(text.into(), paths, Some(mid))
    };
    if sender.send(cmd).is_err() {
        steering::rejected(&db, &binding.key, mid)?;
        return Ok(json!({"status":"turn ended"}));
    }
    Ok(json!({"status":"steering","id":public,"steer":turn.key}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;
    fn fixture() -> Result<(tempfile::TempDir, Arc<App>, Arc<Node>)> {
        let (dir, s) = crate::tests::fixture();
        s.bind_agent(
            "codex",
            "100",
            dir.path(),
            Some("test-session"),
            ("read", true),
            None,
        )?;
        let mut app = crate::tests::test_app(s, dir.path(), "100", mpsc::unbounded_channel().0);
        app.live.get_mut().unwrap().clear();
        app.cards.get_mut().unwrap().clear();
        app.recovery.bot.set("bot".to_owned()).unwrap();
        let app = Arc::new(app);
        let pool = dir.path().join("runtime/runners");
        fs::create_dir_all(&pool)?;
        let mut node = Node::open(Connection::open_in_memory()?, dir.path().to_owned(), false)?;
        node.runtime = Some(durable::Runtime::service(pool, app.control.clone()));
        let node = connect_service(&app, node)?;
        Ok((dir, app, node))
    }
    fn input(op: &str, n: u32) -> Value {
        json!({"op":op,"id":"linked:100","prompt":"client","request_id":format!("{n:032x}")})
    }
    async fn page(host: &Arc<Node>) -> Result<Value> {
        host.handle(json!({"op":"read","id":"linked:100"})).await
    }
    async fn done(app: &App) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(6), async {
            while !app.live.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        Ok(())
    }

    #[tokio::test]
    async fn linked_quota_preference_is_shared_across_clients() -> Result<()> {
        let (_dir, app, host) = fixture()?;
        let op = |enabled| json!({"op":"autoresume","id":"linked:100","enabled":enabled});
        assert_eq!(page(&host).await?["autoresume"]["enabled"], false);
        assert_eq!(host.handle(op(true)).await?["autoresume"]["enabled"], true);
        assert!(quota::setting(&app.store, "100", None)?.contains("is on"));
        let due = epoch() as u64 + 120;
        assert!(quota::arm(&app.store, "100", due, epoch())?);
        assert_eq!(page(&host).await?["autoresume"]["due"], due);
        quota::setting(&app.store, "100", Some(false))?;
        assert_eq!(page(&host).await?["autoresume"]["enabled"], false);
        assert!(
            host.handle(json!({"op":"autoresume","id":"child:100:foo","enabled":true}))
                .await
                .is_err()
        );
        assert!(
            host.handle(json!({"op":"autoresume","id":"new:claude","enabled":true}))
                .await
                .is_err()
        );
        assert!(app.live.lock().unwrap().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn linked_host_uses_terminal_defaults_for_local_and_resumed_turns() -> Result<()> {
        use nightwire_agent::Access::*;
        let (dir, app, node) = fixture()?;
        let store = &app.store;
        let db = store.db()?;
        db.execute(
            "INSERT INTO codex_network VALUES(?,?,?)",
            [&store.owner, &store.guild, &store.parent],
        )?;
        assert_eq!(
            node.handle(json!({"op":"backend"})).await?["desktop_access"],
            "full"
        );
        assert_eq!(
            node.handle(json!({"op":"list"})).await?["desktop_access"],
            "full"
        );
        assert_eq!(store.request("100", "fixture".into())?.0.access, ReadOnly);
        // Inspect the job as the independent runner receives it. Testing only
        // the defaults or provider argument builders missed this regression.
        let prepared = |id: &str| -> Result<nightwire_agent::Request> {
            let run: String = node.db.lock().unwrap().query_row(
                "SELECT run FROM mesh_runs WHERE public=?",
                [id],
                |r| r.get(0),
            )?;
            runner::request(&dir.path().join("runtime/runners").join(run))
        };
        let mut claude = String::new();
        for (n, agent) in ["codex", "claude", "koji"].iter().enumerate() {
            let start=node.handle(json!({"op":"send","id":format!("new:{agent}"),"prompt":"test","request_id": format!("{:032x}",n+1)})).await?;
            assert_eq!(start["status"], "accepted");
            let id = field(&start, "id")?;
            assert_eq!(prepared(id)?.access, FullHost);
            if *agent == "claude" {
                claude = id.into();
            }
        }
        let sid = "10000000-0000-4000-8000-000000000001";
        {
            let local = node.db.lock().unwrap();
            local.execute("UPDATE sessions SET sid=? WHERE id=?", params![sid, claude])?;
            durable::finish(&local, &claude, "Done", Some("saved"))?;
        }
        let send = |n: u32| json!({"op":"send","id":claude,"prompt":"continue","request_id":format!("{n:032x}")});
        assert_eq!(node.handle(send(4)).await?["status"], "accepted");
        let resumed = prepared(&claude)?;
        assert_eq!(resumed.session.as_deref(), Some(sid));
        assert_eq!(resumed.access, FullHost);
        // An intentional policy change applies to the next request only.
        db.execute(
            "INSERT INTO codex_full_host VALUES(?,?,?,'',0)",
            [&store.owner, &store.guild, &store.parent],
        )?;
        assert_eq!(prepared(&claude)?.access, FullHost);
        durable::finish(&node.db.lock().unwrap(), &claude, "Done", Some("saved"))?;
        let mut next = send(5);
        next["access"] = "full".into();
        assert_eq!(node.handle(next).await?["status"], "accepted");
        assert_eq!(prepared(&claude)?.access, WorkspaceOnline);
        durable::finish(&node.db.lock().unwrap(), &claude, "Done", Some("saved"))?;
        db.execute(
            "INSERT INTO codex_defaults VALUES(?,?,?,'read')",
            [&store.owner, &store.guild, &store.parent],
        )?;
        assert_eq!(node.handle(send(6)).await?["status"], "accepted");
        assert_eq!(prepared(&claude)?.access, ReadOnly);
        durable::finish(&node.db.lock().unwrap(), &claude, "Done", Some("saved"))?;
        db.execute_batch("UPDATE codex_defaults SET mode='ask'")?;
        assert_eq!(node.handle(send(7)).await?["status"], "approval required");
        assert!(prepared(&claude).is_err());
        Ok(())
    }

    #[test]
    fn explicit_workspace_and_older_workspace_supervisors_stay_scoped() {
        assert!(standalone_full(None, false));
        assert!(!standalone_full(Some("--workspace"), false));
        assert!(!standalone_full(None, true));
        assert!(standalone_full(Some("--full-host"), true));
    }

    #[tokio::test]
    async fn clear_is_shared_across_clients_and_only_resets_an_idle_provider() -> Result<()> {
        let (_dir, app, node) = fixture()?;
        let db = app.store.db()?;
        db.execute_batch(
            "INSERT INTO schedules VALUES('100',123,2);
            INSERT INTO peers VALUES('100','old-peer');
            UPDATE prefs SET effort='high' WHERE tid='100';
            UPDATE discord_cursor SET last_id=721 WHERE tid='100';",
        )?;
        app.store.save("100", "previous answer")?;
        let slash = json!({"id":"42","data":{"name":"clear"}});
        app.store.enqueue("100", "queued")?;
        assert_eq!(node.handle(input("clear", 1)).await?["status"], "busy");
        assert!(app.command(&slash, "100").await?.contains("pending"));
        assert_eq!(app.store.take("100")?.as_deref(), Some("queued"));
        app.live
            .lock()
            .unwrap()
            .insert("100".into(), mpsc::unbounded_channel().0);
        assert_eq!(node.handle(input("clear", 2)).await?["status"], "busy");
        app.live.lock().unwrap().clear();
        let terminal = &app.api.mock.as_ref().unwrap().session_busy;
        terminal.store(true, Ordering::Release);
        assert_eq!(node.handle(input("clear", 6)).await?["status"], "busy");
        terminal.store(false, Ordering::Release);
        assert_eq!(
            dispatch::binding(&app.store, "100")?.sid.as_deref(),
            Some("test-session")
        );
        assert!(
            app.command(&slash, "100")
                .await?
                .contains("Context cleared")
        );
        assert!(dispatch::binding(&app.store, "100")?.sid.is_none());
        assert_eq!(app.store.last("100")?, "previous answer");
        assert!(db.query_row("SELECT last_id=721 AND remaining=2 AND effort='high' AND NOT EXISTS(SELECT 1 FROM peers) FROM discord_cursor JOIN schedules USING(tid) JOIN prefs USING(tid) WHERE tid='100'",[], |r| r.get::<_,bool>(0))?);
        let read = json!({"op":"read","id":"linked:100","source":"provider","timeline":true});
        let fresh = node.handle(read.clone()).await?;
        assert_eq!(fresh["context"]["cleared"], true);
        assert_eq!(fresh["messages"][0]["kind"], "clear");
        assert_eq!(fresh["before"], "past:1:");
        assert_eq!(node.handle(input("clear", 5)).await?["status"], "cleared");
        assert_eq!(node.handle(read.clone()).await?["before"], "past:1:");
        *app.api.mock.as_ref().unwrap().script.lock().unwrap() = Some(Box::new(|_rx, tx| {
            Box::pin(async move {
                tx.send(Event::Session("new-provider".into())).unwrap();
                tx.send(Event::Answer("new reply".into())).unwrap();
                Ok(())
            })
        }));
        assert_eq!(node.handle(input("send", 3)).await?["status"], "accepted");
        done(&app).await?;
        assert_eq!(app.store.last("100")?, "new reply");
        assert_eq!(node.handle(input("clear", 5)).await?["status"], "duplicate");
        assert!(
            app.command(&slash, "100")
                .await?
                .contains("already handled")
        );
        assert_eq!(
            dispatch::binding(&app.store, "100")?.sid.as_deref(),
            Some("new-provider")
        );
        assert!(!clear::fresh(&db, "100")?);
        assert_eq!(node.handle(input("clear", 4)).await?["status"], "cleared");
        assert_eq!(node.handle(input("clear", 4)).await?["status"], "duplicate");
        assert_eq!(node.handle(read).await?["before"], "past:3:");
        Ok(())
    }

    #[tokio::test]
    async fn desktop_cutover_preserves_existing_linked_turn_and_steering() -> Result<()> {
        let (_dir, app, node) = fixture()?;
        let id = dispatch::binding(&app.store, "100")?.key;
        {
            let db = node.db.lock().unwrap();
            db.execute("INSERT INTO mesh_runs(id,public,run,token) VALUES(?,'linked:100',?,'original-token')",params![id,"c".repeat(32)])?;
        }
        let view = page(&node).await?;
        assert_eq!(view["owned"], true);
        assert_eq!(view["steer"], "original-token");
        assert_eq!(node.handle(input("clear", 97)).await?["status"], "busy");
        assert_eq!(node.handle(input("send", 1)).await?["status"], "busy");
        let mut steer = input("steer", 2);
        steer["steer"] = "original-token".into();
        assert_eq!(node.handle(steer.clone()).await?["status"], "steering");
        assert_eq!(node.handle(steer).await?["status"], "duplicate");
        app.submit("100".into(), "from Discord".into(), None)?;
        assert!(app.live.lock().unwrap().is_empty());
        assert!(admin::request_stop(&app, "100", None)?);
        let db = node.db.lock().unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM mesh_inputs", [], |r| r
                .get::<_, i64>(0))?,
            3
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM mesh_runs WHERE stopping=1", [], |r| r
                .get::<_, i64>(0))?,
            1
        );
        Ok(())
    }

    #[tokio::test]
    async fn discord_start_api_steer_and_stop_share_one_turn() -> Result<()> {
        let (_dir, app, node) = fixture()?;
        let (ready, started) = oneshot::channel();
        *app.api.mock.as_ref().unwrap().script.lock().unwrap() =
            Some(Box::new(move |mut rx, tx| {
                Box::pin(async move {
                    tx.send(Event::Progress("Reading".into())).unwrap();
                    ready.send(()).unwrap();
                    let Some(Command::Steer(text, Some(mid))) = rx.recv().await else {
                        panic!("missing follow-up")
                    };
                    assert_eq!(text, "client");
                    assert!(mid < 0);
                    tx.send(Event::Steered(nightwire_agent::Receipt {
                        client_id: "fake".into(),
                        message: Some(mid),
                        sent: Instant::now(),
                        accepted: Some(1),
                        recorded: Some(2),
                    }))
                    .unwrap();
                    assert!(matches!(rx.recv().await, Some(Command::Stop)));
                    tx.send(Event::Stopped).unwrap();
                    Ok(())
                })
            }));
        app.submit("100".into(), "discord".into(), None)?;
        tokio::time::timeout(Duration::from_secs(5), started).await??;
        let view = page(&node).await?;
        let turn = field(&view, "steer")?;
        assert_eq!(view["owned"], true);
        assert_eq!(node.handle(input("send", 1)).await?["status"], "busy");
        let mut steer = input("steer", 2);
        steer["steer"] = "stale".into();
        assert_eq!(node.handle(steer.clone()).await?["status"], "turn ended");
        steer["steer"] = turn.into();
        assert_eq!(node.handle(steer.clone()).await?["status"], "steering");
        assert_eq!(node.handle(steer).await?["status"], "duplicate");
        let mut stop = input("stop", 3);
        stop["target_turn"] = "old".into();
        assert_eq!(node.handle(stop.clone()).await?["status"], "idle");
        stop["target_turn"] = turn.into();
        assert_eq!(node.handle(stop).await?["status"], "stopping");
        done(&app).await?;
        let after = page(&node).await?;
        assert_eq!(after["owned"], false);
        assert_eq!(after["followups"][0]["state"], "recorded");
        assert_eq!(after["state"], "Stopped");
        assert!(node.turns.lock().unwrap().is_empty());
        assert_eq!(app.store.pending("100")?, 0);
        Ok(())
    }

    #[tokio::test]
    async fn discord_off_keeps_paired_chat_input_steering_questions_and_results() -> Result<()> {
        let (_dir, app, node) = fixture()?;
        app.api.pause(true);
        assert_eq!(
            node.handle(json!({"op":"backend"})).await?["discord_client"],
            false
        );
        assert!(
            node.handle(json!({"op":"read","id":"linked:999"}))
                .await
                .is_err()
        );
        *app.api.mock.as_ref().unwrap().script.lock().unwrap() = Some(Box::new(|mut rx, tx| {
            Box::pin(async move {
                assert!(matches!(rx.recv().await,Some(Command::Steer(v,_)) if v=="client"));
                let (answer, wait) = oneshot::channel();
                tx.send(Event::Choice(
                    "Which?".into(),
                    vec!["Red".into(), "Blue".into()],
                    answer,
                ))
                .unwrap();
                assert_eq!(wait.await.unwrap(), "Blue");
                tx.send(Event::Answer("local result".into())).unwrap();
                Ok(())
            })
        }));
        let start = node.handle(input("send", 7)).await?;
        assert_eq!(start["status"], "accepted");
        let mut steer = input("steer", 8);
        steer["steer"] = start["steer"].clone();
        assert_eq!(node.handle(steer).await?["status"], "steering");
        let q = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let p = page(&node).await.unwrap();
                if p["question"].is_object() {
                    break p;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        let mut answer = input("answer", 9);
        answer["steer"] = q["steer"].clone();
        answer["prompt"] = "Blue".into();
        answer["question"] = q["question"]["key"].clone();
        assert_eq!(node.handle(answer).await?["status"], "answered");
        done(&app).await?;
        assert_eq!(app.store.last("100")?, "local result");
        assert!(
            app.api
                .mock
                .as_ref()
                .unwrap()
                .messages
                .lock()
                .unwrap()
                .is_empty()
        );
        app.api.pause(false);
        assert_eq!(
            node.handle(json!({"op":"backend"})).await?["discord_client"],
            true
        );
        Ok(())
    }

    #[tokio::test]
    async fn api_start_discord_steer_and_client_choice_share_delivery() -> Result<()> {
        let (_dir, app, node) = fixture()?;
        *app.api.mock.as_ref().unwrap().script.lock().unwrap() = Some(Box::new(|mut rx, tx| {
            Box::pin(async move {
                assert!(matches!(rx.recv().await,Some(Command::Steer(v,_)) if v=="from Discord"));
                let (answer, wait) = oneshot::channel();
                tx.send(Event::Choice(
                    "Which?".into(),
                    vec!["Red".into(), "Blue".into()],
                    answer,
                ))
                .unwrap();
                assert_eq!(wait.await.unwrap(), "Blue");
                tx.send(Event::Answer("finished".into())).unwrap();
                Ok(())
            })
        }));
        let start = input("send", 4);
        let result = node.handle(start.clone()).await?;
        assert_eq!(result["status"], "accepted");
        assert_eq!(node.handle(start).await?["status"], "duplicate");
        app.submit("100".into(), "from Discord".into(), None)?;
        let q = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let p = page(&node).await.unwrap();
                if p["question"].is_object() {
                    break p;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        assert_eq!(result["steer"], q["steer"]);
        app.runners
            .sessions
            .event("100", &Event::Commentary("Still checking".into()));
        assert_eq!(page(&node).await?["question"], q["question"]);
        let mut answer = input("answer", 5);
        answer["steer"] = q["steer"].clone();
        answer["prompt"] = "Blue".into();
        answer["question"] = "expired".into();
        assert_eq!(
            node.handle(answer.clone()).await?["status"],
            "question ended"
        );
        answer["question"] = q["question"]["key"].clone();
        assert_eq!(node.handle(answer).await?["status"], "answered");
        done(&app).await?;
        assert_eq!(app.store.last("100")?, "finished");
        assert_eq!(
            app.store.turn("100", String::new())?.request.access,
            nightwire_agent::Access::ReadOnly
        );
        assert!(node.turns.lock().unwrap().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn shared_listener_uses_one_pool_and_rejects_unpaired_clients() -> Result<()> {
        let (dir, app, node) = fixture()?;
        let pool = dir.path().join("runtime/runners");
        let secret = config::random()?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        Endpoint {
            listener,
            node,
            secret: secret.clone(),
            locks: [lock(dir.path().join("a"))?, lock(dir.path().join("b"))?],
        }
        .start(&app)?;
        let status = json!({"op":"backend"});
        assert!(
            nightwire_mesh::request(&url, &config::random()?, status.clone())
                .await
                .is_err()
        );
        let info = nightwire_mesh::request(&url, &secret, status.clone()).await?;
        assert_eq!(info["unified"], true);
        assert_eq!(info["independent"], true);
        let req =
            json!({"op":"send","id":"new:codex","request_id":"8".repeat(32),"prompt":"local"});
        let reply = nightwire_mesh::request(&url, &secret, req.clone()).await?;
        assert_eq!(reply["status"], "accepted");
        assert_eq!(
            nightwire_mesh::request(&url, &secret, req).await?["status"],
            "duplicate"
        );
        let mut dirs = fs::read_dir(pool)?;
        let run = dirs.next().unwrap()?.path();
        assert!(dirs.next().is_none());
        assert_eq!(
            fs::read_to_string(run.join("launch"))?,
            app.control.file_name().unwrap().to_str().unwrap()
        );
        assert!(handover::scan(&app.store, run.parent().unwrap())?.is_empty());
        assert_eq!(
            nightwire_mesh::request(&url, &secret, status).await?["local"],
            1
        );
        Ok(())
    }
    #[tokio::test]
    async fn restored_turn_keeps_token_and_late_receipt_without_replaying_input() -> Result<()> {
        let (dir, app, node) = fixture()?;
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.live.lock().unwrap().insert("100".into(), tx);
        let sessions = &app.runners.sessions;
        let saved = handover::Saved {
            dir: dir.path().into(),
            data: json!({"turn_key":"original"}),
        };
        sessions.started("100", "codex", Some(&saved));
        let mut follow = input("steer", 6);
        follow["steer"] = "original".into();
        assert_eq!(node.handle(follow.clone()).await?["status"], "steering");
        let Command::Steer(_, Some(mid)) = rx.try_recv().unwrap() else {
            panic!("steer missing")
        };
        sessions.finished("100");
        sessions.started("100", "codex", Some(&saved));
        sessions.event(
            "100",
            &Event::Steered(nightwire_agent::Receipt {
                client_id: "late".into(),
                message: Some(mid),
                sent: Instant::now(),
                accepted: Some(1),
                recorded: Some(2),
            }),
        );
        assert_eq!(node.handle(follow.clone()).await?["status"], "duplicate");
        assert_eq!(page(&node).await?["followups"][0]["state"], "recorded");
        sessions.finished("100");
        sessions.started("100", "codex", None);
        follow["request_id"] = "e".repeat(32).into();
        assert_eq!(node.handle(follow).await?["status"], "turn ended");
        assert!(rx.try_recv().is_err());
        Ok(())
    }

    #[tokio::test]
    async fn linked_messages_reach_the_existing_runner_and_both_discord_threads() -> Result<()> {
        let (dir, app, node) = fixture()?;
        app.store.bind_agent(
            "claude",
            "200",
            dir.path(),
            Some("other-session"),
            ("read", true),
            None,
        )?;
        let run = "c".repeat(32);
        app.runners.register("100", &dir.path().join(&run));
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.live.lock().unwrap().insert("200".into(), tx);
        app.runners.sessions.started("200", "claude", None);
        let msg = json!({"op":"agent_message","runner":run,"id":"linked:200","message":"hello from Codex","request_id":"d".repeat(32)});
        let response = node.handle(msg.clone()).await?;
        assert_eq!(response["status"], "steering");
        assert_eq!(response["discord_unconfirmed"], json!([]));
        assert_eq!(node.handle(msg).await?["duplicate"], true);
        let Command::Steer(prompt, Some(mid)) = rx.try_recv().unwrap() else {
            panic!("missing steer")
        };
        assert!(mid < 0 && prompt.contains("hello from Codex") && prompt.contains("linked:100"));
        assert!(rx.try_recv().is_err());
        let posts = app.api.mock.as_ref().unwrap().messages.lock().unwrap();
        for tid in ["100", "200"] {
            assert_eq!(
                posts
                    .iter()
                    .filter(
                        |(path, body)| path == &format!("POST channels/{tid}/messages")
                            && body["content"]
                                .as_str()
                                .unwrap()
                                .contains("hello from Codex")
                            && body["allowed_mentions"]["parse"] == json!([])
                    )
                    .count(),
                1
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn lock_scope_and_replacement_fence() -> Result<()> {
        let (dir, app, node) = fixture()?;
        let path = dir.path().join("supervisor.lock");
        let guard = lock(path.clone())?;
        assert!(lock(path.clone()).is_err());
        drop(guard);
        assert!(lock(path).is_ok());
        let mut request = input("send", 1);
        request["id"] = "linked:200".into();
        assert!(node.handle(request).await.is_err());
        app.draining.store(true, Ordering::Release);
        assert!(node.handle(input("send", 2)).await.is_err());
        assert!(app.live.lock().unwrap().is_empty());
        Ok(())
    }
}
