use super::*;
use nightwire_agent::{Access, Request};
use rusqlite::OptionalExtension;
use tokio::sync::oneshot;
type Input = mpsc::UnboundedReceiver<Command>;
type Output = UnboundedSender<Event>;
type Turn = std::result::Result<(), String>;
pub type Decisions = Mutex<HashMap<String, (String, oneshot::Sender<bool>)>>;
pub async fn approve(app: &App, tid: &str, req: &Request, rx: &mut Input) -> Result<bool> {
    app.api.check(&app.store, tid).await?;
    let preview = req.prompt.chars().take(500).collect::<String>();
    app.api.send(&app.store,tid,&format!("**Waiting for your decision**\n{}\nAllow the agent to run commands and edit this workspace for this turn?\n\nTask preview · {preview}",card::summary(req,true)),false).await?;
    let alert = app.store.alerts(tid)?;
    let prefix = if alert {
        format!("<@{}> ", app.store.owner)
    } else {
        String::new()
    };
    let users = if alert {
        vec![&app.store.owner]
    } else {
        vec![]
    };
    let msg=app.api.api(Method::POST,&format!("channels/{tid}/messages"),json!({
 "content":format!("{prefix}Choose below to continue, or use /stop to cancel."),
 "allowed_mentions":{"parse":[],"users":users},
 "components":[{"type":1,"components":[{"type":2,"custom_id":"approve","label":"Allow once","style":1},{"type":2,"custom_id":"deny","label":"Deny","style":4}]}]
 })).await?;
    let id = field(&msg, "id")?.to_owned();
    let (tx, mut answer) = oneshot::channel();
    app.decisions
        .lock()
        .unwrap()
        .insert(tid.into(), (id.clone(), tx));
    let mut pending = vec![];
    let allowed = loop {
        tokio::select! {
        r=&mut answer=>break r.ok(),
        cmd=rx.recv()=>match cmd{
        Some(Command::Steer(text,mid))=>{let db=app.store.db()?;
        db.execute("INSERT INTO native_queue(tid,owner,prompt) VALUES(?,?,?)",rusqlite::params![tid,app.store.owner,text])?;
        pending.push((db.last_insert_rowid(),mid));drop(db);
        let _=app.api.send(&app.store,tid,"Follow-up saved. I’ll forward it if you approve.",false).await;}
        Some(Command::Images(..))=>app.api.send(&app.store,tid,"Please resend the attachment after the decision.",false).await?,
        _=>break None
        }
        }
    };
    app.decisions.lock().unwrap().remove(tid);
    let _ = app
        .api
        .api(
            Method::PATCH,
            &format!("channels/{tid}/messages/{id}"),
            json!({"content":match allowed {Some(true)=>"Selected · Allow once",Some(false)=>"Selected · Deny",None=>"Closed without approval."},"components":[]}),
        )
        .await;
    let allowed = allowed.unwrap_or(false);
    if allowed {
        let db = app.store.db()?;
        let live = app.live.lock().unwrap();
        if let Some(tx) = live.get(tid) {
            for (seq, mid) in pending {
                if let Some(body)=db.query_row("DELETE FROM native_queue WHERE seq=? AND tid=? AND owner=? RETURNING prompt",rusqlite::params![seq,tid,app.store.owner],|r|r.get::<_,String>(0)).optional()?{
                    tx.send(Command::Steer(body,mid)).map_err(|_|anyhow::anyhow!("closed"))?;
                }
            }
        }
    }
    Ok(allowed)
}
pub async fn decision(app: &App, v: &Value, tid: &str) -> Result<()> {
    app.api.check(&app.store, tid).await?;
    let id = field(&v["data"], "custom_id")?;
    ensure!(matches!(id, "approve" | "deny"));
    let ok = {
        let mut pending = app.decisions.lock().unwrap();
        pending
            .get(tid)
            .is_some_and(|(mid, _)| v["message"]["id"] == *mid)
            && pending.remove(tid).unwrap().1.send(id == "approve").is_ok()
    };
    let body = if ok {
        json!({"type":6})
    } else {
        json!({"type":4,"data":{"flags":64,"content":"This decision has expired."}})
    };
    app.api
        .api(
            Method::POST,
            &format!(
                "interactions/{}/{}/callback",
                field(v, "id")?,
                field(v, "token")?
            ),
            body,
        )
        .await?;
    Ok(())
}
pub(crate) async fn run(agent: &str, req: Request, rx: Input, tx: Output) -> Turn {
    match agent {
        "qwen" => crate::qwen::run(req, rx, tx).await,
        "koji" => koji::run(req, rx, tx).await,
        "claude" => claude::run(req, rx, tx).await,
        "codex" => nightwire_agent::run(req, rx, tx).await,
        _ => Err("Unknown agent".into()),
    }
}
async fn collect(
    agent: &str,
    req: Request,
    rx: Input,
    tx: Output,
    peer: bool,
) -> (Option<String>, Option<String>) {
    let (out, mut events) = mpsc::unbounded_channel();
    let work = run(agent, req, rx, out);
    let drain = async {
        let (mut sid, mut answer) = (None, None);
        while let Some(event) = events.recv().await {
            match event {
                Event::Session(id) if peer => sid = Some(id),
                Event::AgentSettings(..) if peer => {}
                Event::Commentary(text) if peer => {
                    let _ = tx.send(Event::PeerCommentary(agent.into(), text));
                }
                Event::Answer(body) => answer = Some(body),
                Event::Stopped | Event::FiveHourLimit(_) => {}
                e => {
                    let _ = tx.send(e);
                }
            }
        }
        (sid, answer)
    };
    tokio::join!(work, drain).1
}
pub fn launch(
    app: &App,
    tid: &str,
    agent: &str,
    strategy: &str,
    req: Request,
    rx: Input,
    tx: Output,
) -> Result<tokio::task::JoinHandle<Turn>> {
    #[cfg(test)]
    if let Some(mock) = &app.api.mock {
        let script = mock
            .script
            .lock()
            .unwrap()
            .take()
            .expect("unexpected agent launch");
        return Ok(tokio::spawn(script(rx, tx)));
    }
    ensure!(matches!(strategy, "solo" | "review" | "compare"));
    let agent = agent.to_owned();
    let strategy = strategy.to_owned();
    let tid = tid.to_owned();
    let db_path = app.store.file.clone();
    let warmup = app.warmup.clone();
    Ok(tokio::spawn(async move {
        run_runner(&agent, &strategy, req, rx, tx, &tid, &db_path, Some(warmup)).await
    }))
}

