use super::*;
use rusqlite::Connection;
pub(crate) fn fixture() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    fs::write(
        &cfg,
        "owner_id=10000000000000001\nguild_id=10000000000000002\nchannel_id=10000000000000003\n",
    )
    .unwrap();
    let s = Store::load(&cfg).unwrap();
    let db = Connection::open(&s.file).unwrap();
    db.execute_batch("
 CREATE TABLE threads(id TEXT PRIMARY KEY, owner TEXT, agent TEXT, project TEXT, cwd TEXT, writable INTEGER, session TEXT);
 CREATE TABLE prefs(tid TEXT PRIMARY KEY,model TEXT,effort TEXT,notify INTEGER,strategy TEXT DEFAULT 'solo',persona TEXT DEFAULT 'default');
 CREATE TABLE codex_modes(tid TEXT PRIMARY KEY,mode TEXT,explicit INTEGER);
 CREATE TABLE codex_defaults(owner TEXT,guild TEXT,channel TEXT,mode TEXT NOT NULL,PRIMARY KEY(owner,guild,channel));
 CREATE TABLE codex_network(owner TEXT,guild TEXT,channel TEXT);
 CREATE TABLE codex_full_host(owner TEXT,guild TEXT,channel TEXT,tid TEXT,enabled INTEGER);
 CREATE TABLE discord_cursor(tid TEXT PRIMARY KEY,guild TEXT,channel TEXT,last_id INTEGER);
 CREATE TABLE discord_receipts(tid TEXT,mid INTEGER,PRIMARY KEY(tid,mid));
 CREATE TABLE backlog(seq INTEGER PRIMARY KEY,tid TEXT,guild TEXT,channel TEXT,interactive INTEGER,prompt TEXT,image BLOB);
 CREATE TABLE schedules(tid TEXT,due INTEGER,remaining INTEGER);
 CREATE TABLE activity(tid TEXT PRIMARY KEY,state TEXT,updated INTEGER);
 CREATE TABLE events(tid TEXT,outcome TEXT,stamp INTEGER);
 CREATE TABLE power_preferences(owner TEXT PRIMARY KEY,enabled INTEGER);
 INSERT INTO power_preferences VALUES('10000000000000001',0);
 CREATE TABLE peers(tid TEXT PRIMARY KEY,session TEXT UNIQUE);
 CREATE TABLE native_answers(tid TEXT PRIMARY KEY,owner TEXT,answer TEXT);
 ").unwrap();
    db.execute_batch("CREATE TABLE usage_reports(owner TEXT,guild TEXT,channel TEXT,enabled INTEGER,next_due INTEGER,PRIMARY KEY(owner,guild,channel))").unwrap();
    s.init().unwrap();
    recovery::automatic_schema(&db).unwrap();
    (dir, s)
}
#[test]
fn owner_scope() {
    let (_tmp, s) = fixture();
    let mut event = json!({"guild_id":s.guild,"author":{"id":s.owner}});
    assert!(owner(&event, &s));
    event["webhook_id"] = json!("1");
    assert!(!owner(&event, &s));
    event["webhook_id"] = Value::Null;
    event["author"]["bot"] = json!(true);
    assert!(!owner(&event, &s));
    assert!(!owner(
        &json!({"guild_id":"other","member":{"user":{"id":s.owner}}}),
        &s
    ));
    assert!(!owner(
        &json!({"guild_id":s.guild,"member":{"user":{"id":"other"}}}),
        &s
    ));
}
#[test]
fn state_and_replay() {
    let (dir, s) = fixture();
    s.bind_agent("codex", "100", dir.path(), None, ("read", true), false)
        .unwrap();
    assert_eq!(s.check().unwrap(), 1);
    s.session("100", "sid").unwrap();
    assert!(s.session("100", "other").is_err());
    assert!(
        s.bind_agent(
            "codex",
            "101",
            dir.path(),
            Some("sid"),
            ("write", true),
            true
        )
        .is_err()
    );
    let (req, ping) = s.request("100", "input".into()).unwrap();
    assert_eq!(req.session.as_deref(), Some("sid"));
    assert_eq!(req.access, nightwire_agent::Access::ReadOnly);
    assert!(!ping);
    s.save("100", "last reply").unwrap();
    assert_eq!(s.last("100").unwrap(), "last reply");
}
#[test]
fn permissions() {
    use nightwire_agent::Access::*;
    let (dir, s) = fixture();
    s.bind_agent("codex", "101", dir.path(), None, ("write", true), true)
        .unwrap();
    let db = s.db().unwrap();
    let access = || s.request("101", "hi".into()).map(|r| r.0.access);
    assert_eq!(access().unwrap(), WorkspaceWrite);
    db.execute(
        "INSERT INTO codex_network VALUES(?,?,?)",
        [&s.owner, &s.guild, &s.parent],
    )
    .unwrap();
    assert_eq!(access().unwrap(), FullHost);
    db.execute(
        "INSERT INTO codex_full_host VALUES(?,?,?,'101',0)",
        [&s.owner, &s.guild, &s.parent],
    )
    .unwrap();
    assert_eq!(access().unwrap(), WorkspaceOnline);
    db.execute_batch("UPDATE codex_modes SET mode='ask'")
        .unwrap();
    assert!(access().is_err());
    db.execute_batch("UPDATE codex_modes SET mode='write';INSERT INTO backlog(tid) VALUES('101')")
        .unwrap();
    assert!(access().is_err());
}

