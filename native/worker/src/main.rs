mod discord;
mod health;
mod history;
mod power;
mod store;
#[cfg(test)]
mod tests;
mod uploads;
mod usage;
use anyhow::{Context, Result, ensure};
use discord::Discord;
use futures_util::StreamExt;
use nightwire_agent::{Command, Event};
use reqwest::Method;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env, fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use store::Store;
use tokio::sync::mpsc::{self, UnboundedSender};
use twilight_gateway::{Intents, Message, Shard, ShardId};

struct App {
    api: Discord,
    store: Store,
    started: Instant,
    live: Mutex<HashMap<String, UnboundedSender<Command>>>,
}
fn option<'a>(v: &'a Value, name: &str) -> &'a Value {
    v["data"]["options"]
        .as_array()
        .and_then(|a| a.iter().find(|o| o["name"] == name))
        .map(|o| &o["value"])
        .unwrap_or(&Value::Null)
}
fn owner(v: &Value, s: &Store) -> bool {
    let author = if v["member"]["user"].is_object() {
        &v["member"]["user"]
    } else {
        &v["author"]
    };
    v["guild_id"] == s.guild
        && author["id"] == s.owner
        && author["bot"] != true
        && v["webhook_id"].is_null()
}
fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key].as_str().context("missing field")
}

