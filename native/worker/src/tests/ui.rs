//! Capture Discord at the REST boundary, including calls from spawned turn tasks.
use super::*;
use std::pin::Pin;
use std::sync::atomic::AtomicUsize;

type Script = Box<
    dyn FnOnce(
            mpsc::UnboundedReceiver<Command>,
            UnboundedSender<Event>,
        ) -> Pin<Box<dyn Future<Output = std::result::Result<(), String>> + Send>>
        + Send,
>;

pub struct MockDiscord {
    pub session_busy: AtomicBool,
    pub warmups: Mutex<Vec<(PathBuf, nightwire_agent::Access)>>,
    history: Mutex<Option<Value>>,
    pub stalled_edit: Mutex<
        Option<(
            tokio::sync::oneshot::Sender<()>,
            tokio::sync::oneshot::Receiver<()>,
        )>,
    >,
    gets: AtomicUsize,
    pub get_delay_ms: AtomicUsize,
    pub upload_delay_ms: AtomicUsize,
    pub ack_gate: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    parent_public: AtomicBool,
    guild: String,
    parent: String,
    pub(crate) messages: Mutex<Vec<(String, Value)>>,
    pub script: Mutex<Option<Script>>,
    fail: Mutex<Option<(&'static str, u16)>>,
}
impl MockDiscord {
    pub fn new(s: &Store) -> Self {
        Self {
            session_busy: AtomicBool::new(false),
            warmups: Default::default(),
            history: Default::default(),
            stalled_edit: Default::default(),
            gets: AtomicUsize::new(0),
            get_delay_ms: AtomicUsize::new(0),
            upload_delay_ms: AtomicUsize::new(0),
            ack_gate: Default::default(),
            parent_public: AtomicBool::new(false),
            guild: s.guild.clone(),
            parent: s.parent.clone(),
            messages: Default::default(),
            script: Default::default(),
            fail: Default::default(),
        }
    }
    pub fn reply(&self, method: &Method, path: &str, data: &Value) -> Result<Value> {
        if method == Method::GET {
            if path == "channels/100/messages?limit=100" {
                return Ok(json!([]));
            }
            if path.starts_with("channels/100/messages?after=") {
                return Ok(self.history.lock().unwrap().clone().unwrap());
            }
            self.gets.fetch_add(1, Ordering::Relaxed);
            if path == format!("channels/{}", self.parent) {
                let deny = if self.parent_public.load(Ordering::Relaxed) {
                    "0"
                } else {
                    "1024"
                };
                return Ok(
                    json!({"type":0,"id":self.parent,"guild_id":self.guild,"permission_overwrites":[{"type":0,"id":self.guild,"deny":deny}]}),
                );
            }
            let id = match path {
                "channels/100" => "100",
                "channels/200" => "200",
                _ => panic!("Unexpected GET {path}"),
            };
            return Ok(
                json!({"type":11,"id":id,"guild_id":self.guild,"parent_id":self.parent,"thread_metadata":{"locked":false}}),
            );
        }
        if let Some(text) = data["content"].as_str() {
            assert!(!text.trim().is_empty() && text.encode_utf16().count() <= 2000);
            assert!(data["allowed_mentions"]["parse"] == json!([]) || !text.contains('@'));
        }
        if let Some(rows) = data["components"].as_array() {
            assert!(rows.len() <= 5);
            for row in rows {
                let buttons = row["components"].as_array().unwrap();
                assert!((1..=5).contains(&buttons.len()));
                for b in buttons {
                    assert!(b["custom_id"].as_str().unwrap().encode_utf16().count() <= 100);
                    if let Some(label) = b["label"].as_str() {
                        assert!(label.encode_utf16().count() <= 80);
                    }
                }
            }
        }
        let route = format!("{method} {path}");
        let mut fault = self.fail.lock().unwrap();
        if let Some((target, status)) = *fault
            && route == target
        {
            *fault = None;
            anyhow::bail!("Discord HTTP {status}");
        }
        let mut messages = self.messages.lock().unwrap();
        messages.push((route, data.clone()));
        if path == format!("channels/{}/threads", self.parent) {
            return Ok(json!({"id":"100"}));
        }
        Ok(json!({"id":messages.len().to_string()}))
    }
}

const POST: &str = "POST channels/100/messages";
const EDIT: &str = "PATCH channels/100/messages/1";
#[tokio::test]
async fn blocked_progress_cannot_block_answer_or_overwrite_completion() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    let (started, wait_for_edit) = tokio::sync::oneshot::channel();
    let (release, blocked) = tokio::sync::oneshot::channel();
    *ui.mock().stalled_edit.lock().unwrap() = Some((started, blocked));
    ui.script(|_, tx| async move {
        tx.send(Event::Progress("Reading".into())).unwrap();
        wait_for_edit.await.unwrap();
        for i in 0..100 {
            tx.send(Event::Progress(format!("Activity {i}"))).unwrap();
        }
        tx.send(Event::Answer("Result".into())).unwrap();
        Ok(())
    });
    ui.start()?;
    ui.until(|| {
        ui.posts().iter().any(|(path, p)| {
            path == POST && p["content"].as_str().unwrap_or("").ends_with("Result")
        })
    })
    .await;
    release.send(()).unwrap();
    ui.idle().await;
    let posts = ui.posts();
    let edits: Vec<_> = posts.iter().filter(|(path, _)| path == EDIT).collect();
    assert_eq!(edits.len(), 2);
    assert!(edits[0].1["content"].as_str().unwrap().ends_with("Reading"));
    assert!(
        edits[1].1["content"]
            .as_str()
            .unwrap()
            .contains("🟢 Complete")
    );
    assert_eq!(edits[1].1["components"], json!([]));
    Ok(())
}
struct Ui {
    app: Arc<App>,
    _dir: tempfile::TempDir,
}

#[tokio::test]
async fn runner_rejoins_original_card_and_buffers_across_update() -> Result<()> {
    check_card_handoff("codex").await?;
    check_card_handoff("claude").await
}