#[test]
fn queue_and_hourly_claims() -> Result<()> {
    let (_dir, s) = fixture();
    s.enqueue("101", "one")?;
    s.enqueue("101", "two")?;
    assert_eq!(s.queued("101")?, 2);
    assert_eq!(s.take("102")?, None);
    assert_eq!(s.take("101")?.as_deref(), Some("one"));
    assert_eq!(s.take("101")?.as_deref(), Some("two"));
    assert_eq!(s.take("101")?, None);
    assert!(s.reporting(100, Some(true), false)?);
    assert!(!s.reporting(3599, None, true)?);
    assert!(s.reporting(3600, None, true)?);
    assert!(!s.reporting(3600, None, true)?);
    assert!(!s.reporting(3601, Some(false), false)?);
    assert!(!s.reporting(7200, None, true)?);
    Ok(())
}

#[test]
fn mode_changes_respect_pending_and_scheduled_work() -> Result<()> {
    let (dir, s) = fixture();
    s.bind_agent("codex", "99", dir.path(), None, ("read", true), true)?;
    assert!(s.mode("99", Some("ask")).is_err());
    s.db()?
        .execute("INSERT INTO schedules(tid) VALUES('99')", [])?;
    assert!(s.mode("99", Some("write")).is_err());
    assert_eq!(s.mode("99", None)?, "read");
    s.db()?.execute("DELETE FROM schedules", [])?;
    assert_eq!(s.mode("99", Some("write"))?, "write");
    s.enqueue("99", "pending")?;
    assert!(s.mode("99", Some("read")).is_err());
    Ok(())
}

#[tokio::test]
async fn admin_help_and_avatar_are_built_in() -> Result<()> {
    let (_dir, s) = fixture();
    let response = admin::helper(&s, &s.parent, "help", json!({})).await?;
    assert!(response.contains("/status"));
    for style in ["nightwire", "aurora", "sunset"] {
        let image = admin::helper(&s, &s.parent, "avatar", json!({"style":style})).await?;
        assert!(image.starts_with("iVBORw0KGgo"));
    }
    Ok(())
}