impl App {
    fn metric(&self, key: &str, start: Instant) {
        if let Ok(db) = self.store.db() {
            health::record(&db, key, start.elapsed());
        }
    }
    fn health(&self, hours: u32) -> Result<String> {
        let active = self.live.lock().unwrap().len();
        Ok(health::report(
            &self.store.db()?,
            self.started.elapsed(),
            active,
            hours,
        ))
    }
    fn submit(
        self: &Arc<Self>,
        tid: String,
        prompt: String,
        images: Option<tempfile::TempDir>,
    ) -> Result<()> {
        let mut live = self.live.lock().unwrap();
        if let Some(active) = live.get(&tid) {
            ensure!(images.is_none(), "Image steering unavailable");
            active
                .send(Command::Steer(prompt))
                .map_err(|_| anyhow::anyhow!("turn finished"))?;
            return Ok(());
        }
        let (mut req, ping) = self.store.request(&tid, prompt)?;
        if let Some(id) = &req.session {
            ensure!(!history::busy(id), "Codex session busy");
        }
        if let Some(dir) = &images {
            req.images = fs::read_dir(dir.path())?
                .map(|e| e.map(|x| x.path()))
                .collect::<std::io::Result<_>>()?;
            req.images.sort();
        }
        let (tx, rx) = mpsc::unbounded_channel();
        live.insert(tid.clone(), tx);
        let app = self.clone();
        tokio::spawn(async move {
            let result = app.execute(&tid, req, rx, ping).await;
            drop(images);
            app.live.lock().unwrap().remove(&tid);
            if result.is_err() {
                let _ = app
                    .api
                    .send(
                        &app.store,
                        &tid,
                        "Turn interrupted. Check the session before retrying.",
                        false,
                    )
                    .await;
            }
        });
        Ok(())
    }
    async fn hourly(&self) -> Result<()> {
        let s = &self.store;
        if !s.reporting(epoch(), None, true)? {
            return Ok(());
        }
        let report = usage::report().await;
        if s.reporting(epoch(), None, false)? {
            self.api
                .send(
                    s,
                    &s.parent,
                    &format!("{}\n{}", report, self.health(1)?),
                    false,
                )
                .await?;
        }
        Ok(())
    }
    async fn execute(
        &self,
        tid: &str,
        req: nightwire_agent::Request,
        rx: mpsc::UnboundedReceiver<Command>,
        ping: bool,
    ) -> Result<()> {
        let dispatch = Instant::now();
        self.api
            .send(&self.store, tid, "🟡 **Codex** · Working · /stop", false)
            .await?;
        self.metric("dispatch", dispatch);
        let power = self.store.db()?.query_row(
            "SELECT coalesce((SELECT enabled FROM power_preferences WHERE owner=?),1)",
            [&self.store.owner],
            |r| r.get::<_, bool>(0),
        )?;
        let _awake = if power {
            power::Awake::new().ok()
        } else {
            None
        };
        let start = Instant::now();
        let (tx, mut events) = mpsc::unbounded_channel();
        let task = tokio::spawn(nightwire_agent::run(req, rx, tx));
        let mut last = None;
        let mut first_text = true;
        while let Some(event) = events.recv().await {
            let mut notify = false;
            let final_answer = matches!(event, Event::Answer(_));
            let delivery = Instant::now();
            if first_text && matches!(event, Event::Answer(_) | Event::Commentary(_)) {
                first_text = false;
                self.metric("first_text", start);
            }
            let text = match event {
                Event::Session(id) => {
                    self.store.session(tid, &id)?;
                    continue;
                }
                Event::Progress(text) => {
                    if last.is_some_and(|t: Instant| t.elapsed() < Duration::from_secs(15)) {
                        continue;
                    }
                    last = Some(Instant::now());
                    text
                }
                Event::Commentary(text) | Event::Question(text) => text,
                Event::Steered => "Codex accepted the follow-up.".into(),
                Event::SteerFailed(prompt) => {
                    self.store.enqueue(tid, &prompt)?;
                    "Follow-up saved. Use /queue resume:True to submit it.".into()
                }
                Event::Stopped => "Stopped.".into(),
                Event::Answer(text) => {
                    self.metric("turn", start);
                    self.store.save(tid, &text)?;
                    notify = ping;
                    text
                }
            };
            if self
                .api
                .send(&self.store, tid, &text, notify)
                .await
                .is_err()
            {
                eprintln!("Discord delivery failed");
            } else if final_answer {
                self.metric("delivery", delivery);
            }
        }
        if task.await?.is_err() {
            self.api
                .send(
                    &self.store,
                    tid,
                    "Codex failed. Check the CLI, session and access settings.",
                    false,
                )
                .await?;
        }
        Ok(())
    }
    async fn command(self: &Arc<Self>, v: &Value, tid: &str) -> Result<String> {
        let s = &self.store;
        self.api.check(s, tid).await?;
        let cmd = field(&v["data"], "name")?;
        match cmd {
            "health" => self.health(option(v, "hours").as_u64().unwrap_or(1).clamp(1,24) as u32),
            "permissions" if tid != s.parent => {
                ensure!(option(v,"scope").as_str().unwrap_or("thread")=="thread");
                ensure!(["network","windows","full_host"].iter().all(|k|option(v,k).is_null()));
                let active=self.live.lock().unwrap();
                let mode=option(v,"mode").as_str();
                ensure!(mode.is_none() || !active.contains_key(tid));
                Ok(format!("Thread access: {}",s.mode(tid,mode)?))
            }
            "usage" => {
                ensure!(["api_balance","renews","clear_api"].iter().all(|k|option(v,k).is_null()));
                let on = s.reporting(epoch(), option(v, "hourly").as_bool(), false)?;
                let setting = if on { "on" } else { "off" };
                Ok(format!("{}\nHourly reports {setting}", usage::report().await))
            }
            "queue" if tid != s.parent => {
                ensure!(option(v,"drop").is_null() && option(v,"prompt").is_null());
                if (option(v,"resume")==true || option(v,"flush")==true)
                    && let Some(prompt) = s.take(tid)? {
                    if self.submit(tid.to_owned(),prompt.clone(),None).is_err() {
                        s.enqueue(tid,&prompt)?;
                        return Ok("Still queued. Check access and retry.".into());
                    }
                    return Ok("Submitted one saved follow-up.".into());
                }
                Ok(format!("{} saved native follow-ups.", s.queued(tid)?))
            }
            "help" => Ok(concat!(
                "Rust preview · /ask · /resume · /status · /stop · /resend · /health · /usage · /queue. ",
                "Text replies steer active solo Codex turns."
            ).into()),
            "ask" | "resume" if tid == s.parent => self.launch(v,cmd).await,
            "stop" => {
                let live = self.live.lock().unwrap();
                let stopped = live.get(tid).is_some_and(|c| c.send(Command::Stop).is_ok());
                Ok(if stopped {"Stop requested."} else {"No active turn."}.into())
            }
            "status" => {
                let (req,_) = s.request(tid, String::new())?;
                let running = self.live.lock().unwrap().contains_key(tid);
                Ok(format!("Codex · {} · {:?} · model {} · effort {}",
                    if running {"working"} else {"idle"}, req.access,
                    req.model.as_deref().unwrap_or("default"), req.effort.as_deref().unwrap_or("default")))
            }
            "resend" => {
                let answer = s.last(tid)?;
                self.api.send(s,tid,&answer,false).await?;
                Ok("Reposted the last native answer.".into())
            }
            _ => Ok("Unavailable in the native preview. Use /help for supported commands.".into())
        }
    }
    async fn launch(self: &Arc<Self>, v: &Value, cmd: &str) -> Result<String> {
        let s = &self.store;
        if option(v, "agent").as_str().unwrap_or("codex") != "codex" {
            return Ok("This worker supports Codex only.".into());
        }
        let mut session = None;
        let cwd = if cmd == "resume" {
            let sid = option(v, "session")
                .as_str()
                .context("missing session")?
                .trim()
                .to_lowercase();
            if let Some(id) = s.bound(&sid)? {
                return Ok(format!("Continue in <#{id}>. Access unchanged."));
            }
            session = Some(sid.clone());
            tokio::task::spawn_blocking(move || history::locate(&sid)).await??
        } else {
            PathBuf::from(r"C:\Projects")
        };
        ensure!(cwd.is_dir() && !cwd.starts_with(s.file.parent().unwrap()));
        let prompt = option(v, "prompt").as_str().unwrap_or("").trim();
        ensure!(cmd == "resume" || !prompt.is_empty());
        let explicit = option(v, "write").as_bool();
        let mode = match explicit {
            Some(true) => "write".into(),
            Some(false) => "read".into(),
            None => s.default_mode()?,
        };
        ensure!(matches!(mode.as_str(), "read" | "write"));
        let name = option(v, "name")
            .as_str()
            .or(option(v, "topic").as_str())
            .unwrap_or("Codex · Projects");
        ensure!(!name.trim().is_empty() && name.encode_utf16().count() <= 100);
        let thread = self
            .api
            .api(
                Method::POST,
                &format!("channels/{}/threads", s.parent),
                json!({"name":name,"type":11}),
            )
            .await?;
        let id = field(&thread, "id")?;
        self.api.check(s, id).await?;
        s.bind(
            id,
            &cwd,
            session.as_deref(),
            &mode,
            explicit.is_some(),
            option(v, "notify").as_bool().unwrap_or(true),
        )?;
        if !prompt.is_empty() {
            self.submit(id.to_string(), prompt.into(), None)?;
        }
        Ok(format!("Connected <#{id}> · {mode}"))
    }
    async fn handle(self: Arc<Self>, kind: &str, v: &Value) -> Result<()> {
        let s = &self.store;
        if !owner(v, s) {
            return Ok(());
        }
        let start = Instant::now();
        let tid = field(v, "channel_id")?;
        if kind == "INTERACTION_CREATE" && v["type"] == 2 {
            let token = field(v, "token")?;
            self.api
                .api(
                    Method::POST,
                    &format!("interactions/{}/{token}/callback", field(v, "id")?),
                    json!({"type":5,"data":{"flags":64}}),
                )
                .await?;
            self.metric("ack", start);
            let reply=self.command(v,tid).await.unwrap_or_else(|_|"Command unavailable. Check the private channel, thread settings and permissions.".into());
            self.api
                .api(
                    Method::PATCH,
                    &format!(
                        "webhooks/{}/{token}/messages/@original",
                        field(v, "application_id")?
                    ),
                    json!({"content":reply,"allowed_mentions":{"parse":[]}}),
                )
                .await?;
        } else if kind == "MESSAGE_CREATE"
            && tid != s.parent
            && matches!(v["type"].as_u64(), Some(0 | 19))
        {
            self.api.check(s, tid).await?;
            if !s.claim(tid, field(v, "id")?)? {
                return Ok(());
            }
            let mut prompt = field(v, "content")?.trim().to_owned();
            let images = if let Some(files) = v["attachments"].as_array().filter(|a| !a.is_empty())
            {
                if self.live.lock().unwrap().contains_key(tid) {
                    return self
                        .api
                        .send(
                            s,
                            tid,
                            "Please resend images after this turn. No prompt sent.",
                            false,
                        )
                        .await;
                }
                if prompt.is_empty() {
                    prompt = "Inspect the attached images.".into();
                }
                let Ok(dir) = uploads::download(&self.api.http, files).await else {
                    return self
                        .api
                        .send(
                            s,
                            tid,
                            "Image download failed or file type unsupported. No prompt sent.",
                            false,
                        )
                        .await;
                };
                self.api.check(s, tid).await?;
                Some(dir)
            } else {
                None
            };
            if !prompt.is_empty() {
                self.metric("intake", start);
                if self.submit(tid.into(), prompt, images).is_err() {
                    self.api.send(s,tid,"Input unavailable. Check access, active session and queue, then resend.",false).await?;
                }
            }
        }
        Ok(())
    }
}
fn epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
async fn serve(config: PathBuf) -> Result<()> {
    let s = Store::load(&config)?;
    let control = PathBuf::from(env::var_os("NIGHTWIRE_CONTROL").context("supervisor required")?);
    let token = fs::read_to_string(config.with_file_name("token"))?
        .trim()
        .to_owned();
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("Nightwire/0.1")
        .build()?;
    let api = Discord {
        http,
        token: token.clone(),
    };
    api.check(&s, &s.parent).await?;
    s.init()?;
    let app = Arc::new(App {
        api,
        store: s,
        live: Mutex::default(),
        started: Instant::now(),
    });
    let mut shard = Shard::new(
        ShardId::ONE,
        token,
        Intents::GUILDS | Intents::GUILD_MESSAGES | Intents::MESSAGE_CONTENT,
    );
    let mut timer = tokio::time::interval(Duration::from_millis(250));
    let mut sample = tokio::time::interval(Duration::from_secs(30));
    let mut ready = false;
    // Keep message order within a channel even if a download or Discord lookup
    // takes longer than the next one. Agent turns run outside these receivers.
    let mut inbox: HashMap<String, UnboundedSender<Value>> = HashMap::new();
    loop {
        let raw = tokio::select! {
            _ = sample.tick(), if ready => {
                let a = app.clone();
                tokio::spawn(async move {
                    if a.hourly().await.is_err() { eprintln!("Hourly report failed"); }
                });
                if let Ok(db) = app.store.db() {
                    health::sample(&db);
                    if let Some(latency) = shard.latency().recent().first() {
                        health::record(&db,"gateway",*latency);
                    }
                }
                continue;
            }
            _ = timer.tick() => {
                if control.join("stop").exists() { return Ok(()); }
                continue;
            }
            msg = shard.next() => msg.context("gateway closed")??,
        };
        let Message::Text(text) = raw else { continue };
        let mut v: Value = serde_json::from_str(&text)?;
        let d = v["d"].take();
        match v["t"].as_str() {
            Some("READY") if !ready => {
                fs::write(control.join("ready"), [])?;
                while !control.join("accepted").exists() {
                    if control.join("stop").exists() {
                        return Ok(());
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                ready = true;
            }
            Some("MESSAGE_CREATE") if ready && owner(&d, &app.store) => {
                let Some(tid) = d["channel_id"].as_str() else {
                    continue;
                };
                if tid == app.store.parent {
                    continue;
                }
                inbox.retain(|_, tx| !tx.is_closed());
                let sender = inbox.entry(tid.into()).or_insert_with(|| {
                    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
                    let a = app.clone();
                    tokio::spawn(async move {
                        while let Ok(Some(message)) =
                            tokio::time::timeout(Duration::from_secs(300), rx.recv()).await
                        {
                            if a.clone().handle("MESSAGE_CREATE", &message).await.is_err() {
                                eprintln!("Message handling failed");
                            }
                        }
                    });
                    tx
                });
                if sender.send(d).is_err() {
                    eprintln!("Message receiver unavailable");
                }
            }
            Some("INTERACTION_CREATE") if ready => {
                let a = app.clone();
                tokio::spawn(async move {
                    if a.handle("INTERACTION_CREATE", &d).await.is_err() {
                        eprintln!("Interaction failed");
                    }
                });
            }
            _ => {}
        }
    }
}
#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let args: Vec<_> = env::args_os().collect();
    if args.len() != 3 {
        eprintln!("Usage: nightwire --check CONFIG or supervised --config CONFIG");
        std::process::exit(2)
    }
    let path = PathBuf::from(&args[2]);
    if args[1] == "--check" {
        if let Ok(n) = Store::load(&path).and_then(|s| s.check()) {
            println!("Offline check passed. {n} linked Codex threads.");
            return;
        }
    } else if args[1] == "--config" && serve(path).await.is_ok() {
        return;
    }
    eprintln!(
        "Nightwire worker unavailable. Check configuration, supervisor and Discord connectivity."
    );
    std::process::exit(76);
}
