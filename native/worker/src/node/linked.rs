//! Opt-in view of the owner's Discord threads. No gateway, dispatch or cursor updates.
use super::*;

pub(super) struct Linked {
    store: Store,
    api: Discord,
    bot: String,
    names: tokio::sync::Mutex<(Instant, HashMap<String, String>)>,
}

impl Linked {
    pub(super) async fn open() -> Result<Self> {
        let path = config::root()?.with_file_name("config.toml");
        let store = Store::load(&path)?;
        let api = connect(&path, &store).await?;
        let me = api.api(Method::GET, "users/@me", Value::Null).await?;
        Ok(Self {
            store,
            api,
            bot: field(&me, "id")?.to_owned(),
            names: tokio::sync::Mutex::new((Instant::now(), HashMap::new())),
        })
    }
    fn rows(&self, names: &HashMap<String, String>) -> Result<Vec<Value>> {
        let db = Connection::open_with_flags(
            &self.store.file,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        machine::rows(
            &self.store,
            &db,
            |id| names.get(id).cloned().or_else(|| self.api.cached_name(id)),
            |_, state| state,
        )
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
            }
            names.0 = Instant::now() + Duration::from_secs(60);
        }
        let mut rows = self.rows(&names.1)?;
        for row in &mut rows {
            row["id"] = format!("linked:{}", field(row, "id")?).into();
        }
        Ok(rows)
    }
    pub(super) async fn read(&self, id: &str) -> Result<Value> {
        ensure!(
            id != self.store.parent && !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())
        );
        let row = self
            .rows(&HashMap::new())?
            .into_iter()
            .find(|r| r["id"] == id)
            .context("Thread unavailable")?;
        self.api.check(&self.store, id).await?;
        let route = format!("channels/{id}/messages?limit=100");
        let rows = self.api.api(Method::GET, &route, Value::Null).await?;
        let messages = messages(
            rows.as_array().context("history")?,
            &self.store.owner,
            &self.bot,
            field(&row, "agent")?,
        );
        Ok(json!({"messages":messages,"state":row["state"]}))
    }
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
        let role = if author == owner {
            "You"
        } else if author == bot {
            body = body.strip_prefix(&mention).unwrap_or(body);
            if let Some((head, rest)) = body.split_once('\n')
                && (output::answer_header(head)
                    || head == format!("**{} · Update**", card::label(agent)))
            {
                body = rest;
            } else if body.starts_with('↪')
                || body.starts_with("**") && body.contains(" · ")
                || row["components"].as_array().is_some_and(|c| !c.is_empty())
            {
                continue;
            }
            card::label(agent)
        } else {
            continue;
        };
        let mut text = body.to_owned();
        if let Some(files) = row["attachments"].as_array() {
            for file in files {
                if let Some(name) = file["filename"].as_str() {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(&format!("📎 {name}"));
                }
            }
        }
        if !text.is_empty() {
            out.push(json!({"role":role,"text":text}));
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
        json!({"role":"You","text":"Question\n📎 photo.jpg"})
    );
    assert_eq!(turns[1]["text"], "Progress");
    assert_eq!(turns[2]["text"], "Answer");
}
