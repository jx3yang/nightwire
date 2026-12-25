use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::io::Write;
use std::process::Stdio;

pub async fn helper(s: &Store, tid: &str, cmd: &str, opts: Value) -> Result<String> {
    let data = json!({"config":s.file.with_file_name("config.toml"),"tid":tid,"command":cmd,"options":opts});
    tokio::task::spawn_blocking(move || {
        let dir = koji::release()?;
        let mut c = std::process::Command::new(dir.join(".venv/Scripts/python.exe"));
        koji::clean(&mut c)?;
        c.current_dir(dir)
            .args(["-B", "-X", "utf8", "-m", "nightwire.native_admin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let job = nightwire_jobs::Job::new()?;
        let mut p = job.spawn(&mut c)?;
        p.stdin
            .take()
            .context("stdin")?
            .write_all(&serde_json::to_vec(&data)?)?;
        let out = p.wait_with_output()?;
        ensure!(out.status.success());
        Ok(serde_json::from_slice(&out.stdout)?)
    })
    .await?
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
pub async fn stop(app: &App, tid: &str) -> Result<bool> {
    app.store.agent(tid)?;
    app.store
        .db()?
        .execute("DELETE FROM native_queue WHERE tid=?", [tid])?;
    app.store
        .db()?
        .execute("DELETE FROM backlog WHERE tid=?", [tid])?;
    let sent = app
        .live
        .lock()
        .unwrap()
        .get(tid)
        .is_some_and(|tx| tx.send(Command::Stop).is_ok());
    while app.live.lock().unwrap().contains_key(tid) {
        tokio::time::sleep(Duration::from_millis(75)).await;
    }
    Ok(sent)
}
pub async fn close(app: &App, tid: &str) -> Result<String> {
    stop(app, tid).await?;
    let result = helper(&app.store, tid, "close", json!({})).await?;
    app.store
        .db()?
        .execute("DELETE FROM native_answers WHERE tid=?", [tid])?;
    Ok(result)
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
                let source = PathBuf::from(env::var_os("NIGHTWIRE_SOURCE").context("checkout")?);
                ensure!(source.canonicalize()?.starts_with(req.cwd.canonicalize()?));
                prompt = format!(
                    "Work in the Nightwire checkout at {}.\n\n{prompt}",
                    source.display()
                );
            }
            app.submit_inner(tid.into(), prompt, None, false, cmd == "ship")?;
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
            ensure!(!app.live.lock().unwrap().contains_key(tid) || opts["mode"].is_null());
            helper(s, tid, cmd, opts).await
        }
        _ => helper(s, tid, cmd, opts).await,
    }
}
