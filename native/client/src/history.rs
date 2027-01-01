use super::*;
use std::collections::HashSet;

pub struct Message {
    pub key: String,
    pub role: String,
    pub text: String,
    pub stamp: String,
    pub height: Option<f32>,
}
impl Message {
    pub fn outgoing(text: String, key: &str, stamp: &str) -> Self {
        Self {
            key: format!("sending:{key}"),
            role: "You".into(),
            text,
            stamp: stamp.into(),
            height: None,
        }
    }
    fn parse(row: &Value, index: usize) -> Option<Self> {
        let text = field(row, "text");
        if text.is_empty() {
            return None;
        }
        let key = row["mid"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("item-{index}"));
        Some(Self {
            key,
            role: field(row, "role").into(),
            text: text.into(),
            stamp: local_time::stamp(row),
            height: None,
        })
    }
}

#[derive(Default)]
pub struct History {
    pub messages: Vec<Message>,
    // A live Discord copy is transient. It has no provider page cursor and
    // disappears on the same refresh that supplies the actual Claude row.
    pub previews: Vec<Message>,
    pub preview_job: Option<u64>,
    pending_inputs: Vec<i64>,
    pub before: Option<String>,
    pub loaded: bool,
    pub owned: bool,
    pub state: String,
    pub source: String,
    pub prepended: usize,
    pub error: bool,
    pub jump: bool,
    pub reading_back: bool,
    pub deferred_tail: bool,
}
impl History {
    pub fn track_inputs(&mut self, page: &Value) -> bool {
        let pending: Vec<_> = page["pending_inputs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item.as_str())
            .filter(|t| {
                !page["messages"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|m| m["role"] == "You" && m["timestamp"] == **t)
            })
            .filter_map(local_time::unix_seconds)
            .collect();
        if self.pending_inputs == pending {
            return false;
        }
        self.preview_job = None;
        if !pending.starts_with(&self.pending_inputs) {
            self.previews.clear();
        }
        self.pending_inputs = pending;
        !self.pending_inputs.is_empty()
    }

    pub fn preview_inputs(&mut self, discord: &Value) {
        // A clock match is only a reason to show an owner-authored Discord
        // post. Never mark it as accepted or write it to the provider.
        let Some(rows) = discord["messages"]
            .as_array()
            .filter(|_| discord["source"] == "discord")
        else {
            return;
        };
        let mut end = rows.len();
        let mut previews = vec![];
        for queued in self.pending_inputs.iter().rev() {
            let found = rows[..end].iter().enumerate().rev().find(|(_, row)| {
                row["from_owner"] == true
                    && row["role"] == "You"
                    && local_time::unix_seconds(field(row, "timestamp"))
                        .is_some_and(|sent| (-1..=15).contains(&(queued - sent)))
            });
            if let Some((i, row)) = found
                && let Some(mut msg) = Message::parse(row, i)
            {
                msg.key.insert_str(0, "discord:");
                msg.stamp = format!(
                    "Discord · {}",
                    msg.stamp.rsplit(' ').next().unwrap_or_default()
                );
                previews.push(msg);
                end = i;
            }
        }
        previews.reverse();
        self.previews = previews;
    }
    pub fn acknowledge(&mut self, text: &str, key: &str) {
        self.messages
            .push(Message::outgoing(text.into(), key, "Sent"));
        self.jump = true;
        self.state = "Running".into();
        self.owned = true;
    }
    pub fn update(&mut self, v: &Value, agent: &str, older: bool) {
        self.error = false;
        let mut page = if let Some(rows) = v["messages"].as_array() {
            rows.iter()
                .enumerate()
                .filter_map(|(i, m)| Message::parse(m, i))
                .collect::<Vec<_>>()
        } else {
            // Compatible with service hosts that only return the latest answer.
            [("You", "prompt"), (agent, "answer")]
                .into_iter()
                .enumerate()
                .filter_map(|(i, (role, key))| {
                    Message::parse(&json!({"role":role,"text":v[key]}), i)
                })
                .collect()
        };
        let cursor = v["before"].as_str().map(str::to_owned);
        if older {
            if cursor == self.before {
                self.before = None;
            } else {
                self.before = cursor;
            }
            let known: HashSet<_> = self.messages.iter().map(|m| m.key.as_str()).collect();
            page.retain(|m| !known.contains(m.key.as_str()));
            self.prepended = page.len();
            page.append(&mut self.messages);
            self.messages = page;
            return;
        }
        self.owned = v["owned"].as_bool().unwrap_or(false);
        self.state = field(v, "state").into();
        // Codex can alternate between an indexed page and JSONL while it
        // catches up, and a long turn can replace the entire newest page.
        // Never splice unrelated IDs or invalidate a reader's older cursor.
        let start = page
            .first()
            .and_then(|first| self.messages.iter().position(|m| m.key == first.key));
        if self.reading_back && !self.jump && !self.messages.is_empty() && start.is_none() {
            self.deferred_tail = true;
            return;
        }
        self.deferred_tail = false;
        self.source = field(v, "source").into();
        // A transcript can lag the acknowledgement while the CLI starts up.
        // Keep the local echo until this specific prompt reaches the provider.
        let echo = if self
            .messages
            .last()
            .is_some_and(|m| m.key.starts_with("sending:"))
        {
            self.messages.pop()
        } else {
            None
        };
        // Refresh just the overlapping tail. Older pages and measured heights survive polls.
        let cut = start.unwrap_or(0);
        if cut == 0 {
            self.before = cursor;
        }
        for (new, old) in page.iter_mut().zip(&self.messages[cut..]) {
            if new.key == old.key && new.role == old.role && new.text == old.text {
                new.height = old.height;
            }
        }
        let old_last = self.messages.last().map(|m| m.key.as_str());
        let first_new = old_last
            .and_then(|key| page.iter().rposition(|m| m.key == key))
            .map_or(0, |n| n + 1);
        let pending = echo.filter(|m| {
            self.owned
                && !page[first_new..]
                    .iter()
                    .any(|row| row.role == "You" && row.text.trim() == m.text.trim())
        });
        self.messages.truncate(cut);
        self.messages.extend(page);
        self.messages.extend(pending);
        self.jump |= !self.loaded;
        self.loaded = true;
    }
    pub fn invalidate(&mut self) {
        for m in self.messages.iter_mut().chain(&mut self.previews) {
            m.height = None;
        }
    }
}

#[test]
fn polls_do_not_discard_older_pages_or_duplicate_overlaps() {
    let page = |keys: &[usize], cursor: Option<&str>| json!({"messages":keys.iter().map(|id|json!({"mid":id.to_string(),"role":"You","text":id.to_string()})).collect::<Vec<_>>(),"before":cursor});
    let mut history = History::default();
    history.update(&page(&[4, 5], Some("4")), "Codex", false);
    history.jump = false;
    history.update(&page(&[2, 3, 4], Some("2")), "Codex", true);
    history.update(&page(&[5, 6], Some("5")), "Codex", false);
    assert_eq!(
        history
            .messages
            .iter()
            .map(|m| m.key.as_str())
            .collect::<Vec<_>>(),
        ["2", "3", "4", "5", "6"]
    );
    assert_eq!(history.before.as_deref(), Some("2"));
    assert!(!history.jump);
    history.update(&page(&[1], None), "Codex", true);
    history.update(&page(&[5, 6], Some("5")), "Codex", false);
    assert!(history.before.is_none());
    assert_eq!(history.messages.len(), 6);
}
