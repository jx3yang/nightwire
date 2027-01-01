//! Rust-only rich Discord delivery. No secondary gateway or desktop daemon.
mod files;
mod format;
pub(crate) use format::png as render_png;
mod preview;
mod proxy;
mod relay;

// A client supplies a clicked destination. Re-resolve against a saved agent
// response so the API cannot turn arbitrary paths into download capabilities.
pub(crate) async fn remote_link(
    page: &Value,
    fallback: &std::path::Path,
    dest: &str,
) -> Result<Option<String>> {
    use nightwire_mesh::documents::{html, route};
    let root = page["cwd"]
        .as_str()
        .map(std::path::Path::new)
        .unwrap_or(fallback);
    let mut paths = Vec::new();
    for row in page["messages"].as_array().into_iter().flatten() {
        if !matches!(
            row["role"].as_str(),
            Some("Codex" | "Claude" | "Claude Code" | "Koji" | "Assistant" | "assistant")
        ) {
            continue;
        }
        let Some(text) = row["text"].as_str() else {
            continue;
        };
        if dest.starts_with("http://") {
            let url = reqwest::Url::parse(dest)?;
            if proxy::targets(text).contains(&url) {
                let (ip, peers) = phone::clients().await?;
                return Ok(Some(proxy::remote(ip, peers, &url, None).await?));
            }
        } else {
            files::links(root, text, &mut paths);
        }
    }
    let Some(path) = files::resolve(root, dest) else {
        return Ok(None);
    };
    let anchor = if html(&path) {
        route(dest)
    } else {
        String::new()
    };
    if !paths.iter().any(|(p, a)| p == &path && *a == anchor) {
        return Ok(None);
    }
    ensure!(files::allowed(root, &path, false) && files::regular(&path, false));
    let (ip, peers) = phone::clients().await?;
    if html(&path) {
        let ports = proxy::pages(&path).await;
        if let [port] = ports.as_slice() {
            let url = reqwest::Url::parse(&format!("http://localhost:{port}/{anchor}"))?;
            return Ok(Some(proxy::remote(ip, peers, &url, Some(&path)).await?));
        }
    }
    Ok(Some(format!(
        "{}{anchor}",
        preview::remote(&path, ip, peers).await?
    )))
}
use super::*;
pub use preview::mobile_dashboard;
use rusqlite::params;

async fn upload(app: &App, tid: &str, name: &str, bytes: Vec<u8>) -> Result<()> {
    use reqwest::multipart::{Form, Part};
    app.api.check(&app.store, tid).await?;
    delivery::timed(delivery::Stage::Upload, async {
        let payload = json!({"flags":4096,"allowed_mentions":{"parse":[]}});
        #[cfg(test)]
        if let Some(mock) = &app.api.mock {
            let delay = mock.upload_delay_ms.load(Ordering::Relaxed);
            if delay > 0 { tokio::time::sleep(Duration::from_millis(delay as u64)).await; }
            mock.reply(&Method::POST,"mock-upload",&json!({"name":name,"bytes":bytes.len(),"png":bytes.starts_with(b"\x89PNG"),"payload":payload}))?;
            return Ok(());
        }
        let form = Form::new()
            .text("payload_json", payload.to_string())
            .part("files[0]", Part::bytes(bytes).file_name(name.to_string()));
        let response = app
            .api
            .http
            .post(format!(
                "https://discord.com/api/v10/channels/{tid}/messages"
            ))
            .header("Authorization", format!("Bot {}", app.api.token))
            .multipart(form)
            .send()
            .await?;
        ensure!(response.status().is_success(), "Upload failed");
        Ok(())
    }).await
}

