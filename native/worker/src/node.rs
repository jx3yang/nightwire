//! Opt-in native endpoint. A standalone host owns its local sessions and does
//! not need a bot token, a Discord connection, or another resident broker.
use super::*;
use nightwire_mesh::config;
use nightwire_mesh::pictures;
pub(crate) fn bound_thread(store: &Store, tid: &str) -> bool {
    dispatch::binding(store, tid).is_ok()
}
use nightwire_transcript::discovery::{Inventory, PREFIX};
use rusqlite::{Connection, OptionalExtension, params};
use std::io::IsTerminal;

mod android;
pub(crate) mod clear;
mod dictate;
mod dispatch;
pub(crate) mod durable;
mod inbox;
pub(crate) mod limits;
pub(crate) mod lineage;
pub(crate) mod linked;
mod mail;
pub(crate) mod primary;
mod shared;
mod steering;
pub(crate) mod unified;
const ADDR: &str = "127.0.0.1:8420";

fn standalone_full(mode: Option<&str>, supervised: bool) -> bool {
    // Older supervisors omit the flag for an explicit workspace launch.
    // The desktop launcher sends --full-host for its default from now on.
    mode == Some("--full-host") || (mode.is_none() && !supervised)
}

pub fn attach(app: &Arc<App>) {
    let Ok(root) = config::root() else { return };
    if !root.join("discord.enabled").is_file() {
        return;
    }
    let app = app.clone();
    tokio::spawn(async move {
        let result: Result<()> = async {
            let listener = tokio::net::TcpListener::bind(ADDR).await?;
            nightwire_mesh::listen_sessions(listener, config::host()?, move |v| {
                machine::handle(app.clone(), v)
            })
            .await
        }
        .await;
        if result.is_err() {
            log_event("Machine endpoint unavailable. Check pairing and loopback port 8420");
        }
    });
}

pub async fn cli(args: &[&str]) -> Result<()> {
    let root = config::root()?;
    match args {
        ["agent", rest @ ..] => return mail::cli(&root, rest).await,
        ["mesh", "init"] => {
            service::secure(&root)?;
            config::initialize()?;
            println!(
                "Local machine paired. Run mesh serve in your workspace or mesh enable for the Discord service."
            );
        }
        ["mesh", "key"] => {
            ensure!(
                std::io::stdout().is_terminal(),
                "Show the key only in a private interactive console"
            );
            println!(
                "Private pairing key. Anyone holding it can control this host.\n{}",
                config::host()?
            );
        }
        ["mesh", "rotate"] => {
            config::host()?;
            fs::remove_file(root.join("host.key"))?;
            config::initialize()?;
            println!(
                "New host key created. Restart the endpoint to revoke the old key and pair remote clients again."
            );
        }
        ["mesh", "prepare-primary"] => primary::configure(&root).await?,
        ["mesh", "autoresume", action] => limits::cli(&root, action).await?,
        ["mesh", "status"] => {
            let view = nightwire_mesh::request(
                &format!("http://{ADDR}"),
                &config::host()?,
                json!({"op":"backend"}),
            )
            .await?;
            ensure!(
                view["unified"] == true && view["independent"] == true,
                "Unified service not active"
            );
            println!(
                "Unified Session API online Â· {} Â· one supervisor Â· {} linked and {} local turns",
                field(&view, "release")?,
                view["linked"],
                view["local"]
            );
            if let Some(mode) = view["desktop_access"].as_str() {
                println!("Default access for desktop chats Â· {mode}");
            }
            if let Some(enabled) = view["discord_client"].as_bool() {
                println!("Discord client {}", if enabled { "on" } else { "off" });
            }
        }
        ["mesh", "check-unify"] => {
            config::host()?;
            ensure!(
                service::running(&root.with_file_name("runtime"))?,
                "Start the Nightwire service before unifying"
            );
            ensure!(
                !root.join("primary.json").exists(),
                "Desktop already owns Discord"
            );
            ensure!(
                !root.join("discord.enabled").try_exists()?,
                "Disable the legacy endpoint first"
            );
        }
        ["mesh", "unify", workspace] => {
            ensure!(
                !root.join("primary.json").exists(),
                "Desktop already owns Discord"
            );
            ensure!(
                !root.join("discord.enabled").try_exists()?,
                "Disable the legacy endpoint first"
            );
            config::host()?;
            let path = PathBuf::from(workspace);
            ensure!(
                path.is_absolute() && path.is_dir(),
                "Use an absolute workspace directory"
            );
            fs::create_dir_all(root.join("runtime"))?;
            let _owner = unified::lock(root.join("runtime/supervisor.lock"))?;
            let _node = unified::lock(root.join("node.lock"))?;
            runner::atomic(&root.join("unified.json"), &serde_json::to_vec(&path)?)?;
            println!("Unified Session API selected for the next service start.");
        }
        ["mesh", "enable"] => {
            ensure!(
                !root.join("unified.json").exists(),
                "Disable unified mode first"
            );
            config::host()?;
            fs::write(root.join("discord.enabled"), [])?;
            println!("Machine endpoint enabled on next service start.");
        }
        ["mesh", "disable"] => {
            if root.join("unified.json").try_exists()? {
                fs::remove_file(root.join("unified.json"))?;
            }
            if root.join("discord.enabled").exists() {
                fs::remove_file(root.join("discord.enabled"))?;
            }
            println!(
                "Machine endpoint disabled on next service start. Stop any standalone host separately."
            );
        }
        ["pair", name, url] => {
            nightwire_mesh::validate_url(url)?;
            service::secure(&root)?;
            config::pair(name, url, &setup::hidden("Pairing key (hidden)")?)?;
            println!("Machine saved. Reopen Nightwire Client.");
        }
        ["forget", name] => config::forget(name)?,
        ["mesh", "serve"] | ["mesh", "serve", "--full-host" | "--linked" | "--workspace"] => {
            ensure!(
                !root.join("unified.json").try_exists()?,
                "Unified mode selected. Use mesh disable before returning to standalone."
            );
            let secret = config::host()?;
            let lock = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(root.join("node.lock"))?;
            lock.try_lock()
                .context("A standalone host is already running")?;
            let runtime = durable::Runtime::environment(&root)?;
            let _owner = if runtime.is_none() {
                // A crashed API releases node.lock before its supervisor can
                // restart it. Do not let a foreground host take over that gap.
                let folder = root.join("runtime");
                fs::create_dir_all(&folder)?;
                let file = fs::OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .write(true)
                    .open(folder.join("supervisor.lock"))?;
                file.try_lock().context("Desktop supervisor active")?;
                Some(file)
            } else {
                None
            };
            let full = standalone_full(args.get(2).copied(), runtime.is_some());
            let mut host = Node::open(
                Connection::open(root.join("node.sqlite"))?,
                env::current_dir()?,
                full,
            )?;
            host.runtime = runtime;
            host.inventory = Inventory::local();
            if root.join("primary.json").try_exists()? {
                ensure!(args.contains(&"--linked") && host.runtime.is_some());
                return primary::serve(host, &root, secret).await;
            }
            if args.contains(&"--linked") {
                host.linked = Some(linked::Linked::open().await?);
            }
            let host = Arc::new(host);
            println!(
                "Nightwire standalone on {ADDR} in {} ({})",
                host.cwd.display(),
                host.desktop_access_label()?
            );
            let addr = match &host.runtime {
                Some(r) => r.address()?,
                None => ADDR.parse()?,
            };
            let listener = tokio::net::TcpListener::bind(addr).await?;
            if let Some(runtime) = &host.runtime {
                runtime.watch(&host)?;
            } else {
                limits::watch(&host);
            }
            nightwire_mesh::listen_sessions(listener, secret, move |v| {
                let host = host.clone();
                async move { host.handle(v).await }
            })
            .await?;
        }
        _ => anyhow::bail!(
            "Use mesh init|key|rotate|enable|unify WORKSPACE|status|disable|serve [--full-host|--workspace|--linked], pair NAME URL or forget NAME"
        ),
    }
    Ok(())
}