pub use crate::runner_pool::preboot;

// Both the detached runner and the standalone application use this path.
// No Discord client, token or application control state crosses the boundary.
#[allow(clippy::too_many_arguments)]
pub async fn run_runner(
    agent: &str,
    strategy: &str,
    mut req: Request,
    mut rx: Input,
    tx: Output,
    tid: &str,
    db_path: &std::path::Path,
    warmup: Option<nightwire_agent::Warmup>,
) -> Turn {
    if strategy == "solo" {
        if agent == "codex" {
            let warmup = warmup.unwrap_or_else(|| health::monitor(db_path.to_owned()));
            return warmup.run(req, rx, tx).await;
        }
        return run(agent, req, rx, tx).await;
    }
    if !matches!(strategy, "compare" | "review") {
        return Err("Unknown strategy".into());
    }
    let db =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|_| "Peer checkpoint")?;
    let peer = if agent == "codex" { "claude" } else { "codex" };
    let mut other = Request {
        cwd: req.cwd.clone(),
        session: db
            .query_row("SELECT session FROM peers WHERE tid=?", [tid], |r| r.get(0))
            .optional()
            .map_err(|_| "Peer checkpoint")?,
        prompt: req.prompt.clone(),
        access: Access::ReadOnly,
        images: req.images.clone(),
        effort: None,
        model: None,
    };
    if strategy == "compare" {
        req.access = Access::ReadOnly;
    }
    let (a, ar) = mpsc::unbounded_channel();
    let (b, br) = mpsc::unbounded_channel();
    let db = std::sync::Mutex::new(db);
    let work = async {
        let first = collect(agent, req, ar, tx.clone(), false);
        let ((_, one), (sid, two)) = if strategy == "compare" {
            tokio::join!(first, collect(peer, other, br, tx.clone(), true))
        } else {
            let result = first.await;
            let Some(text) = &result.1 else {
                return Err("Lead failed".into());
            };
            let _ = tx.send(Event::Progress(format!("{peer} reviewing…")));
            other.prompt = format!(
                "Review this request and the resulting files independently. Report concrete issues and a verdict.\nRequest: {}\nLead response: {text}",
                other.prompt
            );
            (result, collect(peer, other, br, tx.clone(), true).await)
        };
        if let Some(id) = sid {
            db.lock()
                .unwrap()
                .execute("INSERT OR REPLACE INTO peers VALUES(?,?)", [tid, &id])
                .map_err(|_| "Peer checkpoint")?;
        }
        if one.is_none() && two.is_none() {
            return Err("Agents unavailable".into());
        }
        let body = format!(
            "**{}**\n{}\n\n**{}**\n{}",
            card::label(agent),
            one.as_deref().unwrap_or("Unavailable."),
            card::label(peer),
            two.as_deref().unwrap_or("Unavailable.")
        );
        tx.send(Event::Answer(body))
            .map_err(|_| "Delivery failed".into())
    };
    tokio::pin!(work);
    loop {
        tokio::select! {
        result=&mut work=>return result,
        cmd=rx.recv()=>match cmd{
        Some(Command::Stop)|None=>{let _=a.send(Command::Stop);let _=b.send(Command::Stop);let _=tx.send(Event::Stopped);return Ok(());}
        Some(Command::Steer(text,_))=>{let _=tx.send(Event::SteerFailed(text));}
        Some(Command::Images(..))=>{let _=tx.send(Event::Progress("Resend images after the swarm finishes.".into()));}
        }
        }
    }
}