async fn check_card_handoff(agent: &str) -> Result<()> {
    let ui = Ui::new(agent, "read", None)?;
    let app = &ui.app;
    let root = ui._dir.path().join("runners");
    let dir = root.join("a".repeat(32));
    fs::create_dir_all(&dir)?;
    let s = &app.store;
    let req = s.turn("100", "original".into())?.request;
    runner::prepare(&dir, agent, "solo", &req, "100", &s.file)?;
    let meta = json!({"thread":"100","agent":agent,"strategy":"solo","card":"1","began":epoch()-30,"identity":[s.owner,s.guild,s.parent]});
    fs::write(dir.join("turn.json"), serde_json::to_vec(&meta)?)?;
    fs::write(dir.join("started"), [])?;
    let old = Ui::new(agent, "read", None)?;
    let (sender, _rx) = mpsc::unbounded_channel();
    old.app.live.lock().unwrap().insert("100".into(), sender);
    assert!(!old.app.begin_handoff(true)); // No runner yet, e.g. approval.
    old.app.runners.register("100", &dir);
    assert!(!old.app.begin_handoff(false)); // Legacy restart waits.
    let event = old.app.runners.gate.read().await;
    assert!(!old.app.begin_handoff(true)); // An event is being delivered.
    drop(event);
    assert!(old.app.begin_handoff(true));
    fs::write(dir.join("detach"), [])?;
    fs::write(dir.join("detached"), [])?;
    let db = rusqlite::Connection::open(dir.join("mailbox.sqlite"))?;
    handover::restore(app, handover::scan(s, &root)?)?;
    ui.until(|| app.cards.lock().unwrap().contains_key("100"))
        .await;
    assert_eq!(app.cards.lock().unwrap()["100"], "1");
    let page = json!([{"id":"101","type":0,"channel_id":"100","author":{"id":s.owner},"content":"steer after update"}]);
    recovery::process_page(app, "100", 100, page).await?;
    ui.until(|| {
        db.query_row("SELECT count(*) FROM commands", [], |r| r.get::<_, i64>(0))
            .unwrap()
            == 1
    })
    .await;
    db.execute("DELETE FROM commands", [])?;
    db.execute(
        "INSERT INTO events(body,choice) VALUES(?,0)",
        [serde_json::to_vec(&Event::Answer(
            "finished during update".into(),
        ))?],
    )?;
    db.execute("INSERT INTO finished VALUES(1)", [])?;
    ui.idle().await;
    assert_eq!(s.last("100")?, "finished during update");
    assert!(ui.posts().iter().any(|(route, _)| route == EDIT));
    assert_eq!(
        ui.posts().iter().filter(|(route, _)| route == POST).count(),
        1
    );
    assert!(handover::scan(s, &root)?.is_empty());
    assert!(!dir.join("launch").exists());
    if agent == "claude" {
        assert!(ui.posts().iter().any(|(route, data)| {
            route == EDIT
                && data["content"]
                    .as_str()
                    .is_some_and(|s| s.contains("claude-fixture") && s.contains("medium effort"))
        }));
    }
    Ok(())
}
impl Ui {
    fn new(agent: &str, mode: &str, notify: Option<bool>) -> Result<Self> {
        let (dir, s) = fixture();
        s.bind_agent(agent, "100", dir.path(), None, (mode, true), notify)?;
        let mut app = test_app(s, dir.path(), "100", mpsc::unbounded_channel().0);
        app.live.get_mut().unwrap().clear();
        app.cards.get_mut().unwrap().clear();
        Ok(Self {
            app: Arc::new(app),
            _dir: dir,
        })
    }
    fn mock(&self) -> &MockDiscord {
        self.app.api.mock.as_ref().unwrap()
    }
    fn pair() -> Result<Self> {
        let ui = Self::new("codex", "read", None)?;
        ui.app
            .store
            .bind_agent("codex", "200", ui._dir.path(), None, ("read", true), None)?;
        Ok(ui)
    }
    async fn message(&self, tid: &str, id: &str, text: &str) -> Result<()> {
        let mut message = self.interaction();
        message["type"] = json!(0);
        message["id"] = json!(id);
        message["channel_id"] = json!(tid);
        message["content"] = json!(text);
        self.app.clone().handle("MESSAGE_CREATE", &message).await
    }
    fn posts(&self) -> Vec<(String, Value)> {
        self.mock().messages.lock().unwrap().clone()
    }
    fn script<F: Future<Output = std::result::Result<(), String>> + Send + 'static>(
        &self,
        f: impl FnOnce(mpsc::UnboundedReceiver<Command>, UnboundedSender<Event>) -> F + Send + 'static,
    ) {
        *self.mock().script.lock().unwrap() = Some(Box::new(move |rx, tx| Box::pin(f(rx, tx))));
    }
    fn start(&self) -> Result<()> {
        self.app.submit("100".into(), "task".into(), None)
    }
    async fn until(&self, ready: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            // Let immediate work finish first, then avoid spinning on SQLite
            // and cloning transcripts while background tasks are waiting.
            if !ready() {
                tokio::task::yield_now().await;
            }
            while !ready() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("Timed out. Transcript: {:?}", self.posts()));
    }
    async fn idle(&self) {
        self.until(|| self.app.live.lock().unwrap().is_empty())
            .await;
        assert!(self.app.cards.lock().unwrap().is_empty());
    }
    fn interaction(&self) -> Value {
        let s = &self.app.store;
        json!({"id":"test","token":"dummy","application_id":"app","guild_id":s.guild,"member":{"user":{"id":s.owner}},"channel_id":"100"})
    }
    async fn click(&self, mid: usize, button: usize, owner: bool) -> Result<()> {
        let mut v = self.interaction();
        if !owner {
            v["member"]["user"]["id"] = json!("stranger");
        }
        v["type"] = json!(3);
        v["message"] = json!({"id":mid.to_string()});
        v["data"] = self.posts()[mid - 1].1["components"][0]["components"][button].clone();
        self.app.clone().handle("INTERACTION_CREATE", &v).await
    }
    async fn slash(&self, name: &str) -> Result<()> {
        let mut v = self.interaction();
        v["type"] = json!(2);
        v["data"] = json!({"name":name});
        self.app.clone().handle("INTERACTION_CREATE", &v).await
    }
    fn state(&self) -> String {
        self.app
            .store
            .db()
            .unwrap()
            .query_row("SELECT state FROM activity WHERE tid='100'", [], |r| {
                r.get(0)
            })
            .unwrap()
    }
}
#[tokio::test]
async fn stalled_progress_allows_parallel_completion_and_live_steering() -> Result<()> {
    let ui = Ui::pair()?;
    let (started, editing) = tokio::sync::oneshot::channel();
    let (release, blocked) = tokio::sync::oneshot::channel();
    *ui.mock().stalled_edit.lock().unwrap() = Some((started, blocked));
    ui.script(|mut rx, tx| async move {
        tx.send(Event::Progress("Reading".into())).unwrap();
        assert!(matches!(rx.recv().await, Some(Command::Steer(text, Some(301))) if text == "first follow-up"));
        tx.send(Event::Commentary("First follow-up received.".into())).unwrap();
        assert!(matches!(rx.recv().await, Some(Command::Steer(text, Some(303))) if text == "second follow-up"));
        tx.send(Event::Answer("First result".into())).unwrap();
        Ok(())
    });
    ui.message("100", "101", "first task").await?;
    tokio::time::timeout(Duration::from_secs(5), editing).await??;

    // Keep the first PATCH blocked until both threads have delivered output.
    ui.script(|mut rx, tx| async move {
        assert!(matches!(rx.recv().await, Some(Command::Steer(text, Some(302))) if text == "other follow-up"));
        tx.send(Event::Answer("Other result".into())).unwrap();
        Ok(())
    });
    ui.message("200", "201", "other task").await?;
    ui.message("100", "301", "first follow-up").await?;
    ui.message("200", "302", "other follow-up").await?;
    ui.until(|| !ui.app.live.lock().unwrap().contains_key("200"))
        .await;
    assert_eq!(ui.app.store.last("200")?, "Other result");
    assert!(ui.posts().iter().any(|(route, body)| {
        route == "POST channels/200/messages"
            && body["content"]
                .as_str()
                .is_some_and(|s| s.ends_with("Other result"))
    }));
    ui.message("100", "303", "second follow-up").await?;
    ui.until(|| {
        ui.posts().iter().any(|(route, body)| {
            route == POST
                && body["content"]
                    .as_str()
                    .is_some_and(|s| s.ends_with("First result"))
        })
    })
    .await;
    release.send(()).unwrap();
    ui.idle().await;
    assert_eq!(ui.app.store.last("100")?, "First result");
    for tid in ["100", "200"] {
        assert_eq!(ui.app.store.pending(tid)?, 0);
    }
    Ok(())
}

#[tokio::test]
async fn stopping_one_active_thread_keeps_other_thread_steerable() -> Result<()> {
    let ui = Ui::pair()?;
    ui.script(|mut rx, tx| async move {
        assert!(matches!(rx.recv().await, Some(Command::Stop)));
        tx.send(Event::Stopped).unwrap();
        Ok(())
    });
    ui.message("100", "101", "stop me").await?;
    ui.until(|| ui.mock().script.lock().unwrap().is_none())
        .await;
    ui.script(|mut rx, tx| async move {
        assert!(
            matches!(rx.recv().await, Some(Command::Steer(text, Some(202))) if text == "keep going")
        );
        tx.send(Event::Answer("Still working".into())).unwrap();
        Ok(())
    });
    ui.message("200", "201", "keep me").await?;
    ui.until(|| ui.mock().script.lock().unwrap().is_none())
        .await;
    for tid in ["100", "200"] {
        ui.app.store.enqueue(tid, "queued")?;
    }
    ui.click(1, 0, true).await?;
    ui.until(|| !ui.app.live.lock().unwrap().contains_key("100"))
        .await;
    assert_eq!(ui.state(), "Stopped");
    assert_eq!(ui.app.store.pending("100")?, 0);
    assert_eq!(ui.app.store.pending("200")?, 1);
    assert!(ui.app.live.lock().unwrap().contains_key("200"));
    ui.message("200", "202", "keep going").await?;
    ui.idle().await;
    assert_eq!(ui.app.store.last("200")?, "Still working");
    assert_eq!(ui.app.store.pending("200")?, 1);
    Ok(())
}

#[tokio::test]
async fn slash_verifies_during_ack_without_running_the_command_early() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    let (release, wait) = tokio::sync::oneshot::channel();
    *ui.mock().ack_gate.lock().unwrap() = Some(wait);
    let (result, ()) = tokio::join!(ui.slash("health"), async {
        ui.until(|| ui.mock().gets.load(Ordering::Relaxed) == 2)
            .await;
        assert!(ui.posts().is_empty());
        release.send(()).unwrap();
    });
    result?;
    assert_eq!(ui.mock().gets.load(Ordering::Relaxed), 2);
    assert_eq!(ui.posts()[0].1["type"], 5);
    assert!(
        ui.posts().last().unwrap().1["content"]
            .as_str()
            .unwrap()
            .contains("System health")
    );
    Ok(())
}