struct Turn {
    steer: Option<String>,
    question: Option<steering::Question>,
    input: UnboundedSender<Command>,
    progress: Option<(std::time::Instant, String)>,
}
pub(crate) struct Node {
    draining: AtomicBool,
    runtime: Option<durable::Runtime>,
    inventory: Inventory,
    linked: Option<linked::Linked>,
    service: Option<Arc<App>>,
    cwd: PathBuf,
    full: bool,
    db: Mutex<Connection>,
    turns: Mutex<HashMap<String, Turn>>,
}

const AGENTS: [&str; 4] = ["codex", "claude", "koji", "qwen"];
fn health(active: usize) -> String {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut info = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as _,
        ..Default::default()
    };
    // SAFETY: initialized and correctly sized Windows output buffer.
    if unsafe { GlobalMemoryStatusEx(&mut info) } != 0 {
        return format!(
            "{active} active | {:.1} GiB RAM available",
            info.ullAvailPhys as f64 / 1073741824.
        );
    }
    format!("{active} active")
}

impl Node {
    fn desktop_access(&self) -> Result<Option<nightwire_agent::Access>> {
        if let Some(l) = &self.linked {
            return l.store.desktop_access();
        }
        Ok(Some(if self.full {
            nightwire_agent::Access::FullHost
        } else {
            nightwire_agent::Access::WorkspaceWrite
        }))
    }
    fn desktop_access_label(&self) -> Result<&'static str> {
        use nightwire_agent::Access::*;
        Ok(match self.desktop_access()? {
            Some(FullHost) => "full",
            Some(WorkspaceOnline) => "workspace-online",
            Some(WorkspaceWrite) => "workspace",
            Some(ReadOnly) => "read",
            None => "ask",
        })
    }
    fn picture_dir(&self) -> Result<PathBuf> {
        #[cfg(test)]
        {
            Ok(self.cwd.join("test-pictures"))
        }
        #[cfg(not(test))]
        {
            pictures::folder()
        }
    }
    fn open(db: Connection, cwd: PathBuf, full: bool) -> Result<Self> {
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch(durable::SCHEMA)?;
        db.execute_batch(android::build::SCHEMA)?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS sessions(id TEXT PRIMARY KEY,agent TEXT,cwd TEXT,sid TEXT,name TEXT,prompt TEXT,answer TEXT,state TEXT,updated INTEGER);
            CREATE TABLE IF NOT EXISTS sent(key TEXT PRIMARY KEY,id TEXT);
            CREATE TABLE IF NOT EXISTS desktop_followups(seq INTEGER PRIMARY KEY,id TEXT NOT NULL,key TEXT UNIQUE,prompt TEXT,state TEXT);
            CREATE INDEX IF NOT EXISTS desktop_receipts ON desktop_followups(id,seq);
            UPDATE desktop_followups SET state='unconfirmed' WHERE state='sending' AND id NOT IN (SELECT id FROM mesh_runs);
            CREATE TABLE IF NOT EXISTS preferences(id TEXT PRIMARY KEY,model TEXT,effort TEXT);
            CREATE TABLE IF NOT EXISTS desktop_history(seq INTEGER PRIMARY KEY,id TEXT NOT NULL,prompt TEXT,answer TEXT,created INTEGER,updated INTEGER);
            CREATE INDEX IF NOT EXISTS desktop_by_session ON desktop_history(id,seq);
            INSERT INTO desktop_history(id,prompt,answer,created,updated)
                SELECT id,prompt,answer,updated,updated FROM sessions s WHERE prompt IS NOT NULL
                AND NOT EXISTS (SELECT 1 FROM desktop_history h WHERE h.id=s.id);
            CREATE TRIGGER IF NOT EXISTS desktop_answer AFTER UPDATE OF answer ON sessions
            WHEN NEW.state!='Running' OR NEW.answer!='' BEGIN
                UPDATE desktop_history SET answer=NEW.answer,updated=unixepoch()
                WHERE seq=(SELECT max(seq) FROM desktop_history WHERE id=NEW.id);
            END;
            UPDATE sessions SET state='Interrupted' WHERE state='Running' AND id NOT IN (SELECT id FROM mesh_runs);")?;
        db.execute_batch(shared::SCHEMA)?;
        db.execute_batch(steering::SCHEMA)?;
        db.execute_batch(inbox::SCHEMA)?;
        db.execute_batch(mail::SCHEMA)?;
        db.execute_batch(clear::SCHEMA)?;
        db.execute_batch(limits::SCHEMA)?;
        db.execute_batch("CREATE TRIGGER IF NOT EXISTS finish_context_clear AFTER UPDATE OF sid ON sessions
            WHEN NEW.sid IS NOT NULL BEGIN UPDATE context_clears SET fresh=0 WHERE chat=NEW.id AND fresh=1; END;")?;
        Ok(Self::from_db(db, cwd, full))
    }
    fn from_db(db: Connection, cwd: PathBuf, full: bool) -> Self {
        Self {
            draining: AtomicBool::new(false),
            runtime: None,
            inventory: Inventory::default(),
            linked: None,
            service: None,
            cwd,
            full,
            db: Mutex::new(db),
            turns: Mutex::new(HashMap::new()),
        }
    }
    fn old_binding(&self, tid: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT id FROM mesh_runs WHERE public=?",
                [format!("linked:{tid}")],
                |r| r.get(0),
            )
            .optional()?)
    }
    async fn handle(self: &Arc<Self>, v: Value) -> Result<Value> {
        let op = field(&v, "op")?;
        if matches!(op, "agent_list" | "agent_message") {
            return mail::handle(self, v).await;
        }
        if matches!(op, "android_update" | "android_apk") {
            return android::handle(v).await;
        }
        if matches!(op, "android_build" | "android_build_status") {
            let node = self.clone();
            return tokio::task::spawn_blocking(move || android::build::handle(&node, &v)).await?;
        }
        if op == "dictate" {
            return dictate::handle(v).await;
        }
        if op == "open_link" {
            let id = field(&v, "id")?;
            let dest = field(&v, "path")?;
            ensure!(!dest.is_empty() && dest.len() < 8192);
            let mut query = json!({"op":"read","id":id,"source":"provider","timeline":true});
            for _ in 0..8 {
                let page = self.process(query.clone()).await?;
                if let Some(url) = output::remote_link(&page, &self.cwd, dest).await? {
                    return Ok(json!({"url":url}));
                }
                let Some(before) = page["before"].as_str() else {
                    break;
                };
                query["before"] = before.into();
            }
            return Ok(json!({"status":"unavailable"}));
        }
        if op == "backend" {
            let linked = self
                .service
                .as_ref()
                .map_or(0, |a| a.live.lock().unwrap().len());
            let (local,inherited):(usize,usize)=self.db.lock().unwrap().query_row("SELECT count(*) FILTER(WHERE public NOT LIKE 'linked:%'),count(*) FILTER(WHERE public LIKE 'linked:%') FROM mesh_runs",[],|r|Ok((r.get(0)?,r.get(1)?)))?;
            let linked = linked + inherited;
            return Ok(
                json!({"discord_client":self.service.as_ref().map(|app| !app.api.paused()),"unified":self.service.is_some(),"independent":self.runtime.is_some(),"release":env::var("NIGHTWIRE_RELEASE").ok(),"linked":linked,"local":local,"desktop_access":self.desktop_access_label()?}),
            );
        }
        if op == "home" {
            return usage::home::report(self.linked.as_ref().map(|l| l.store.file.clone())).await;
        }
        if op == "seen" {
            return inbox::seen(self, &v);
        }
        if op == "clear" {
            return clear::handle(self, &v).await;
        }
        if op == "autoresume" {
            return limits::set(self, &v).await;
        }
        // Capture before loading the page. A concurrent reply must remain unread.
        let pending = if op == "read" && v.get("before").is_none() {
            inbox::pending(self, field(&v, "id")?)?
        } else {
            None
        };
        let read = (op == "read").then(|| {
            (
                v["id"].as_str().unwrap_or_default().to_owned(),
                v["before"].is_null(),
            )
        });
        let mut reply = self.process(v).await?;
        if let Some((id, latest)) = read {
            mail::overlay(&self.db.lock().unwrap(), &id, latest, &mut reply)?;
            if latest {
                if let Some(setting) = limits::status(self, &id)? {
                    reply["autoresume"] = setting;
                }
                if reply["context"].is_null()
                    && !id.starts_with("child:")
                    && !id.starts_with("new:")
                {
                    let node = self.clone();
                    if let Ok(Some(snapshot)) =
                        tokio::task::spawn_blocking(move || lineage::context(&node, &id)).await
                    {
                        reply["context"] = snapshot;
                    }
                }
                if reply["context"].is_object() {
                    commands::catalog::profiles()
                        .await
                        .context(&mut reply["context"]);
                }
            }
        }
        if let Some(version) = pending {
            reply["unread_version"] = version.into();
        }
        Ok(reply)
    }
    async fn process(self: &Arc<Self>, v: Value) -> Result<Value> {
        let op = field(&v, "op")?;
        let before = v["before"].as_str();
        let timeline = v["timeline"] == true;
        let target = v["id"].as_str().unwrap_or_default().to_owned();
        if op == "events" || op == "organize" {
            return shared::handle(self, &v).await;
        }
        if op == "picture" {
            let root = target
                .strip_prefix("child:")
                .and_then(|s| s.split_once(':'))
                .map(|v| v.0);
            if let Some(tid) = root
                .filter(|s| !s.starts_with("local-"))
                .or_else(|| target.strip_prefix("linked:"))
            {
                let linked = self.linked.as_ref().context("Linked sessions disabled")?;
                dispatch::check(linked, tid).await?;
            }
            let node = self.clone();
            return tokio::task::spawn_blocking(move || {
                lineage::picture(node.linked.as_ref().map(|l| &l.store), Some(&node), &v)
            })
            .await?;
        }
        if target.starts_with("child:") {
            ensure!(op == "read");
            let id = target.split(':').nth(1).context("Thread required")?;
            if !id.starts_with("local-") {
                let linked = self.linked.as_ref().context("Linked sessions disabled")?;
                dispatch::check(linked, id).await?;
            }
            // Large inherited JSONL transcripts must not stall the agent I/O loop.
            let node = self.clone();
            return tokio::task::spawn_blocking(move || {
                lineage::read(
                    node.linked.as_ref().map(|l| &l.store),
                    Some(&node),
                    field(&v, "id")?,
                    v["before"].as_str(),
                    timeline,
                )
            })
            .await?;
        }
        let link = if let Some(id) = target.strip_prefix("linked:") {
            let linked = self.linked.as_ref().context("Linked sessions disabled")?;
            if op == "read" {
                // The desktop prefers original Markdown. Older clients and migrated
                // sessions still use the Discord history (with its own cursor space).
                let provider_page = before.is_some_and(|c| {
                    c.starts_with("item:") || c.starts_with("line:") || c.starts_with("past:")
                });
                if (linked.api.paused() || v["source"] == "provider")
                    && (before.is_none() || provider_page)
                {
                    dispatch::check(linked, id).await?;
                    let node = self.clone();
                    let tid = id.to_owned();
                    let cursor = before.map(str::to_owned);
                    let result = tokio::task::spawn_blocking(move || {
                        let store = &node
                            .linked
                            .as_ref()
                            .context("Linked sessions disabled")?
                            .store;
                        lineage::lead(store, &tid, cursor.as_deref(), timeline)
                    })
                    .await?;
                    if let Ok((mut page, inputs)) = result {
                        let binding = dispatch::binding(&linked.store, id)?;
                        page["state"] = binding.state.clone().into();
                        if self.service.is_none() {
                            dispatch::decorate(&self.db.lock().unwrap(), &binding, &mut page)?;
                        }
                        page["source"] = "provider".into();
                        self.linked_progress(
                            id,
                            &binding.key,
                            &mut page,
                            before.is_none().then_some(&inputs),
                        )?;
                        return Ok(page);
                    }
                    ensure!(!provider_page, "History unavailable");
                }
                let page = linked.read(id, dispatch::cursor(before)?.0).await?;
                let mut page = self.merge(&linked.store, id, page, before)?;
                self.linked_progress(
                    id,
                    &dispatch::binding(&linked.store, id)?.key,
                    &mut page,
                    before.is_none().then_some(&[]),
                )?;
                return Ok(page);
            }
            ensure!(matches!(
                op,
                "send" | "send_images" | "steer" | "steer_images" | "answer" | "stop"
            ));
            dispatch::check(linked, id).await?;
            if let Some(app) = &self.service {
                return unified::input(self, app, id, v).await;
            }
            Some((&linked.store, id))
        } else {
            None
        };
        if op == "read" {
            let id = field(&v, "id")?;
            if let Some(agent) = id.strip_prefix("new:") {
                ensure!(AGENTS.contains(&agent));
                return Ok(
                    json!({"answer":"Send a prompt to start a session on this machine.","state":"New"}),
                );
            }
            let provider_page = before.is_some_and(|c| {
                c.starts_with("item:")
                    || c.starts_with("line:")
                    || c.starts_with("past:")
                    || c.starts_with("saved:")
            });
            if (before.is_none() || provider_page)
                && (timeline
                    || id.starts_with(PREFIX)
                    || clear::managed(&self.db.lock().unwrap(), id)?)
            {
                let node = self.clone();
                let local = id.to_owned();
                let cursor = before.map(str::to_owned);
                let result = tokio::task::spawn_blocking(move || {
                    lineage::local(&node, &local, cursor.as_deref())
                })
                .await?;
                if let Ok((mut page, inputs)) = result {
                    self.progress(id, &mut page, before.is_none().then_some(&inputs))?;
                    return Ok(page);
                }
                ensure!(!provider_page, "History unavailable");
            }
            let saved = self.inventory.lookup(id);
            let cwd = saved.as_ref().map_or(&self.cwd, |l| &l.cwd);
            let mut page = dispatch::page(
                &self.db.lock().unwrap(),
                id,
                cwd.to_str().context("Workspace path unavailable")?,
                before,
            )?;
            self.progress(id, &mut page, before.is_none().then_some(&[]))?;
            return Ok(page);
        }
        if op == "list" {
            let mut view = shared::snapshot(&self.db.lock().unwrap())?;
            let profiles = commands::catalog::profiles().await;
            let mut linked = vec![];
            if let Some(l) = &self.linked {
                linked = if self.service.is_some() {
                    let names = l.names.try_lock().ok();
                    let mut rows = if let Some(names) = names {
                        l.rows(&names.1)?
                    } else {
                        l.rows(&HashMap::new())?
                    };
                    for r in &mut rows {
                        r["id"] = format!("linked:{}", field(r, "id")?).into();
                    }
                    rows
                } else {
                    l.list().await?
                };
                if let Some(app) = &self.service {
                    let bindings = dispatch::bindings(&l.store)?;
                    for row in &mut linked {
                        let tid = field(row, "id")?.trim_start_matches("linked:").to_owned();
                        if let Some(b) = bindings.get(&tid) {
                            row["activity_ms"] = (b.updated * 1000).into();
                        }
                        if self.old_binding(&tid)?.is_some() {
                            row["owned"] = true.into();
                            row["state"] = "Running".into();
                        } else {
                            app.runners.sessions.decorate(&tid, row);
                        }
                    }
                    view["unified"] = true.into();
                } else {
                    self.overlay(&l.store, &mut linked)?;
                }
            }
            let node = self.clone();
            let mut list =
                tokio::task::spawn_blocking(move || node.list(linked, profiles.menu.clone()))
                    .await??;
            view.as_object_mut()
                .unwrap()
                .append(list.as_object_mut().unwrap());
            view["independent"] = self.runtime.is_some().into();
            view["release"] = json!(env::var("NIGHTWIRE_RELEASE").ok());
            return Ok(view);
        }
        ensure!(matches!(
            op,
            "send" | "send_images" | "steer" | "steer_images" | "answer" | "stop"
        ));
        // Live input and Stop are independent of model discovery. A slow
        // catalog refresh must not stall control of an existing process.
        let profiles = if matches!(op, "send" | "send_images") {
            Some(commands::catalog::profiles().await)
        } else {
            None
        };
        if matches!(op, "send_images" | "steer_images") {
            let dir = self.picture_dir()?;
            let (body, images) = tokio::task::spawn_blocking(move || {
                let mut body = v;
                let files = pictures::prepare(&dir, &mut body, false)?;
                Ok::<_, anyhow::Error>((body, files))
            })
            .await??;
            return self.mutate(&body, link, profiles.as_deref(), images);
        }
        self.mutate(&v, link, profiles.as_deref(), vec![])
    }
    fn list(&self, linked: Vec<Value>, menu: Value) -> Result<Value> {
        let cwd = self.cwd.to_str().context("Workspace path unavailable")?;
        let mut sessions=AGENTS.map(|agent|json!({"id":format!("new:{agent}"),"name":format!("New {agent} session"),"agent":agent,"state":"New"})).to_vec();
        {
            let db = self.db.lock().unwrap();
            let mut q = db.prepare(
                "SELECT id,name,agent,state,model,effort,updated,coalesce(q.due,f.reset) FROM sessions LEFT JOIN preferences USING(id) LEFT JOIN mesh_quota q USING(id) LEFT JOIN mesh_limit_failure f USING(id) WHERE cwd=? AND id NOT LIKE 'linked:%' AND id NOT LIKE 'external-%' ORDER BY updated DESC",
            )?;
            for row in q.query_map([cwd],|r|Ok(json!({"id":r.get::<_,String>(0)?,"name":r.get::<_,String>(1)?,"agent":r.get::<_,String>(2)?,"state":r.get::<_,String>(3)?,"model":r.get::<_,Option<String>>(4)?,"effort":r.get::<_,Option<String>>(5)?,"limit_reset":r.get::<_,Option<i64>>(7)?,"activity_ms":r.get::<_,Option<i64>>(6)?.unwrap_or_default()*1000})))?{sessions.push(row?);}
        }
        crate::koji::annotate(&self.db.lock().unwrap(), &mut sessions);
        sessions.extend(linked);
        lineage::append(
            self.linked.as_ref().map(|l| &l.store),
            Some(self),
            &mut sessions,
        )?;
        let active = sessions
            .iter()
            .filter(|row| {
                matches!(
                    row["state"].as_str(),
                    Some("Running" | "Working" | "Queued")
                )
            })
            .count();
        let access = self.desktop_access_label()?;
        let mut reply = json!({"sessions":sessions,"health":health(active),"catalog":menu,"session_folders":1,"pictures":1,"discovery":1,"home":1,"desktop_access":access});
        reply["autoresume"] = 1.into();
        if access == "full" && android::build::supported(self) {
            reply["android_build"] = 1.into();
        }
        Ok(reply)
    }
    fn mutate(
        self: &Arc<Self>,
        v: &Value,
        link: Option<(&Store, &str)>,
        profiles: Option<&commands::catalog::Profiles>,
        images: Vec<PathBuf>,
    ) -> Result<Value> {
        let external = field(v, "id")?;
        let op = field(v, "op")?;
        let binding = link.map(|(s, id)| dispatch::binding(s, id)).transpose()?;
        let target = binding.as_ref().map_or(external, |b| b.key.as_str());
        // Read host settings before locking the local database or live turns.
        // A bound Discord thread gets its own saved permissions from Store::turn.
        let default_access = if binding.is_none() && op == "send" {
            self.desktop_access()?
        } else {
            None
        };
        // Resolve independently of the request body. A client cannot choose
        // another cwd, provider, saved ID or access mode by editing its row.
        let outside = if op == "send" && external.starts_with(PREFIX) {
            let Ok(found) = self.inventory.resume(external) else {
                return Ok(json!({"status":"session unavailable"}));
            };
            Some(found)
        } else {
            None
        };
        let mut db = self.db.lock().unwrap();
        ensure!(!self.draining.load(Ordering::Acquire), "Backend replacing");
        let cwd = self.cwd.to_str().context("Workspace path unavailable")?;
        let new = target.strip_prefix("new:");
        let folder = match v.get("folder") {
            Some(f) => {
                ensure!(new.is_some() && op == "send");
                f.as_str().context("Folder name required")?
            }
            None => "",
        };
        if let Some(a) = new {
            ensure!(AGENTS.contains(&a));
        }
        let key = field(v, "request_id")?;
        ensure!(key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit()));
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some(id) = tx
            .query_row("SELECT id FROM sent WHERE key=?", [key], |r| {
                r.get::<_, String>(0)
            })
            .optional()?
        {
            return Ok(json!({"status":"duplicate","id":id}));
        }
        if v["resume_due"] == true
            && (op != "send" || link.is_some() || !limits::due_now(&tx, target, key)?)
        {
            return Ok(json!({"status":"cancelled"}));
        }
        if durable::active(&tx, target)? {
            return durable::input(tx, v, target, images);
        }
        if op == "stop" {
            tx.execute("INSERT INTO sent VALUES(?,?)", params![key, external])?;
            tx.commit()?;
            let stopped = self
                .turns
                .lock()
                .unwrap()
                .get_mut(target)
                .filter(|turn| {
                    v.get("target_turn").is_none()
                        || (turn.steer.is_some()
                            && turn.steer.as_deref() == v["target_turn"].as_str())
                })
                .is_some_and(|turn| {
                    turn.steer = None;
                    turn.question = None;
                    turn.input.send(Command::Stop).is_ok()
                });
            return Ok(json!({"status":if stopped{"stopping"}else{"idle"}}));
        }
        let prompt = field(v, "prompt")?;
        ensure!(!prompt.trim().is_empty() && !prompt.contains('\0'));
        if matches!(op, "steer" | "answer") {
            return self.steer(tx, v, target, images);
        }
        ensure!(v.get("steer").is_none());
        if binding.is_none() && default_access.is_none() {
            return Ok(json!({"status":"approval required"}));
        }
        let mut resumed = None;
        let (id, agent, sid) = if let (Some(b), Some((s, tid))) = (&binding, link) {
            if b.busy || s.pending(tid)? > 0 {
                return Ok(json!({"status":"busy"}));
            }
            let settings = s.turn(tid, prompt.to_owned())?;
            if settings.approval {
                return Ok(json!({"status":"approval required"}));
            }
            let req = settings.request;
            ensure!(settings.agent == b.agent && req.session == b.sid);
            if req.session.is_none() {
                return Ok(json!({"status":"missing session, start a new one"}));
            }
            tx.execute(
                "INSERT OR IGNORE INTO sessions(id,agent,cwd,sid) VALUES(?,?,?,?)",
                params![target, b.agent, req.cwd.to_str(), req.session],
            )?;
            resumed = Some(req);
            (target.to_owned(), b.agent.clone(), b.sid.clone())
        } else if let Some((lead, name)) = &outside {
            tx.execute(
                "INSERT OR IGNORE INTO sessions(id,agent,cwd,sid,name) VALUES(?,?,?,?,?)",
                params![external, lead.agent, lead.cwd.to_str(), lead.sid, name],
            )?;
            let saved: Option<String> = tx.query_row(
                "SELECT sid FROM sessions WHERE id=? AND agent=? AND cwd=?",
                params![external, lead.agent, lead.cwd.to_str()],
                |r| r.get(0),
            )?;
            ensure!(saved.as_ref() == Some(&lead.sid) || clear::managed(&tx, external)?);
            (external.to_string(), lead.agent.clone(), saved)
        } else if let Some(agent) = new {
            let id = config::random()?[..32].to_owned();
            if !shared::place_new(&tx, &id, folder)? {
                return Ok(json!({"status":"folder unavailable"}));
            }
            let title = pictures::unpack(prompt).map_or(prompt, |(title, _)| title);
            let name = if title.is_empty() { "Image" } else { title }
                .chars()
                .take(60)
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>();
            tx.execute(
                "INSERT INTO sessions(id,agent,cwd,name) VALUES(?,?,?,?)",
                params![id, agent, cwd, name],
            )?;
            (id, agent.to_owned(), None)
        } else {
            let (agent, sid): (String, Option<String>) = tx.query_row(
                "SELECT agent,sid FROM sessions WHERE id=? AND cwd=?",
                params![target, cwd],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            (target.to_owned(), agent, sid)
        };
        let mut turns = self.turns.lock().unwrap();
        if let Some(sid)=sid.as_deref() && tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM mesh_runs JOIN sessions USING(id) WHERE agent=? AND sid=?)",
            params![agent,sid], |r|r.get::<_,bool>(0))?{
            return Ok(json!({"status":"busy"}));
        }
        if turns.contains_key(&id) {
            return Ok(json!({"status":"busy"}));
        }
        if sid.as_ref().is_some_and(|s| history::occupied(&agent, s)) {
            return Ok(json!({"status":"busy"}));
        }
        if new.is_none() && sid.is_none() && !clear::fresh(&tx, &id)? {
            return Ok(json!({"status":"missing session, start a new one"}));
        }
        let saved = tx
            .query_row(
                "SELECT model,effort FROM preferences WHERE id=?",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .or_else(|| {
                resumed
                    .as_ref()
                    .map(|r| (r.model.clone(), r.effort.clone()))
            })
            .unwrap_or_default();
        let mut saved = saved;
        if agent == "koji"
            && let Some(sid) = sid.as_deref()
        {
            let dir = outside
                .as_ref()
                .map_or(self.cwd.as_path(), |(lead, _)| lead.cwd.as_path());
            if nightwire_transcript::koji::is_basalt(dir, sid) {
                saved.0 = Some("qwen4".into());
            }
        }
        let local = saved.0.as_deref() == Some("qwen4");
        if agent == "qwen" && !images.is_empty() {
            return Ok(json!({"status":"Local Qwen4 accepts text only"}));
        }
        let (model, effort) = profiles
            .context("Missing session profiles")?
            .resolve(&agent, v, saved)?;
        if agent == "koji" && sid.is_some() && local != (model.as_deref() == Some("qwen4")) {
            return Ok(
                json!({"status":"Start a new session or /clear before switching between cloud Koji and local Qwen4"}),
            );
        }
        tx.execute(
            "INSERT OR REPLACE INTO preferences VALUES(?,?,?)",
            params![id, model, effort],
        )?;
        let response_id = if resumed.is_some() {
            external.to_owned()
        } else {
            id.clone()
        };
        tx.execute("INSERT INTO sent VALUES(?,?)", params![key, response_id])?;
        tx.execute(
            "INSERT OR REPLACE INTO mesh_addresses VALUES(?,?)",
            params![id, response_id],
        )?;
        tx.execute("DELETE FROM desktop_followups WHERE id=?", [&id])?;
        tx.execute("INSERT INTO desktop_history(id,prompt,answer,created,updated) VALUES(?,?,'',unixepoch(),unixepoch())",params![id,prompt])?;
        tx.execute(
            "UPDATE sessions SET state='Running',prompt=?,answer='',updated=unixepoch() WHERE id=?",
            params![prompt, id],
        )?;
        let mut req = if let Some(req) = resumed {
            req
        } else {
            nightwire_agent::Request {
                cwd: outside.map_or_else(|| self.cwd.clone(), |(lead, _)| lead.cwd),
                session: sid,
                prompt: prompt.into(),
                images: vec![],
                model: None,
                effort: None,
                access: default_access.context("Missing desktop access")?,
            }
        };
        req.images = images;
        req.model = model;
        req.effort = effort;
        let steer = Some(key.to_owned());
        if let Some(runtime) = &self.runtime {
            runtime.start(tx, &id, &response_id, &agent, &req, steer.as_deref())?;
            return Ok(json!({"status":"accepted","id":response_id,"steer":steer}));
        }
        tx.commit()?;
        let (input, rx) = mpsc::unbounded_channel();
        turns.insert(
            id.clone(),
            Turn {
                steer: steer.clone(),
                question: None,
                input,
                progress: None,
            },
        );
        tokio::spawn(self.clone().run(id.clone(), agent, req, rx));
        Ok(json!({"status":"accepted","id":response_id,"steer":steer}))
    }
    async fn run(
        self: Arc<Self>,
        id: String,
        agent: String,
        req: nightwire_agent::Request,
        rx: mpsc::UnboundedReceiver<Command>,
    ) {
        let (tx, mut events) = mpsc::unbounded_channel();
        let codex = agent == "codex";
        #[cfg(not(test))]
        let task = tokio::spawn(async move { workflow::run(&agent, req, rx, tx).await });
        #[cfg(test)]
        let task = tokio::spawn(async move {
            let _keep = rx;
            tx.send(Event::Session(
                req.session.unwrap_or_else(|| "fake-session".into()),
            ))
            .unwrap();
            let response = if req.images.is_empty() {
                format!("{agent} {}", req.prompt)
            } else {
                assert!(req.images.iter().all(|p| p.is_file()));
                format!("{agent} received {} originals", req.images.len())
            };
            tx.send(Event::Answer(response)).unwrap();
            Ok::<(), String>(())
        });
        let mut state = "Failed";
        let mut answer = String::new();
        let mut reset = None;
        while let Some(event) = events.recv().await {
            let db = self.db.lock().unwrap();
            let saved = match event {
                Event::Steered(r) => {
                    if steering::receipt(&db, &id, &r).is_err() {
                        log_event("Desktop receipt unavailable");
                    }
                    continue;
                }
                Event::SteerRejected(mid) => {
                    if steering::rejected(&db, &id, mid).is_err() {
                        log_event("Desktop rejection unavailable");
                    }
                    continue;
                }
                Event::Progress(label) => {
                    if self.runtime.is_some() {
                        let label = label.chars().take(100).collect::<String>();
                        if db.execute(
                            "UPDATE mesh_runs SET progress=?1,at=unixepoch() WHERE id=?2 AND (progress IS NOT ?1 OR at<unixepoch()-5)",
                            params![label,id],
                        ).is_err(){log_event("Desktop activity unavailable");}
                        continue;
                    }
                    // The public stream has action labels only, never tool input or draft tokens.
                    if let Some(turn) = self.turns.lock().unwrap().get_mut(&id) {
                        turn.progress =
                            Some((std::time::Instant::now(), label.chars().take(100).collect()));
                    }
                    continue;
                }
                Event::Session(sid) => {
                    db.execute("UPDATE sessions SET sid=? WHERE id=?", params![sid, id])
                }
                Event::Commentary(body) => {
                    if self.runtime.is_some() {
                        let _ = db.execute("UPDATE mesh_runs SET progress=NULL WHERE id=?", [&id]);
                    }
                    if let Some(turn) = self.turns.lock().unwrap().get_mut(&id) {
                        turn.progress = None;
                    }
                    db.execute("UPDATE sessions SET answer=? WHERE id=?", params![body, id])
                }
                Event::Answer(body) => {
                    answer = body;
                    state = "Done";
                    continue;
                }
                Event::Stopped => {
                    state = "Stopped";
                    continue;
                }
                Event::FiveHourLimit(at) => {
                    reset = Some(at);
                    state = "Failed";
                    continue;
                }
                Event::Choice(text, options, answer) if codex => {
                    self.ask(&db, &id, text, options, Some(answer));
                    continue;
                }
                Event::Question(text) if codex => {
                    self.ask(&db, &id, text, vec![], None);
                    continue;
                }
                Event::Choice(..) | Event::Question(_) => {
                    answer = "Interactive decision required. Continue locally.".into();
                    if let Some(sender) = self.turns.lock().unwrap().get(&id) {
                        let _ = sender.input.send(Command::Stop);
                    }
                    continue;
                }
                _ => continue,
            };
            if saved.is_err() {
                log_event("Standalone session update failed");
            }
        }
        let result = task.await;
        if !matches!(result, Ok(Ok(()))) && state != "Stopped" {
            state = "Failed";
        }
        let db = self.db.lock().unwrap();
        self.turns.lock().unwrap().remove(&id);
        if state == "Failed"
            && let Ok(Err(reason)) = result
            && crate::koji::remember(&db, &id, &reason, false).is_err()
        {
            log_event("Could not save Koji failure");
        }
        if self.runtime.is_some() {
            if durable::finish_limit(&db, &id, state, Some(&answer), reset).is_err() {
                log_event("Runner completion unavailable");
            }
            return;
        }
        if db
            .execute(
                "UPDATE desktop_followups SET state='unconfirmed' WHERE id=? AND state='sending'",
                [&id],
            )
            .is_err()
        {
            log_event("Desktop receipt unavailable");
        }
        if db
            .execute(
                "UPDATE sessions SET state=?,answer=?,updated=unixepoch() WHERE id=?",
                params![state, answer, id],
            )
            .is_err()
        {
            log_event("Standalone completion unavailable");
        } else if let Some(reset) = reset
            && limits::arm(&db, &id, reset, epoch()).is_err()
        {
            log_event("Desktop quota resume unavailable");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn external_resume_keeps_provider_id_and_working_folder_without_duplicate_rows()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cwd = dir.path().join("original");
        let root = dir.path().join(".codex/sessions/2026/01/01");
        fs::create_dir_all(&cwd)?;
        fs::create_dir_all(&root)?;
        let sid = "10000000-0000-4000-8000-000000000003";
        let path = root.join(format!("rollout-{sid}.jsonl"));
        fs::write(
            &path,
            format!(
                "{}\n{}\n",
                json!({"type":"session_meta","payload":{"cwd":cwd,"id":sid,"source":"cli"}}),
                json!({"type":"event_msg","payload":{"type":"user_message","message":"Outside chat"}})
            ),
        )?;
        let mut host = Node::open(Connection::open_in_memory()?, dir.path().into(), false)?;
        host.inventory = Inventory::for_profile(dir.path().into());
        let node = Arc::new(host);
        let list = node.handle(json!({"op":"list"})).await?;
        let external = list["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["external"] == true)
            .unwrap();
        assert_eq!(external["name"], "Outside chat");
        let id = field(external, "id")?;
        let mut send = json!({"op":"send","id":id,"request_id":"a".repeat(32),"cwd":"C:/wrong","agent":"claude","prompt":"continue"});
        let reply = node.handle(send.clone()).await?;
        assert_eq!(reply["id"], id);
        assert_eq!(reply["status"], "accepted");
        assert!(reply["steer"].is_string());
        assert_eq!(node.handle(send.clone()).await?["status"], "duplicate");
        tokio::time::timeout(Duration::from_secs(5), async {
            while !node.turns.lock().unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        let data: (String, String, String) = node.db.lock().unwrap().query_row(
            "SELECT sid,cwd,agent FROM sessions WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(
            data,
            (sid.into(), cwd.to_str().unwrap().into(), "codex".into())
        );
        let again = node.handle(json!({"op":"list"})).await?;
        assert_eq!(
            again["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|s| s["id"] == id)
                .count(),
            1
        );
        let clear = json!({"op":"clear","id":id,"request_id":"2".repeat(32)});
        assert_eq!(node.handle(clear).await?["status"], "cleared");
        let fresh = node.handle(json!({"op":"read","id":id})).await?;
        assert_eq!(fresh["context"]["cleared"], true);
        assert_eq!(fresh["before"], "past:1:");
        let list = node.handle(json!({"op":"list"})).await?;
        assert_eq!(
            list["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r["id"] == id)
                .count(),
            1
        );
        send["request_id"] = "3".repeat(32).into();
        assert_eq!(node.handle(send.clone()).await?["status"], "accepted");
        tokio::time::timeout(Duration::from_secs(5), async {
            while !node.turns.lock().unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        let after: (String, String) = node.db.lock().unwrap().query_row(
            "SELECT sid,cwd FROM sessions WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(after, ("fake-session".into(), cwd.to_str().unwrap().into()));
        fs::write(&path, b"changed")?;
        send["request_id"] = "b".repeat(32).into();
        assert_eq!(node.handle(send).await?["status"], "session unavailable");
        assert!(node.turns.lock().unwrap().is_empty());
        Ok(())
    }
    #[tokio::test]
    async fn image_send_reaches_each_provider_once_and_preserves_the_original() -> Result<()> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let dir = tempfile::tempdir()?;
        let node = Arc::new(Node::open(
            Connection::open_in_memory()?,
            dir.path().into(),
            false,
        )?);
        let one = b"\x89PNG\r\n\x1a\npixels";
        let two = b"\xff\xd8\xffanother";
        for (i, agent) in AGENTS.into_iter().enumerate() {
            let send = json!({"op":"send_images","id":format!("new:{agent}"),"request_id":format!("{i:032x}"),"prompt":"","images":[{"data":STANDARD.encode(one),"name":"image.png"},{"data":STANDARD.encode(two),"name":"two.jpg"}]});
            let result = node.handle(send.clone()).await?;
            if agent == "qwen" {
                assert_eq!(result["status"], "Local Qwen4 accepts text only");
                continue;
            }
            assert_eq!(result["status"], "accepted");
            assert_eq!(node.handle(send).await?["status"], "duplicate");
            tokio::time::timeout(Duration::from_secs(5), async {
                while !node.turns.lock().unwrap().is_empty() {
                    tokio::task::yield_now().await;
                }
            })
            .await?;
            let id = &result["id"];
            let page = node.handle(json!({"op":"read","id":id})).await?;
            assert_eq!(page["answer"], format!("{agent} received 2 originals"));
            let stored = pictures::key(one)?;
            assert_eq!(page["messages"][0]["pictures"][0]["stored"], stored);
            assert_eq!(page["messages"][0]["text"], "");
            assert_eq!(page["prompt"], "Image");
            assert!(!page.to_string().contains("nightwire_picture"));
            let query = json!({"op":"picture","id":id,"stored":stored});
            assert_eq!(node.handle(query).await?["data"], STANDARD.encode(one));
            assert!(
                node.handle(json!({"op":"picture","stored":"../outside","id":id}))
                    .await
                    .is_err()
            );
        }
        assert!(node.handle(json!({"op":"send_images","id":"new:codex","request_id":"b".repeat(32),"prompt":"only with image","images":[{"data":"garbage"}]})).await.is_err());
        assert_eq!(
            node.db
                .lock()
                .unwrap()
                .query_row("SELECT count(*) FROM sent", [], |r| r.get::<_, i64>(0))?,
            3
        );
        Ok(())
    }

    #[tokio::test]
    async fn qwen_code_is_local_only() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let node = Arc::new(Node::open(
            Connection::open_in_memory()?,
            tmp.path().into(),
            false,
        )?);
        let mut send = json!({"op":"send","id":"new:qwen","prompt":"hello","model":"gpt-5","request_id":"b".repeat(32)});
        assert!(node.handle(send.clone()).await.is_err());
        send["model"] = json!("default");
        let reply = node.handle(send).await?;
        let id = field(&reply, "id")?;
        let pair: (String, String) = node.db.lock().unwrap().query_row(
            "SELECT agent,model FROM sessions JOIN preferences USING(id) WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(pair, ("qwen".into(), "qwen4".into()));
        Ok(())
    }

    #[tokio::test]
    async fn qwen4_stays_local_across_resume_and_clear() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let node = Arc::new(Node::open(
            Connection::open_in_memory()?,
            tmp.path().into(),
            false,
        )?);
        let reply=node.handle(json!({"op":"send","id":"new:koji","model":"qwen4","prompt":"local","request_id":"1".repeat(32)})).await?;
        let id = field(&reply, "id")?;
        for n in 2..=4 {
            tokio::time::timeout(Duration::from_secs(5), async {
                while !node.turns.lock().unwrap().is_empty() {
                    tokio::task::yield_now().await;
                }
            })
            .await?;
            let model: String = node.db.lock().unwrap().query_row(
                "SELECT model FROM preferences WHERE id=?",
                [id],
                |r| r.get(0),
            )?;
            assert_eq!(model, "qwen4");
            if n == 4 {
                break;
            }
            if n == 3 {
                let blocked=node.handle(json!({"op":"send","id":id,"model":"default","prompt":"no","request_id":"b".repeat(32)})).await?;
                assert!(blocked["status"].as_str().unwrap().contains("/clear"));
                assert_eq!(
                    node.handle(json!({"op":"clear","id":id,"request_id":"a".repeat(32)}))
                        .await?["status"],
                    "cleared"
                );
            }
            let sent=node.handle(json!({"op":"send","id":id,"prompt":"next","request_id":n.to_string().repeat(32)})).await?;
            assert_eq!(sent["id"], id);
        }
        Ok(())
    }

    #[tokio::test]
    async fn independent_hosts_dispatch_locally_and_recover_without_replay() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("db");
        let open = || Node::open(Connection::open(&path)?, dir.path().into(), false).map(Arc::new);
        let a = open()?;
        let b = Arc::new(Node::open(
            Connection::open_in_memory()?,
            dir.path().into(),
            false,
        )?);
        let send = json!({"op":"send","id":"new:codex","prompt":"check","request_id":"a".repeat(32),"model":"test-model","effort":"high"});
        for op in ["send", "stop"] {
            let attempt =
                json!({"id":"linked:123","op":op,"request_id":"a".repeat(32),"prompt":"test"});
            assert!(
                a.handle(attempt)
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("disabled")
            );
        }
        let mut invalid = send.clone();
        invalid["effort"] = json!("not valid!");
        assert!(a.handle(invalid).await.is_err());
        let id = a.handle(send.clone()).await?["id"].clone();
        assert_eq!(a.handle(send.clone()).await?["status"], "duplicate");
        let read = json!({"op":"read","id":id});
        assert!(b.handle(read.clone()).await.is_err());
        let other = b.handle(
            json!({"id":"new:claude","op":"send","request_id":"a".repeat(32),"prompt":"second"}),
        ).await?;
        assert_ne!(other["id"], id);
        tokio::time::timeout(Duration::from_secs(5), async {
            while !a.turns.lock().unwrap().is_empty() || !b.turns.lock().unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert_eq!(a.handle(read.clone()).await?["answer"], "codex check");
        assert_eq!(
            b.handle(json!({"op":"read","id":other["id"]})).await?["answer"],
            "claude second"
        );
        assert_eq!(
            a.handle(json!({"op":"list"})).await?["sessions"]
                .as_array()
                .unwrap()
                .len(),
            AGENTS.len() + 1
        );
        a.db.lock()
            .unwrap()
            .execute("UPDATE sessions SET state='Running'", [])?;
        drop(a);
        let a = open()?;
        let list = a.handle(json!({"op":"list"})).await?;
        assert_eq!(list["sessions"][AGENTS.len()]["model"], "test-model");
        assert_eq!(list["sessions"][AGENTS.len()]["effort"], "high");
        assert_eq!(list["catalog"]["qwen"]["default_model"], "qwen4");
        assert_eq!(list["catalog"]["claude"]["default_model"], "claude-fixture");
        assert_eq!(a.handle(read).await?["state"], "Interrupted");
        assert_eq!(a.handle(send).await?["status"], "duplicate");
        assert!(a.turns.lock().unwrap().is_empty());
        assert!(
            a.handle(json!({"op":"send","id":"new:unknown"}))
                .await
                .is_err()
        );
        Ok(())
    }
}