pub type Choices = Mutex<HashMap<String, (String, usize, oneshot::Sender<usize>)>>;

fn buttons(options: &[String]) -> Vec<Value> {
    let numbered = options
        .iter()
        .any(|s| s.trim().is_empty() || s.contains(['\r', '\n']) || s.encode_utf16().count() > 80);
    options.chunks(5).enumerate().map(|(row,group)|{
        let controls=group.iter().enumerate().map(|(col,option)|{
            let n=row*5+col;
            let label=if numbered{(n+1).to_string()}else{option.clone()};
            json!({"type":2,"style":if option=="Deny"{4}else{1},"custom_id":format!("choice:{n}"),"label":label})
        }).collect::<Vec<_>>();
        json!({"type":1,"components":controls})
    }).collect()
}

pub async fn choice(
    app: &Arc<App>,
    tid: &str,
    question: &str,
    options: Vec<String>,
    mut answer: oneshot::Sender<String>,
) -> Result<()> {
    if answer.is_closed() {
        return Ok(());
    }
    ensure!((1..=25).contains(&options.len()));
    let local = app.api.paused();
    let mid = if local {
        nightwire_mesh::config::random()?
    } else {
        app.api
            .send(
                &app.store,
                tid,
                &format!("**Waiting for your decision**\n{question}"),
                false,
            )
            .await?;
        let alert = app.store.alerts(tid)?;
        let prefix = if alert {
            format!("<@{}> ", app.store.owner)
        } else {
            String::new()
        };
        let users = if alert {
            vec![&app.store.owner]
        } else {
            vec![]
        };
        let msg = app
            .api
            .api(
                Method::POST,
                &format!("channels/{tid}/messages"),
                json!({
                    "content":format!("{prefix}Choose below to continue, or use /stop to cancel."),
                    "allowed_mentions":{"parse":[],"users":users},"components":buttons(&options)
                }),
            )
            .await?;
        field(&msg, "id")?.to_owned()
    };
    let (tx, rx) = oneshot::channel();
    app.choices
        .lock()
        .unwrap()
        .insert(mid.clone(), (tid.into(), options.len(), tx));
    app.runners.sessions.choice(tid, &mid, question, &options);
    let app = app.clone();
    let tid = tid.to_owned();
    tokio::spawn(async move {
        let selected = tokio::select! {
            _=answer.closed()=>None,
            index=rx=>index.ok().and_then(|i|options.get(i)),
        };
        app.choices.lock().unwrap().remove(&mid);
        app.runners.sessions.close_question(&tid, &mid);
        let content = match selected {
            Some(value) if answer.send(value.clone()).is_ok() => {
                format!("Selected · {}", value.chars().take(500).collect::<String>())
            }
            _ => "Decision closed.".into(),
        };
        if local {
            return;
        }
        let _ = app
            .api
            .api(
                Method::PATCH,
                &format!("channels/{tid}/messages/{mid}"),
                json!({"content":content,"components":[],"allowed_mentions":{"parse":[]}}),
            )
            .await;
    });
    Ok(())
}

pub async fn select(app: &App, tid: &str, v: &Value, index: usize) -> Result<()> {
    let mid = field(&v["message"], "id")?;
    app.api.check(&app.store, tid).await?;
    let ok = {
        let mut choices = app.choices.lock().unwrap();
        choices
            .get(mid)
            .is_some_and(|(thread, n, _)| thread == tid && index < *n)
            && choices.remove(mid).unwrap().2.send(index).is_ok()
    };
    let body = if ok {
        json!({"type":6})
    } else {
        json!({"type":4,"data":{"flags":64,"content":"This decision has expired."}})
    };
    app.api
        .api(
            Method::POST,
            &format!(
                "interactions/{}/{}/callback",
                field(v, "id")?,
                field(v, "token")?
            ),
            body,
        )
        .await?;
    Ok(())
}
#[test]
fn decision_rows_fit_discord() {
    let mut labels = vec!["Option".into(); 25];
    labels[3] = "🌕".repeat(41);
    let rows = buttons(&labels);
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[4]["components"][4]["label"], "25");
    assert_eq!(rows[4]["components"][4]["custom_id"], "choice:24");
}
