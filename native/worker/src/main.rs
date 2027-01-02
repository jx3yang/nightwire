mod admin;
mod card;
use card::{Card, State};
mod claude;
mod commands;
mod context;
mod dashboard;
mod delivery;
mod handover;
mod koji;
mod machine;
mod maintenance;
mod node;
mod output;
mod phone;
mod providers;
mod queue;
mod quota;
mod qwen;
mod recovery;
mod runner;
mod runner_pool;
mod schedule;
mod service;
mod setup;
mod workflow;
use std::sync::atomic::{AtomicBool, Ordering};
mod discord;
mod health;
use nightwire_transcript::history;
mod power;
mod store;
#[cfg(test)]
mod tests;
mod transcript;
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

#[derive(Debug)]
struct SessionBusy;
impl std::fmt::Display for SessionBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Agent session busy")
    }
}
impl std::error::Error for SessionBusy {}

struct App {
    runners: handover::Registry,
    warmup: nightwire_agent::Warmup,
    decisions: workflow::Decisions,
    choices: workflow::Choices,
    draining: AtomicBool,
    maintenance_pending: AtomicBool,
    // New Discord threads may be created concurrently. Maintenance waits for
    // their bindings and initial submissions, without gating live steering.
    launches: Arc<tokio::sync::RwLock<()>>,
    control: PathBuf,
    shutdown: tokio::sync::Notify,
    recovery: recovery::Recovery,
    api: Discord,
    store: Store,
    started: Instant,
    cards: Mutex<HashMap<String, String>>,
    live: Mutex<HashMap<String, UnboundedSender<Command>>>,
    images: Mutex<HashMap<String, Vec<tempfile::TempDir>>>,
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
    fn prepare_agent(&self, agent: &str, cwd: PathBuf, access: nightwire_agent::Access) {
        #[cfg(test)]
        if let Some(mock) = &self.api.mock {
            mock.warmups.lock().unwrap().push((cwd, access));
            return;
        }
        if !runner_pool::warm(self, agent, &cwd, access) && agent == "codex" {
            self.warmup.start(cwd, access);
        }
    }
    // Hints never claim a message or grant access. Send/receive still verifies.
    fn warm_channel(self: &Arc<Self>, tid: &str, typing: bool) {
        let app = self.clone();
        let tid = tid.to_owned();
        tokio::spawn(async move {
            if app.draining.load(Ordering::Acquire)
                || (tid != app.store.parent && app.store.agent(&tid).is_err())
                || app.api.check(&app.store, &tid).await.is_err()
            {
                return;
            }
            if typing
                && !app.draining.load(Ordering::Acquire)
                && !app.live.lock().unwrap().contains_key(&tid)
                && let Ok(settings) = app.store.turn(&tid, String::new())
                && matches!(settings.agent.as_str(), "codex" | "claude")
                && settings.strategy == "solo"
                && !settings.approval
            {
                app.prepare_agent(
                    &settings.agent,
                    settings.request.cwd,
                    settings.request.access,
                );
            }
        });
    }
    fn typing(self: &Arc<Self>, event: &Value) {
        if event["guild_id"] == self.store.guild
            && event["user_id"] == self.store.owner
            && let Some(tid) = event["channel_id"].as_str()
            && tid != self.store.parent
        {
            self.warm_channel(tid, true);
        }
    }
    fn waiting(&self, tid: &str) -> bool {
        self.decisions.lock().unwrap().contains_key(tid)
            || self
                .choices
                .lock()
                .unwrap()
                .values()
                .any(|(id, _, _)| id == tid)
    }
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
        self.submit_inner(tid, prompt, images, false, false, None)
    }
    fn submit_if_idle(self: &Arc<Self>, tid: String, prompt: String) -> Result<()> {
        self.submit_inner(tid, prompt, None, true, false, None)
    }
    fn session_busy(&self, agent: &str, id: &str) -> bool {
        #[cfg(test)]
        if let Some(mock) = &self.api.mock {
            return mock.session_busy.load(Ordering::Acquire);
        }
        history::occupied(agent, id)
    }
    fn submit_inner(
        self: &Arc<Self>,
        tid: String,
        prompt: String,
        images: Option<tempfile::TempDir>,
        scheduled: bool,
        ship: bool,
        mid: Option<i64>,
    ) -> Result<()> {
        // Filesystem work for uploads should not block steering in other threads.
        let mut paths = Vec::new();
        if let Some(dir) = &images {
            for entry in fs::read_dir(dir.path())? {
                let path = entry?.path();
                if uploads::image(&path) {
                    paths.push(path);
                }
            }
            paths.sort();
        }
        if self.runners.sessions.inherited(&tid) {
            ensure!(!scheduled && !ship, SessionBusy);
            ensure!(self.runners.sessions.forward(&tid, Some(&prompt), paths)?);
            if let Some(mut files) = images {
                files.disable_cleanup(true);
            }
            return Ok(());
        }
        let mut live = self.live.lock().unwrap();
        ensure!(!(scheduled || ship) || !live.contains_key(&tid));
        if let Some(active) = live.get(&tid) {
            ensure!(!self.runners.frozen.load(Ordering::Acquire));
            let command = if let Some(mut dir) = images {
                ensure!(matches!(
                    self.store.agent(&tid)?.as_str(),
                    "codex" | "claude"
                ));
                let mut files = self.images.lock().unwrap();
                self.runners.pin(&tid, &mut dir)?;
                files.entry(tid.clone()).or_default().push(dir);
                Command::Images(prompt, paths, mid)
            } else {
                Command::Steer(prompt, mid)
            };
            active
                .send(command)
                .map_err(|_| anyhow::anyhow!("turn finished"))?;
            return Ok(());
        }
        ensure!(!self.draining.load(Ordering::Acquire));
        let mut settings = self.store.turn(&tid, prompt)?;
        settings.request.images = paths;
        self.launch_locked(&mut live, tid, settings, images, scheduled, ship)
    }

    fn launch_locked(
        self: &Arc<Self>,
        live: &mut HashMap<String, UnboundedSender<Command>>,
        tid: String,
        settings: store::TurnSettings,
        images: Option<tempfile::TempDir>,
        scheduled: bool,
        ship: bool,
    ) -> Result<()> {
        ensure!(!live.contains_key(&tid) && !self.draining.load(Ordering::Acquire));
        let req = &settings.request;
        let approval = settings.approval;
        if scheduled {
            ensure!(!approval && req.access == nightwire_agent::Access::ReadOnly);
        }
        if ship {
            ensure!(req.access != nightwire_agent::Access::ReadOnly);
        }
        if let Some(id) = &req.session {
            ensure!(!self.session_busy(&settings.agent, id), SessionBusy);
        }
        if scheduled {
            ensure!(!self.store.db()?.query_row(
                "SELECT EXISTS(SELECT 1 FROM quota_resume WHERE tid=? AND due IS NOT NULL)",
                [&tid],
                |r| r.get::<_, bool>(0)
            )?);
        } else {
            quota::cancel(&self.store, &tid)?;
        }
        let (tx, rx) = mpsc::unbounded_channel();
        recovery::starting(&self.store, &tid)?;
        live.insert(tid.clone(), tx);
        if let Some(dir) = images {
            self.images
                .lock()
                .unwrap()
                .entry(tid.clone())
                .or_default()
                .push(dir);
        }
        self.drive(tid, settings, rx, ship, None);
        Ok(())
    }
    fn drive(
        self: &Arc<Self>,
        tid: String,
        settings: store::TurnSettings,
        rx: mpsc::UnboundedReceiver<Command>,
        ship: bool,
        resume: Option<handover::Saved>,
    ) {
        self.runners
            .sessions
            .started(&tid, &settings.agent, resume.as_ref());
        let approval = settings.approval;
        let mut card = Card::new(
            &settings.agent,
            &settings.strategy,
            &settings.request,
            approval,
        );
        let app = self.clone();
        tokio::spawn(async move {
            let mut rx = rx;
            let result = async {
                let dispatch = Instant::now();
                // A runner started before settings telemetry may have an empty
                // snapshot. Resolve defaults first, then let saved values win.
                if settings.agent == "codex" {
                    #[cfg(test)]
                    let config = Some(app.store.file.with_file_name("codex-test.toml"));
                    #[cfg(not(test))]
                    let config = history::home().ok().map(|dir| dir.join("config.toml"));
                    if let Some(path) = config {
                        card.inherit(&path).await;
                    }
                } else if settings.agent == "claude" {
                    let cat = commands::catalog::load("claude").await;
                    let r = &settings.request;
                    let (m, e) = cat.effective(r.model.as_deref(), r.effort.as_deref());
                    card.settings(m, e);
                }
                if let Some(saved) = resume {
                    card.restore(&app, &tid, &saved.data).await;
                    return app
                        .execute(&tid, settings, rx, &mut card, Some(saved), ship)
                        .await;
                }
                card.render(
                    &app,
                    &tid,
                    State::Working,
                    if approval {
                        "Waiting for your decision"
                    } else {
                        ""
                    },
                )
                .await?;
                app.metric("dispatch", dispatch);
                if approval {
                    if !workflow::approve(&app, &tid, &settings.request, &mut rx).await? {
                        card.finish(&app, &tid, State::Stopped).await;
                        return Ok(false);
                    }
                    card.touch();
                    let _ = card
                        .render(&app, &tid, State::Working, "Starting the agent…")
                        .await;
                }
                app.execute(&tid, settings, rx, &mut card, None, ship).await
            }
            .await;
            if card.state == State::Working {
                card.finish(&app, &tid, State::Failed).await;
            }
            let outcome = if card.state == State::Complete && !matches!(result, Ok(true)) {
                State::Unconfirmed
            } else {
                card.state
            };
            let _ = recovery::finish(&app.store, &tid, outcome);
            app.runners.complete(&tid, result.is_err());
            // Cover the gap between removing a turn and starting its queued successor.
            let continuation = app.launches.try_read().ok();
            let followup_files = {
                let mut live = app.live.lock().unwrap();
                live.remove(&tid);
                app.runners.sessions.finished(&tid);
                app.images.lock().unwrap().remove(&tid)
            };
            if followup_files.is_some() {
                tokio::task::spawn_blocking(move || drop(followup_files));
            }
            if ship && matches!(result, Ok(true)) {
                drop(continuation);
                let _ = app.ship(&tid).await;
            } else if matches!(result, Ok(true)) {
                let _ = queue::advance(&app, &tid).await;
                recovery::resume_deferred(&app, &tid).await;
            }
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
    }
    async fn hourly(&self) -> Result<()> {
        let _gate = self.launches.read().await;
        if self.draining.load(Ordering::Acquire) {
            return Ok(());
        }
        let s = &self.store;
        if !s.reporting(epoch(), None, true)? {
            return Ok(());
        }
        let credits = admin::helper(s, &s.parent, "credits", json!({}))
            .await
            .unwrap_or_else(|_| "OpenAI API credits unavailable.".into());
        let report = usage::report(&credits).await;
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
        self: &Arc<Self>,
        tid: &str,
        settings: store::TurnSettings,
        rx: mpsc::UnboundedReceiver<Command>,
        card: &mut Card,
        resume: Option<handover::Saved>,
        ship: bool,
    ) -> Result<bool> {
        let _awake = schedule::working(self)?;
        let start = Instant::now();
        let (tx, mut events) = mpsc::unbounded_channel();
        let agent = settings.agent.as_str();
        let cwd = settings.request.cwd.clone();
        let mut receipts = HashMap::new();
        let dir = if let Some(saved) = resume {
            receipts = serde_json::from_value(saved.data["receipts"].clone()).unwrap_or_default();
            Some(saved.dir)
        } else if handover::enabled() {
            Some(handover::start(self, tid, &settings, card, ship).await?)
        } else {
            None
        };
        let (task, acks) = if let Some(d) = &dir {
            let (task, acks) = runner::attach(d.clone(), rx, tx)?;
            (task, Some(acks))
        } else {
            (
                workflow::launch(
                    self,
                    tid,
                    agent,
                    &settings.strategy,
                    settings.request,
                    rx,
                    tx,
                )?,
                None,
            )
        };
        let mut delivered = false;
        let mut pulse = tokio::time::interval(Duration::from_secs(15));
        pulse.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut first_text = true;
        let mut first_delta = true;
        let mut pending_ack = None;
        let mut terminal = false;
        loop {
            if let Some(guard) = pending_ack.take()
                && let Some(acks) = &acks
            {
                acks.ack()?;
                drop(guard);
            }
            let event = tokio::select! {
                event=events.recv()=>match event{Some(event)=>event,None=>break},
                _=pulse.tick()=>{card.quiet(self,tid);continue;}
            };
            let _gate = self.runners.gate.read().await;
            while self.runners.frozen.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            pending_ack = Some(_gate);
            if matches!(
                event,
                Event::Stopped | Event::Answer(_) | Event::FiveHourLimit(_)
            ) {
                self.runners.finishing(tid);
                terminal = true;
            }
            self.runners.sessions.event(tid, &event);
            card.touch();
            let mut notify = false;
            let final_answer = matches!(event, Event::Answer(_));
            let update = matches!(event, Event::Commentary(_) | Event::PeerCommentary(..));
            let delivery = Instant::now();
            if first_text
                && matches!(
                    event,
                    Event::Answer(_) | Event::Commentary(_) | Event::Draft(_)
                )
            {
                first_text = false;
                self.metric("first_text", start);
            }
            let text = match event {
                Event::TextStarted => {
                    self.warm_channel(tid, false);
                    if first_delta {
                        self.metric("first_delta", start);
                        first_delta = false;
                    }
                    continue;
                }
                Event::Draft(text) => {
                    card.progress(self, tid, &format!("Draft · {text}"));
                    continue;
                }
                Event::KojiTiming { elapsed, api } => {
                    if let Ok(db) = self.store.db() {
                        health::koji_timing(&db, elapsed, api);
                    }
                    continue;
                }
                Event::AgentSettings(model, effort) => {
                    card.settings(model.as_deref(), effort.as_deref());
                    if let Some(d) = &dir {
                        handover::update(d, card, &receipts).await?;
                    }
                    continue;
                }
                Event::Session(id) => {
                    self.runners.sessions.session(self, tid, &id)?;
                    card.bound();
                    continue;
                }
                Event::Progress(text) => {
                    card.progress(self, tid, &text);
                    continue;
                }
                Event::Commentary(text) => output::commentary(agent, &text),
                Event::PeerCommentary(peer, text) => output::commentary(&peer, &text),
                Event::Choice(question, options, answer) => {
                    if workflow::choice(self, tid, &question, options, answer)
                        .await
                        .is_err()
                    {
                        log_event("Discord choice delivery failed");
                    }
                    continue;
                }
                Event::Question(text) => {
                    notify = self.store.alerts(tid).unwrap_or(false);
                    format!(
                        "**Waiting for your decision**\n{text}\n\nReply in this thread to continue, or use /stop to cancel."
                    )
                }
                Event::Steered(receipt) if receipt.message.is_some_and(|n| n < 0) => continue,
                Event::Steered(receipt) => {
                    if !receipts.contains_key(&receipt.client_id) {
                        self.metric("steer", receipt.sent);
                    }
                    if card::receipt(self, tid, &receipt, &mut receipts)
                        .await
                        .is_err()
                    {
                        log_event("Discord follow-up receipt failed");
                    }
                    if let Some(d) = &dir {
                        handover::update(d, card, &receipts).await?;
                    }
                    continue;
                }
                Event::SteerRejected(_) => continue, // Receipt belongs to the desktop sender.
                Event::SteerFailed(prompt) => {
                    queue::unsent(&self.store, tid, &prompt)?;
                    "Follow-up queued. It will run automatically after this turn succeeds.".into()
                }
                Event::FiveHourLimit(reset) => {
                    let armed = !ship && quota::arm(&self.store, tid, reset, epoch())?;
                    card.finish(self, tid, State::Failed).await;
                    if armed {
                        format!(
                            "Five-hour limit reached. Automatic continuation scheduled for <t:{reset}:f>. Use !autoresume off to cancel."
                        )
                    } else {
                        format!(
                            "Five-hour limit reached. Resets <t:{reset}:f>. No continuation scheduled. Use !autoresume on for future solo turns."
                        )
                    }
                }
                Event::Stopped => {
                    card.finish(self, tid, State::Stopped).await;
                    continue;
                }
                Event::Answer(text) => {
                    self.metric("turn", start);
                    self.store.save(tid, &text)?;
                    notify = settings.notify;
                    text
                }
            };
            if self.api.paused() {
                if final_answer {
                    card.finish(self, tid, State::Complete).await;
                    delivered = true;
                }
                continue;
            }
            let delivery_result = if final_answer {
                // Editing the existing card need not delay sending the saved answer.
                // Keep the turn live until both operations have settled.
                let (_, result) = tokio::join!(biased;
                    card.finish(self,tid,State::Complete),
                    delivery::send(self,tid,&text,notify,delivery)
                );
                result
            } else if update {
                output::update(self, tid, &cwd, &text).await
            } else {
                self.api.send(&self.store, tid, &text, notify).await
            };
            if delivery_result.is_err() {
                log_event("Discord delivery failed");
                if final_answer {
                    let _=self.api.send(&self.store,tid,"The answer was saved, but delivery was interrupted. Use /resend to recover it without running the agent again.",false).await;
                }
            } else if final_answer {
                delivered = true;
            }
        }
        if !terminal {
            self.runners.finishing(tid);
        }
        if let Err(message) = task.await? {
            let safe = koji::safe_failure(&message);
            if let Some(label) = safe
                && self
                    .store
                    .db()
                    .and_then(|db| koji::remember(&db, tid, label, true))
                    .is_err()
            {
                log_event("Could not save Koji failure");
            }
            card.finish(self, tid, State::Failed).await;
            self.api
                .send(
                    &self.store,
                    tid,
                    safe.unwrap_or("Agent failed. Check the CLI, session and access settings."),
                    self.store.alerts(tid).unwrap_or(false),
                )
                .await?;
        }
        Ok(delivered)
    }
    async fn command(self: &Arc<Self>, v: &Value, tid: &str) -> Result<String> {
        let s = &self.store;
        self.api.check(s, tid).await?;
        let cmd = field(&v["data"], "name")?;
        match cmd {
            "clear" if tid != s.parent => {
                let key = format!("discord-{}", field(v, "id")?);
                Ok(match node::clear::linked(self,tid,&key).await? {
                    "busy"=>"This chat is active or has pending input. Finish or stop that work before using /clear.",
                    "duplicate"=>"This clear request was already handled.",
                    _=>"Context cleared. Your next message starts fresh. History, settings, staged files and schedules are kept."
                }.into())
            }
            "clear" => Ok("Use /clear inside a session thread.".into()),
            "recover" => recovery::scan(self).await,
            "health" => Ok(format!(
                "**Discord app** · {} supervisor · `{}`\n{}\n{}",
                if env::var_os("NIGHTWIRE_DESKTOP_CONTROL").is_some() {
                    "Desktop"
                } else if env::var_os("NIGHTWIRE_NATIVE_SUPERVISOR").is_some() {
                    "Rust"
                } else {
                    "standalone"
                },
                self.release(),
                self.runners.status(),
                self.health(option(v, "hours").as_u64().unwrap_or(1).clamp(1, 24) as u32)?
                    + &output::mobile_dashboard(self).await
            )),
            "sessions" | "context" | "status" | "tune" | "board" | "reset" | "handback"
            | "switch" => commands::handle(self, v, tid, cmd).await,
            "schedule" | "unschedule" | "digest" | "keepalive" | "awake" => {
                schedule::handle(self, v, tid, cmd).await
            }
            "permissions" | "gpu" | "diff" | "help" | "close" | "redirect" | "ship" | "avatar" => {
                admin::handle(self, v, tid, cmd).await
            }
            "usage" => {
                let credits = admin::helper(s, tid, "credits", admin::options(v)).await?;
                let on = s.reporting(epoch(), option(v, "hourly").as_bool(), false)?;
                let setting = if on { "on" } else { "off" };
                Ok(format!(
                    "{}\n\nHourly reports {setting}",
                    usage::report(&credits).await
                ))
            }
            "queue" if tid != s.parent => queue::handle(self, v, tid).await,
            "ask" | "resume" | "swarm" if tid == s.parent => self.launch(v, cmd).await,
            "stop" => {
                let pending = s.pending(tid)?;
                let stopped = admin::stop(self, tid).await?;
                Ok(match (stopped, pending > 0) {
                    (false, false) => "Already idle.",
                    (false, true) => "Cleared pending replies.",
                    (true, false) => "Stopped.",
                    (true, true) => "Stopped. Queue cleared.",
                }
                .into())
            }
            "resend" => {
                if let Ok(answer) = s.last(tid) {
                    output::send(self, tid, &answer, false).await?;
                } else {
                    output::replay(self, tid).await?;
                }
                s.db()?.execute("UPDATE activity SET state='Done',updated=unixepoch() WHERE tid=? AND state='Completed · delivery unconfirmed · use /resend'",[tid])?;
                Ok("Reposted the last answer.".into())
            }
            _ => Ok("Use /help to check the command and channel.".into()),
        }
    }
    async fn launch(self: &Arc<Self>, v: &Value, cmd: &str) -> Result<String> {
        const WAIT: &str =
            "Maintenance pending. Wait for the online notice before starting a new thread.";
        if cmd != "resume" && self.draining.load(Ordering::Acquire) {
            return Ok(WAIT.into());
        }
        let s = &self.store;
        let default_agent = if cmd == "resume"
            && option(v, "session").as_str().is_some_and(|id| {
                id.trim().len() == 32 && id.trim().bytes().all(|b| b.is_ascii_hexdigit())
            }) {
            "koji"
        } else {
            "codex"
        };
        let agent = option(v, if cmd == "swarm" { "lead" } else { "agent" })
            .as_str()
            .unwrap_or(default_agent)
            .to_owned();
        ensure!(matches!(agent.as_str(), "codex" | "claude" | "koji"));
        let mut session = None;
        let cwd = if cmd == "resume" {
            let sid = option(v, "session")
                .as_str()
                .context("missing session")?
                .trim()
                .to_lowercase();
            if let Some(id) = s.bound(&sid)? {
                if let Some(write) = option(v, "write").as_bool() {
                    self.api.check(s, &id).await?;
                    ensure!(!self.live.lock().unwrap().contains_key(&id));
                    let mode = s.mode(&id, Some(if write { "write" } else { "read" }))?;
                    return Ok(format!("Continue in <#{id}> · {mode}"));
                }
                return Ok(format!("Continue in <#{id}>. Access unchanged."));
            }
            if self.draining.load(Ordering::Acquire) {
                return Ok(WAIT.into());
            }
            session = Some(sid.clone());
            let kind = agent.clone();
            tokio::task::spawn_blocking(move || match kind.as_str() {
                "koji" => koji::locate(&sid),
                "claude" => claude::locate(&sid),
                _ => history::locate(&sid),
            })
            .await??
        } else {
            PathBuf::from(r"C:\Projects")
        };
        ensure!(cwd.is_dir() && !cwd.starts_with(s.file.parent().unwrap()));
        let prompt = option(v, "prompt").as_str().unwrap_or("").trim();
        ensure!(cmd == "resume" || !prompt.is_empty());
        let strategy = if cmd == "swarm" {
            option(v, "strategy").as_str().context("strategy")?
        } else {
            "solo"
        };
        ensure!(matches!(strategy, "solo" | "compare" | "review"));
        let explicit = if strategy == "compare" {
            Some(false)
        } else {
            option(v, "write").as_bool()
        };
        let mode = match explicit {
            Some(true) => "write".into(),
            Some(false) => "read".into(),
            None => s.default_mode()?,
        };
        ensure!(matches!(mode.as_str(), "ask" | "read" | "write"));
        if agent == "koji" && !koji::installed() {
            return Ok(koji::MISSING.into());
        }
        ensure!(agent != "claude" || claude::installed());
        let title = thread_title(&agent, strategy, &cwd);
        let name = if let Some(name) = option(v, "name").as_str() {
            let name = name.trim();
            ensure!(
                !name.is_empty()
                    && name.encode_utf16().count() <= 100
                    && !name.contains(['\r', '\n'])
            );
            name.to_owned()
        } else {
            let mut topic = option(v, "topic")
                .as_str()
                .unwrap_or("")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if topic.is_empty() {
                topic=s.db()?.query_row("SELECT substr('JanFebMarAprMayJunJulAugSepOctNovDec',3*strftime('%m','now')-2,3)||strftime(' %d %H:%M UTC','now')",[],|r|r.get(0))?;
            }
            commands::clip(&format!("{title} · {topic}"), 100)
        };
        let Ok(_launch) = self.launches.try_read() else {
            return Ok(WAIT.into());
        };
        if self.draining.load(Ordering::Acquire) {
            return Ok(WAIT.into());
        }
        if cmd == "ask"
            && matches!(agent.as_str(), "codex" | "claude")
            && mode != "ask"
            && let Ok(access) = s.db().and_then(|db| s.access(&db, "", &mode))
        {
            self.prepare_agent(&agent, cwd.clone(), access);
        }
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
        let _ = self
            .api
            .api(
                Method::PUT,
                &format!("channels/{id}/thread-members/{}", s.owner),
                Value::Null,
            )
            .await;
        s.bind_named(
            (&agent, id, &cwd, session.as_deref()),
            Some(thread["name"].as_str().unwrap_or(&name)),
            (&mode, explicit.is_some()),
            option(v, "notify").as_bool(),
        )?;
        if strategy != "solo" {
            s.db()?
                .execute("UPDATE prefs SET strategy=? WHERE tid=?", [strategy, id])?;
        }
        if agent == "koji" {
            self.api.send(s,id,"**Koji** uses OpenAI API credits. Thread permissions cover Koji and its workers. Delegation can incur additional charges.",false).await?;
        }
        let intro = if session.is_some() {
            let turn = s.turn(id, String::new())?;
            format!(
                "**{title}** · Saved session connected ({}). Reply to continue. Change access with /permissions or release with /handback.",
                card::summary(&turn.request, turn.approval)
            )
        } else {
            format!(
                "**{title}** · Reply to continue. /tune for settings. /help for controls.\n\n{prompt}"
            )
        };
        self.api.send(s, id, &intro, false).await?;
        if !prompt.is_empty() {
            self.submit(id.to_string(), prompt.into(), None)?;
        }
        Ok(format!("Follow progress and reply in <#{id}>."))
    }
    async fn respond(&self, v: &Value, reply: String) -> Result<()> {
        let hook = format!(
            "webhooks/{}/{}",
            field(v, "application_id")?,
            field(v, "token")?
        );
        for (i, part) in discord::chunks(&reply).into_iter().enumerate() {
            if i == 0 {
                self.api
                    .api(
                        Method::PATCH,
                        &format!("{hook}/messages/@original"),
                        json!({"content":part,"allowed_mentions":{"parse":[]}}),
                    )
                    .await?;
            } else {
                self.api
                    .api(
                        Method::POST,
                        &hook,
                        json!({"content":part,"flags":64,"allowed_mentions":{"parse":[]}}),
                    )
                    .await?;
            }
        }
        Ok(())
    }
    async fn handle(self: Arc<Self>, kind: &str, v: &Value) -> Result<()> {
        let s = &self.store;
        if !owner(v, s) {
            return Ok(());
        }
        let start = Instant::now();
        let tid = field(v, "channel_id")?;
        if kind == "INTERACTION_CREATE"
            && self.draining.load(Ordering::Acquire)
            && (self.runners.frozen.load(Ordering::Acquire) || self.live.lock().unwrap().is_empty())
        {
            let reply = if v["type"] == 4 {
                json!({"type":8,"data":{"choices":[]}})
            } else {
                json!({"type":4,"data":{"flags":64,"content":"🛠️ Maintenance in progress. Post a normal message in an existing task thread for automatic pickup. Retry this command or button when online."}})
            };
            self.api
                .api(
                    Method::POST,
                    &format!(
                        "interactions/{}/{}/callback",
                        field(v, "id")?,
                        field(v, "token")?
                    ),
                    reply,
                )
                .await?;
            return Ok(());
        }
        if kind == "INTERACTION_CREATE" && v["type"] == 3 {
            let id = field(&v["data"], "custom_id")?;
            if let Some(index) = id.strip_prefix("choice:") {
                return workflow::select(self.as_ref(), tid, v, index.parse()?).await;
            }
            if id == "turn:stop" {
                return card::stop(&self, v, tid).await;
            }
            if id.starts_with("nwfile:") {
                return output::component(&self, v, tid).await;
            }
            if id.starts_with("sessions:") {
                return commands::component(&self, v, tid).await;
            }
            return workflow::decision(&self, v, tid).await;
        }
        if kind == "INTERACTION_CREATE" && v["type"] == 4 {
            if matches!(v["data"]["name"].as_str(), Some("resume" | "tune")) {
                return commands::autocomplete(&self, v, tid).await;
            }
            self.api.check(s, tid).await?;
            let choices = admin::helper(s, tid, "topics", admin::options(v))
                .await
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .unwrap_or(json!([]));
            self.api
                .api(
                    Method::POST,
                    &format!(
                        "interactions/{}/{}/callback",
                        field(v, "id")?,
                        field(v, "token")?
                    ),
                    json!({"type":8,"data":{"choices":choices}}),
                )
                .await?;
            return Ok(());
        }
        if kind == "INTERACTION_CREATE" && v["type"] == 2 {
            let token = field(v, "token")?;
            // Overlap the scoped check with the ephemeral acknowledgement.
            // No command runs until both the ACK and its own check succeed.
            self.warm_channel(tid, false);
            self.api
                .api(
                    Method::POST,
                    &format!("interactions/{}/{token}/callback", field(v, "id")?),
                    json!({"type":5,"data":{"flags":64}}),
                )
                .await?;
            self.metric("ack", start);
            if v["data"]["name"] == "sessions" {
                self.api.check(s, tid).await?;
                return commands::browser(&self, v, tid).await;
            }
            if let Some(action) = maintenance::action(v) {
                if self.maintain(v, tid, action).await.is_err() {
                    self.respond(v,"Maintenance unavailable. Check active maintenance, permissions and previous release.".to_owned()).await?;
                }
            } else {
                let reply=self.command(v,tid).await.unwrap_or_else(|_|"Command unavailable. Check the private channel, thread settings and permissions.".into());
                if !reply.is_empty() {
                    self.respond(v, reply).await?;
                }
            }
        } else if kind == "MESSAGE_CREATE"
            && tid != s.parent
            && matches!(v["type"].as_u64(), Some(0 | 19))
        {
            recovery::incoming(&self, v).await?;
        }
        Ok(())
    }
}
fn thread_title(agent: &str, strategy: &str, cwd: &std::path::Path) -> String {
    let folder = cwd
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or("Projects");
    let title = card::label(agent).split_once(' ').unwrap().1;
    let prefix = match strategy {
        "review" => "Review · ",
        "compare" => "Compare · ",
        _ => "",
    };
    format!("{prefix}{title} · {folder}")
}
static LOG: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
fn log_event(message: &'static str) {
    use std::io::Write;
    let Some(file) = LOG.get() else { return };
    if file.metadata().is_ok_and(|m| m.len() > 5 * 1024 * 1024) {
        let _ = fs::rename(file, file.with_extension("log.1"));
    }
    if let Ok(mut out) = fs::OpenOptions::new().create(true).append(true).open(file) {
        let _ = writeln!(out, "{} {message}", epoch());
    }
}
fn epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
async fn connect(config: &std::path::Path, s: &Store) -> Result<Discord> {
    let api = discord_client(config)?;
    api.check(s, &s.parent).await?;
    Ok(api)
}
fn discord_client(config: &std::path::Path) -> Result<Discord> {
    let token = admin::private_read(&config.with_file_name("token"))?
        .trim()
        .to_owned();
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("Nightwire/0.1")
        .build()?;
    let api = Discord {
        channels: Default::default(),
        http,
        token,
        #[cfg(test)]
        mock: None,
    };
    Ok(api)
}
async fn preflight(config: &std::path::Path) -> Result<()> {
    let s = Store::load(config)?;
    let n = s.check()?;
    println!("Claude Code executable found: {}", claude::installed());
    let api = connect(config, &s).await?;
    let user = api.api(Method::GET, "users/@me", Value::Null).await?;
    let id = user["id"].as_str().context("bot id")?;
    let commands = api
        .api(
            Method::GET,
            &format!("applications/{id}/guilds/{}/commands", s.guild),
            Value::Null,
        )
        .await?;
    for name in ["ask", "health", "update", "rollback"] {
        ensure!(
            commands
                .as_array()
                .is_some_and(|list| list.iter().any(|v| v["name"] == name))
        );
    }
    println!(
        "Validated Discord login, private channel, slash commands and {n} linked Codex threads."
    );
    Ok(())
}
/// Serialize intake per channel without waiting for the agent turn. Each task
/// owns its message immediately, so idle receiver expiry cannot lose it.
#[derive(Default)]
struct Inbox(HashMap<String, tokio::task::JoinHandle<()>>);

impl Inbox {
    fn dispatch(&mut self, tid: String, action: impl Future<Output = ()> + Send + 'static) {
        self.0.retain(|_, task| !task.is_finished());
        let previous = self.0.remove(&tid);
        let task = tokio::spawn(async move {
            if let Some(task) = previous {
                // A failed delivery must not strand later messages.
                let _ = task.await;
            }
            action.await;
        });
        self.0.insert(tid, task);
    }
}

fn controller(s: Store, api: Discord, control: PathBuf) -> Arc<App> {
    Arc::new(App {
        runners: Default::default(),
        warmup: health::monitor(s.file.clone()),
        control,
        recovery: recovery::Recovery::default(),
        decisions: Default::default(),
        choices: Default::default(),
        draining: AtomicBool::new(false),
        maintenance_pending: AtomicBool::new(false),
        launches: Default::default(),
        shutdown: tokio::sync::Notify::new(),
        api,
        store: s,
        cards: Mutex::default(),
        live: Mutex::default(),
        images: Mutex::default(),
        started: Instant::now(),
    })
}
fn dispatch_gateway(app: &Arc<App>, inbox: &mut Inbox, event: Option<&str>, d: Value) {
    match event {
        Some("TYPING_START") => app.typing(&d),
        Some("MESSAGE_CREATE") if owner(&d, &app.store) => {
            let Some(tid) = d["channel_id"].as_str() else {
                return;
            };
            if tid == app.store.parent {
                return;
            }
            let a = app.clone();
            // Include queued intake and downloads in the update's idle check.
            let intake = app.launches.clone().try_read_owned().ok();
            inbox.dispatch(tid.into(), async move {
                let _intake = intake;
                if a.handle("MESSAGE_CREATE", &d).await.is_err() {
                    log_event("Message handling failed");
                }
            });
        }
        Some("THREAD_DELETE")
            if d["guild_id"] == app.store.guild && d["parent_id"] == app.store.parent =>
        {
            if let Some(tid) = d["id"].as_str().map(str::to_owned) {
                let a = app.clone();
                tokio::spawn(async move {
                    let _ = admin::close(&a, &tid).await;
                });
            }
        }
        Some("INTERACTION_CREATE") => {
            let a = app.clone();
            let intake = if maintenance::action(&d).is_none() {
                app.launches.clone().try_read_owned().ok()
            } else {
                None
            };
            tokio::spawn(async move {
                let _intake = intake;
                if a.handle("INTERACTION_CREATE", &d).await.is_err() {
                    log_event("Interaction failed");
                }
            });
        }
        _ => {}
    }
}
async fn serve(config: PathBuf) -> Result<()> {
    let _ = LOG.set(config.with_file_name("logs").join("native-worker.log"));
    log_event("Worker starting");
    let s = Store::load(&config)?;
    let control = PathBuf::from(env::var_os("NIGHTWIRE_CONTROL").context("supervisor required")?);
    let api = connect(&config, &s).await?;
    let token = api.token.clone();
    s.init()?;
    usage::watch_claude();
    let app = controller(s, api, control.clone());
    let mut shard = Shard::new(
        ShardId::ONE,
        token,
        Intents::GUILDS
            | Intents::GUILD_MESSAGES
            | Intents::MESSAGE_CONTENT
            | Intents::GUILD_MESSAGE_TYPING,
    );
    let mut timer = tokio::time::interval(Duration::from_millis(250));
    let mut sample = tokio::time::interval(Duration::from_secs(30));
    sample.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut ready = false;
    let mut inbox = Inbox::default();
    let mut dashboard_due = Instant::now();
    loop {
        let raw = tokio::select! {
            _=app.shutdown.notified()=>std::process::exit(75),
            due = sample.tick(), if ready && !app.draining.load(Ordering::Acquire) => {
                let a = app.clone();
                tokio::spawn(async move {
                    if a.hourly().await.is_err() { log_event("Hourly report failed"); }
                });
                let a=app.clone();
                let latency=shard.latency().recent().first().copied();
                let refresh=Instant::now()>=dashboard_due;
                if refresh {dashboard_due=Instant::now()+Duration::from_secs(60);}
                tokio::task::spawn_blocking(move||{
                    if let Ok(db)=a.store.db(){health::record(&db,"loop",due.elapsed());health::sample(&db);if let Some(value)=latency{health::record(&db,"gateway",value);}}
                    if refresh && dashboard::write(&a.store.file).is_err(){log_event("Dashboard refresh failed");}
                });
                continue;
            }
            _ = timer.tick() => {
                if control.join("stop").exists() { return Ok(()); }
                continue;
            }
            msg = shard.next() => msg.context("gateway closed")??,
        };
        let Message::Text(text) = raw else {
            app.api.channels.clear();
            continue;
        };
        let mut v: Value = serde_json::from_str(&text)?;
        let d = v["d"].take();
        app.api.channels.observe(v["t"].as_str(), &d);
        match v["t"].as_str() {
            Some("READY") if !ready => {
                let _ = app.recovery.bot.set(field(&d["user"], "id")?.to_owned());
                let saved = handover::discover(&app.store)?;
                let trial = env::var("NIGHTWIRE_TRIAL").as_deref() == Ok("1");
                if trial && recovery::activate(&app.store, true).is_err() {
                    log_event("Candidate inbox rehearsal failed before supervisor acceptance");
                    std::process::exit(1);
                }
                let unified = node::unified::prepare(&app).await?;
                fs::write(control.join("ready"), [])?;
                while !control.join("accepted").exists() {
                    if control.join("stop").exists() {
                        return Ok(());
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                if recovery::activate(&app.store, false).is_err() {
                    log_event("Inbox activation failed");
                    std::process::exit(1);
                }
                if let Some(runtime) = control.parent() {
                    let _ = fs::write(runtime.join("native-online"), app.release());
                }
                log_event("Gateway ready");
                handover::restore(&app, saved)?;
                sample.reset_immediately();
                ready = true;
                if let Some(endpoint) = unified {
                    endpoint.start(&app)?;
                } else {
                    node::attach(&app);
                }
                tokio::spawn(recovery::watch(app.clone()));
                tokio::spawn(schedule::watch(app.clone()));
                tokio::spawn(transcript::watch(app.clone()));
                let a = app.clone();
                tokio::spawn(async move {
                    while a.online().await.is_err() {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                    }
                });
            }
            _ if ready => dispatch_gateway(&app, &mut inbox, v["t"].as_str(), d),
            _ => {}
        }
    }
}
#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    std::hint::black_box("nightwire-runner-protocol-v1");
    let args: Vec<_> = env::args_os().collect();
    if args.get(1).and_then(|v| v.to_str()) == Some(usage::openai::ORIGIN) {
        if usage::openai::native_host().is_err() {
            std::process::exit(1);
        }
        return;
    }
    if args
        .get(1)
        .is_some_and(|arg| matches!(arg.to_str(), Some("mesh" | "pair" | "forget" | "agent")))
    {
        let words: Vec<_> = args[1..].iter().map(|s| s.to_string_lossy()).collect();
        if let Err(error) = node::cli(&words.iter().map(|s| s.as_ref()).collect::<Vec<_>>()).await {
            eprintln!("Nightwire: {error}");
            std::process::exit(1);
        }
        return;
    }
    if args.len() == 3 && args[1] == "runner" {
        if runner::run(std::path::Path::new(&args[2])).await.is_err() {
            std::process::exit(1)
        }
        return;
    }
    if args.len() == 2 {
        if let Err(e) = service::run(&args[1].to_string_lossy()).await {
            eprintln!(
                "Nightwire command failed: {}",
                if e.is::<reqwest::Error>() {
                    "Discord connection failed".into()
                } else {
                    e.to_string()
                }
            );
            std::process::exit(1);
        }
        return;
    }
    if args.len() != 3 {
        eprintln!(
            "Usage: nightwire --check CONFIG, --preflight CONFIG or supervised --config CONFIG"
        );
        std::process::exit(2)
    }
    let path = PathBuf::from(&args[2]);
    if args[1] == "--check" {
        if let Ok(n) = Store::load(&path).and_then(|s| s.check()) {
            println!("Offline check passed. {n} linked Codex threads.");
            return;
        }
    } else if (args[1] == "--preflight" && preflight(&path).await.is_ok())
        || (args[1] == "--config" && serve(path).await.is_ok())
    {
        return;
    }
    eprintln!(
        "Nightwire worker unavailable. Check configuration, supervisor and Discord connectivity."
    );
    log_event("Worker unavailable");
    std::process::exit(76);
}

#[cfg(test)]
mod inbox_tests {
    use super::*;
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn slow_upload_does_not_block_another_thread_or_reorder_steers() {
        let mut inbox = Inbox::default();
        let (release, wait) = oneshot::channel();
        let (events, mut received) = mpsc::unbounded_channel();
        let first = events.clone();
        inbox.dispatch("slow".into(), async move {
            wait.await.unwrap();
            first.send(0).unwrap();
        });
        for n in 1..=32 {
            let sender = events.clone();
            inbox.dispatch("slow".into(), async move {
                sender.send(n).unwrap();
            });
        }
        inbox.dispatch("fast".into(), async move {
            events.send(100).unwrap();
        });
        let next = tokio::time::timeout(Duration::from_secs(5), received.recv()).await;
        assert_eq!(next.unwrap(), Some(100));
        release.send(()).unwrap();
        for n in 0..=32 {
            assert_eq!(received.recv().await, Some(n));
        }
        assert_eq!(received.recv().await, None);
    }

    #[tokio::test]
    async fn inbox_accepts_messages_after_idle_and_cancellation() {
        let mut inbox = Inbox::default();
        inbox.dispatch("thread".into(), std::future::pending());
        inbox.0["thread"].abort();
        let (tx, mut rx) = mpsc::unbounded_channel();
        for i in 0..3 {
            let sender = tx.clone();
            inbox.dispatch("thread".into(), async move {
                sender.send(i).unwrap();
            });
            inbox.0.get_mut("thread").unwrap().await.unwrap();
            assert_eq!(rx.try_recv().unwrap(), i);
        }
        inbox.dispatch("other".into(), async {});
        assert!(!inbox.0.contains_key("thread"));
    }
}
