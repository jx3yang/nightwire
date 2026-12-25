//! Render complex answers on demand, keeping regular turns in the Rust worker.
use super::*;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn rich(text: &str) -> bool {
    text.encode_utf16().count() > 1900
        || [
            "|",
            "\\[",
            "\\(",
            "$",
            "](",
            ":codex-file-citation",
            "📄",
            "📁",
            "```",
            "~~~",
            "flowchart ",
        ]
        .iter()
        .any(|s| text.contains(s))
}

async fn deliver(app: &App, tid: &str, mut input: Value) -> Result<String> {
    app.api.check(&app.store, tid).await?;
    input["tid"] = json!(tid);
    input["profile"] = json!(app.store.file.parent().context("profile")?);
    let release = koji::release()?;
    let mut cmd = tokio::process::Command::new(release.join(".venv/Scripts/python.exe"));
    koji::clean(cmd.as_std_mut())?;
    let mut child = cmd.current_dir(release)
        .args(["-I", "-B", "-X", "utf8", "-c",
           "import os,sys;sys.path.insert(0,os.getcwd());from nightwire.native_output import asyncio, main;asyncio.run(main())"])
        .creation_flags(0x08000000)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
        .kill_on_drop(true).spawn()?;
    child
        .stdin
        .take()
        .context("renderer input")?
        .write_all(&serde_json::to_vec(&input)?)
        .await?;
    let mut lines = BufReader::new(child.stdout.take().context("renderer output")?).lines();
    let mut posted = false;
    while let Some(line) = lines.next_line().await? {
        if line == "posted" {
            posted = true;
        }
        if line == "ok" || line.starts_with("ok ") {
            // Only a loopback HTML preview can outlive the delivery.
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
            return Ok(line.trim_start_matches("ok").trim().to_owned());
        }
    }
    ensure!(!posted, "Partial answer delivery");
    anyhow::bail!("Renderer unavailable")
}

pub async fn send(app: &App, tid: &str, text: &str, ping: bool) -> Result<()> {
    let generated = || -> Result<bool> {
        let session: Option<String> = app.store.db()?.query_row(
            "SELECT session FROM threads WHERE id=? AND owner=? AND agent='codex'",
            rusqlite::params![tid, app.store.owner],
            |r| r.get(0),
        )?;
        let home = PathBuf::from(env::var_os("USERPROFILE").context("home")?);
        Ok(session.is_some_and(|id| {
            id.len() == 36
                && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
                && home.join(".codex/generated_images").join(id).is_dir()
        }))
    };
    if rich(text) || generated().unwrap_or(false) {
        match deliver(app, tid, json!({"text":text,"ping":ping})).await {
            Ok(_) => return Ok(()),
            Err(error) if error.to_string() == "Partial answer delivery" => {
                return app
                    .api
                    .send(
                        &app.store,
                        tid,
                        "Delivery interrupted. Use /resend to repeat the full answer.",
                        false,
                    )
                    .await;
            }
            Err(_) => crate::log_event("Rich delivery unavailable. Sending text."),
        }
    }
    app.api.send(&app.store, tid, text, ping).await
}

pub async fn component(app: &App, v: &Value, tid: &str) -> Result<()> {
    ensure!(owner(v, &app.store) && field(v, "channel_id")? == tid);
    let key = field(&v["data"], "custom_id")?;
    ensure!(key.starts_with("nwfile:"));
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
    let result = deliver(app, tid, json!({"key":key}))
        .await
        .unwrap_or_else(|_| "File changed or unavailable. Use /resend for fresh buttons.".into());
    app.respond(v, result).await
}

pub async fn replay(app: &App, tid: &str) -> Result<()> {
    deliver(app, tid, json!({"replay":true,"ping":false})).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rich_routing() {
        assert!(!rich("Done."));
        for sample in [
            "|a|b|",
            "\\[a\\]",
            "```mermaid",
            "[open](test.html)",
            ":codex-file-citation",
        ] {
            assert!(rich(sample));
        }
        assert!(rich(&"😀".repeat(960)));
    }
}
