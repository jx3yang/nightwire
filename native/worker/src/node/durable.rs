//! The independent process owns provider I/O. A replaceable API process
//! writes turn-scoped inputs and reads the same committed history as the runner.
use super::*;
use rusqlite::Transaction;
use std::path::Path;

pub(super) const SCHEMA:&str="
PRAGMA journal_mode=WAL;
CREATE TABLE IF NOT EXISTS mesh_runs(
 id TEXT PRIMARY KEY,public TEXT NOT NULL,run TEXT UNIQUE NOT NULL,token TEXT,
 question TEXT, progress TEXT, at INTEGER, stopping INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS mesh_inputs(seq INTEGER PRIMARY KEY,run TEXT NOT NULL,body BLOB NOT NULL);
CREATE INDEX IF NOT EXISTS by_run ON mesh_inputs(run,seq);";

pub(super) struct Runtime {
    root: PathBuf,
    pub(super) control: PathBuf,
}

impl Runtime {
    pub(super) fn service(root: PathBuf, control: PathBuf) -> Self {
        Self { root, control }
    }
    pub fn environment(profile: &Path) -> Result<Option<Self>> {
        let Some(control) = env::var_os("NIGHTWIRE_DESKTOP_CONTROL").map(PathBuf::from) else {
            return Ok(None);
        };
        let base = profile.join("runtime");
        ensure!(control.parent() == Some(base.as_path()) && control.is_dir());
        Ok(Some(Self {
            root: base.join("runners"),
            control,
        }))
    }
    pub fn address(&self) -> Result<std::net::SocketAddr> {
        Ok(env::var("NIGHTWIRE_DESKTOP_ADDR")
            .unwrap_or_else(|_| ADDR.into())
            .parse()?)
    }
    pub fn start(
        &self,
        tx: Transaction<'_>,
        id: &str,
        public: &str,
        agent: &str,
        req: &nightwire_agent::Request,
        token: Option<&str>,
    ) -> Result<()> {
        let dir = runner_pool::fresh(&self.root)?;
        let run = dir.file_name().unwrap().to_str().unwrap();
        let prepared = (|| -> Result<()> {
            runner::prepare(&dir, agent, "desktop", req, id, Path::new(""))?;
            // The agent shell inherits no host settings. Remember a non-default
            // loopback port on this runner for local CLI calls across updates.
            if let Ok(addr) = env::var("NIGHTWIRE_DESKTOP_ADDR") {
                let address: std::net::SocketAddr = addr.parse()?;
                ensure!(address.ip().is_loopback());
                fs::write(dir.join("agent.addr"), addr)?;
            }
            tx.execute(
                "INSERT INTO mesh_runs(id,public,run,token) VALUES(?,?,?,?)",
                params![id, public, run, token],
            )?;
            tx.commit()?;
            Ok(())
        })();
        if let Err(e) = prepared {
            let _ = fs::File::create_new(dir.join("consumed"));
            return Err(e);
        }
        if let Err(e) = runner_pool::signal(&self.control, &dir) {
            let _ = fs::File::create_new(dir.join("exited"));
            return Err(e);
        }
        Ok(())
    }

    fn sweep(&self, node: &Node) -> Result<()> {
        let db = node.db.lock().unwrap();
        let rows = db
            .prepare("SELECT id,run FROM mesh_runs")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, run) in rows {
            ensure!(run.len() == 32 && run.bytes().all(|c| c.is_ascii_hexdigit()));
            let dir = self.root.join(&run);
            if dir.join("exited").try_exists()? || !dir.try_exists()? {
                // Completion may have raced this scan. Never overwrite a final answer.
                if active(&db, &id)? {
                    finish(&db, &id, "Interrupted", None)?;
                }
                let _ = fs::File::create_new(dir.join("consumed"));
            }
        }
        Ok(())
    }

    pub fn watch(&self, host: &Arc<Node>) -> Result<()> {
        self.sweep(host)?;
        limits::watch(host);
        if host.service.is_none() {
            fs::write(self.control.join("ready"), b"mesh-v1")?;
        }
        let node = host.clone();
        tokio::spawn(async move {
            let runtime = node.runtime.as_ref().unwrap();
            let mut prepared = None;
            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if let Some(app) = &node.service {
                    let request = runtime.control.join("prepare-swap");
                    let ack = runtime.control.join("swap-ready");
                    if let Some(at) = prepared {
                        if !request.is_file()
                            || Instant::now().duration_since(at) > Duration::from_secs(30)
                        {
                            let _ = fs::remove_file(&ack);
                            let _ = fs::remove_file(&request);
                            app.cancel_maintenance();
                            prepared = None;
                        }
                    } else if request.is_file() && app.begin_handoff(true) {
                        if app.runners.detach().await.is_ok()
                            && request.exists()
                            && fs::write(&ack, []).is_ok()
                        {
                            prepared = Some(Instant::now());
                        } else {
                            app.cancel_maintenance();
                        }
                    }
                }
                if runtime.control.join("drain").exists() {
                    if let Some(app) = &node.service
                        && prepared.is_none()
                    {
                        if !app.begin_handoff(true) {
                            continue;
                        }
                        let _ = app.runners.detach().await;
                    }
                    let _db = node.db.lock().unwrap();
                    node.draining.store(true, Ordering::Release);
                    let _ = fs::File::create_new(runtime.control.join("drained"));
                    break;
                }
                if runtime.sweep(&node).is_err() {
                    log_event("Desktop recovery deferred");
                }
            }
        });
        Ok(())
    }
}

