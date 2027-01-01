use super::*;
use nightwire_agent::{Access, Request};
use tokio::sync::{Mutex as AsyncMutex, watch};

pub fn label(agent: &str) -> &'static str {
    match agent {
        "claude" => "🔶 Claude",
        "koji" => "🟣 Koji",
        _ => "🔷 Codex",
    }
}

pub fn strategy(s: &Store, tid: &str) -> Result<String> {
    Ok(s.db()?
        .query_row("SELECT strategy FROM prefs WHERE tid=?", [tid], |r| {
            r.get(0)
        })?)
}

pub fn summary(req: &Request, approval: bool) -> String {
    let folder = req
        .cwd
        .file_name()
        .unwrap_or(req.cwd.as_os_str())
        .to_string_lossy();
    let mode = if approval {
        "ask · approval required"
    } else {
        "write · automatic"
    };
    let scope = match req.access {
        Access::ReadOnly => return format!("{folder} · read-only"),
        Access::WorkspaceWrite => "network off",
        Access::WorkspaceOnline => "network on",
        Access::FullHost => "network on · FULL HOST",
    };
    format!("{folder} · {mode} · {scope}")
}

#[derive(Clone, Copy, PartialEq)]
pub enum State {
    Working,
    Complete,
    Unconfirmed,
    Stopped,
    Failed,
}

fn model_line(model: Option<&str>, effort: Option<&str>) -> String {
    let model = model
        .filter(|s| commands::valid_model(s))
        .unwrap_or("model unknown");
    let effort = effort
        .filter(|s| commands::valid_model(s))
        .unwrap_or("unknown");
    format!("\n> `{model}` · {effort} effort")
}

fn payload(
    title: &str,
    summary: &str,
    settings: &str,
    state: State,
    seconds: u64,
    activity: &str,
) -> Value {
    let duration = if seconds >= 60 {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    };
    let status = match state {
        State::Working => "🟡 Working",
        State::Complete | State::Unconfirmed => "🟢 Complete",
        State::Stopped => "⚪ Stopped",
        State::Failed => "🔴 Failed",
    };
    let mut content = format!(
        "**{title}**  ·  {status}  ·  `{duration}`\n> {}",
        summary.chars().take(200).collect::<String>()
    );
    content.push_str(settings);
    let components = if state == State::Working {
        if !activity.trim().is_empty() {
            content.push_str("\n> ");
            content.extend(
                activity
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(500),
            );
        }
        json!([{"type":1,"components":[{"type":2,"style":4,"label":"Stop and clear queue","custom_id":"turn:stop"}]}])
    } else {
        json!([])
    };
    json!({"content":content,"components":components,"allowed_mentions":{"parse":[]}})
}

struct Details {
    line: String,
    bound: bool,
}

struct Surface {
    settings: watch::Receiver<Details>,
    context: Option<(Instant, Option<String>)>,
    title: String,
    summary: String,
    id: Option<String>,
    started: Instant,
}

pub struct Card {
    model: Option<String>,
    effort: Option<String>,
    settings: watch::Sender<Details>,
    surface: Arc<AsyncMutex<Surface>>,
    updates: Option<watch::Sender<String>>,
    active: Instant,
    pub state: State,
}

// While an edit is in flight or rate-limited, only the latest activity matters.
// Closing the sender bypasses the cooldown and discards any pending activity.
async fn next_update(
    rx: &mut watch::Receiver<String>,
    due: tokio::time::Instant,
) -> Option<String> {
    rx.changed().await.ok()?;
    while tokio::time::Instant::now() < due {
        match tokio::time::timeout_at(due, rx.changed()).await {
            Ok(Ok(())) => continue,
            Ok(Err(_)) => return None,
            Err(_) => break,
        }
    }
    rx.has_changed().ok()?;
    Some(rx.borrow_and_update().clone())
}

