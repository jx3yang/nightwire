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
    let msg=app.api.api(Method::POST,&format!("channels/{tid}/messages"),json!({
 "content":format!("Allow {:?} for this turn in `{}`?\n{}",req.access,req.cwd.display(),req.prompt.chars().take(500).collect::<String>()),
 "allowed_mentions":{"parse":[]},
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
        r=&mut answer=>break r.unwrap_or(false),
        cmd=rx.recv()=>match cmd{
        Some(Command::Steer(text))=>{let db=app.store.db()?;
        db.execute("INSERT INTO native_queue(tid,owner,prompt) VALUES(?,?,?)",rusqlite::params![tid,app.store.owner,text])?;
        pending.push(db.last_insert_rowid());drop(db);
        let _=app.api.send(&app.store,tid,"Follow-up saved. I’ll forward it if you approve.",false).await;}
        Some(Command::Images(..))=>app.api.send(&app.store,tid,"Please resend the attachment after the decision.",false).await?,
        _=>break false
        }
        }
    };
    app.decisions.lock().unwrap().remove(tid);
    let _ = app
        .api
        .api(
            Method::PATCH,
            &format!("channels/{tid}/messages/{id}"),
            json!({"content":if allowed{"Allowed once."}else{"Cancelled."},"components":[]}),
        )
        .await;
    if allowed {
        let db = app.store.db()?;
        let live = app.live.lock().unwrap();
        if let Some(tx) = live.get(tid) {
            for seq in pending {
                if let Some(body)=db.query_row("DELETE FROM native_queue WHERE seq=? AND tid=? AND owner=? RETURNING prompt",rusqlite::params![seq,tid,app.store.owner],|r|r.get::<_,String>(0)).optional()?{
                    tx.send(Command::Steer(body)).map_err(|_|anyhow::anyhow!("closed"))?;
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
async fn run(agent: &str, req: Request, rx: Input, tx: Output) -> Turn {
    match agent {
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
                Event::Answer(body) => answer = Some(body),
                Event::Stopped => {}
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
    mut req: Request,
    mut rx: Input,
    tx: Output,
) -> Result<tokio::task::JoinHandle<Turn>> {
    let db = app.store.db()?;
    let strategy: String = db.query_row("SELECT strategy FROM prefs WHERE tid=?", [tid], |r| {
        r.get(0)
    })?;
    let lead = agent.to_owned();
    if strategy == "solo" {
        return Ok(tokio::spawn(async move { run(&lead, req, rx, tx).await }));
    }
    ensure!(matches!(strategy.as_str(), "review" | "compare"));
    let peer = if agent == "codex" { "claude" } else { "codex" };
    let mut other = Request {
        cwd: req.cwd.clone(),
        session: db
            .query_row("SELECT session FROM peers WHERE tid=?", [tid], |r| r.get(0))
            .optional()?,
        prompt: req.prompt.clone(),
        access: Access::ReadOnly,
        images: req.images.clone(),
        effort: None,
        model: None,
    };
    let tid = tid.to_string();
    if strategy == "compare" {
        req.access = Access::ReadOnly;
    }
    Ok(tokio::spawn(async move {
        let (a, ar) = mpsc::unbounded_channel();
        let (b, br) = mpsc::unbounded_channel();
        let db = std::sync::Mutex::new(db);
        let work = async {
            let first = collect(&lead, req, ar, tx.clone(), false);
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
                    .execute("INSERT OR REPLACE INTO peers VALUES(?,?)", [tid, id])
                    .map_err(|_| "Peer checkpoint")?;
            }
            if one.is_none() && two.is_none() {
                return Err("Agents unavailable".into());
            }
            let body = format!(
                "**{}**\n{}\n\n**{}**\n{}",
                card::label(&lead),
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
            Some(Command::Steer(text))=>{let _=tx.send(Event::SteerFailed(text));}
            Some(Command::Images(..))=>{let _=tx.send(Event::Progress("Resend images after the swarm finishes.".into()));}
            }
            }
        }
    }))
}
