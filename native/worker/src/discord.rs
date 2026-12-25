use crate::store::Store;
use anyhow::{Result, ensure};
use reqwest::{Client, Method};
use serde_json::{Value, json};
use std::time::Duration;

pub struct Discord {
    pub http: Client,
    pub token: String,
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
pub fn chunks(input: &str) -> Vec<&str> {
    let mut rest = input;
    let mut parts = vec![];
    while !rest.is_empty() {
        let mut length = 0;
        let mut end = 0;
        let mut newline = 0;
        for (i, c) in rest.char_indices() {
            length += c.len_utf16();
            if length > 1950 {
                break;
            }
            end = i + c.len_utf8();
            if c == '\n' {
                newline = end;
            }
        }
        if end < rest.len() && newline > end / 2 {
            end = newline;
        }
        parts.push(&rest[..end]);
        rest = &rest[end..];
    }
    parts
}
impl Discord {
    pub async fn api(&self, method: Method, path: &str, data: Value) -> Result<Value> {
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
    pub async fn check(&self, s: &Store, tid: &str) -> Result<()> {
        let channel = self
            .api(Method::GET, &format!("channels/{}", s.parent), Value::Null)
            .await?;
        ensure!(
            private(&channel, &s.guild, &s.parent),
            "private parent required"
        );
        if tid != s.parent {
            let t = self
                .api(Method::GET, &format!("channels/{tid}"), Value::Null)
                .await?;
            ensure!(
                t["id"] == tid
                    && t["guild_id"] == s.guild
                    && t["parent_id"] == s.parent
                    && matches!(t["type"].as_u64(), Some(10..=12))
            );
        }
        Ok(())
    }
    pub async fn send(&self, s: &Store, tid: &str, text: &str, ping: bool) -> Result<()> {
        self.check(s, tid).await?;
        let body = if ping {
            format!(
                "<@{}> **{}**\n{text}",
                s.owner,
                match s.agent(tid)?.as_str() {
                    "koji" => "Koji",
                    "claude" => "Claude",
                    _ => "Codex",
                }
            )
        } else {
            text.to_string()
        };
        for (i, part) in chunks(&body).into_iter().enumerate() {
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
    #[test]
    fn private_scope() {
        let mut channel = json!({"guild_id":"1","id":"2","type":0,"permission_overwrites":[{"id":"1","type":0,"deny":"1024"}]});
        assert!(private(&channel, "1", "2"));
        assert!(!private(&channel, "1", "3"));
        channel["permission_overwrites"][0]["deny"] = json!("0");
        assert!(!private(&channel, "1", "2"));
    }
    #[test]
    fn unicode() {
        let text = "🌕a\n".repeat(2400);
        let parts = chunks(&text);
        assert!(parts.iter().all(|p| p.encode_utf16().count() <= 1950));
        assert_eq!(parts.concat(), text);
    }
}
