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
    pub async fn api(&self, method: Method, path: &str, data: Value) -> Result<Value> {
        #[cfg(test)]
        if let Ok(response) =
            crate::tests::MOCK_DISCORD.try_with(|mock| mock.reply(&method, path, &data))
        {
            return Ok(response);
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
            format!("<@{}> {text}", s.owner)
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