#[tokio::test]
async fn only_idle_solo_supported_agents_prewarm() -> Result<()> {
    for (agent, mode, active, expected) in [
        ("codex", "read", false, 1),
        ("codex", "read", true, 0),
        ("codex", "ask", false, 0),
        ("koji", "read", false, 0),
        ("claude", "read", false, 1),
        ("claude", "read", true, 0),
        ("claude", "ask", false, 0),
    ] {
        let ui = Ui::new(agent, mode, None)?;
        if active {
            ui.app
                .live
                .lock()
                .unwrap()
                .insert("100".into(), mpsc::unbounded_channel().0);
        }
        let s = &ui.app.store;
        ui.app
            .typing(&json!({"guild_id":s.guild,"user_id":s.owner,"channel_id":"100"}));
        ui.until(|| ui.mock().gets.load(Ordering::Relaxed) == 2)
            .await;
        assert_eq!(ui.mock().warmups.lock().unwrap().len(), expected);
        assert!(ui.posts().is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn typing_and_text_delta_hide_discord_verification_latency() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    ui.app
        .store
        .db()?
        .execute_batch(include_str!("../schema.sql"))?;
    let gets = || ui.mock().gets.load(Ordering::Relaxed);
    let s = &ui.app.store;
    let typing = json!({"guild_id":s.guild,"user_id":s.owner,"channel_id":"100"});
    for field in ["guild_id", "user_id", "channel_id"] {
        let mut invalid = typing.clone();
        invalid[field] = json!("unknown");
        ui.app.typing(&invalid);
    }
    tokio::task::yield_now().await;
    assert_eq!(gets(), 0);
    ui.mock().get_delay_ms.store(200, Ordering::Relaxed);
    let db = s.db()?;
    for warm in [false, true] {
        ui.app.api.channels.clear();
        let before = gets();
        if warm {
            ui.app.typing(&typing);
            ui.app.typing(&typing);
            ui.until(|| gets() == before + 2).await;
        }
        let (ready, started) = tokio::sync::oneshot::channel();
        let (draft, wait) = tokio::sync::oneshot::channel();
        let (done, finish) = tokio::sync::oneshot::channel();
        ui.script(move |_, tx| async move {
            ready.send(()).unwrap();
            wait.await.unwrap();
            if warm {
                tx.send(Event::TextStarted).unwrap();
            }
            finish.await.unwrap();
            tx.send(Event::Answer("final".into())).unwrap();
            Ok(())
        });
        let intake_gets = gets();
        let start = Instant::now();
        ui.message("100", if warm { "102" } else { "101" }, "test")
            .await?;
        let elapsed = start.elapsed();
        assert_eq!(gets() - intake_gets, if warm { 0 } else { 2 });
        assert_eq!(gets(), before + 2);
        started.await?;
        ui.app.api.channels.clear();
        draft.send(()).unwrap();
        if warm {
            ui.until(|| gets() == before + 4).await;
        }
        let final_start = Instant::now();
        done.send(()).unwrap();
        ui.idle().await;
        eprintln!(
            "typing={warm} intake={elapsed:?} delivery through idle={:?}",
            final_start.elapsed()
        );
        assert_eq!(gets(), before + 4);
        assert_eq!(ui.state(), "Done");
        // Intake telemetry commits on a separate blocking task. Wait for
        // each sample before submitting the next so row order is meaningful.
        ui.until(|| {
            db.query_row(
                "SELECT count(*) FROM metrics WHERE name='intake_check'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .ok()
                == Some(if warm { 2 } else { 1 })
        })
        .await;
    }
    let times = db
        .prepare("SELECT value FROM metrics WHERE name='intake_check' ORDER BY rowid")?
        .query_map([], |r| r.get::<_, f64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(times.len(), 2);
    // Count requests above to prove the warm path avoided network delay.
    // Wall time can include unrelated scheduling pauses on a busy builder.
    assert!(
        times[0] >= 0.2 && times[1].is_finite() && times[1] >= 0.,
        "{times:?}"
    );
    Ok(())
}

#[tokio::test]
async fn revoked_channel_cannot_use_warm_delivery_path() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    let api = &ui.app.api;
    let store = &ui.app.store;
    let gets = || ui.mock().gets.load(Ordering::Relaxed);
    api.check(store, "100").await?;
    assert_eq!(gets(), 2);
    api.channels
        .observe(Some("THREAD_UPDATE"), &json!({"id":"100"}));
    api.check(store, "100").await?;
    assert_eq!(gets(), 3, "only the changed thread should refresh");
    ui.mock().parent_public.store(true, Ordering::Relaxed);
    api.channels
        .observe(Some("CHANNEL_UPDATE"), &json!({"id":store.parent}));
    for _ in 0..2 {
        assert!(api.send(store, "100", "private", false).await.is_err());
    }
    assert!(ui.posts().is_empty());
    assert_eq!(gets(), 5, "failed checks must not populate the cache");
    ui.mock().parent_public.store(false, Ordering::Relaxed);
    api.channels.observe(Some("RESUMED"), &Value::Null);
    api.send(store, "100", "restored", false).await?;
    assert_eq!(gets(), 7);
    assert_eq!(ui.posts().len(), 1);
    Ok(())
}

// Count actual REST calls instead of timing the host's scheduler or disk. The
// current-thread executor keeps the spawned turn behind the intake boundary.
#[tokio::test]
async fn discord_rest_budget_per_turn() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    let gets = || ui.mock().gets.load(Ordering::Relaxed);
    let mut samples = vec![];
    for mid in ["101", "102"] {
        let (started, dispatched) = tokio::sync::oneshot::channel();
        let (finish, wait) = tokio::sync::oneshot::channel();
        ui.script(move |_, tx| async move {
            started.send(()).unwrap();
            wait.await.unwrap();
            tx.send(Event::Answer("Done.".into())).unwrap();
            Ok(())
        });
        let mut msg = ui.interaction();
        msg["type"] = json!(0);
        msg["id"] = json!(mid);
        msg["content"] = json!("hello");
        let before = gets();
        let writes = ui.posts().len();
        ui.app.clone().handle("MESSAGE_CREATE", &msg).await?;
        let intake = gets();
        tokio::time::timeout(Duration::from_secs(5), dispatched).await??;
        let dispatch = gets();
        assert_eq!(ui.posts().len() - writes, 1, "missing working card");
        finish.send(()).unwrap();
        ui.idle().await;
        assert_eq!(ui.state(), "Done");
        samples.push((
            intake - before,
            dispatch - intake,
            gets() - dispatch,
            ui.posts().len() - writes,
        ));
    }
    eprintln!("(intake GET, dispatch GET, completion GET, total writes) cold/warm: {samples:?}");
    assert_eq!(samples, [(2, 0, 0, 3), (0, 0, 0, 3)]);
    Ok(())
}

#[tokio::test]
async fn discord_turn_transcript() -> Result<()> {
    let ui = Ui::new("codex", "ask", Some(true))?;
    fs::write(
        ui.app.store.file.with_file_name("codex-test.toml"),
        "model='configured-model'\nmodel_reasoning_effort='medium'",
    )?;
    ui.app
        .store
        .db()?
        .execute("UPDATE prefs SET effort='high' WHERE tid='100'", [])?;
    ui.script(|_, tx| async move {
        tx.send(Event::AgentSettings(
            Some("test-model".into()),
            Some("medium".into()),
        ))
        .unwrap();
        tx.send(Event::Commentary("Checking.".into())).unwrap();
        tx.send(Event::Answer("Done.".into())).unwrap();
        Ok(())
    });
    ui.start()?;
    ui.until(|| ui.app.waiting("100")).await;
    let posts = ui.posts();
    assert_eq!(posts.len(), 3);
    assert_eq!(posts[0].0, POST);
    assert!(
        posts[0].1["content"]
            .as_str()
            .unwrap()
            .contains("`configured-model` · high effort")
    );
    assert_eq!(
        posts[0].1["components"][0]["components"][0]["custom_id"],
        "turn:stop"
    );
    assert!(
        posts[1].1["content"]
            .as_str()
            .unwrap()
            .contains("**Waiting for your decision**")
    );
    assert_eq!(
        posts[2].1["allowed_mentions"]["users"],
        json!([ui.app.store.owner])
    );
    ui.click(3, 0, false).await?;
    assert!(ui.app.waiting("100"));
    ui.click(3, 0, true).await?;
    ui.idle().await;
    let posts = ui.posts();
    assert_eq!(posts[3].1["type"], 6);
    assert_eq!(posts[4].0, "PATCH channels/100/messages/3");
    assert_eq!(posts[4].1["content"], "Selected · Allow once");
    assert_eq!(posts[4].1["components"], json!([]));
    assert_eq!(posts[5].0, EDIT);
    assert_eq!(posts[6].1["content"], "**🔷 Codex · Update**\nChecking.");
    assert_eq!(posts[7].0, EDIT);
    assert!(
        posts[7].1["content"]
            .as_str()
            .unwrap()
            .contains("`test-model` · medium effort")
    );
    assert_eq!(posts[7].1["components"], json!([]));
    assert!(
        posts[7].1["content"]
            .as_str()
            .unwrap()
            .contains("🟢 Complete")
    );
    assert_eq!(
        posts[8].1["content"],
        format!("<@{}> **🔷 Codex**\nDone.", ui.app.store.owner)
    );
    assert_eq!(ui.state(), "Done");
    ui.slash("resend").await?;
    let posts = ui.posts();
    assert_eq!(posts[10].1["content"], "**🔷 Codex**\nDone.");
    assert_eq!(posts[10].1["allowed_mentions"]["users"], json!([]));
    Ok(())
}

#[tokio::test]
async fn deny_and_stop_before_approval_never_dispatch() -> Result<()> {
    for (mid, index, result) in [
        (3, 1, "Selected · Deny"),
        (1, 0, "Closed without approval."),
    ] {
        let ui = Ui::new("codex", "ask", None)?;
        ui.start()?;
        ui.until(|| ui.app.waiting("100")).await;
        ui.click(mid, index, true).await?;
        ui.idle().await;
        assert_eq!(ui.state(), "Stopped");
        assert!(
            ui.posts()
                .iter()
                .any(|(_, p)| p["content"] == result && p["components"] == json!([]))
        );
        ui.click(3, 0, true).await?;
        assert_eq!(ui.posts().last().unwrap().1["data"]["flags"], 64);
    }
    Ok(())
}

#[tokio::test]
async fn deleted_card_replaced_and_only_current_stop_clears_queue() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    *ui.mock().fail.lock().unwrap() = Some((EDIT, 404));
    ui.script(|mut rx, tx| async move {
        tx.send(Event::Progress("Running a command…".into()))
            .unwrap();
        assert!(matches!(rx.recv().await, Some(Command::Stop)));
        tx.send(Event::Stopped).unwrap();
        Ok(())
    });
    ui.start()?;
    ui.until(|| ui.posts().len() >= 2).await;
    assert_eq!(ui.posts()[1].0, POST);
    assert!(
        ui.posts()[1].1["content"]
            .as_str()
            .unwrap()
            .ends_with("> Running a command…")
    );
    ui.app.store.enqueue("100", "later")?;
    ui.click(1, 0, true).await?;
    ui.click(2, 0, false).await?;
    assert_eq!(ui.app.store.pending("100")?, 1);
    ui.click(2, 0, true).await?;
    ui.idle().await;
    assert_eq!(ui.app.store.pending("100")?, 0);
    assert_eq!(ui.state(), "Stopped");
    let posts = ui.posts();
    let (path, body) = posts.last().unwrap();
    assert_eq!(path, "PATCH channels/100/messages/2");
    assert!(body["content"].as_str().unwrap().contains("⚪ Stopped"));
    assert_eq!(body["components"], json!([]));
    Ok(())
}

#[tokio::test]
async fn final_delivery_tracks_first_post_and_separate_upload_totals() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    let db = ui.app.store.db()?;
    db.execute_batch(include_str!("../schema.sql"))?;
    let count = |key: &str| {
        db.query_row("SELECT count(*) FROM metrics WHERE name=?", [key], |r| {
            r.get::<_, i64>(0)
        })
    };
    let last = |key: &str| {
        db.query_row(
            "SELECT value FROM metrics WHERE name=? ORDER BY rowid DESC LIMIT 1",
            [key],
            |r| r.get::<_, f64>(0),
        )
    };
    delivery::send(&ui.app, "100", "Simple answer", false, Instant::now()).await?;
    assert_eq!(count("delivery_plain")?, 1);
    assert_eq!(count("delivery_upload")?, 0);
    assert!(last("delivery_format")? > 0. && last("delivery_api")? > 0.);
    let dir = ui._dir.path();
    fs::write(dir.join("a.mp4"), b"video")?;
    fs::write(dir.join("b.mp4"), b"video")?;
    ui.mock().upload_delay_ms.store(50, Ordering::Relaxed);
    let folder = dir.display().to_string().replace('\\', "/");
    let answer = format!(
        "{} [A]({folder}/a.mp4) [B]({folder}/b.mp4)",
        "text ".repeat(600)
    );
    *ui.mock().fail.lock().unwrap() = Some(("POST mock-upload", 413));
    delivery::send(&ui.app, "100", &answer, false, Instant::now()).await?;
    assert_eq!(count("delivery_first")?, 2);
    assert_eq!(count("delivery_files")?, 1);
    assert_eq!(count("delivery_upload")?, 1);
    assert_eq!(last("delivery_upload_errors")?, 1.);
    assert!(last("delivery_upload")? >= 0.1);
    assert!(last("delivery")? - last("delivery_first")? >= 0.1);
    assert!(ui.app.health(1)?.contains("First Discord post"));
    Ok(())
}

