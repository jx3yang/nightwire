use crate::delivery::{self, Stage};
use crate::store::Store;
use anyhow::{Result, ensure};
use reqwest::{Client, Method};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub struct Discord {
    pub channels: Channels,
    #[cfg(test)]
    pub mock: Option<crate::tests::MockDiscord>,
    pub http: Client,
    pub token: String,
}

const CHECK_TTL: Duration = Duration::from_secs(15);
const MAX_CHANNELS: usize = 1024;

struct Verified {
    guild: String,
    parent: String,
    name: Option<String>,
    until: Instant,
}
type Entry = Arc<tokio::sync::Mutex<Option<Verified>>>;

/// Retain only successful REST checks. A per-ID mutex shares a refresh across
/// callers without serializing unrelated threads or blocking gateway events.
#[derive(Clone, Default)]
pub struct Channels(
    Arc<Mutex<BTreeMap<String, Entry>>>,
    Arc<std::sync::atomic::AtomicBool>,
);

impl Channels {
    pub fn clear(&self) {
        self.0.lock().unwrap().clear();
    }
    pub fn observe(&self, event: Option<&str>, data: &Value) {
        match event {
            Some("READY" | "RESUMED" | "GUILD_CREATE" | "GUILD_DELETE" | "THREAD_LIST_SYNC") => {
                self.clear()
            }
            Some("CHANNEL_UPDATE" | "CHANNEL_DELETE" | "THREAD_UPDATE" | "THREAD_DELETE") => {
                if let Some(id) = data["id"].as_str() {
                    self.0.lock().unwrap().remove(id);
                } else {
                    self.clear();
                }
            }
            _ => {}
        }
    }
    fn entry(&self, id: &str) -> Entry {
        let mut map = self.0.lock().unwrap();
        if let Some(entry) = map.get(id) {
            return entry.clone();
        }
        if map.len() >= MAX_CHANNELS {
            map.retain(|_, entry| {
                entry.try_lock().map_or(true, |item| {
                    item.as_ref().is_some_and(|v| v.until > Instant::now())
                })
            });
            if map.len() >= MAX_CHANNELS {
                map.pop_first();
            }
        }
        map.entry(id.to_owned()).or_default().clone()
    }
    async fn verify(
        &self,
        id: &str,
        guild: &str,
        parent: &str,
        load: impl Future<Output = Result<Value>>,
    ) -> Result<(Entry, Instant)> {
        let entry = self.entry(id);
        let mut slot = entry.lock().await;
        if let Some(v) = slot.as_ref()
            && v.guild == guild
            && v.parent == parent
            && v.until > Instant::now()
        {
            return Ok((entry.clone(), v.until));
        }
        *slot = None;
        let data = load.await?;
        if id == parent {
            ensure!(private(&data, guild, parent), "private parent required");
        } else {
            ensure!(
                data["id"] == id
                    && data["guild_id"] == guild
                    && data["parent_id"] == parent
                    && matches!(data["type"].as_u64(), Some(10..=12)),
                "thread outside configured channel"
            );
        }
        let until = Instant::now() + CHECK_TTL;
        *slot = Some(Verified {
            guild: guild.into(),
            parent: parent.into(),
            name: data["name"].as_str().map(str::to_owned),
            until,
        });
        Ok((entry.clone(), until))
    }
    // A gateway invalidation during either GET detaches the old entry. Never
    // use an old response to re-authorize the channel after a change.
    fn current(&self, id: &str, (entry, until): &(Entry, Instant)) -> bool {
        *until > Instant::now()
            && self
                .0
                .lock()
                .unwrap()
                .get(id)
                .is_some_and(|now| Arc::ptr_eq(now, entry))
    }
}
fn private(channel: &Value, guild: &str, parent: &str) -> bool {
    channel["type"] == 0
        && channel["id"] == parent
        && channel["guild_id"] == guild
        && channel["permission_overwrites"]
            .as_array()
            .is_some_and(|rows| {
                rows.iter().any(|r| {
                    r["id"] == guild
                        && r["type"] == 0
                        && r["deny"]
                            .as_str()
                            .and_then(|s| s.parse::<u64>().ok())
                            .is_some_and(|d| d & 1024 != 0)
                })
            })
}
pub fn chunks(input: &str) -> Vec<String> {
    use std::sync::LazyLock;
    static FENCE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?m)^ {0,3}```[a-zA-Z0-9_+.#-]{0,48}[ \t]*\r?$").unwrap()
    });
    static LINK: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^\[[^\]\n]+\]\([^\n)]*\)").unwrap());
    let mut parts = vec![];
    let mut rest = input;
    let mut fence = String::new();
    while !rest.is_empty() {
        let prefix = if fence.is_empty() {
            String::new()
        } else {
            format!("{fence}\n")
        };
        let budget = 1996 - prefix.encode_utf16().count();
        let mut units = 0;
        let (mut end, mut newline, mut space) = (0, 0, 0);
        for (i, c) in rest.char_indices() {
            units += c.len_utf16();
            if units > budget {
                break;
            }
            end = i + c.len_utf8();
            if units >= budget / 2 {
                if c == '\n' {
                    newline = end;
                }
                if c == ' ' {
                    space = end;
                }
            }
        }
        if end < rest.len() {
            if newline > 0 {
                end = newline;
            } else if fence.is_empty() {
                if space > 0 {
                    end = space;
                }
                if let Some(i) = rest[..end].rfind('[')
                    && i > 0
                    && let Some(link) = LINK.find(&rest[i..])
                    && i + link.end() > end
                    && link.as_str().encode_utf16().count() <= 1996
                {
                    end = i;
                }
            }
        }
        let body = &rest[..end];
        for m in FENCE.find_iter(body) {
            if m.start() != 0
                || input[..input.len() - rest.len()].ends_with('\n')
                || rest.len() == input.len()
            {
                if fence.is_empty() {
                    fence = m.as_str().trim().to_owned();
                } else {
                    fence.clear();
                }
            }
        }
        if !body.trim().is_empty() {
            parts.push(format!(
                "{prefix}{body}{}",
                if fence.is_empty() { "" } else { "\n```" }
            ));
        }
        rest = &rest[end..];
    }
    parts
}
impl Discord {
    pub fn paused(&self) -> bool {
        self.channels.1.load(std::sync::atomic::Ordering::Acquire)
    }
    pub fn pause(&self, value: bool) {
        if self
            .channels
            .1
            .swap(value, std::sync::atomic::Ordering::AcqRel)
            != value
        {
            self.channels.clear();
        }
    }
    // A display hint only. Authorization still goes through check().
    pub fn cached_name(&self, id: &str) -> Option<String> {
        let entry = self.channels.0.lock().unwrap().get(id)?.clone();
        entry.try_lock().ok()?.as_ref()?.name.clone()
    }