#[tokio::test]
async fn admin_credit_snapshots_are_scoped_and_clearable() -> Result<()> {
    let (_dir, s) = fixture();
    s.db()?.execute_batch("CREATE TABLE IF NOT EXISTS api_grants(owner TEXT,guild TEXT,channel TEXT,cents INTEGER,recorded INTEGER,renews TEXT,PRIMARY KEY(owner,guild,channel));")?;
    let report = admin::helper(
        &s,
        &s.parent,
        "credits",
        json!({"api_balance":37.42,"renews":"2099-10-22"}),
    )
    .await?;
    assert!(report.contains("$37.42") && report.contains("2099-10-22"));
    let report = admin::helper(&s, &s.parent, "credits", json!({"clear_api":true})).await?;
    assert!(report.contains("Credit grants") && !report.contains("$37.42"));
    Ok(())
}

#[test]
fn stop_card_is_scoped_to_current_message_and_queue() -> Result<()> {
    let (dir, s) = fixture();
    let tid = "100";
    s.bind_agent("codex", tid, dir.path(), None, ("read", true), false)?;
    s.enqueue(tid, "later")?;
    s.enqueue("101", "other thread")?;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let app = test_app(s, dir.path(), tid, tx);
    assert!(!admin::request_stop(&app, tid, Some("old"))?);
    assert!(rx.try_recv().is_err());
    assert_eq!(app.store.queued(tid)?, 1);
    assert!(admin::request_stop(&app, tid, Some("current"))?);
    assert!(matches!(rx.try_recv(), Ok(Command::Stop)));
    assert_eq!(app.store.queued(tid)?, 0);
    assert_eq!(app.store.queued("101")?, 1);
    Ok(())
}

pub(crate) fn test_app(
    s: Store,
    dir: &std::path::Path,
    tid: &str,
    tx: UnboundedSender<Command>,
) -> App {
    App {
        runners: Default::default(),
        warmup: Default::default(),
        control: dir.into(),
        recovery: Default::default(),
        decisions: Default::default(),
        choices: Default::default(),
        draining: AtomicBool::new(false),
        maintenance_pending: AtomicBool::new(false),
        launches: Default::default(),
        shutdown: tokio::sync::Notify::new(),
        api: Discord {
            channels: Default::default(),
            mock: Some(MockDiscord::new(&s)),
            http: reqwest::Client::new(),
            token: String::new(),
        },
        store: s,
        started: Instant::now(),
        cards: Mutex::new(HashMap::from([(tid.into(), "current".into())])),
        live: Mutex::new(HashMap::from([(tid.into(), tx)])),
        images: Default::default(),
    }
}

mod ui;
pub(crate) use ui::MockDiscord;