#[tokio::test]
async fn failed_delivery_recovers_latest_answer_through_slash_resend() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    let db = ui.app.store.db()?;
    db.execute_batch(include_str!("../schema.sql"))?;
    ui.app.store.save("100", "old")?;
    let (go, wait) = tokio::sync::oneshot::channel();
    ui.script(|_, tx| async move {
        wait.await.unwrap();
        tx.send(Event::Answer("new".into())).unwrap();
        Ok(())
    });
    ui.start()?;
    ui.until(|| !ui.posts().is_empty()).await;
    *ui.mock().fail.lock().unwrap() = Some((POST, 503));
    go.send(()).unwrap();
    ui.idle().await;
    assert!(ui.state().contains("/resend"));
    assert_eq!(ui.app.store.last("100")?, "new");
    assert!(
        ui.posts().last().unwrap().1["content"]
            .as_str()
            .unwrap()
            .contains("/resend")
    );
    ui.slash("resend").await?;
    assert_eq!(ui.state(), "Done");
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM metrics WHERE name IN ('delivery','delivery_first')",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM metrics WHERE name='delivery_failed'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    assert!(ui.posts().iter().any(|(route, p)| route == POST
        && p["content"] == "**🔷 Codex**\nnew"
        && p["flags"] == 4100));
    Ok(())
}

#[tokio::test]
async fn question_buttons_select_original_label_once() -> Result<()> {
    let ui = Ui::new("koji", "read", None)?;
    let long = "🌕".repeat(46);
    let expected = long.clone();
    let receipt = format!("Selected · {long}");
    ui.script(move |_, tx| async move {
        let (send, recv) = tokio::sync::oneshot::channel();
        tx.send(Event::Choice(
            format!("Choose\n1. A\n2. {long}"),
            vec!["A".into(), long],
            send,
        ))
        .unwrap();
        assert_eq!(recv.await.unwrap(), expected);
        tx.send(Event::Answer("Done.".into())).unwrap();
        Ok(())
    });
    ui.start()?;
    ui.until(|| ui.app.waiting("100")).await;
    assert_eq!(
        ui.posts()[2].1["components"][0]["components"][1]["label"],
        "2"
    );
    ui.click(3, 1, true).await?;
    ui.idle().await;
    assert!(
        ui.posts()
            .iter()
            .any(|(_, p)| p["content"] == receipt && p["components"] == json!([]))
    );
    ui.click(3, 0, true).await?;
    assert_eq!(ui.posts().last().unwrap().1["data"]["flags"], 64);
    Ok(())
}

#[tokio::test]
async fn agent_failure_alerts_only_when_requested() -> Result<()> {
    for (agent, label, notify) in [
        ("codex", "🔷 Codex", None),
        ("claude", "🔶 Claude", Some(false)),
        ("koji", "🟣 Koji", Some(true)),
    ] {
        let ui = Ui::new(agent, "read", notify)?;
        ui.script(|_, _| async { Err("private error".into()) });
        ui.start()?;
        ui.idle().await;
        let posts = ui.posts();
        assert_eq!(posts.len(), 3);
        assert!(
            posts[1].1["content"]
                .as_str()
                .unwrap()
                .starts_with(&format!("**{label}**  ·  🔴 Failed"))
        );
        assert_eq!(posts[1].1["components"], json!([]));
        assert_eq!(
            posts[2].1["content"].as_str().unwrap().starts_with("<@"),
            notify == Some(true)
        );
        assert!(!format!("{posts:?}").contains("private error"));
        assert_eq!(ui.state(), "Failed");
    }
    Ok(())
}