pub fn config_value<'a>(config: &'a toml::Value, key: &str) -> Option<&'a str> {
    let profile = config
        .get("profile")
        .and_then(|p| config.get("profiles")?.get(p.as_str()?));

    profile
        .and_then(|p| p.get(key))
        .or_else(|| config.get(key))
        .and_then(toml::Value::as_str)
}
impl Card {
    pub async fn snapshot(&self) -> serde_json::Value {
        let surface = self.surface.lock().await;
        json!({"card":surface.id,"began":crate::epoch()-surface.started.elapsed().as_secs() as i64,"model":self.model,"effort":self.effort})
    }
    pub async fn restore(&mut self, app: &App, tid: &str, data: &serde_json::Value) {
        self.settings(data["model"].as_str(), data["effort"].as_str());
        let mut surface = self.surface.lock().await;
        let elapsed = crate::epoch()
            .saturating_sub(data["began"].as_i64().unwrap_or_default())
            .max(0);
        surface.started = Instant::now()
            .checked_sub(Duration::from_secs(elapsed as u64))
            .unwrap_or_else(Instant::now);
        if let Some(id) = data["card"].as_str() {
            surface.id = Some(id.into());
            app.cards.lock().unwrap().insert(tid.into(), id.into());
        }
    }
    pub fn new(agent: &str, strategy: &str, req: &Request, approval: bool) -> Self {
        let lead = label(agent);
        let peer = label(if agent == "codex" { "claude" } else { "codex" });
        let title = match strategy {
            "review" => format!("{lead} + {peer} · Review"),
            "compare" => format!("{lead} + {peer} · Compare"),
            _ => lead.to_owned(),
        };
        let started = Instant::now();
        let line = if matches!(agent, "codex" | "claude") {
            model_line(req.model.as_deref(), req.effort.as_deref())
        } else {
            String::new()
        };
        let (settings, current) = watch::channel(Details {
            line,
            bound: req.session.is_some(),
        });
        Self {
            model: req.model.clone(),
            effort: req.effort.clone(),
            settings,
            surface: Arc::new(AsyncMutex::new(Surface {
                settings: current,
                context: None,
                title,
                summary: summary(req, approval),
                id: None,
                started,
            })),
            updates: None,
            active: started,
            state: State::Working,
        }
    }
    // Display only. Never force the global model onto a resumed session.
    pub async fn inherit(&mut self, path: &std::path::Path) {
        if self.model.is_some() && self.effort.is_some() {
            return;
        }
        let Ok(text) = tokio::fs::read_to_string(path).await else {
            return;
        };
        let Ok(config) = text.parse::<toml::Value>() else {
            return;
        };
        let value = |key: &str| config_value(&config, key);
        self.settings(
            self.model.is_none().then(|| value("model")).flatten(),
            self.effort
                .is_none()
                .then(|| value("model_reasoning_effort"))
                .flatten(),
        );
    }
    // Piggyback on the next normal edit without waiting for in-flight HTTP.
    pub fn settings(&mut self, model: Option<&str>, effort: Option<&str>) {
        if let Some(m) = model.filter(|m| commands::valid_model(m)) {
            self.model = Some(m.to_owned());
        }
        if let Some(e) = effort.filter(|e| commands::valid_model(e)) {
            self.effort = Some(e.to_owned());
        }
        let line = model_line(self.model.as_deref(), self.effort.as_deref());
        self.settings.send_modify(|v| v.line = line);
    }
    pub fn bound(&self) {
        self.settings.send_modify(|v| v.bound = true);
    }
    pub fn touch(&mut self) {
        self.active = Instant::now();
    }
    pub fn quiet(&mut self, app: &Arc<App>, tid: &str) {
        let secs = self.active.elapsed().as_secs();
        if app.waiting(tid) {
            self.progress(app, tid, "Waiting for your decision");
        } else if secs >= 90 {
            self.progress(app,tid,&format!("No new agent activity reported for {}m {}s. Waiting for the agent. Use /stop to cancel.",secs/60,secs%60));
        }
    }
    pub fn progress(&mut self, app: &Arc<App>, tid: &str, text: &str) {
        if self.state != State::Working {
            return;
        }
        let sender = self.updates.get_or_insert_with(|| {
            let (tx, mut rx) = watch::channel(String::new());
            let surface = self.surface.clone();
            let app = app.clone();
            let tid = tid.to_owned();
            tokio::spawn(async move {
                let mut due = tokio::time::Instant::now();
                while let Some(activity) = next_update(&mut rx, due).await {
                    let mut surface = surface.lock().await;
                    // Check after locking so a late task can never overwrite a terminal edit.
                    if rx.has_changed().is_err() {
                        break;
                    }
                    due = tokio::time::Instant::now() + Duration::from_secs(2);
                    if surface
                        .render(&app, &tid, State::Working, &activity)
                        .await
                        .is_err()
                    {
                        log_event("Discord progress edit failed");
                    }
                }
            });
            tx
        });
        sender.send_replace(text.to_owned());
    }
    pub async fn finish(&mut self, app: &App, tid: &str, state: State) {
        if self.state != State::Working {
            return;
        }
        self.state = state;
        self.updates = None;
        let mut surface = self.surface.lock().await;
        app.cards.lock().unwrap().remove(tid);
        if surface.id.is_some() && surface.render(app, tid, state, "").await.is_err() {
            // Only repeat an edit. A replacement POST after a 404 may have
            // succeeded even if its response never reached the worker.
            if surface.id.is_none() || surface.render(app, tid, state, "").await.is_err() {
                log_event("Discord final status edit failed");
            }
        }
    }
    pub async fn render(
        &mut self,
        app: &App,
        tid: &str,
        state: State,
        activity: &str,
    ) -> Result<()> {
        self.surface
            .lock()
            .await
            .render(app, tid, state, activity)
            .await
    }
}