pub(super) fn active(db: &Connection, id: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM mesh_runs WHERE id=?)",
        [id],
        |r| r.get(0),
    )?)
}

pub(super) fn decorate(db: &Connection, id: &str, reply: &mut Value) -> Result<()> {
    let mut q = db.prepare_cached(
        "SELECT token,question,progress,unixepoch()-at,stopping FROM mesh_runs WHERE id=?",
    )?;
    if let Some(row) = q.query([id])?.next()? {
        reply["steer"] = json!(row.get::<_, Option<String>>(0)?);
        if let Some(card) = row.get::<_, Option<String>>(1)? {
            reply["question"] = serde_json::from_str(&card)?;
        }
        if let Some(text) = row.get::<_, Option<String>>(2)? {
            reply["progress"] = json!({"text":text,"age":row.get::<_,i64>(3)?.max(0)});
        }
        reply["stopping"] = row.get::<_, bool>(4)?.into();
    }
    Ok(())
}
#[derive(serde::Serialize, serde::Deserialize)]
enum Input {
    Agent(Command),
    Answer(String, String),
}

pub(super) fn input(
    tx: Transaction<'_>,
    body: &Value,
    id: &str,
    images: Vec<PathBuf>,
) -> Result<Value> {
    let key = field(body, "request_id")?;
    let public = field(body, "id")?;
    let (run, token, card, stopping): (String, Option<String>, Option<String>, bool) = tx
        .query_row(
            "SELECT run,token,question,stopping FROM mesh_runs WHERE id=? AND public=?",
            params![id, public],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
    let op = field(body, "op")?;
    if !matches!(op, "stop" | "steer" | "answer") {
        return Ok(json!({"status":"busy"}));
    }
    let (input, status) = if op == "stop" {
        if stopping
            || (body.get("target_turn").is_some()
                && Some(field(body, "target_turn")?) != token.as_deref())
        {
            return Ok(json!({"status":"idle"}));
        }
        tx.execute(
            "UPDATE mesh_runs SET stopping=1,question=NULL,token=NULL WHERE id=?",
            [id],
        )?;
        (Input::Agent(Command::Stop), "stopping")
    } else {
        if stopping || Some(field(body, "steer")?) != token.as_deref() {
            return Ok(json!({"status":"turn ended"}));
        }
        if !images.is_empty() {
            ensure!(
                !tx.query_row(
                    "SELECT agent IN ('koji','qwen') FROM sessions WHERE id=?",
                    [id],
                    |r| { r.get::<_, bool>(0) }
                )?,
                "This agent only accepts text during a turn"
            );
        }
        let prompt = field(body, "prompt")?;
        ensure!(!prompt.trim().is_empty() && !prompt.contains('\0'));
        if op == "answer" {
            let question = field(body, "question")?;
            let current: Value = serde_json::from_str(card.as_deref().unwrap_or("null"))?;
            if current["key"] != question {
                return Ok(json!({"status":"question ended"}));
            }
            tx.execute("UPDATE mesh_runs SET question=NULL WHERE id=?", [id])?;
            (Input::Answer(question.into(), prompt.into()), "answered")
        } else {
            ensure!(body.get("question").is_none());
            tx.execute(
                "INSERT INTO desktop_followups(id,key,prompt,state) VALUES(?,?,?,'sending')",
                params![id, key, prompt],
            )?;
            let mid = Some(-tx.last_insert_rowid());
            (
                Input::Agent(if images.is_empty() {
                    Command::Steer(prompt.into(), mid)
                } else {
                    Command::Images(prompt.into(), images, mid)
                }),
                "steering",
            )
        }
    };
    tx.execute("INSERT INTO sent VALUES(?,?)", params![key, public])?;
    tx.execute(
        "INSERT INTO mesh_inputs(run,body) VALUES(?,?)",
        params![run, serde_json::to_vec(&input)?],
    )?;
    tx.commit()?;
    Ok(json!({"status":status,"id":public,"steer":if status=="steering"{token}else{None}}))
}

pub(super) fn finish(db: &Connection, id: &str, state: &str, answer: Option<&str>) -> Result<()> {
    finish_limit(db, id, state, answer, None)
}

pub(super) fn finish_limit(
    db: &Connection,
    id: &str,
    state: &str,
    answer: Option<&str>,
    reset: Option<u64>,
) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    tx.execute(
        "DELETE FROM mesh_inputs WHERE run=(SELECT run FROM mesh_runs WHERE id=?)",
        [id],
    )?;
    if tx.execute("DELETE FROM mesh_runs WHERE id=?", [id])? == 1 {
        tx.execute(
            "UPDATE desktop_followups SET state='unconfirmed' WHERE id=? AND state='sending'",
            [id],
        )?;
        tx.execute(
            "UPDATE sessions SET state=?,answer=coalesce(?,answer),updated=unixepoch() WHERE id=?",
            params![state, answer, id],
        )?;
        if let Some(at) = reset {
            limits::arm(&tx, id, at, epoch())?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn pump(node: &Node, id: &str, run: &str) -> Result<()> {
    let db = node.db.lock().unwrap();
    let mut stmt =
        db.prepare_cached("SELECT seq,body FROM mesh_inputs WHERE run=? ORDER BY seq LIMIT 1")?;
    while let Some((seq, bytes)) = stmt
        .query_row([run], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
        })
        .optional()?
    {
        // Claim before dispatch. Losing the provider after this point leaves an
        // unconfirmed receipt, never an automatic resend.
        if db.execute(
            "DELETE FROM mesh_inputs WHERE seq=? AND run=?",
            params![seq, run],
        )? != 1
        {
            continue;
        }
        let mut turns = node.turns.lock().unwrap();
        let Some(turn) = turns.get_mut(id) else { break };
        match serde_json::from_slice(&bytes)? {
            Input::Agent(cmd) => {
                let _ = turn.input.send(cmd);
            }
            Input::Answer(question, text) => {
                if turn
                    .question
                    .as_ref()
                    .is_some_and(|q| q.card["key"] == question)
                {
                    match turn.question.take().unwrap().choice {
                        Some(choice) => {
                            let _ = choice.send(text);
                        }
                        None => {
                            let _ = turn.input.send(Command::Steer(text, None));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

pub(crate) async fn execute(
    dir: &Path,
    id: String,
    agent: String,
    request: nightwire_agent::Request,
) -> Result<()> {
    let profile = config::root()?;
    let root = PathBuf::from(env::var_os("NIGHTWIRE_RUNNERS").context("Runner pool unavailable")?);
    ensure!(
        root == profile.join("runtime/runners")
            || root == profile.with_file_name("runtime").join("runners")
    );
    ensure!(dir.parent() == Some(root.as_path()) && dir.join("claimed").is_file());
    let run = dir
        .file_name()
        .and_then(|n| n.to_str())
        .context("Missing run")?;
    let db = Connection::open_with_flags(
        profile.join("node.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?;
    db.busy_timeout(Duration::from_secs(5))?;
    let steer = db.query_row(
        "SELECT token FROM mesh_runs WHERE id=? AND run=?",
        params![id, run],
        |r| r.get(0),
    )?;
    let mut node = Node::from_db(db, request.cwd.clone(), false);
    node.runtime = Some(Runtime {
        root,
        control: PathBuf::new(),
    });
    let node = Arc::new(node);
    let (input, rx) = mpsc::unbounded_channel();
    node.turns.lock().unwrap().insert(
        id.clone(),
        Turn {
            input,
            steer,
            question: None,
            progress: None,
        },
    );
    let mut tick = tokio::time::interval(Duration::from_millis(30));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let turn = node.clone().run(id.clone(), agent, request, rx);
    tokio::pin!(turn);
    loop {
        tokio::select! {
            _=&mut turn=>break,
            _=tick.tick()=>pump(&node,&id,run)?,
        }
    }
    if !node.db.lock().unwrap().query_row(
        "SELECT EXISTS(SELECT 1 FROM mesh_runs WHERE run=?)",
        [run],
        |r| r.get::<_, bool>(0),
    )? {
        fs::File::create_new(dir.join("consumed"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn backend(profile: &Path, boot: &str) -> Result<Arc<Node>> {
        let mut node = Node::open(
            Connection::open(profile.join("node.sqlite"))?,
            profile.into(),
            false,
        )?;
        node.runtime = Some(Runtime {
            root: profile.join("runners"),
            control: profile.join(boot),
        });
        Ok(Arc::new(node))
    }

    #[tokio::test]
    async fn swap_preserves_questions_steering_and_history_and_fences_stale_clients() -> Result<()>
    {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        fs::create_dir(home.join("runners"))?;
        let first = backend(home, "first")?;
        let send =
            json!({"op":"send","id":"new:codex","request_id":"a".repeat(32),"prompt":"initial"});
        let created = first.handle(send.clone()).await?;
        let id = created["id"].as_str().unwrap();
        let read = json!({"op":"read","id":id});
        let run = first
            .db
            .lock()
            .unwrap()
            .query_row("SELECT run FROM mesh_runs", [], |r| r.get::<_, String>(0))?;
        let dir = home.join("runners").join(&run);
        assert_eq!(fs::read_to_string(dir.join("launch"))?, "first");
        let (input, mut rx) = mpsc::unbounded_channel();
        let runner = backend(home, "runner")?;
        runner.turns.lock().unwrap().insert(
            id.into(),
            Turn {
                input,
                steer: Some("a".repeat(32)),
                question: None,
                progress: None,
            },
        );
        let (reply, response) = tokio::sync::oneshot::channel();
        runner.ask(
            &runner.db.lock().unwrap(),
            id,
            "Choose".into(),
            vec!["yes".into()],
            Some(reply),
        );
        let steer = json!({"op":"steer","id":id,"request_id":"b".repeat(32),"steer":created["steer"],"prompt":"follow up"});
        assert_eq!(first.handle(steer.clone()).await?["status"], "steering");
        drop(first);
        let second = backend(home, "second")?;
        let page = second.handle(read.clone()).await?;
        assert_eq!(page["state"], "Running");
        assert_eq!(page["steer"], created["steer"]);
        assert_eq!(page["followups"][0]["state"], "sending");
        assert_eq!(second.handle(steer.clone()).await?["status"], "duplicate");
        assert_eq!(second.handle(send).await?["id"], id);
        let answer = json!({"op":"answer","id":id,"request_id":"c".repeat(32),"steer":page["steer"],"question":page["question"]["key"],"prompt":"yes"});
        assert_eq!(second.handle(answer).await?["status"], "answered");
        pump(&runner, id, &run)?;
        let Command::Steer(text, Some(seq)) = rx.try_recv()? else {
            panic!()
        };
        assert_eq!(text, "follow up");
        assert_eq!(response.await?, "yes");
        pump(&runner, id, &run)?;
        assert!(rx.try_recv().is_err());
        {
            let db = runner.db.lock().unwrap();
            let receipt = nightwire_agent::Receipt {
                accepted: Some(1),
                recorded: Some(2),
                sent: Instant::now(),
                client_id: String::new(),
                message: Some(seq),
            };
            steering::receipt(&db, id, &receipt)?;
            steering::receipt(&db, id, &receipt)?;
            finish(&db, id, "Done", Some("complete"))?;
        }
        let final_page = second.handle(read).await?;
        assert_eq!(final_page["answer"], "complete");
        assert_eq!(final_page["followups"][0]["state"], "recorded");
        assert_eq!(final_page["messages"].as_array().unwrap().len(), 3);
        let mut late = steer;
        late["request_id"] = "d".repeat(32).into();
        assert_eq!(second.handle(late).await?["status"], "turn ended");
        let events = second.handle(json!({"op":"events","after":0})).await?;
        assert!(!events.to_string().contains("follow up"));
        let events = events["events"].as_array().unwrap();
        assert!(events.iter().any(|e| e["kind"] == "inbox" && e["id"] == id));
        assert_eq!(
            events.iter().rev().find(|e| e["kind"] != "inbox").unwrap()["kind"],
            "finished"
        );
        Ok(())
    }

    #[tokio::test]
    async fn stop_is_scoped_and_runner_loss_interrupts_only_its_turn() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        fs::create_dir(home.join("runners"))?;
        let host = backend(home, "a")?;
        let send = |c: &str| json!({"op":"send","id":"new:codex","request_id":c.repeat(32),"prompt":"test"});
        let a = host.handle(send("a")).await?;
        let b = host.handle(send("b")).await?;
        let mut stop =
            json!({"op":"stop","id":a["id"],"target_turn":b["steer"],"request_id":"c".repeat(32)});
        assert_eq!(host.handle(stop.clone()).await?["status"], "idle");
        stop["target_turn"] = a["steer"].clone();
        assert_eq!(host.handle(stop).await?["status"], "stopping");
        let run = host.db.lock().unwrap().query_row(
            "SELECT run FROM mesh_runs WHERE id=?",
            [a["id"].as_str()],
            |r| r.get::<_, String>(0),
        )?;
        let dir = home.join("runners").join(&run);
        fs::write(dir.join("exited"), [])?;
        host.runtime.as_ref().unwrap().sweep(&host)?;
        assert!(dir.join("consumed").exists());
        assert_eq!(
            host.handle(json!({"op":"read","id":a["id"]})).await?["state"],
            "Interrupted"
        );
        assert_eq!(
            host.handle(json!({"op":"read","id":b["id"]})).await?["steer"],
            b["steer"]
        );
        assert_eq!(host.handle(send("a")).await?["status"], "duplicate");
        Ok(())
    }
}