#[tokio::test]
async fn claude_card_updates_and_edits_receipt() -> Result<()> {
    let ui = Ui::new("claude", "read", None)?;
    ui.app.store.db()?.execute(
        "UPDATE prefs SET model='claude-test',effort='medium' WHERE tid='100'",
        [],
    )?;
    ui.script(|mut rx, tx| async move {
        assert!(matches!(
            rx.recv().await,
            Some(Command::Steer(_, Some(131)))
        ));
        tx.send(Event::AgentSettings(
            Some("claude-actual".into()),
            Some("high".into()),
        ))
        .unwrap();
        for recorded in [None, Some(110)] {
            tx.send(Event::Steered(nightwire_agent::Receipt {
                client_id: "claude:synthetic".into(),
                message: Some(131),
                accepted: Some(100),
                recorded,
                sent: Instant::now(),
            }))
            .unwrap();
        }
        tx.send(Event::Commentary("Checking.".into())).unwrap();
        tx.send(Event::Answer("done".into())).unwrap();
        Ok(())
    });
    ui.start()?;
    ui.message("100", "131", "follow-up").await?;
    ui.idle().await;
    let posts = ui.posts();
    let has = |p: &Value, s: &str| p["content"].as_str().is_some_and(|v| v.contains(s));
    assert!(has(&posts[0].1, "claude-test") && has(&posts[0].1, "medium effort"));
    assert!(has(&posts[1].1, "Sent to Claude") && has(&posts[1].1, "unconfirmed"));
    assert_eq!(posts[2].0, "PATCH channels/100/messages/2");
    assert!(has(&posts[2].1, "Acknowledged") && has(&posts[2].1, "Action unverified"));
    assert!(
        posts
            .iter()
            .any(|(_, p)| has(p, "Claude") && has(p, "Update") && has(p, "Checking."))
    );
    assert!(
        posts
            .iter()
            .any(|(_, p)| has(p, "Complete") && has(p, "claude-actual") && has(p, "high effort"))
    );
    Ok(())
}
#[tokio::test]
async fn followups_edit_only_their_own_silent_reply() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    ui.script(|mut rx, tx| async move {
        for expected in [131,132] {
            assert!(matches!(rx.recv().await,Some(Command::Steer(text,Some(mid))) if mid==expected && text=="follow-up"));
        }
        for (mid, recorded) in [(131, None), (132, Some(110)), (131, Some(111))] {
            tx.send(Event::Steered(nightwire_agent::Receipt {
                client_id: format!("test-{mid}"),
                message: Some(mid),
                accepted: Some(100),
                recorded,
                sent: Instant::now(),
            }))
            .unwrap();
        }
        tx.send(Event::Answer("done".into())).unwrap();
        Ok(())
    });
    ui.start()?;
    for id in ["131", "131", "132"] {
        let mut msg = ui.interaction();
        msg["id"] = json!(id);
        msg["type"] = json!(0);
        msg["content"] = json!("follow-up");
        ui.app.clone().handle("MESSAGE_CREATE", &msg).await?;
    }
    ui.idle().await;
    let posts = ui.posts();
    for (index, mid) in [(1, "131"), (2, "132")] {
        assert_eq!(posts[index].0, POST);
        assert_eq!(posts[index].1["message_reference"]["message_id"], mid);
        assert_eq!(posts[index].1["allowed_mentions"]["replied_user"], false);
        assert_eq!(posts[index].1["flags"], 4100);
    }
    assert_eq!(
        posts[1].1["content"],
        "↪ Codex accepted <t:100:T> · Turn entry unconfirmed"
    );
    assert_eq!(
        posts[2].1["content"],
        "↪ Codex accepted <t:100:T> · Recorded in this turn <t:110:T> · Action unverified"
    );
    assert_eq!(posts[3].0, "PATCH channels/100/messages/2");
    assert_eq!(
        posts[3].1["content"],
        "↪ Codex accepted <t:100:T> · Recorded in this turn <t:111:T> · Action unverified"
    );
    Ok(())
}
#[tokio::test]
async fn transient_final_edit_does_not_leave_working_card() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    *ui.mock().fail.lock().unwrap() = Some((EDIT, 503));
    ui.script(|_, tx| async move {
        tx.send(Event::Answer("done".into())).unwrap();
        Ok(())
    });
    ui.start()?;
    ui.idle().await;
    let posts = ui.posts();
    assert_eq!(posts.len(), 3);
    assert_eq!(posts[1].0, EDIT);
    assert_eq!(posts[1].1["components"], json!([]));
    assert!(posts[1].1["content"].as_str().unwrap().contains("Complete"));
    Ok(())
}
#[tokio::test]
async fn discord_reply_quotes_only_direct_same_thread_parent_when_steering() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    let app = &ui.app;
    app.recovery.bot.set("42".into()).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    app.live.lock().unwrap().insert("100".into(), tx);
    let mut msg = json!({"id":"101","channel_id":"100","guild_id":app.store.guild,"author":{"id":app.store.owner},"type":19,"content":"choose this",
        "message_reference":{"channel_id":"100","message_id":"95"},
        "referenced_message":{"id":"95","channel_id":"100","author":{"id":"42","bot":true},"content":"**🔷 Codex**\nOption B","referenced_message":{"content":"nested"}}});
    app.clone().handle("MESSAGE_CREATE", &msg).await?;
    let Command::Steer(text, Some(101)) = rx.try_recv()? else {
        panic!()
    };
    assert!(text.contains("Replying to 🔷 Codex"));
    assert!(text.ends_with("> Option B\n\nchoose this"));
    assert!(!text.contains("nested"));
    msg["id"] = json!("102");
    msg["referenced_message"]["channel_id"] = json!("200");
    app.clone().handle("MESSAGE_CREATE", &msg).await?;
    assert!(
        matches!(rx.try_recv()?,Command::Steer(t,_) if !t.contains("Option B") && t.ends_with("choose this"))
    );
    msg["id"] = json!("103");
    msg["referenced_message"] = Value::Null;
    app.clone().handle("MESSAGE_CREATE", &msg).await?;
    assert!(
        matches!(rx.try_recv()?,Command::Steer(t,_) if t.contains("unavailable") && t.ends_with("choose this"))
    );
    Ok(())
}

#[tokio::test]
async fn recovered_replies_keep_their_own_quotes_in_one_prompt() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    let s = &ui.app.store;
    s.enqueue("100", "held")?;
    let reply = |id: &str, old: &str, new: &str| {
        json!({"id":id,"channel_id":"100","author":{"id":s.owner},"type":19,"content":new,
        "message_reference":{"message_id":"95"},
        "referenced_message":{"id":"95","channel_id":"100","author":{"id":s.owner},"content":old}})
    };
    recovery::process_page(
        &ui.app,
        "100",
        100,
        json!([
            reply("101", "!clearfiles", "first"),
            reply("102", "second idea", "last")
        ]),
    )
    .await?;
    let prompt: String = s.db()?.query_row(
        "SELECT prompt FROM native_queue ORDER BY seq DESC LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    assert!(prompt.contains("> !clearfiles\n\nfirst\n\n[Replying to your earlier message"));
    assert!(prompt.ends_with("> second idea\n\nlast"));
    Ok(())
}

#[tokio::test]
async fn server_links_offer_phone_controls_without_starting_a_proxy() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    let text = "Try http://localhost:5173. Or [review](http://127.0.0.1:8000/view?q=1).";
    output::send(&ui.app, "100", text, false).await?;
    assert_eq!(ui.posts().len(), 1);
    fs::write(ui.app.store.file.with_file_name("phone.id"), "test")?;
    output::update(&ui.app, "100", ui._dir.path(), text).await?;
    let posts = ui.posts();
    let buttons = posts.last().unwrap().1["components"][0]["components"]
        .as_array()
        .unwrap();
    assert_eq!(buttons.len(), 2);
    assert!(buttons[0]["label"].as_str().unwrap().contains("5173"));
    let target: String = ui.app.store.db()?.query_row(
        "SELECT path FROM native_buttons WHERE tid='100' AND action='server' AND id=?",
        [buttons[1]["custom_id"].as_str().unwrap()],
        |row| row.get(0),
    )?;
    assert_eq!(target, "http://127.0.0.1:8000/view?q=1");
    Ok(())
}

#[tokio::test]
async fn live_update_offers_html_controls_and_preserves_section() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    let page = ui._dir.path().join("Review.html");
    fs::write(&page, "<section id='blocking'>Review</section>")?;
    let url = page.display().to_string().replace('\\', "/");
    ui.script(move |_, tx| async move {
        tx.send(Event::Commentary(format!(
            "[Compare the three rough takes](file:///{url}?content#blocking)."
        )))
        .unwrap();
        tx.send(Event::Answer("Done.".into())).unwrap();
        Ok(())
    });
    ui.start()?;
    ui.idle().await;
    let posts = ui.posts();
    let content = |v: &Value| v["content"].as_str().unwrap_or_default().to_string();
    let i = posts
        .iter()
        .position(|(_, v)| content(v).contains("Compare the three"))
        .unwrap();
    assert!(content(&posts[i].1).contains("Update"));
    assert!(!content(&posts[i].1).contains("]("));
    let controls = &posts[i + 1].1;
    assert!(content(controls).contains("?content#blocking)"));
    assert_eq!(
        controls["components"][0]["components"][0]["label"],
        "Open original"
    );
    assert_eq!(
        controls["components"][0]["components"][2]["label"],
        "Attach file"
    );
    Ok(())
}

#[tokio::test]
async fn video_links_offer_attach_on_failed_upload_and_preview_inline() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    let root = ui._dir.path();
    fs::write(root.join("Three-Bouts.mp4"), b"video")?;
    fs::write(root.join("Defense.mp4"), b"video")?;
    fs::write(root.join("Preview.png"), b"\x89PNG")?;
    let dir = root.display().to_string().replace('\\', "/");
    let answer = format!(
        "[▶ Watch]({dir}/Three-Bouts.mp4)\n[Defense]({dir}/Defense.mp4)\n![Combat]({dir}/Preview.png)"
    );
    *ui.mock().fail.lock().unwrap() = Some(("POST mock-upload", 413));
    output::send(&ui.app, "100", &answer, false).await?;
    let posts = ui.posts();
    assert!(!posts[0].1["content"].as_str().unwrap().contains("]("));
    assert_eq!(
        posts[1].1["components"][0]["components"][2]["label"],
        "Attach file"
    );
    assert_eq!(posts[2].1["name"], "Defense.mp4");
    assert_eq!(posts[3].1["name"], "Preview.png");
    ui.click(2, 2, true).await?;
    assert!(
        ui.posts()
            .iter()
            .any(|(_, v)| v["name"] == "Three-Bouts.mp4")
    );
    Ok(())
}

#[tokio::test]
async fn rich_answer_upload_failure_preserves_tail_and_one_ping() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    *ui.mock().fail.lock().unwrap() = Some(("POST mock-upload", 503));
    let text = format!(
        "{}\n\\[x^2\\]\n```mermaid\nflowchart TD\nA-->B\n```\nFinal sentence.",
        "🌕".repeat(2300)
    );
    output::send(&ui.app, "100", &text, true).await?;
    let posts = ui.posts();
    assert!(ui.mock().fail.lock().unwrap().is_none());
    assert_eq!(posts.iter().filter(|(_, v)| v["flags"] == 4).count(), 1);
    assert!(
        posts
            .iter()
            .any(|(_, v)| v["content"].as_str().is_some_and(|c| c.contains("x^2")))
    );
    assert!(
        posts
            .iter()
            .any(|(_, v)| v["name"] == "diagram.png" && v["png"] == true)
    );
    assert_eq!(posts.last().unwrap().1["content"], "Final sentence.");
    Ok(())
}