fn context(app: &App, tid: &str) -> Result<(PathBuf, u64, Vec<PathBuf>)> {
    let (cwd,sid,since):(String,Option<String>,u64)=app.store.db()?.query_row(
 "SELECT t.cwd,CASE WHEN t.agent='codex' THEN t.session END,coalesce(a.updated,unixepoch()) FROM threads t LEFT JOIN activity a ON t.id=a.tid WHERE t.id=? AND t.owner=?",params![tid,app.store.owner],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    let mut generated = vec![];
    let mut since = since;
    let mut until = epoch() as u64;
    if let Some(id) = sid.filter(|s| history::valid(s))
        && let Ok(home) = history::home()
    {
        // Restrict replay to the original answer, even after later terminal turns.
        let db = app.store.db()?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS native_windows(tid TEXT PRIMARY KEY,sid TEXT,start INTEGER,finish INTEGER)")?;
        if app.live.lock().unwrap().contains_key(tid) {
            db.execute(
                "INSERT OR REPLACE INTO native_windows VALUES(?,?,?,?)",
                params![tid, id, since, until],
            )?;
        } else if let Ok(window) = db.query_row(
            "SELECT start,finish FROM native_windows WHERE tid=? AND sid=?",
            params![tid, id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        ) {
            (since, until) = window;
        } else {
            return Ok((cwd.into(), since, generated));
        }
        let dir = home.join("generated_images").join(id);
        if files::regular(&dir, true)
            && let Ok(entries) = fs::read_dir(dir)
        {
            for item in entries.flatten() {
                let p = item.path();
                if uploads::image(&p)
                    && files::regular(&p, false)
                    && (since..=until).contains(
                        &item
                            .metadata()?
                            .modified()?
                            .duration_since(std::time::UNIX_EPOCH)?
                            .as_secs(),
                    )
                {
                    generated.push(p);
                }
            }
        }
    }
    Ok((cwd.into(), since, generated))
}

fn prose(text: &str, root: &std::path::Path, paths: &mut Vec<(PathBuf, String)>) -> String {
    let mut out = String::new();
    let mut normal = String::new();
    let mut fence = None;
    let flush = |normal: &mut String, out: &mut String, paths: &mut Vec<(PathBuf, String)>| {
        if normal.is_empty() {
            return;
        }
        out.push_str(&format::tables(&files::links(root, normal, paths)));
        if normal.ends_with('\n') {
            out.push('\n');
        }
        normal.clear();
    };
    for line in text.split_inclusive('\n') {
        let start = line.trim_start();
        if let Some(old) = fence {
            out.push_str(line);
            if start.starts_with(old) {
                fence = None;
            }
        } else if let Some(marker) = ["```", "~~~"].into_iter().find(|m| start.starts_with(m)) {
            flush(&mut normal, &mut out, paths);
            fence = Some(marker);
            out.push_str(line);
        } else {
            normal.push_str(line);
        }
    }
    flush(&mut normal, &mut out, paths);
    out
}

pub fn commentary(agent: &str, text: &str) -> String {
    format!("**{} · Update**\n{}", card::label(agent), text)
}

pub async fn update(app: &App, tid: &str, root: &std::path::Path, text: &str) -> Result<()> {
    let mut paths = vec![];
    let body = prose(text, root, &mut paths);
    app.api.send(&app.store, tid, &body, false).await?;
    proxy::offer(app, tid, root, text).await?;
    // Updates offer controls only. Automatic uploads belong to the final answer.
    for (path, anchor) in paths {
        if files::offer(app, tid, root, &path, &anchor, None, false)
            .await
            .is_err()
        {
            log_event("Update file controls unavailable");
        }
    }
    Ok(())
}

pub async fn send(app: &App, tid: &str, text: &str, ping: bool) -> Result<()> {
    let mut heading = if card::strategy(&app.store, tid)? == "solo" {
        format!("**{}**\n", card::label(&app.store.agent(tid)?))
    } else {
        String::new()
    };
    let Ok((root, since, generated)) = context(app, tid) else {
        return app
            .api
            .send(&app.store, tid, &format!("{heading}{text}"), ping)
            .await;
    };
    let mut paths = vec![];
    let mut notify = ping;
    if text.encode_utf16().count() > 50000 {
        let preview = text.chars().take(750).collect::<String>();
        app.api
            .send(
                &app.store,
                tid,
                &format!("{heading}{preview}\n\n**Full response attached** · Markdown"),
                notify,
            )
            .await?;

        if upload(app, tid, "nightwire-answer.md", text.as_bytes().to_vec())
            .await
            .is_err()
        {
            app.api.send(&app.store, tid, text, false).await?;
        }
        let _ = delivery::format(|| prose(text, &root, &mut paths));
    } else {
        for fragment in delivery::format(|| format::sections(text)) {
            match fragment {
                format::Fragment::Text(body) => {
                    let body = delivery::format(|| prose(&body, &root, &mut paths));
                    if !body.trim().is_empty() {
                        app.api
                            .send(
                                &app.store,
                                tid,
                                &format!("{heading}{}", body.trim()),
                                notify,
                            )
                            .await?;
                        heading.clear();
                        notify = false;
                    }
                }
                format::Fragment::Image { source, diagram } => {
                    let label = if diagram { "diagram" } else { "equation" };
                    let input = source.clone();
                    let image = delivery::timed(delivery::Stage::Format, async {
                        Ok(
                            tokio::task::spawn_blocking(move || format::png(&input, diagram))
                                .await?,
                        )
                    })
                    .await;
                    if notify || !heading.is_empty() {
                        app.api
                            .send(
                                &app.store,
                                tid,
                                if heading.is_empty() {
                                    label
                                } else {
                                    heading.trim()
                                },
                                notify,
                            )
                            .await?;
                        heading.clear();
                        notify = false;
                    }
                    if let Ok(Ok(data)) = image
                        && upload(app, tid, &format!("{label}.png"), data)
                            .await
                            .is_ok()
                    {
                        continue;
                    }
                    let lang = if diagram { "mermaid" } else { "latex" };
                    app.api
                        .send(&app.store, tid, &format!("```{lang}\n{source}\n```"), false)
                        .await?;
                }
            }
        }
    }
    let mut failed = proxy::offer(app, tid, &root, text).await.is_err();
    for (path, anchor) in generated
        .iter()
        .map(|p| (p, ""))
        .chain(paths.iter().map(|(p, a)| (p, a.as_str())))
    {
        if files::offer(
            app,
            tid,
            &root,
            path,
            anchor,
            Some(since),
            generated.contains(path),
        )
        .await
        .is_err()
        {
            failed = true;
        }
    }
    if failed {
        app.api
            .send(
                &app.store,
                tid,
                "Some files could not be delivered. Check Attach Files and try /resend.",
                false,
            )
            .await?;
    }
    Ok(())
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
    let result = files::click(app, tid, key)
        .await
        .unwrap_or_else(|_| "File changed or unavailable. Use /resend for fresh buttons.".into());
    app.respond(v, result).await
}

// For migrated threads without a native_answers row, reconstruct prior messages
// only from this bot's own Discord history.
pub(crate) fn answer_header(head: &str) -> bool {
    ["codex", "koji", "claude"].iter().any(|agent| {
        let label = card::label(agent);
        head == format!("**{label}**")
            || head == format!("**{}**", label.split_once(' ').unwrap().1)
    })
}
#[test]
fn replay_ignores_updates_and_cards() {
    assert!(answer_header("**🔷 Codex**"));
    assert!(answer_header("**Claude**"));
    assert!(!answer_header("**🔷 Codex · Update**"));
    assert!(!answer_header("**Codex · account usage**"));
    assert!(!answer_header("**🟣 Koji** · 🟢 Complete"));
}
pub async fn replay(app: &App, tid: &str) -> Result<()> {
    app.api.check(&app.store, tid).await?;
    app.store.agent(tid)?;
    let me = app.api.api(Method::GET, "users/@me", Value::Null).await?;
    let mut before = String::new();
    let mut parts = vec![];
    loop {
        let data = app
            .api
            .api(
                Method::GET,
                &format!("channels/{tid}/messages?limit=100{before}"),
                Value::Null,
            )
            .await?;
        let rows = data.as_array().context("history")?;
        for row in rows {
            let text = field(row, "content")?;
            if row["author"]["id"] != me["id"] || !row["webhook_id"].is_null() || text.is_empty() {
                parts.clear();
                continue;
            }
            let prefix = format!("<@{}> ", app.store.owner);
            let body = text.strip_prefix(&prefix).unwrap_or(text);
            if let Some((head, answer)) = body.split_once('\n')
                && answer_header(head)
            {
                parts.push(answer.to_owned());
                parts.reverse();
                return send(app, tid, &parts.concat(), false).await;
            }
            if row["flags"].as_u64().unwrap_or(0) & 4096 != 0 {
                parts.clear();
            } else {
                parts.push(text.to_owned());
            }
        }
        if rows.len() < 100 {
            anyhow::bail!("No previous answer");
        }
        before = format!("&before={}", field(rows.last().unwrap(), "id")?);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserve_fenced_tables() {
        let text = "```md\nA|B\n--|--\n1|2\n```\n";
        assert_eq!(prose(text, std::path::Path::new("."), &mut vec![]), text);
    }
}