#[tokio::test]
async fn history_checkpoints_once_and_stops_before_unseen_live_input() -> Result<()> {
    let (dir, s) = fixture();
    s.bind_agent("codex", "100", dir.path(), None, ("read", true), None)?;
    let db = s.db()?;
    db.execute_batch(
        "UPDATE discord_cursor SET last_id=100;
        CREATE TABLE checkpoints(mid INTEGER);
        CREATE TRIGGER checkpoint AFTER UPDATE ON discord_cursor BEGIN
        INSERT INTO checkpoints VALUES(NEW.last_id); END;
        INSERT INTO discord_receipts VALUES('100',201),('100',203);",
    )?;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let app = Arc::new(test_app(s, dir.path(), "100", tx));
    let page = (101..=200)
        .rev()
        .map(|id| json!({"channel_id":"100","id":id.to_string()}))
        .collect();
    assert_eq!(
        recovery::process_page(&app, "100", 100, Value::Array(page)).await?,
        0
    );
    let owner_page = Value::Array((201..=203).rev().map(|id|json!({"channel_id":"100","id":id.to_string(),"type":0,"author":{"id":app.store.owner},"content":"old input"})).collect());
    assert_eq!(
        recovery::process_page(&app, "100", 200, owner_page.clone()).await?,
        0
    );
    assert_eq!(
        recovery::process_page(&app, "100", 201, owner_page).await?,
        0
    );
    assert_eq!(
        db.query_row("SELECT group_concat(mid) FROM checkpoints", [], |r| r
            .get::<_, String>(0))?,
        "200,201"
    );
    assert_eq!(
        db.query_row("SELECT group_concat(mid) FROM discord_receipts", [], |r| {
            r.get::<_, String>(0)
        })?,
        "203"
    );
    assert!(rx.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn drain_preserves_active_steering_without_starting_idle_work() -> Result<()> {
    let (dir, s) = fixture();
    let sid = "00000000-0000-0000-0000-000000000001";
    s.bind_agent("codex", "100", dir.path(), Some(sid), ("read", true), None)?;
    s.bind_agent("codex", "101", dir.path(), None, ("read", true), None)?;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let app = Arc::new(test_app(s, dir.path(), "100", tx));
    let v = json!({"application_id":"app","id":"test","token":"dummy"});
    let launch = app.launches.read().await;
    let maintenance = app.maintain(&v, "100", "restart");
    tokio::pin!(maintenance);
    assert!(futures_util::poll!(&mut maintenance).is_pending());
    assert!(!app.draining.load(Ordering::Acquire));
    drop(launch);
    maintenance.await?;
    assert!(app.draining.load(Ordering::Acquire));
    assert!(!app.control.join("request.json").exists());
    let ask = json!({"data":{"options":[{"name":"prompt","value":"new task"},{"name":"write","value":false}]}});
    assert!(app.launch(&ask, "ask").await?.contains("Maintenance"));
    let resume = json!({"data":{"options":[{"name":"session","value":sid}]}});
    assert!(app.launch(&resume, "resume").await?.contains("<#100>"));
    let msg = json!({"channel_id":"100","author":{"id":app.store.owner},"guild_id":app.store.guild,"id":"150","type":0,"content":"steer"});
    app.clone().handle("MESSAGE_CREATE", &msg).await?;
    assert!(matches!(rx.try_recv(),Ok(Command::Steer(text,Some(150))) if text=="steer"));
    for tid in ["100", "101"] {
        app.store.enqueue(tid, "queued")?;
    }
    let flush = json!({"data":{"options":[{"name":"flush","value":true}]}});
    assert!(
        queue::handle(&app, &flush, "101")
            .await?
            .contains("Maintenance")
    );
    assert_eq!(app.store.queued("101")?, 1);
    assert!(
        queue::handle(&app, &flush, "100")
            .await?
            .contains("1 follow-up")
    );
    assert!(matches!(rx.try_recv(),Ok(Command::Steer(text,None)) if text=="queued"));
    app.live.lock().unwrap().remove("100");
    tokio::time::timeout(Duration::from_secs(5), app.shutdown.notified()).await?;
    assert!(app.control.join("request.json").exists());
    Ok(())
}
#[test]
fn notification_modes_match_legacy_profiles() -> Result<()> {
    let (dir, s) = fixture();
    for (tid, setting, completion, alerts) in [
        ("101", None, true, false),
        ("102", Some(true), true, true),
        ("103", Some(false), false, false),
    ] {
        s.bind_agent("codex", tid, dir.path(), None, ("read", true), setting)?;
        assert_eq!(s.request(tid, String::new())?.1, completion);
        assert_eq!(s.alerts(tid)?, alerts);
    }
    Ok(())
}

#[tokio::test]
async fn inbox_shows_decisions_and_pending_replies() -> Result<()> {
    let (dir, s) = fixture();
    s.bind_agent("codex", "100", dir.path(), None, ("ask", true), None)?;
    let (tx, _rx) = mpsc::unbounded_channel();
    let app = Arc::new(test_app(s, dir.path(), "100", tx));
    let request = json!({"data":{"options":[{"name":"inbox","value":true}]}});
    let board = || commands::handle(&app, &request, &app.store.parent, "board");
    assert!(!board().await?.contains("<#100>"));
    let (select, _answer) = tokio::sync::oneshot::channel();
    app.choices
        .lock()
        .unwrap()
        .insert("msg".into(), ("100".into(), 2, select));
    assert!(board().await?.contains("Needs input"));
    app.choices.lock().unwrap().clear();
    app.store.enqueue("100", "next")?;
    assert!(board().await?.contains("1 queued"));
    Ok(())
}