impl Surface {
    async fn render(&mut self, app: &App, tid: &str, state: State, activity: &str) -> Result<()> {
        if app.api.paused() {
            return Ok(());
        }
        app.api.check(&app.store, tid).await?;
        let path = format!("channels/{tid}/messages");
        // Piggyback on an existing status edit. Never delay first dispatch,
        // schedule extra Discord updates, or walk logs on the async executor.
        if self.id.is_some()
            && self.settings.borrow().bound
            && (state != State::Working
                || self
                    .context
                    .as_ref()
                    .is_none_or(|(at, _)| at.elapsed() >= Duration::from_secs(30)))
        {
            let store = app.store.clone();
            let thread = tid.to_owned();
            let mut snapshot =
                tokio::task::spawn_blocking(move || crate::context::for_thread(&store, &thread))
                    .await
                    .ok()
                    .flatten();
            if let Some(sample) = snapshot.as_mut() {
                commands::catalog::profiles().await.context(sample);
            }
            self.context = Some((
                Instant::now(),
                snapshot.as_ref().and_then(crate::context::card_line),
            ));
        }
        let mut settings = self.settings.borrow().line.clone();
        if let Some((_, Some(line))) = &self.context {
            settings.push_str("\n> ");
            settings.push_str(line);
        }
        let mut data = payload(
            &self.title,
            &self.summary,
            &settings,
            state,
            self.started.elapsed().as_secs(),
            activity,
        );
        if let Some(id) = &self.id {
            match app
                .api
                .api(Method::PATCH, &format!("{path}/{id}"), data.clone())
                .await
            {
                Ok(_) => return Ok(()),
                Err(e) if e.to_string().starts_with("Discord HTTP 404") => {
                    self.id = None;
                    app.cards.lock().unwrap().remove(tid);
                }
                Err(e) => return Err(e),
            }
        }
        data["flags"] = json!(4100);
        let msg = app.api.api(Method::POST, &path, data).await?;
        let id = field(&msg, "id")?.to_owned();
        if state == State::Working {
            app.cards.lock().unwrap().insert(tid.into(), id.clone());
        }
        self.id = Some(id);
        Ok(())
    }
}

