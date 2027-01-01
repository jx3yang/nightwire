//! Desktop-owned session controller. The gateway and scheduler are clients
//! with separate Windows jobs. Their private transport survives an API upgrade
//! by rereading the DPAPI-sealed loopback address on each submission.
use super::*;
use sha2::{Digest, Sha256};
use std::path::Path;
use tokio::net::TcpListener;

pub(super) async fn configure(root: &Path) -> Result<()> {
    config::host()?;
    ensure!(!root.join("unified.json").exists() && !root.join("discord.enabled").exists());
    let path = root.with_file_name("config.toml");
    let store = Store::load(&path)?;
    let api = connect(&path, &store).await?;
    let me = api.api(Method::GET, "users/@me", Value::Null).await?;
    let id = field(&me, "id")?;
    id.parse::<u64>()?;
    let source = env::current_dir()?;
    ensure!(source.join("desktop.ps1").is_file());
    runner::atomic(
        &root.join("primary.pending"),
        &serde_json::to_vec(&json!({"bot":id,"source":source}))?,
    )?;
    Ok(())
}

pub(super) async fn serve(mut host: Node, root: &Path, secret: String) -> Result<()> {
    let _service = unified::lock(root.with_file_name("runtime").join("supervisor.lock"))?;
    let conf: Value = serde_json::from_slice(&fs::read(root.join("primary.json"))?)?;
    let runtime = host
        .runtime
        .as_ref()
        .context("Desktop supervisor required")?;
    let listener = TcpListener::bind(runtime.address()?).await?;
    let private = TcpListener::bind("127.0.0.1:0").await?;
    let route = (
        format!("http://{}", private.local_addr()?),
        config::random()?,
    );
    let cfg = root.with_file_name("config.toml");
    let _ = LOG.set(root.with_file_name("logs").join("native-worker.log"));
    let store = Store::load(&cfg)?;
    store.init()?;
    let app = controller(store, discord_client(&cfg)?, runtime.control.clone());
    app.api
        .pause(root.join("runtime/discord.off").try_exists()?);
    let _ = app.recovery.bot.set(field(&conf, "bot")?.into());
    let saved = handover::discover(&app.store)?;
    host.inventory = Inventory::local();
    let host = unified::connect_service(&app, host)?;
    recovery::activate_desktop(&app.store)?;
    handover::restore(&app, saved)?;
    usage::watch_claude();
    let base = root.join("runtime");
    runner::atomic(
        &base.join("components.sealed"),
        &config::seal(serde_json::to_vec(&route)?)?,
    )?;
    let events = Arc::new(Mutex::new(Inbox::default()));
    let a = app.clone();
    let incoming = nightwire_mesh::listen(private, route.1, move |v| {
        let a = a.clone();
        let events = events.clone();
        async move { receive(&a, &events, v).await }
    });
    let node = host.clone();
    let public = nightwire_mesh::listen_sessions(listener, secret, move |v| {
        let node = node.clone();
        async move {
            let app = node.service.as_ref().unwrap();
            let _guard = if matches!(
                v["op"].as_str(),
                Some("list" | "read" | "home" | "picture" | "backend" | "events")
            ) {
                None
            } else {
                let guard = app.launches.try_read()?;
                ensure!(!app.draining.load(Ordering::Acquire));
                Some(guard)
            };
            node.handle(v).await
        }
    });
    host.runtime.as_ref().unwrap().watch(&host)?;
    tokio::spawn(recovery::watch(app.clone()));
    tokio::spawn(transcript::watch(app.clone()));
    let names = host.clone();
    tokio::spawn(async move {
        loop {
            let linked = names.linked.as_ref().unwrap();
            if !linked.api.paused() {
                let _ = linked.list().await;
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
    tokio::spawn(monitor(app.clone(), base));
    fs::write(
        app.control.join("primary.ready"),
        std::process::id().to_string(),
    )?;
    fs::write(app.control.join("ready"), b"mesh-v1")?;
    log_event("Desktop Session API online");
    tokio::select! {r=public=>r?,r=incoming=>r?}
    Ok(())
}

async fn receive(app: &Arc<App>, inbox: &Mutex<Inbox>, mut v: Value) -> Result<Value> {
    let _guard = app.launches.try_read()?;
    ensure!(!app.draining.load(Ordering::Acquire));
    match field(&v, "op")? {
        "gateway" => {
            ensure!(!app.api.paused(), "Discord client is off");
            let d = v["data"].take();
            let event = field(&v, "event")?;
            if event == "READY" {
                ensure!(
                    app.recovery
                        .bot
                        .get()
                        .is_some_and(|id| d["user"]["id"] == *id)
                );
            }
            if event == "THREAD_UPDATE"
                && d["guild_id"] == app.store.guild
                && d["parent_id"] == app.store.parent
                && let (Some(id), Some(name)) = (d["id"].as_str(), d["name"].as_str())
            {
                app.store.remember_names([(id, name)])?;
            }
            app.api.channels.observe(Some(event), &d);
            dispatch_gateway(app, &mut inbox.lock().unwrap(), Some(event), d);
        }
        "clock" => {
            if let Some(ms) = v["latency"].as_u64() {
                health::record(&app.store.db()?, "gateway", Duration::from_millis(ms));
            }
        }
        "schedule" => {
            if app.api.paused() {
                quota::tick(app).await?;
                return Ok(json!({"ok":true}));
            }
            let due = serde_json::from_value(v["due"].take())?;
            let a = app.clone();
            tokio::spawn(async move {
                let _ = a.hourly().await;
            });
            let a = app.clone();
            tokio::spawn(async move {
                static BUSY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
                if let Ok(_only) = BUSY.try_lock() {
                    let _ = quota::tick(&a).await;
                    if schedule::dispatch(&a, due).await.is_err() {
                        log_event("Schedule check deferred");
                    }
                }
            });
        }
        _ => anyhow::bail!("Unknown component"),
    }
    Ok(json!({"ok":true}))
}

fn pool(base: &Path, control: &Path, role: &str) -> Result<()> {
    let disabled = role == "discord" && base.join("discord.off").try_exists()?;
    let root = base.join("runners");
    let mut active = false;
    let refresh = base.join(format!("{role}.refresh"));
    for d in fs::read_dir(&root)?.flatten() {
        let dir = d.path();
        if d.file_name().len() != 32
            || !dir.join("component").is_file()
            || fs::read_to_string(dir.join("component"))? != role
        {
            continue;
        }
        if dir.join("exited").exists() {
            let _ = fs::File::create_new(dir.join("consumed"));
            continue;
        }
        if dir.join("consumed").exists() {
            continue;
        }
        if !dir.join("launch").exists() && !dir.join("claimed").exists() {
            let _ = fs::File::create_new(dir.join("consumed"));
            continue;
        }
        if disabled || active || refresh.exists() {
            let _ = fs::File::create_new(dir.join("kill"));
        }
        active = true;
    }
    if !active && !disabled {
        if refresh.exists() {
            fs::remove_file(refresh)?;
        }
        let dir = runner_pool::fresh(&root)?;
        runner::atomic(&dir.join("component"), role.as_bytes())?;
        runner_pool::signal(control, &dir)?;
    }
    Ok(())
}

#[tokio::test]
async fn only_paired_component_transport_accepts_gateway_events() -> Result<()> {
    let (dir, store) = crate::tests::fixture();
    let app = Arc::new(crate::tests::test_app(
        store,
        dir.path(),
        "100",
        mpsc::unbounded_channel().0,
    ));
    app.recovery.bot.set("bot".into()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let key = config::random()?;
    runner::atomic(
        &dir.path().join("components.sealed"),
        &config::seal(serde_json::to_vec(&(&url, &key))?)?,
    )?;
    let inbox = Arc::new(Mutex::new(Inbox::default()));
    let a = app.clone();
    let listener = tokio::spawn(nightwire_mesh::listen(listener, key, move |event| {
        let a = a.clone();
        let i = inbox.clone();
        async move { receive(&a, &i, event).await }
    }));
    let mut event = json!({"op":"gateway","event":"READY","data":{"user":{"id":"bot"}}});
    assert!(
        nightwire_mesh::request(&url, &config::random()?, event.clone())
            .await
            .is_err()
    );
    submit(dir.path(), event.clone()).await?;
    event["data"]["user"]["id"] = "wrong".into();
    assert!(submit(dir.path(), event).await.is_err());
    app.draining.store(true, Ordering::Release);
    assert!(
        submit(dir.path(), json!({"op":"schedule","due":[]}))
            .await
            .is_err()
    );
    listener.abort();
    Ok(())
}

#[test]
fn component_restart_is_scoped_to_its_job() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let base = dir.path();
    let control = base.join("boot-test");
    let root = base.join("runners");
    fs::create_dir(&root)?;
    let live = runner_pool::fresh(&root)?;
    fs::write(live.join("claimed"), [])?;
    for role in ["discord", "scheduler", "discord"] {
        pool(base, &control, role)?;
    }
    let jobs = || {
        fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.join("component").is_file() && !p.join("consumed").exists())
            .collect::<Vec<_>>()
    };
    assert_eq!(jobs().len(), 2);
    fs::write(base.join("discord.refresh"), [])?;
    pool(base, &control, "discord")?;
    let old = jobs()
        .into_iter()
        .find(|p| p.join("kill").exists())
        .unwrap();
    assert_eq!(fs::read_to_string(old.join("component"))?, "discord");
    fs::write(old.join("exited"), [])?;
    pool(base, &control, "discord")?;
    assert!(old.join("consumed").exists());
    assert_eq!(jobs().len(), 2);
    fs::write(base.join("discord.off"), [])?;
    pool(base, &control, "discord")?;
    for job in jobs() {
        assert_eq!(
            job.join("kill").exists(),
            fs::read_to_string(job.join("component"))? == "discord"
        );
    }
    assert!(!live.join("kill").exists());
    Ok(())
}

async fn monitor(app: Arc<App>, base: PathBuf) {
    let mut sample = Instant::now();
    let mut refresh = sample;
    loop {
        if !app.draining.load(Ordering::Acquire) {
            app.api
                .pause(base.join("discord.off").try_exists().unwrap_or(true));
            for role in ["discord", "scheduler"] {
                if pool(&base, &app.control, role).is_err() {
                    log_event("Component startup deferred");
                }
            }
            if Instant::now() >= sample {
                sample = Instant::now() + Duration::from_secs(30);
                let dashboard = Instant::now() >= refresh;
                if dashboard {
                    refresh = Instant::now() + Duration::from_secs(60);
                }
                let file = app.store.file.clone();
                tokio::task::spawn_blocking(move || {
                    if let Ok(db) = Connection::open(&file) {
                        health::sample(&db);
                    }
                    if dashboard {
                        let _ = dashboard::write(&file);
                    }
                });
            }
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

pub(crate) fn source() -> Result<PathBuf> {
    let conf: Value = serde_json::from_slice(&fs::read(config::root()?.join("primary.json"))?)?;
    Ok(PathBuf::from(field(&conf, "source")?))
}
pub(crate) fn maintenance(app: &App, tid: &str, action: &str) -> Result<()> {
    let dir = runner_pool::fresh(&config::root()?.join("runtime/runners"))?;
    runner::atomic(&dir.join("component"), b"maintenance")?;
    runner::atomic(&dir.join("change"), &serde_json::to_vec(&(tid, action))?)?;
    runner_pool::signal(&app.control, &dir)
}
async fn apply_update(root: &Path, dir: &Path) -> Result<()> {
    let (tid, action): (String, String) = serde_json::from_slice(&fs::read(dir.join("change"))?)?;
    let cfg = root.with_file_name("config.toml");
    let store = Store::load(&cfg)?;
    let api = connect(&cfg, &store).await?;
    api.check(&store, &tid).await?;
    let command = match action.as_str() {
        "rollback" => "Rollback",
        "restart" => "Restart",
        "local" => "All",
        "update" => "GitHub",
        _ => anyhow::bail!("Unknown maintenance request"),
    };
    let ps = PathBuf::from(env::var_os("SystemRoot").context("Windows")?)
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let ok = tokio::process::Command::new(ps)
        .current_dir(source()?)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "RemoteSigned",
            "-File",
            r".\scripts\update-components.ps1",
            command,
        ])
        .creation_flags(0x08000000)
        .status()
        .await?
        .success();
    api.send(
        &store,
        &tid,
        if ok {
            "**Nightwire update complete.** The desktop supervisor is online."
        } else {
            "**Nightwire update could not be verified.** Check Settings and the release report."
        },
        false,
    )
    .await
}

async fn submit(base: &Path, body: Value) -> Result<()> {
    let (url, key): (String, String) =
        serde_json::from_slice(&config::unseal(fs::read(base.join("components.sealed"))?)?)?;
    ensure!(
        url.strip_prefix("http://127.0.0.1:")
            .is_some_and(|p| p.parse::<u16>().is_ok())
    );
    ensure!(nightwire_mesh::request(&url, &key, body).await?["ok"] == true);
    Ok(())
}

fn digest(exe: &Path) -> Result<String> {
    let mut h = Sha256::new();
    std::io::copy(&mut fs::File::open(exe)?, &mut h)?;
    Ok(format!("{:x}", h.finalize()))
}
pub(crate) async fn component(dir: &Path) -> Result<()> {
    let root = config::root()?;
    let base = root.join("runtime");
    ensure!(dir.parent() == Some(base.join("runners").as_path()) && dir.join("claimed").is_file());
    let role = fs::read_to_string(dir.join("component"))?;
    if matches!(role.as_str(), "maintenance" | "android-build") {
        let result = if role == "android-build" {
            android::build::run(&root, dir).await
        } else {
            apply_update(&root, dir).await
        };
        let _ = fs::File::create_new(dir.join("consumed"));
        return result;
    }
    ensure!(matches!(role.as_str(), "discord" | "scheduler"));
    if redirect(dir, &role).await? {
        return Ok(());
    }
    let hash = digest(&env::current_exe()?)?;
    run_component(dir, &base, &root, &role, &hash).await
}
pub(crate) async fn redirect(dir: &Path, role: &str) -> Result<bool> {
    if env::var_os("NIGHTWIRE_COMPONENT").is_some() {
        return Ok(false);
    }
    let base = config::root()?.join("runtime");
    let pin = base.join(format!("{role}.version"));
    if dir.parent() != Some(base.join("runners").as_path()) || !pin.exists() {
        return Ok(false);
    }
    let hash = digest(&env::current_exe()?)?;
    if pin.is_file() {
        let target = fs::read_to_string(&pin)?;
        ensure!(target.len() == 64 && target.bytes().all(|b| b.is_ascii_hexdigit()));
        if target != hash && env::var_os("NIGHTWIRE_COMPONENT").is_none() {
            let exe = base.join("components").join(&target).join("nightwire.exe");
            ensure!(digest(&exe)? == target);
            // A pinned component stays in this same kill-on-close supervisor job.
            let status = tokio::process::Command::new(exe)
                .args(["runner"])
                .arg(dir)
                .env("NIGHTWIRE_COMPONENT", "1")
                .creation_flags(0x08000000)
                .status()
                .await?;
            ensure!(status.success());
            return Ok(true);
        }
    }
    Ok(false)
}
async fn run_component(dir: &Path, base: &Path, root: &Path, role: &str, hash: &str) -> Result<()> {
    let _single = unified::lock(base.join(format!("{role}.lock")))?;
    let _ = LOG.set(root.with_file_name("logs").join("native-worker.log"));
    let ready = || runner::atomic(&dir.join("online"), hash.as_bytes());
    if role == "scheduler" {
        let store = Store::load(&root.with_file_name("config.toml"))?;
        loop {
            if let Ok(rows) = schedule::due(&store, epoch())
                && submit(base, json!({"op":"schedule","due":rows}))
                    .await
                    .is_ok()
                && !dir.join("online").exists()
            {
                ready()?;
            }
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    }
    let cfg = root.with_file_name("config.toml");
    let store = Store::load(&cfg)?;
    let mut shard = Shard::new(
        ShardId::ONE,
        discord_client(&cfg)?.token,
        Intents::GUILDS
            | Intents::GUILD_MESSAGES
            | Intents::MESSAGE_CONTENT
            | Intents::GUILD_MESSAGE_TYPING,
    );
    let mut clock = tokio::time::interval(Duration::from_secs(30));
    loop {
        let raw = tokio::select! {
            _=clock.tick()=>{
                if let Some(l)=shard.latency().recent().first(){
                    let _=submit(base,json!({"op":"clock","latency":l.as_millis()})).await;
                }
                continue;
            }
            msg=shard.next()=>msg.context("gateway closed")??,
        };
        let Message::Text(text) = raw else { continue };
        let mut packet: Value = serde_json::from_str(&text)?;
        let data = packet["d"].take();
        let Some(t) = packet["t"].as_str() else {
            continue;
        };
        match t {
            "MESSAGE_CREATE" | "INTERACTION_CREATE" if !owner(&data, &store) => continue,
            "TYPING_START" if data["user_id"] != store.owner => continue,
            "READY" | "RESUMED" | "MESSAGE_CREATE" | "INTERACTION_CREATE" | "TYPING_START"
            | "THREAD_DELETE" | "CHANNEL_UPDATE" | "CHANNEL_DELETE" | "THREAD_UPDATE"
            | "THREAD_LIST_SYNC" | "GUILD_CREATE" | "GUILD_DELETE" => {}
            _ => continue,
        }
        let data = match t {
            "READY" => json!({"user":{"id":data["user"]["id"]}}),
            "GUILD_CREATE" | "GUILD_DELETE" | "THREAD_LIST_SYNC" => Value::Null,
            _ => data,
        };
        let ok = submit(base, json!({"op":"gateway","event":t,"data":data}))
            .await
            .is_ok();
        if matches!(t, "READY" | "RESUMED") {
            ensure!(ok, "Gateway handoff incomplete");
            ready()?;
        }
        if !ok {
            log_event("Gateway delivery deferred to history recovery");
        }
    }
}
