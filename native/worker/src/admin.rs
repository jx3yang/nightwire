use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

mod credits;
mod help;
mod permissions;
mod private;
mod tools;
pub use private::private_read;

pub async fn helper(s: &Store, tid: &str, cmd: &str, opts: Value) -> Result<String> {
    match cmd {
        "help" | "topics" => Ok(help::render(
            opts["topic"].as_str().unwrap_or(""),
            cmd == "topics",
        )),
        "credits" => credits::line(s, &opts).await,
        "gpu" => Ok(tokio::task::spawn_blocking(tools::cuda).await?),
        "diff" => tools::diff(s, tid).await,
        "voice" => tools::voice(s, field(&opts, "file")?.into()).await,
        "avatar" => Ok(
            STANDARD.encode(match opts["style"].as_str().unwrap_or("nightwire") {
                "nightwire" => include_bytes!("admin/nightwire.png").as_slice(),
                "aurora" => include_bytes!("admin/aurora.png").as_slice(),
                "sunset" => include_bytes!("admin/sunset.png").as_slice(),
                _ => anyhow::bail!("Unknown avatar"),
            }),
        ),
        _ => anyhow::bail!("Unknown admin action"),
    }
}
pub fn options(v: &Value) -> Value {
    let mut opts = json!({});
    for o in v["data"]["options"].as_array().into_iter().flatten() {
        if let Some(k) = o["name"].as_str() {
            opts[k] = o["value"].clone();
        }
    }
    opts
}
pub fn request_stop(app: &App, tid: &str, card: Option<&str>) -> Result<bool> {
    let live = app.live.lock().unwrap();
    let cards = app.cards.lock().unwrap();
    if let Some(id) = card
        && (!cards.get(tid).is_some_and(|mid| mid == id)
            || !live.get(tid).is_some_and(|tx| !tx.is_closed()))
    {
        return Ok(false);
    }
    app.store.agent(tid)?;
    app.store
        .db()?
        .execute("DELETE FROM native_queue WHERE tid=?", [tid])?;
    app.store
        .db()?
        .execute("DELETE FROM backlog WHERE tid=?", [tid])?;
    let cancelled = crate::quota::cancel(&app.store, tid)?;
    Ok(live
        .get(tid)
        .is_some_and(|tx| tx.send(Command::Stop).is_ok())
        || app.runners.sessions.forward(tid, None, vec![])?
        || cancelled)
}
pub async fn stop(app: &App, tid: &str) -> Result<bool> {
    let sent = request_stop(app, tid, None)?;
    while app.live.lock().unwrap().contains_key(tid) || app.runners.sessions.inherited(tid) {
        tokio::time::sleep(Duration::from_millis(75)).await;
    }
    Ok(sent)
}
pub async fn close(app: &App, tid: &str) -> Result<String> {
    stop(app, tid).await?;

    let mut db = app.store.db()?;
    let tx = db.transaction()?;
    ensure!(
        tx.execute(
            "DELETE FROM threads WHERE id=? AND owner=?",
            rusqlite::params![tid, app.store.owner]
        )? == 1
    );
    tx.execute("DELETE FROM context_clears WHERE chat=?", [tid])?;
    for table in [
        "backlog",
        "transcript_cursor",
        "quota_resume",
        "schedules",
        "peers",
        "prefs",
        "activity",
        "events",
        "interactive_threads",
        "read_only_threads",
        "codex_modes",
        "windows_access",
        "codex_full_host",
        "thread_keepalive",
        "staged_files",
        "undelivered",
        "discord_cursor",
        "discord_receipts",
        "native_answers",
        "native_queue",
    ] {
        tx.execute(&format!("DELETE FROM {table} WHERE tid=?"), [tid])?;
    }
    tx.commit()?;
    Ok("Session ended. Local history preserved.".into())
}
pub async fn handle(app: &Arc<App>, v: &Value, tid: &str, cmd: &str) -> Result<String> {
    let opts = options(v);
    let s = &app.store;
    match cmd {
        "close" => {
            let message = close(app, tid).await?;
            app.api
                .api(
                    Method::PATCH,
                    &format!("channels/{tid}"),
                    json!({"archived":true}),
                )
                .await?;
            Ok(message)
        }
        "redirect" | "ship" => {
            let mut prompt = field(&opts, "prompt")?.trim().to_owned();
            ensure!(!prompt.is_empty());
            if cmd == "redirect" {
                stop(app, tid).await?;
            } else {
                let req = s.request(tid, prompt.clone())?.0;
                let source = if env::var_os("NIGHTWIRE_DESKTOP_CONTROL").is_some() {
                    node::primary::source()?
                } else {
                    PathBuf::from(env::var_os("NIGHTWIRE_SOURCE").context("checkout")?)
                };
                ensure!(source.canonicalize()?.starts_with(req.cwd.canonicalize()?));
                prompt = format!(
                    "Work in the Nightwire checkout at {}.\n\n{prompt}",
                    source.display()
                );
            }
            app.submit_inner(tid.into(), prompt, None, false, cmd == "ship", None)?;
            Ok("Submitted.".into())
        }
        "avatar" => {
            let encoded = if let Some(id) = opts["image"].as_str() {
                let item = &v["data"]["resolved"]["attachments"][id];
                let dir = uploads::download(&app.api.http, std::slice::from_ref(item)).await?;
                let path = fs::read_dir(dir.path())?.next().context("image")??.path();
                ensure!(uploads::image(&path));
                format!(
                    "data:image/{};base64,{}",
                    path.extension().unwrap().to_string_lossy(),
                    STANDARD.encode(tokio::fs::read(&path).await?)
                )
            } else {
                format!(
                    "data:image/png;base64,{}",
                    helper(s, tid, cmd, opts.clone()).await?
                )
            };
            if opts["apply"] != true {
                let raw = STANDARD.decode(encoded.split_once(',').context("image")?.1)?;
                let url = format!(
                    "https://discord.com/api/v10/webhooks/{}/{}/messages/@original",
                    field(v, "application_id")?,
                    field(v, "token")?
                );
                let form = reqwest::multipart::Form::new()
                    .text("content", "Preview only. Repeat with apply:True to update.")
                    .part(
                        "files[0]",
                        reqwest::multipart::Part::bytes(raw).file_name("avatar.png"),
                    );
                ensure!(
                    app.api
                        .http
                        .patch(url)
                        .multipart(form)
                        .send()
                        .await?
                        .status()
                        .is_success()
                );
                return Ok(String::new());
            }
            app.api
                .api(Method::PATCH, "users/@me", json!({"avatar":encoded}))
                .await?;
            Ok("Avatar updated.".into())
        }
        "permissions" => {
            ensure!(tid != s.parent || opts["scope"] == "codex-default");
            ensure!(!app.draining.load(Ordering::Acquire));
            permissions::configure(s, tid, &opts, &app.live.lock().unwrap())
        }
        _ => helper(s, tid, cmd, opts).await,
    }
}