pub async fn receipt(
    app: &App,
    tid: &str,
    r: &nightwire_agent::Receipt,
    posts: &mut HashMap<String, String>,
) -> Result<()> {
    app.api.check(&app.store, tid).await?;
    let accepted = r.accepted.context("missing acknowledgement")?;
    let status = match r.recorded {
        Some(t) => format!("Recorded in this turn <t:{t}:T> · Action unverified"),
        None => "Turn entry unconfirmed".into(),
    };
    let who = if r.client_id.starts_with("claude:") {
        "Sent to Claude"
    } else {
        "Codex accepted"
    };
    let status = if r.client_id.starts_with("claude:") {
        r.recorded.map_or_else(
            || "Acknowledgement unconfirmed".to_string(),
            |t| format!("Acknowledged <t:{t}:T> / Action unverified"),
        )
    } else {
        status
    };
    let mut data = json!({"content":format!("↪ {who} <t:{accepted}:T> · {status}"),"allowed_mentions":{"parse":[],"replied_user":false}});
    let path = format!("channels/{tid}/messages");
    if let Some(id) = posts.remove(&r.client_id) {
        match app
            .api
            .api(Method::PATCH, &format!("{path}/{id}"), data.clone())
            .await
        {
            Ok(_) => return Ok(()),
            Err(e) if e.to_string().starts_with("Discord HTTP 404") => {}
            Err(e) => return Err(e),
        }
    }
    if let Some(mid) = r.message {
        data["message_reference"] =
            json!({"message_id":mid.to_string(),"fail_if_not_exists":false});
    }
    data["flags"] = json!(4100);
    let msg = app.api.api(Method::POST, &path, data).await?;
    if r.recorded.is_none() {
        posts.insert(r.client_id.clone(), field(&msg, "id")?.into());
    }
    Ok(())
}

pub async fn stop(app: &App, v: &Value, tid: &str) -> Result<()> {
    app.api
        .api(
            Method::POST,
            &format!(
                "interactions/{}/{}/callback",
                field(v, "id")?,
                field(v, "token")?
            ),
            json!({"type":5,"data":{"flags":64}}),
        )
        .await?;
    let reply = if app.api.check(&app.store, tid).await.is_err() {
        "Thread access changed."
    } else if admin::request_stop(app, tid, Some(field(&v["message"], "id")?))? {
        "Stop requested. Queue cleared."
    } else {
        "This turn has already ended."
    };
    app.respond(v, reply.into()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn progress_uses_latest_value_and_cancels_pending_edits() {
        let (tx, mut rx) = watch::channel(String::new());
        for i in 0..100 {
            tx.send_replace(i.to_string());
        }
        let now = tokio::time::Instant::now();
        assert_eq!(next_update(&mut rx, now).await.as_deref(), Some("99"));
        tx.send_replace("stale".into());
        drop(tx);
        assert!(
            next_update(&mut rx, now + Duration::from_secs(60))
                .await
                .is_none()
        );
    }
    #[test]
    fn python_turn_card() {
        let info = "Projects · write · automatic · network on · FULL HOST";
        let line = model_line(Some("test-model"), Some("high"));
        let make = |state| {
            payload(
                label("codex"),
                info,
                &line,
                state,
                844,
                "Running\n a command…",
            )
        };
        let working = make(State::Working);
        assert_eq!(
            working["content"],
            format!(
                "**🔷 Codex**  ·  🟡 Working  ·  `14m 04s`\n> {info}\n> `test-model` · high effort\n> Running a command…"
            )
        );
        assert_eq!(
            working["components"][0]["components"][0],
            json!({"type":2,"style":4,"label":"Stop and clear queue","custom_id":"turn:stop"})
        );
        for (state, status) in [
            (State::Complete, "🟢 Complete"),
            (State::Stopped, "⚪ Stopped"),
            (State::Failed, "🔴 Failed"),
        ] {
            let done = make(state);
            assert_eq!(
                done["content"],
                format!(
                    "**🔷 Codex**  ·  {status}  ·  `14m 04s`\n> {info}\n> `test-model` · high effort"
                )
            );
            assert_eq!(done["components"], json!([]));
        }
    }
}
