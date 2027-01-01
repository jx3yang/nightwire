//! History and membership for the owner’s linked sessions. No second gateway.
use super::*;

pub(super) struct Linked {
    pub(super) store: Store,
    pub(super) api: Discord,
    pub(super) bot: String,
    pub(super) names: tokio::sync::Mutex<(Instant, HashMap<String, String>)>,
}

impl Linked {
    pub(super) async fn open() -> Result<Self> {
        let path = config::root()?.with_file_name("config.toml");
        let store = Store::load(&path)?;
        store.init()?;
        let api = connect(&path, &store).await?;
        let me = api.api(Method::GET, "users/@me", Value::Null).await?;
        Ok(Self {
            store,
            api,
            bot: field(&me, "id")?.to_owned(),
            names: tokio::sync::Mutex::new((Instant::now(), HashMap::new())),
        })
    }
    pub(super) fn rows(&self, names: &HashMap<String, String>) -> Result<Vec<Value>> {
        let db = Connection::open_with_flags(
            &self.store.file,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let mut rows = machine::rows(
            &self.store,
            &db,
            |id| names.get(id).cloned().or_else(|| self.api.cached_name(id)),
            |_, state| state,
        )?;
        crate::koji::annotate(&db, &mut rows);
        Ok(rows)
    }
    pub(super) async fn list(&self) -> Result<Vec<Value>> {
        self.api.check(&self.store, &self.store.parent).await?;
        let mut names = self.names.lock().await;
        if Instant::now() >= names.0 {
            let route = format!("guilds/{}/threads/active", self.store.guild);
            if let Ok(data) = self.api.api(Method::GET, &route, Value::Null).await
                && let Some(threads) = data["threads"].as_array()
            {
                names.1 = threads
                    .iter()
                    .filter(|t| {
                        t["parent_id"] == self.store.parent && t["guild_id"] == self.store.guild
                    })
                    .filter_map(|t| Some((t["id"].as_str()?.into(), t["name"].as_str()?.into())))
                    .collect();
                self.store
                    .remember_names(names.1.iter().map(|(k, v)| (k.as_str(), v.as_str())))?;
            }
            names.0 = Instant::now() + Duration::from_secs(60);
        }
        let mut rows = self.rows(&names.1)?;
        for row in &mut rows {
            row["id"] = format!("linked:{}", field(row, "id")?).into();
        }
        drop(names);
        Ok(rows)
    }
    pub(super) async fn read(&self, id: &str, before: Option<&str>) -> Result<Value> {
        ensure!(
            id != self.store.parent && !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())
        );
        let row = self
            .rows(&HashMap::new())?
            .into_iter()
            .find(|r| r["id"] == id)
            .context("Thread unavailable")?;
        if self.api.paused() {
            return Ok(json!({"messages":[],"source":"local","state":row["state"]}));
        }
        self.api.check(&self.store, id).await?;
        let mut page = discord_page(
            &self.api,
            &self.store,
            &self.bot,
            id,
            field(&row, "agent")?,
            before,
        )
        .await?;
        page["state"] = row["state"].clone();
        Ok(page)
    }
}