#[tokio::test]
async fn new_thread_introduces_the_task_before_work_starts() -> Result<()> {
    let (dir, s) = fixture();
    let mut app = test_app(s, dir.path(), "100", mpsc::unbounded_channel().0);
    app.live.get_mut().unwrap().clear();
    app.cards.get_mut().unwrap().clear();
    let ui = Ui {
        app: Arc::new(app),
        _dir: dir,
    };
    ui.script(|_, tx| async move {
        tx.send(Event::Answer("done".into())).unwrap();
        Ok(())
    });
    let mut v = ui.interaction();
    v["type"] = json!(2);
    v["channel_id"] = json!(ui.app.store.parent);
    v["data"] = json!({"name":"ask","options":[{"name":"write","value":false},{"name":"topic","value":"Test topic"},{"name":"prompt","value":"Test task"}]});
    ui.app.clone().handle("INTERACTION_CREATE", &v).await?;
    ui.idle().await;
    let posts = ui.posts();
    assert_eq!(posts[1].1["name"], "Codex · Projects · Test topic");
    assert_eq!(
        *ui.mock().warmups.lock().unwrap(),
        [(
            PathBuf::from(r"C:\Projects"),
            nightwire_agent::Access::ReadOnly
        )]
    );
    let messages = posts
        .iter()
        .filter(|(path, _)| path == POST)
        .collect::<Vec<_>>();
    assert_eq!(
        messages[0].1["content"],
        "**Codex · Projects** · Reply to continue. /tune for settings. /help for controls.\n\nTest task"
    );
    assert!(
        messages[1].1["content"]
            .as_str()
            .unwrap()
            .contains("🟡 Working")
    );
    Ok(())
}

#[tokio::test]
async fn scheduled_notices_are_silent_and_not_duplicated() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    let s = &ui.app.store;
    let db = s.db()?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS api_grants(owner TEXT,guild TEXT,channel TEXT,cents INTEGER,recorded INTEGER,renews TEXT,PRIMARY KEY(owner,guild,channel));
 CREATE TABLE thread_keepalive(tid TEXT PRIMARY KEY, enabled INTEGER DEFAULT 1,next_due INTEGER);
 CREATE TABLE digest(owner TEXT PRIMARY KEY,hour INTEGER,last_day INTEGER);
 ALTER TABLE schedules ADD COLUMN prompt TEXT;
 ALTER TABLE schedules ADD COLUMN period INTEGER;")?;
    db.execute("INSERT INTO digest VALUES(?,0,0)", [&s.owner])?;
    s.reporting(0, Some(true), false)?;
    for _ in 0..2 {
        ui.app.hourly().await?;
        schedule::tick(&ui.app).await?;
    }
    let posts = ui.posts();
    assert_eq!(posts.len(), 3);
    assert!(posts.iter().all(|(_, p)| p["flags"] == 4100));
    let hourly = posts[0].1["content"].as_str().unwrap();
    for expected in [
        "**🔷 Codex · account usage**",
        "43% left",
        "Pace",
        "\n\n**🔶 Claude Code**",
        "88% left",
        "\n\n**🟣 Koji**\n**OpenAI API credits** · [Credit grants]",
        "System health",
    ] {
        assert!(hourly.contains(expected), "{hourly}");
    }
    assert_eq!(posts[0].0, format!("POST channels/{}/messages", s.parent));
    assert!(
        posts[1].1["content"]
            .as_str()
            .unwrap()
            .contains("past 24 hours")
    );
    assert_eq!(posts[2].0, POST);
    assert!(
        posts[2].1["content"]
            .as_str()
            .unwrap()
            .contains("/keepalive")
    );
    db.execute("UPDATE thread_keepalive SET enabled=0,next_due=0", [])?;
    schedule::tick(&ui.app).await?;
    assert_eq!(ui.posts().len(), 3);
    db.execute(
        "INSERT INTO schedules VALUES('100',1,1,'scheduled',86400)",
        [],
    )?;
    ui.script(|_, tx| async move {
        tx.send(Event::Answer("Scheduled result".into())).unwrap();
        Ok(())
    });
    schedule::tick(&ui.app).await?;
    ui.idle().await;
    assert_eq!(s.last("100")?, "Scheduled result");
    Ok(())
}
#[tokio::test]
async fn koji_unsent_followup_runs_after_success_without_resume() -> Result<()> {
    let ui = Ui::new("koji", "read", None)?;
    let (finish, wait) = tokio::sync::oneshot::channel();
    ui.script(|mut rx, tx| async move {
        let Some(Command::Steer(body, _)) = rx.recv().await else {
            panic!("missing follow-up")
        };
        tx.send(Event::SteerFailed(body)).unwrap();
        wait.await.unwrap();
        tx.send(Event::Answer("first".into())).unwrap();
        Ok(())
    });
    ui.message("100", "101", "first").await?;
    ui.message("100", "102", "follow up").await?;
    ui.until(|| {
        ui.posts().iter().any(|(_, p)| {
            p["content"]
                .as_str()
                .is_some_and(|s| s.contains("run automatically"))
        })
    })
    .await;
    assert_eq!(ui.app.store.queued("100")?, 1);
    ui.script(|_, tx| async move {
        tx.send(Event::Answer("second".into())).unwrap();
        Ok(())
    });
    finish.send(()).unwrap();
    ui.until(|| ui.app.store.last("100").is_ok_and(|s| s == "second"))
        .await;
    ui.idle().await;
    assert_eq!(ui.app.store.queued("100")?, 0);
    Ok(())
}

#[tokio::test]
async fn drop_all_preserves_active_turn_and_other_threads() -> Result<()> {
    let ui = Ui::pair()?;
    let s = &ui.app.store;
    let (sender, mut rx) = mpsc::unbounded_channel();
    ui.app.live.lock().unwrap().insert("100".into(), sender);
    queue::unsent(s, "100", "automatic")?;
    s.enqueue("100", "held")?;
    s.enqueue("200", "other")?;
    s.db()?
        .execute("INSERT INTO backlog(tid,prompt) VALUES('100','legacy')", [])?;
    let conflict = json!({"data":{"options":[{"name":"drop_all","value":true},{"name":"resume","value":true}]}});
    assert!(
        queue::handle(&ui.app, &conflict, "100")
            .await?
            .contains("Choose only one")
    );
    assert_eq!(s.pending("100")?, 3);
    let clear = json!({"data":{"options":[{"name":"drop_all","value":true}]}});
    assert_eq!(
        queue::handle(&ui.app, &clear, "100").await?,
        "Dropped 3 pending replies."
    );
    assert_eq!(s.pending("100")?, 0);
    assert_eq!(s.pending("200")?, 1);
    assert_eq!(
        s.db()?
            .query_row("SELECT count(*) FROM native_automatic", [], |r| r
                .get::<_, i64>(0))?,
        0
    );
    assert_eq!(
        queue::handle(&ui.app, &clear, "100").await?,
        "No pending replies."
    );
    assert!(matches!(
        rx.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    Ok(())
}

#[tokio::test]
async fn drop_all_cancels_external_writer_wait() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    let s = &ui.app.store;
    s.session("100", "11111111-1111-4111-8111-111111111111")?;
    ui.mock().session_busy.store(true, Ordering::Release);
    ui.message("100", "101", "discard").await?;
    assert!(queue::writer_busy(&ui.app, "100")?);
    let clear = json!({"data":{"options":[{"name":"drop_all","value":true}]}});
    assert_eq!(
        queue::handle(&ui.app, &clear, "100").await?,
        "Dropped 1 pending reply."
    );
    assert!(!queue::writer_busy(&ui.app, "100")?);
    ui.mock().session_busy.store(false, Ordering::Release);
    assert!(!queue::advance(&ui.app, "100").await?);
    Ok(())
}

#[tokio::test]
async fn external_writer_release_resumes_unsent_text_once() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    let s = &ui.app.store;
    s.session("100", "11111111-1111-4111-8111-111111111111")?;
    ui.mock().session_busy.store(true, Ordering::Release);
    ui.message("100", "101", "first").await?;
    assert_eq!(ui.posts()[0].1["content"], queue::WAITING);
    let resume = json!({"data":{"options":[{"name":"resume","value":true}]}});
    assert_eq!(
        queue::handle(&ui.app, &resume, "100").await?,
        queue::WAITING
    );
    ui.message("100", "102", "second").await?;
    assert!(queue::waiting(s, "100")?);
    assert_eq!(s.queued("100")?, 2);
    assert!(!queue::advance(&ui.app, "100").await?);
    let flush = json!({"data":{"options":[{"name":"flush","value":true}]}});
    assert_eq!(queue::handle(&ui.app, &flush, "100").await?, queue::WAITING);
    assert_eq!(s.queued("100")?, 1);
    assert!(ui.app.live.lock().unwrap().is_empty());
    ui.script(|_, tx| async move {
        tx.send(Event::Answer("back".into())).unwrap();
        Ok(())
    });
    ui.mock().session_busy.store(false, Ordering::Release);
    ui.until(|| ui.mock().script.lock().unwrap().is_none())
        .await;
    ui.idle().await;
    assert_eq!(s.last("100")?, "back");
    assert_eq!(s.queued("100")?, 0);
    assert!(!queue::advance(&ui.app, "100").await?);
    Ok(())
}

