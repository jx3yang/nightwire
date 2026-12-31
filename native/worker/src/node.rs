//! Opt-in native endpoint. A standalone host owns its local sessions and does
//! not need a bot token, a Discord connection, or another resident broker.
use super::*;
use nightwire_mesh::config;
use rusqlite::{Connection, OptionalExtension, params};
use std::io::IsTerminal;

mod linked;
const ADDR: &str = "127.0.0.1:8420";

pub fn attach(app: &Arc<App>) {
    let Ok(root) = config::root() else { return };
    if !root.join("discord.enabled").is_file() {
        return;
    }
    let app = app.clone();
    tokio::spawn(async move {
        let result: Result<()> = async {
            nightwire_mesh::serve(ADDR.parse()?, config::host()?, move |v| {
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
        ["mesh", "enable"] => {
            config::host()?;
            fs::write(root.join("discord.enabled"), [])?;
            println!("Machine endpoint enabled on next service start.");
        }
        ["mesh", "disable"] => {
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
        ["mesh", "serve"] | ["mesh", "serve", "--full-host" | "--linked"] => {
            let secret = config::host()?;
            let lock = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(root.join("node.lock"))?;
            lock.try_lock()
                .context("A standalone host is already running")?;
            let full = args.contains(&"--full-host");
            let mut host = Node::open(
                Connection::open(root.join("node.sqlite"))?,
                env::current_dir()?,
                full,
            )?;
            if args.contains(&"--linked") {
                host.linked = Some(linked::Linked::open().await?);
            }
            let host = Arc::new(host);
            println!(
                "Nightwire standalone on {ADDR} in {} ({})",
                host.cwd.display(),
                if full { "full host" } else { "workspace write" }
            );
            nightwire_mesh::serve(ADDR.parse()?, secret, move |v| {
                let host = host.clone();
                async move { host.handle(v).await }
            })
            .await?;
        }
        _ => anyhow::bail!(
            "Use mesh init|key|rotate|enable|disable|serve [--full-host|--linked], pair NAME URL or forget NAME"
        ),
    }
    Ok(())
}

struct Node {
    linked: Option<linked::Linked>,
    cwd: PathBuf,
    full: bool,
    db: Mutex<Connection>,
    turns: Mutex<HashMap<String, UnboundedSender<Command>>>,
}

const AGENTS: [&str; 3] = ["codex", "claude", "koji"];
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
    fn open(db: Connection, cwd: PathBuf, full: bool) -> Result<Self> {
        db.execute_batch("CREATE TABLE IF NOT EXISTS sessions(id TEXT PRIMARY KEY,agent TEXT,cwd TEXT,sid TEXT,name TEXT,prompt TEXT,answer TEXT,state TEXT,updated INTEGER);
            CREATE TABLE IF NOT EXISTS sent(key TEXT PRIMARY KEY,id TEXT);
            CREATE TABLE IF NOT EXISTS preferences(id TEXT PRIMARY KEY,model TEXT,effort TEXT);
            UPDATE sessions SET state='Interrupted' WHERE state='Running';")?;
        Ok(Self {
            linked: None,
            cwd,
            full,
            db: Mutex::new(db),
            turns: Mutex::new(HashMap::new()),
        })
    }
    async fn handle(self: &Arc<Self>, v: Value) -> Result<Value> {
        let op = field(&v, "op")?;
        if let Some(id) = v["id"].as_str().and_then(|id| id.strip_prefix("linked:")) {
            ensure!(op == "read", "Linked sessions are read-only");
            return self
                .linked
                .as_ref()
                .context("Mirror disabled")?
                .read(id)
                .await;
        }
        let linked = match &self.linked {
            Some(l) if op == "list" => l.list().await?,
            _ => vec![],
        };
        let profiles = commands::catalog::profiles().await;
        let cwd = self.cwd.to_str().context("Workspace path unavailable")?;
        let mut db = self.db.lock().unwrap();
        if op == "list" {
            let mut sessions=AGENTS.map(|agent|json!({"id":format!("new:{agent}"),"name":format!("New {agent} session"),"agent":agent,"state":"New"})).to_vec();
            let mut q = db.prepare(
                "SELECT id,name,agent,state,model,effort FROM sessions LEFT JOIN preferences USING(id) WHERE cwd=? ORDER BY updated DESC",
            )?;
            for row in q.query_map([cwd],|r|Ok(json!({"id":r.get::<_,String>(0)?,"name":r.get::<_,String>(1)?,"agent":r.get::<_,String>(2)?,"state":r.get::<_,String>(3)?,"model":r.get::<_,Option<String>>(4)?,"effort":r.get::<_,Option<String>>(5)?})))?{sessions.push(row?);}
            sessions.extend(linked);
            return Ok(
                json!({"sessions":sessions,"health":health(self.turns.lock().unwrap().len()),"catalog":profiles.menu}),
            );
        }
        let target = field(&v, "id")?;
        let new = target.strip_prefix("new:");
        if let Some(a) = new {
            ensure!(AGENTS.contains(&a));
        }
        if op == "read" {
            if new.is_some() {
                return Ok(
                    json!({"answer":"Send a prompt to start a session on this machine.","state":"New"}),
                );
            }
            return Ok(db.query_row("SELECT prompt,answer,state FROM sessions WHERE id=? AND cwd=?",params![target,cwd],|r|Ok(json!({"prompt":r.get::<_,String>(0)?,"answer":r.get::<_,String>(1)?,"state":r.get::<_,String>(2)?})))?);
        }
        ensure!(matches!(op, "send" | "stop"));
        let key = field(&v, "request_id")?;
        ensure!(key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit()));
        let tx = db.transaction()?;
        if let Some(id) = tx
            .query_row("SELECT id FROM sent WHERE key=?", [key], |r| {
                r.get::<_, String>(0)
            })
            .optional()?
        {
            return Ok(json!({"status":"duplicate","id":id}));
        }
        if op == "stop" {
            tx.execute("INSERT INTO sent VALUES(?,?)", params![key, target])?;
            tx.commit()?;
            let stopped = self
                .turns
                .lock()
                .unwrap()
                .get(target)
                .is_some_and(|tx| tx.send(Command::Stop).is_ok());
            return Ok(json!({"status":if stopped{"stopping"}else{"idle"}}));
        }
        let prompt = field(&v, "prompt")?;
        ensure!(!prompt.trim().is_empty() && !prompt.contains('\0'));
        let (id, agent, sid) = if let Some(agent) = new {
            let id = config::random()?[..32].to_owned();
            let name = prompt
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
        if turns.contains_key(&id) {
            return Ok(json!({"status":"busy"}));
        }
        if sid.as_ref().is_some_and(|s| history::occupied(&agent, s)) {
            return Ok(json!({"status":"busy"}));
        }
        if new.is_none() && sid.is_none() {
            return Ok(json!({"status":"missing session, start a new one"}));
        }
        let saved = tx
            .query_row(
                "SELECT model,effort FROM preferences WHERE id=?",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .unwrap_or_default();
        let (model, effort) = profiles.resolve(&agent, &v, saved)?;
        tx.execute(
            "INSERT OR REPLACE INTO preferences VALUES(?,?,?)",
            params![id, model, effort],
        )?;
        tx.execute("INSERT INTO sent VALUES(?,?)", params![key, id])?;
        tx.execute(
            "UPDATE sessions SET state='Running',prompt=?,answer='',updated=unixepoch() WHERE id=?",
            params![prompt, id],
        )?;
        tx.commit()?;
        let req = nightwire_agent::Request {
            cwd: self.cwd.clone(),
            session: sid,
            prompt: prompt.into(),
            images: vec![],
            model,
            effort,
            access: if self.full {
                nightwire_agent::Access::FullHost
            } else {
                nightwire_agent::Access::WorkspaceWrite
            },
        };
        let (input, rx) = mpsc::unbounded_channel();
        turns.insert(id.clone(), input);
        tokio::spawn(self.clone().run(id.clone(), agent, req, rx));
        Ok(json!({"status":"accepted","id":id}))
    }
    async fn run(
        self: Arc<Self>,
        id: String,
        agent: String,
        req: nightwire_agent::Request,
        rx: mpsc::UnboundedReceiver<Command>,
    ) {
        let (tx, mut events) = mpsc::unbounded_channel();
        #[cfg(not(test))]
        let task = tokio::spawn(async move { workflow::run(&agent, req, rx, tx).await });
        #[cfg(test)]
        let task = tokio::spawn(async move {
            let _keep = rx;
            tx.send(Event::Session("fake-session".into())).unwrap();
            tx.send(Event::Answer(format!("{agent} {}", req.prompt)))
                .unwrap();
            Ok::<(), String>(())
        });
        let mut state = "Failed";
        let mut answer = String::new();
        while let Some(event) = events.recv().await {
            let db = self.db.lock().unwrap();
            let saved = match event {
                Event::Session(sid) => {
                    db.execute("UPDATE sessions SET sid=? WHERE id=?", params![sid, id])
                }
                Event::Commentary(body) => {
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
                Event::Choice(..) | Event::Question(_) => {
                    answer = "Interactive decision required. Continue locally.".into();
                    if let Some(sender) = self.turns.lock().unwrap().get(&id) {
                        let _ = sender.send(Command::Stop);
                    }
                    continue;
                }
                _ => continue,
            };
            if saved.is_err() {
                log_event("Standalone session update failed");
            }
        }
        if !matches!(task.await, Ok(Ok(()))) && state != "Stopped" {
            state = "Failed";
        }
        let db = self.db.lock().unwrap();
        self.turns.lock().unwrap().remove(&id);
        if db
            .execute(
                "UPDATE sessions SET state=?,answer=?,updated=unixepoch() WHERE id=?",
                params![state, answer, id],
            )
            .is_err()
        {
            log_event("Standalone completion unavailable");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
                    .contains("read-only")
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
            4
        );
        a.db.lock()
            .unwrap()
            .execute("UPDATE sessions SET state='Running'", [])?;
        drop(a);
        let a = open()?;
        let list = a.handle(json!({"op":"list"})).await?;
        assert_eq!(list["sessions"][3]["model"], "test-model");
        assert_eq!(list["sessions"][3]["effort"], "high");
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