    pub async fn api(&self, method: Method, path: &str, data: Value) -> Result<Value> {
        ensure!(!self.paused(), "Discord client is off");
        if method == Method::POST && path.starts_with("channels/") && path.ends_with("/messages") {
            return delivery::timed(Stage::Post, self.request(method, path, data)).await;
        }
        self.request(method, path, data).await
    }
    async fn request(&self, method: Method, path: &str, data: Value) -> Result<Value> {
        #[cfg(test)]
        if let Some(mock) = &self.mock {
            if path.starts_with("interactions/") {
                let gate = mock.ack_gate.lock().unwrap().take();
                if let Some(wait) = gate {
                    wait.await.unwrap();
                }
            }
            if method == Method::GET {
                let delay = mock.get_delay_ms.load(std::sync::atomic::Ordering::Relaxed);
                if delay > 0 {
                    tokio::time::sleep(Duration::from_millis(delay as u64)).await;
                }
            }
            if method == Method::PATCH {
                let stall = mock.stalled_edit.lock().unwrap().take();
                if let Some((started, release)) = stall {
                    started.send(()).unwrap();
                    release.await.unwrap();
                }
            }
            return mock.reply(&method, path, &data);
        }
        for _ in 0..4 {
            let mut req = self.http.request(
                method.clone(),
                format!("https://discord.com/api/v10/{path}"),
            );
            if !path.starts_with("webhooks/") && !path.starts_with("interactions/") {
                req = req.header("Authorization", format!("Bot {}", self.token));
            }
            if !data.is_null() {
                req = req.json(&data);
            }
            let r = req.send().await?;
            if r.status().as_u16() == 429 {
                let retry = r.json::<Value>().await?["retry_after"]
                    .as_f64()
                    .unwrap_or(1.)
                    .clamp(0.1, 60.);
                tokio::time::sleep(Duration::from_secs_f64(retry)).await;
                continue;
            }
            if r.status().as_u16() == 403 {
                self.channels.clear();
            } else if r.status().as_u16() == 404
                && let Some(id) = path
                    .strip_prefix("channels/")
                    .and_then(|p| p.split('/').next())
            {
                self.channels.0.lock().unwrap().remove(id);
            }
            ensure!(r.status().is_success(), "Discord HTTP {}", r.status());
            let text = r.text().await?;
            return if text.is_empty() {
                Ok(Value::Null)
            } else {
                Ok(serde_json::from_str(&text)?)
            };
        }
        anyhow::bail!("Discord rate limit")
    }
    async fn verified(&self, s: &Store, id: &str) -> Result<(Entry, Instant)> {
        self.channels
            .verify(id, &s.guild, &s.parent, async {
                self.api(Method::GET, &format!("channels/{id}"), Value::Null)
                    .await
            })
            .await
    }
    pub async fn check(&self, s: &Store, tid: &str) -> Result<()> {
        ensure!(!self.paused(), "Discord client is off");
        delivery::timed(Stage::Check, self.check_channel(s, tid)).await
    }
    async fn check_channel(&self, s: &Store, tid: &str) -> Result<()> {
        for _ in 0..2 {
            let (parent, thread) = tokio::try_join!(self.verified(s, &s.parent), async {
                if tid == s.parent {
                    Ok(None)
                } else {
                    self.verified(s, tid).await.map(Some)
                }
            })?;
            if thread
                .as_ref()
                .is_none_or(|t| self.channels.current(tid, t))
                && self.channels.current(&s.parent, &parent)
            {
                return Ok(());
            }
        }
        anyhow::bail!("Discord channel changed during verification")
    }
    pub async fn send(&self, s: &Store, tid: &str, text: &str, ping: bool) -> Result<()> {
        let body = if ping {
            format!("<@{}> {text}", s.owner)
        } else {
            text.to_string()
        };
        for (i, part) in delivery::format(|| chunks(&body)).into_iter().enumerate() {
            self.check(s, tid).await?;
            let notify = ping && i == 0;
            let users = if notify { vec![&s.owner] } else { vec![] };
            self.api(Method::POST,&format!("channels/{tid}/messages"),json!({"content":part,"flags":if notify{4}else{4100},"allowed_mentions":{"parse":[],"users":users}})).await?;
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn concurrent_checks_share_one_fetch_and_expire_closed() -> Result<()> {
        let channels = Channels::default();
        let calls = std::cell::Cell::new(0);
        let load = || async {
            calls.set(calls.get() + 1);
            tokio::task::yield_now().await;
            Ok(json!({"id":"t","parent_id":"p","guild_id":"g","type":11}))
        };
        let check = || channels.verify("t", "g", "p", load());
        let (a, b) = tokio::try_join!(check(), check())?;
        assert!(Arc::ptr_eq(&a.0, &b.0));
        assert_eq!(calls.get(), 1);
        a.0.lock().await.as_mut().unwrap().until = Instant::now();
        assert!(
            channels
                .verify("t", "g", "p", async { anyhow::bail!("offline") })
                .await
                .is_err()
        );
        check().await?;
        assert_eq!(calls.get(), 2);
        assert!(channels.verify("t", "other", "p", load()).await.is_err());
        assert!(channels.verify("t", "g", "other", load()).await.is_err());
        Ok(())
    }
    #[tokio::test]
    async fn cache_invalidation_discards_inflight_grants() -> Result<()> {
        let channels = Channels::default();
        let parent = || json!({"guild_id":"g","id":"p","type":0,"permission_overwrites":[{"id":"g","type":0,"deny":"1024"}]});
        let old = channels
            .verify("p", "g", "p", async {
                channels.observe(Some("CHANNEL_UPDATE"), &json!({"id":"p"}));
                Ok(parent())
            })
            .await?;
        assert!(!channels.current("p", &old));
        let mut public = parent();
        public["permission_overwrites"] = json!([]);
        assert!(
            channels
                .verify("p", "g", "p", async { Ok(public) })
                .await
                .is_err()
        );
        let fresh = channels
            .verify("p", "g", "p", async { Ok(parent()) })
            .await?;
        channels.observe(Some("THREAD_DELETE"), &json!({"id":"other"}));
        assert!(channels.current("p", &fresh));
        channels.observe(Some("RESUMED"), &Value::Null);
        assert!(!channels.current("p", &fresh));
        Ok(())
    }
    #[test]
    fn private_scope() {
        let mut channel = json!({"guild_id":"1","id":"2","type":0,"permission_overwrites":[{"id":"1","type":0,"deny":"1024"}]});
        assert!(private(&channel, "1", "2"));
        assert!(!private(&channel, "1", "3"));
        channel["permission_overwrites"][0]["deny"] = json!("0");
        assert!(!private(&channel, "1", "2"));
    }
    #[test]
    fn markdown_across_messages() {
        let code = format!("```rust\n{}\n```", "🌕".repeat(3200));
        let parts = chunks(&code);
        assert!(parts.len() > 2);
        assert!(parts.iter().all(|p| p.starts_with("```rust\n")
            && p.ends_with("\n```")
            && p.encode_utf16().count() <= 2000));
        assert_eq!(parts.concat().matches('🌕').count(), 3200);
        let link = "[open this report](https://example.org/reports/test)";
        let long = format!("{} {link}", "x".repeat(1970));
        let parts = chunks(&long);
        assert_eq!(parts[1], link);
        assert_eq!(parts.concat(), long);
    }
    #[test]
    fn unicode() {
        let text = "🌕a\n".repeat(2400);
        let parts = chunks(&text);
        assert!(parts.iter().all(|p| p.encode_utf16().count() <= 2000));
        assert_eq!(parts.concat(), text);
    }
}