#[tokio::test]
async fn startup_runs_saved_koji_work_then_missed_discord_reply() -> Result<()> {
    let ui = Ui::new("koji", "read", None)?;
    queue::unsent(&ui.app.store, "100", "first")?;
    recovery::finish(&ui.app.store, "100", State::Complete)?;
    *ui.mock().history.lock().unwrap() = Some(
        json!([{"id":"102","type":0,"channel_id":"100","author":{"id":ui.app.store.owner},"content":"second"}]),
    );
    let (finish, wait) = tokio::sync::oneshot::channel();
    ui.script(|_, tx| async move {
        wait.await.unwrap();
        tx.send(Event::Answer("first".into())).unwrap();
        Ok(())
    });
    recovery::scan(&ui.app).await?;
    ui.until(|| ui.mock().script.lock().unwrap().is_none())
        .await;
    ui.script(|_, tx| async move {
        tx.send(Event::Answer("second".into())).unwrap();
        Ok(())
    });
    finish.send(()).unwrap();
    ui.until(|| ui.app.store.last("100").is_ok_and(|s| s == "second"))
        .await;
    ui.idle().await;
    assert_eq!(ui.app.store.queued("100")?, 0);
    assert!(!ui.posts().iter().any(|(_, p)| {
        p["content"]
            .as_str()
            .is_some_and(|s| s.contains("resume:True"))
    }));
    Ok(())
}

#[tokio::test]
async fn maintenance_acks_then_recovers_in_order_without_replay() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    let dir = &ui.app.control;
    fs::write(dir.join("listen-supported"), [])?;
    ui.slash("update").await?;
    ui.until(|| dir.join("prepare.json").exists()).await;
    assert!(!dir.join("request.json").exists());
    ui.slash("ask").await?;
    let callback = &ui.posts().last().unwrap().1.clone();
    assert_eq!(callback["data"]["flags"], 64);
    assert!(
        callback["data"]["content"]
            .as_str()
            .unwrap()
            .contains("Retry this command")
    );
    let before = ui.posts().len();
    ui.message("300", "301", "unbound thread").await?;
    assert_eq!(ui.posts().len(), before);
    ui.message("100", "101", "one").await?;
    ui.message("100", "102", "two").await?;
    assert_eq!(
        ui.posts()
            .iter()
            .filter(|(_, v)| v["content"]
                .as_str()
                .is_some_and(|s| s.contains("Maintenance in progress")))
            .count(),
        2
    );
    assert!(ui.app.live.lock().unwrap().is_empty());
    assert_eq!(
        ui.app
            .store
            .db()?
            .query_row("SELECT count(*) FROM discord_receipts", [], |r| r
                .get::<_, i64>(0))?,
        0
    );
    let page = json!([{"id":"102","type":0,"channel_id":"100","author":{"id":ui.app.store.owner},"content":"two"},
        {"id":"101","type":0,"channel_id":"100","author":{"id":ui.app.store.owner},"content":"one"}]);
    *ui.mock().history.lock().unwrap() = Some(page.clone());
    ui.app.draining.store(false, Ordering::Release);
    let (finish, wait) = tokio::sync::oneshot::channel();
    ui.script(|_, tx| async move {
        wait.await.unwrap();
        tx.send(Event::Answer("first answer".into())).unwrap();
        Ok(())
    });
    assert_eq!(
        recovery::process_page(&ui.app, "100", 100, page.clone()).await?,
        1
    );
    let db = ui.app.store.db()?;
    assert_eq!(
        db.query_row(
            "SELECT last_id FROM discord_cursor WHERE tid='100'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        102
    );
    ui.until(|| ui.mock().script.lock().unwrap().is_none())
        .await;
    assert_eq!(ui.app.store.queued("100")?, 0);
    finish.send(()).unwrap();
    ui.until(|| ui.app.store.last("100").is_ok_and(|s| s == "first answer"))
        .await;
    ui.idle().await;
    assert_eq!(recovery::process_page(&ui.app, "100", 100, page).await?, 0);
    Ok(())
}

#[tokio::test]
async fn repeated_history_scans_notify_once_then_flush_as_one_turn() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    let s = &ui.app.store;
    s.enqueue("100", "first")?;
    for mid in 101..104 {
        let page = json!([{"channel_id":"100","id":mid.to_string(),"type":0,"author":{"id":s.owner},"content":"another"}]);
        recovery::process_page(&ui.app, "100", mid - 1, page).await?;
    }
    assert_eq!(s.queued("100")?, 4);
    assert_eq!(
        ui.posts()
            .iter()
            .filter(|(_, v)| v["content"]
                .as_str()
                .is_some_and(|c| c.contains("Missed messages saved")))
            .count(),
        1
    );
    ui.script(|_, tx| async move {
        tx.send(Event::Answer("combined".into())).unwrap();
        Ok(())
    });
    let flush = json!({"data":{"options":[{"name":"flush","value":true}]}});
    assert!(
        queue::handle(&ui.app, &flush, "100")
            .await?
            .contains("one turn with 4")
    );
    ui.idle().await;
    assert_eq!(s.queued("100")?, 0);
    Ok(())
}

#[tokio::test]
async fn offline_batch_preserves_order_and_excludes_claimed_messages() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    let s = &ui.app.store;
    recovery::finish(s, "100", State::Failed)?;
    s.db()?
        .execute("INSERT INTO discord_receipts VALUES('100',102)", [])?;
    let msg = |id: &str, text: &str| json!({"channel_id":"100","id":id,"type":19,"author":{"id":s.owner},"content":text});
    let page = json!([msg("104","last"),msg("102","already delivered"),msg("101","first"),msg("104","last"),{"channel_id":"100","id":"103","author":{"id":"other"},"type":0,"content":"ignore"}]);
    for _ in 0..2 {
        assert_eq!(
            recovery::process_page(&ui.app, "100", 100, page.clone()).await?,
            0
        );
    }
    assert_eq!(s.queued("100")?, 1);
    assert_eq!(s.take("100")?.as_deref(), Some("first\n\nlast"));
    Ok(())
}

#[tokio::test]
async fn pending_update_accepts_more_turns_and_waits_for_intake() -> Result<()> {
    let ui = Ui::pair()?;
    let (finish, wait) = tokio::sync::oneshot::channel();
    ui.script(|_, tx| async move {
        wait.await.unwrap();
        tx.send(Event::Answer("first".into())).unwrap();
        Ok(())
    });
    ui.message("100", "101", "first").await?;
    ui.until(|| ui.mock().script.lock().unwrap().is_none())
        .await;
    ui.slash("update").await?;
    ui.app.maintain(&ui.interaction(), "100", "local").await?;
    assert!(ui.app.maintenance_pending.load(Ordering::Acquire));
    assert!(!ui.app.draining.load(Ordering::Acquire));
    ui.script(|mut rx, tx| async move {
        assert!(matches!(rx.recv().await,Some(Command::Steer(text,_)) if text=="steer"));
        tx.send(Event::Answer("second".into())).unwrap();
        Ok(())
    });
    ui.message("200", "201", "new work").await?;
    assert_eq!(ui.app.live.lock().unwrap().len(), 2);
    finish.send(()).unwrap();
    ui.until(|| !ui.app.live.lock().unwrap().contains_key("100"))
        .await;
    ui.until(|| ui.mock().script.lock().unwrap().is_none())
        .await;
    let queued = json!({"data":{"options":[{"name":"prompt","value":"queued successor"}]}});
    queue::handle(&ui.app, &queued, "200").await?;
    let (complete, wait) = tokio::sync::oneshot::channel();
    ui.script(|_, tx| async move {
        wait.await.unwrap();
        tx.send(Event::Answer("successor".into())).unwrap();
        Ok(())
    });
    ui.message("200", "202", "steer").await?;
    ui.until(|| ui.mock().script.lock().unwrap().is_none())
        .await;
    assert_eq!(ui.app.store.last("200")?, "second");
    let intake = ui.app.launches.read().await;
    complete.send(()).unwrap();
    ui.idle().await;
    assert_eq!(ui.app.store.last("200")?, "successor");
    let path = ui.app.control.join("request.json");
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(!path.exists());
    assert!(!ui.app.draining.load(Ordering::Acquire));
    drop(intake);
    tokio::time::timeout(Duration::from_secs(5), ui.app.shutdown.notified()).await?;
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(path)?)?["action"],
        "update"
    );
    assert!(ui.app.draining.load(Ordering::Acquire));
    assert!(ui.start().is_err());
    Ok(())
}