pub(crate) async fn discord_page(
    api: &Discord,
    store: &Store,
    bot: &str,
    id: &str,
    agent: &str,
    before: Option<&str>,
) -> Result<Value> {
    let route = history_route(id, before)?;
    let rows = api.api(Method::GET, &route, Value::Null).await?;
    let page = rows.as_array().context("history")?;
    let messages = messages(page, &store.owner, bot, agent);
    let cursor = if page.len() == 100 {
        page.last().and_then(|r| r["id"].as_str())
    } else {
        None
    };
    Ok(json!({"messages":messages,"source":"discord","before":cursor}))
}
fn history_route(id: &str, before: Option<&str>) -> Result<String> {
    let mut route = format!("channels/{id}/messages?limit=100");
    if let Some(cursor) = before {
        let cursor = cursor.parse::<u64>()?;
        route.push_str(&format!("&before={cursor}"));
    }
    Ok(route)
}
#[test]
fn history_moves_back_from_the_oldest_raw_message() {
    assert_eq!(
        history_route("12", Some("52")).unwrap(),
        "channels/12/messages?limit=100&before=52"
    );
    assert!(history_route("12", Some("5&after=1")).is_err());
}
fn messages(rows: &[Value], owner: &str, bot: &str, agent: &str) -> Vec<Value> {
    let mention = format!("<@{owner}> ");
    let mut out = Vec::new();
    for row in rows.iter().rev() {
        if !row["webhook_id"].is_null() || !matches!(row["type"].as_u64(), Some(0 | 19)) {
            continue;
        }
        let author = &row["author"]["id"];
        let mut body = row["content"].as_str().unwrap_or("").trim();
        let external;
        let role = if author == owner {
            "You"
        } else if author == bot {
            body = body.strip_prefix(&mention).unwrap_or(body);
            if let Some(quote) = body.strip_prefix("**You / External session**\n") {
                external = quote
                    .lines()
                    .map(|s| s.strip_prefix("> ").unwrap_or(s))
                    .collect::<Vec<_>>()
                    .join("\n");
                body = &external;
                "You"
            } else {
                if let Some((head, rest)) = body.split_once('\n')
                    && (output::answer_header(head)
                        || head == format!("**{} · Update**", card::label(agent))
                        || head == format!("**{} / External session**", card::label(agent)))
                {
                    body = rest;
                } else if body.starts_with('↪')
                    || body.starts_with("**") && body.contains(" · ")
                    || row["components"].as_array().is_some_and(|c| !c.is_empty())
                {
                    continue;
                }
                card::label(agent).split_once(' ').unwrap().1
            }
        } else {
            continue;
        };
        let mut text = body.to_owned();
        let mut pictures = vec![];
        if let Some(files) = row["attachments"].as_array() {
            for file in files {
                if let Some(name) = file["filename"].as_str() {
                    if file["content_type"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("image/"))
                        && let Some(url) = file["url"].as_str().filter(|s| {
                            s.starts_with("https://cdn.discordapp.com/attachments/")
                                || s.starts_with("https://media.discordapp.net/attachments/")
                        })
                    {
                        pictures.push(json!({"discord":url}));
                    }
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(&format!("📎 {name}"));
                }
            }
        }
        if !text.is_empty() {
            let mut item = json!({"role":role,"text":text});
            if !pictures.is_empty() {
                item["pictures"] = pictures.into();
            }
            if author == owner {
                // A bot can also quote an external user turn as "You".
                item["from_owner"] = true.into();
            }
            for (key, dest) in [("id", "mid"), ("timestamp", "timestamp")] {
                if let Some(v) = row[key].as_str() {
                    item[dest] = v.into();
                }
            }
            out.push(item);
        }
    }
    out
}

#[test]
fn only_visible_owner_and_bot_messages_in_reading_order() {
    let rows = json!([
        {"type":0,"author":{"id":"b"},"content":"<@u> **🔷 Codex**\nAnswer"},
        {"type":0,"author":{"id":"b"},"content":"**🔷 Codex · Update**\nProgress"},
        {"type":0,"author":{"id":"b"},"content":"**🔷 Codex** · Complete\nstatus"},
        {"type":0,"author":{"id":"b"},"webhook_id":"w","content":"fake"},
        {"type":0,"author":{"id":"other"},"content":"hidden"},
        {"type":19,"author":{"id":"u"},"content":"Question","attachments":[{"filename":"photo.jpg","url":"private"}]}
    ]);
    let turns = messages(rows.as_array().unwrap(), "u", "b", "codex");
    assert_eq!(turns.len(), 3);
    assert_eq!(
        turns[0],
        json!({"role":"You","text":"Question\n📎 photo.jpg","from_owner":true})
    );
    assert_eq!(turns[1]["text"], "Progress");
    assert_eq!(turns[2]["text"], "Answer");
}
