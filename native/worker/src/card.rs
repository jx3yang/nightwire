use super::*;
use nightwire_agent::{Access, Request};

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

fn payload(title: &str, summary: &str, state: State, seconds: u64, activity: &str) -> Value {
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

pub struct Card {
    title: String,
    summary: String,
    id: Option<String>,
    started: Instant,
    edited: Option<Instant>,
    active: Instant,
    pub state: State,
}

impl Card {
    pub fn new(agent: &str, strategy: &str, req: &Request, approval: bool) -> Self {
        let lead = label(agent);
        let peer = label(if agent == "codex" { "claude" } else { "codex" });
        let title = match strategy {
            "review" => format!("{lead} + {peer} · Review"),
            "compare" => format!("{lead} + {peer} · Compare"),
            _ => lead.to_owned(),
        };
        let started = Instant::now();
        Self {
            title,
            summary: summary(req, approval),
            id: None,
            started,
            edited: None,
            active: started,
            state: State::Working,
        }
    }
    pub fn touch(&mut self) {
        self.active = Instant::now();
    }
    pub async fn quiet(&mut self, app: &App, tid: &str) {
        let secs = self.active.elapsed().as_secs();
        if app.waiting(tid) {
            self.progress(app, tid, "Waiting for your decision").await;
        } else if secs >= 90 {
            self.progress(app,tid,&format!("No new agent activity reported for {}m {}s. Waiting for the agent. Use /stop to cancel.",secs/60,secs%60)).await;
        }
    }
    pub async fn progress(&mut self, app: &App, tid: &str, text: &str) {
        if self.state != State::Working
            || self
                .edited
                .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
        {
            return;
        }
        self.edited = Some(Instant::now());
        if self.render(app, tid, State::Working, text).await.is_err() {
            log_event("Discord progress edit failed");
        }
    }
    pub async fn finish(&mut self, app: &App, tid: &str, state: State) {
        if self.state != State::Working {
            return;
        }
        self.state = state;
        app.cards.lock().unwrap().remove(tid);
        if self.id.is_some() && self.render(app, tid, state, "").await.is_err() {
            // Only repeat an edit. A replacement POST after a 404 may have
            // succeeded even if its response never reached the worker.
            if self.id.is_none() || self.render(app, tid, state, "").await.is_err() {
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
        app.api.check(&app.store, tid).await?;
        let path = format!("channels/{tid}/messages");
        let mut data = payload(
            &self.title,
            &self.summary,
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
        if self.state == State::Working {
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
    let mut data = json!({"content":format!("↪ Codex accepted <t:{accepted}:T> · {status}"),"allowed_mentions":{"parse":[],"replied_user":false}});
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
    #[test]
    fn python_turn_card() {
        let info = "Projects · write · automatic · network on · FULL HOST";
        let make = |state| payload(label("codex"), info, state, 844, "Running\n a command…");
        let working = make(State::Working);
        assert_eq!(
            working["content"],
            format!("**🔷 Codex**  ·  🟡 Working  ·  `14m 04s`\n> {info}\n> Running a command…")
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
                format!("**🔷 Codex**  ·  {status}  ·  `14m 04s`\n> {info}")
            );
            assert_eq!(done["components"], json!([]));
        }
    }
}