#[tokio::test]
async fn update_posts_drain_and_rollback_notices_in_a_disposable_profile() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    ui.slash("update").await?;
    tokio::time::timeout(Duration::from_secs(5), ui.app.shutdown.notified()).await?;
    let dir = &ui.app.control;
    let mut request: Value = serde_json::from_slice(&fs::read(dir.join("request.json"))?)?;
    assert_eq!(request["action"], "update");
    assert!(
        ui.posts().last().unwrap().1["content"]
            .as_str()
            .unwrap()
            .contains("Maintenance starting")
    );
    for (outcome, status) in [
        ("success", "complete"),
        ("failed", "kept the working release"),
        ("rollback", "previous release restored"),
    ] {
        request["outcome"] = json!(outcome);
        fs::write(dir.join("notice.json"), serde_json::to_vec(&request)?)?;
        let before = ui.posts().len();
        ui.app.online().await?;
        ui.app.online().await?;
        let posts = ui.posts();
        assert_eq!(posts.len(), before + 1);
        assert!(
            posts[before].1["content"]
                .as_str()
                .unwrap()
                .contains(status)
        );
        assert_eq!(posts[before].1["flags"], 4100);
    }
    Ok(())
}

#[tokio::test]
async fn koji_drafts_are_transient_and_timings_reach_health() -> Result<()> {
    let ui = Ui::new("koji", "read", None)?;
    ui.app
        .store
        .db()?
        .execute_batch(include_str!("../schema.sql"))?;
    let (finish, wait) = tokio::sync::oneshot::channel();
    ui.script(|_, tx| async move {
        tx.send(Event::AgentSettings(
            Some("workspace-model".into()),
            Some("medium".into()),
        ))
        .unwrap();
        tx.send(Event::Draft("streamed preview".into())).unwrap();
        tx.send(Event::KojiTiming {
            elapsed: Duration::from_millis(450),
            api: Some((1200, 1048576)),
        })
        .unwrap();
        wait.await.unwrap();
        tx.send(Event::Answer("Final".into())).unwrap();
        Ok(())
    });
    ui.start()?;
    ui.until(|| {
        ui.posts().iter().any(|(path, p)| {
            path == EDIT
                && p["content"].as_str().is_some_and(|s| {
                    s.contains("streamed preview") && s.contains("workspace-model")
                })
        })
    })
    .await;
    finish.send(()).unwrap();
    ui.idle().await;
    assert_eq!(ui.app.store.last("100")?, "Final");
    let text = ui.app.health(1)?;
    assert!(
        text.contains("Koji API")
            && text.contains("1200 input tokens")
            && text.contains("1.0 MiB replay trimmed"),
        "{text}"
    );
    Ok(())
}

#[tokio::test]
async fn html_next_to_video_gets_open_controls() -> Result<()> {
    let ui = Ui::new("codex", "read", None)?;
    let root = ui._dir.path();
    fs::write(root.join("Drive.mp4"), b"video")?;
    fs::write(
        root.join("Compare.html"),
        b"<video src='Drive.mp4'></video>",
    )?;
    let dir = root.display().to_string().replace('\\', "/");
    output::send(
        &ui.app,
        "100",
        &format!("[Watch]({dir}/Drive.mp4) · [Compare Build 24 vs. 25]({dir}/Compare.html)"),
        false,
    )
    .await?;
    let posts = ui.posts();
    assert!(!posts[0].1["content"].as_str().unwrap().contains("]("));
    assert!(
        posts.iter().any(|(_, v)| v["content"]
            .as_str()
            .is_some_and(|s| s.contains("Compare.html"))
            && v["components"].to_string().contains("Open original")),
        "{posts:?}"
    );
    Ok(())
}

#[tokio::test]
async fn quota_continuation_reopens_same_session_once() -> Result<()> {
    let ui = Ui::new("claude", "read", None)?;
    let app = &ui.app;
    let sid = "11111111-1111-4111-8111-111111111111";
    ui.message("100", "110", "!autoresume on").await?;
    assert!(quota::setting(&app.store, "100", None)?.contains("is on"));
    ui.script(move |_, tx| async move {
        tx.send(Event::Session(sid.into())).unwrap();
        tx.send(Event::FiveHourLimit(epoch() as u64 + 600)).unwrap();
        Ok(())
    });
    ui.start()?;
    ui.idle().await;
    assert!(quota::setting(&app.store, "100", None)?.contains("Waiting until"));
    quota::tick(app).await?;
    assert!(quota::setting(&app.store, "100", None)?.contains("Waiting until"));
    app.store.db()?.execute(
        "UPDATE quota_resume SET due=unixepoch()-1 WHERE tid='100'",
        [],
    )?;
    ui.script(|_, tx| async move {
        tx.send(Event::Answer("continued".into())).unwrap();
        Ok(())
    });
    quota::tick(app).await?;
    ui.idle().await;
    quota::tick(app).await?;
    assert_eq!(app.store.last("100")?, "continued");
    assert_eq!(
        ui.posts()
            .iter()
            .filter(|(_, p)| p["content"]
                .as_str()
                .is_some_and(|s| s.contains("Resuming this session")))
            .count(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn claude_progress_only_edits_the_card() -> Result<()> {
    let ui = Ui::new("claude", "read", None)?;
    ui.script(|_, tx| async move {
        for text in [
            "Claude is working.",
            "Reading files...",
            "Writing a response...",
        ] {
            tx.send(Event::Progress(text.into())).unwrap();
        }
        tx.send(Event::Commentary("Checking tests.".into()))
            .unwrap();
        tx.send(Event::Answer("Done.".into())).unwrap();
        Ok(())
    });
    ui.start()?;
    ui.idle().await;
    let posts = ui.posts();
    let messages: Vec<_> = posts
        .iter()
        .filter(|(route, _)| route == POST)
        .map(|(_, p)| p["content"].as_str().unwrap())
        .collect();
    assert_eq!(messages.len(), 3);
    assert!(messages[0].contains("Working"));
    assert!(messages[1].contains("Checking tests."));
    assert!(messages[2].contains("Done."));
    Ok(())
}

#[tokio::test]
async fn external_transcripts_only_mirror_new_visible_messages_once() -> Result<()> {
    for agent in ["codex", "claude"] {
        let ui = Ui::new(agent, "read", None)?;
        let app = &ui.app;
        let sid = "11111111-1111-4111-8111-111111111111";
        app.store.session("100", sid)?;
        let file = ui._dir.path().join("fixture.jsonl");
        let poll = || async {
            let link = transcript::links(&app.store)?.pop().unwrap();
            let batch = transcript::read(&file, &link)?;
            transcript::deliver(app, link, batch).await
        };
        let line = |user: bool, text: &str| {
            let v = if agent == "codex" {
                json!({"type":"event_msg","payload":{"thread_id":sid,"type":"item_completed","item":{"type":if user{"UserMessage"}else{"AgentMessage"},"content":[{"type":if user{"text"}else{"Text"},"text":text}]}}})
            } else {
                let role = if user { "user" } else { "assistant" };
                json!({"type":role,"sessionId":sid,"isSidechain":false,"message":{"role":role,"content":[{"type":"text","text":text}]}})
            };
            format!("{v}\n")
        };
        let mut data = line(true, "old");
        fs::write(&file, &data)?;
        poll().await?;
        assert!(ui.posts().is_empty());
        data.push_str(&line(true, "question\r\n\r\nmore"));
        data.push_str(&format!("{}\n",json!({"type":"user","isSidechain":false,"sessionId":sid,"message":{"role":"user","content":[{"type":"tool_result","content":"private"}]}})));
        data.push_str(&format!(
            "{}\n",
            json!({"type":"response_item","payload":{"role":"assistant","content":"duplicate"}})
        ));
        data.push_str(&line(false, "answer"));
        fs::write(&file, data.trim_end())?;
        poll().await?;
        assert_eq!(ui.posts().len(), 1);
        fs::write(&file, &data)?;
        poll().await?;
        poll().await?;
        let posts = ui.posts();
        assert_eq!(posts.len(), 2);
        assert_eq!(
            posts[0].1["content"],
            "**You / External session**\n> question\n> \n> more"
        );
        assert_eq!(
            posts[1].1["content"],
            format!("**{} / External session**\nanswer", card::label(agent))
        );
        assert_eq!(posts[1].1["flags"], 4100);
        assert!(app.live.lock().unwrap().is_empty());
        let count = if agent == "claude" {
            for row in [
                json!({"type":"queue-operation","operation":"remove","sessionId":sid,"content":"follow-up"}),
                json!({"type":"attachment","sessionId":sid,"isSidechain":false,
                    "attachment":{"type":"queued_command","commandMode":"task-notification","rowSource":"recorded","prompt":"private"}}),
                json!({"type":"attachment","sessionId":sid,"isSidechain":false,
                    "attachment":{"type":"queued_command","commandMode":"prompt","rowSource":"local","prompt":"follow-up"}}),
            ] {
                data.push_str(&format!("{row}\n"));
            }
            fs::write(&file, &data)?;
            poll().await?;
            poll().await?;
            assert_eq!(
                ui.posts()[2].1["content"],
                "**You / External session**\n> follow-up"
            );
            assert!(app.live.lock().unwrap().is_empty());
            3
        } else {
            2
        };
        recovery::starting(&app.store, "100")?;
        data.push_str(&line(false, "already delivered"));
        fs::write(&file, &data)?;
        poll().await?;
        assert_eq!(ui.posts().len(), count);
    }
    Ok(())
}
