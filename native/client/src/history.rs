use super::*;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Chat,
    Compaction,
    Clear,
    Tool {
        shell: bool,
        status: Outcome,
        duration: Option<u64>,
        exit: Option<i64>,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Failed,
    Done,
    Running,
    Pending,
    Recorded,
}
impl Kind {
    fn parse(row: &Value) -> Self {
        match field(row, "kind") {
            "tool" => Self::Tool {
                shell: row["shell"] == true,
                status: match field(row, "status") {
                    "done" => Outcome::Done,
                    "failed" => Outcome::Failed,
                    "running" => Outcome::Running,
                    "pending" => Outcome::Pending,
                    _ => Outcome::Recorded,
                },
                duration: row["duration_ms"].as_u64(),
                exit: row["exit"].as_i64(),
            },
            "compaction" => Self::Compaction,
            "clear" => Self::Clear,
            _ => Self::Chat,
        }
    }
    pub fn tool(self) -> bool {
        matches!(self, Self::Tool { .. })
    }
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct Suggestion {
    pub title: String,
    pub options: Vec<String>,
}

#[derive(Clone)]
pub struct DraftReplies {
    pub key: String,
    pub selected: std::collections::BTreeMap<usize, String>,
}
impl DraftReplies {
    pub fn text(&self) -> String {
        self.selected
            .values()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Message {
    #[serde(skip)]
    pub questions: Vec<Suggestion>,
    #[serde(default)]
    pub uploads: Vec<crate::pictures::Upload>,
    #[serde(skip)]
    pub pictures: Vec<crate::pictures::Source>,
    #[serde(skip)]
    pub kind: Kind,
    pub key: String,
    pub role: String,
    pub text: String,
    pub stamp: String,
    #[serde(skip)]
    pub height: Option<f32>,
}
impl Message {
    pub fn outgoing(text: String, key: &str, stamp: &str) -> Self {
        Self {
            questions: vec![],
            uploads: vec![],
            pictures: vec![],
            kind: Kind::Chat,
            key: format!("sending:{key}"),
            role: "You".into(),
            text,
            stamp: stamp.into(),
            height: None,
        }
    }
    fn parse(row: &Value, index: usize) -> Option<Self> {
        let (text, pictures) = crate::pictures::from_row(row);
        if text.is_empty() && pictures.is_empty() {
            return None;
        }
        let key = row["mid"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("item-{index}"));
        Some(Self {
            questions: if row["role"] == "Codex" && row["questions"].is_array() {
                serde_json::from_value(row["questions"].clone()).unwrap_or_default()
            } else {
                Vec::new()
            },
            uploads: vec![],
            pictures,
            key,
            kind: Kind::parse(row),
            role: field(row, "role").into(),
            text: text.into(),
            stamp: local_time::stamp(row),
            height: None,
        })
    }
}

// Never infer work from prose. A recorded tool is evidence of a past action,
// not necessarily what the provider is still doing.
fn latest_action(v: &Value, page: &[Message]) -> Option<String> {
    let note = &v["progress"];
    if let Some(age) = note["age"].as_u64()
        && let Some(text) = note["text"].as_str().filter(|s| !s.is_empty())
    {
        let action = text.trim_end_matches(['.', '…']);
        return Some(if age < 30 {
            action.into()
        } else {
            format!("Last update · {action}")
        });
    }
    let last = page.last()?;
    match last.kind {
        Kind::Compaction => Some("Context summarized".into()),
        Kind::Clear => None,
        Kind::Tool {
            status: Outcome::Running,
            ..
        } => Some(last.text.clone()),
        Kind::Tool {
            status: Outcome::Pending,
            ..
        } => Some(format!("Tool requested  ·  {}", last.text)),
        Kind::Tool {
            status: Outcome::Failed,
            ..
        } => Some(format!("Last tool failed  ·  {}", last.text)),
        Kind::Tool { .. } => Some(format!("Last tool  ·  {}", last.text)),
        Kind::Chat if last.role == "You" => Some("Waiting for the next update".into()),
        _ => None,
    }
}

#[derive(serde::Deserialize)]
pub struct Question {
    pub key: String,
    pub text: String,
    pub options: Vec<String>,
    #[serde(skip)]
    pub open: bool,
    #[serde(skip)]
    pub answer: String,
    #[serde(skip)]
    pub sending: bool,
    #[serde(skip)]
    pub uncertain: bool,
}

#[derive(Default)]
pub struct History {
    pub context: Value,
    pub autoresume: Value,
    pub workspace: Option<std::path::PathBuf>,
    pub messages: Vec<Message>,
    pub action: Option<String>,
    pub action_time: String,
    // A live Discord copy is transient. It has no provider page cursor and
    // disappears on the same refresh that supplies the actual Claude row.
    pub previews: Vec<Message>,
    pub preview_job: Option<u64>,
    pending_inputs: Vec<i64>,
    pub before: Option<String>,
    pub loaded: bool,
    pub unread_version: Option<i64>,
    pub owned: bool,
    pub steer: Option<String>,
    pub question: Option<Question>,
    pub followup: Option<&'static str>,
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
    pub fn acknowledge(
        &mut self,
        text: &str,
        key: &str,
        uploads: Vec<crate::pictures::Upload>,
        token: Option<&str>,
        steering: bool,
    ) {
        let mut msg = Message::outgoing(
            text.into(),
            key,
            if steering { "Steering…" } else { "Sent" },
        );
        msg.uploads = uploads;
        self.steer = token.map(str::to_owned);
        self.followup = steering.then_some("Follow-up sent to host   ·   Awaiting agent receipt");
        self.messages.push(msg);
        self.jump = true;
        self.state = "Running".into();
        self.action = None;
        self.action_time.clear();
        self.owned = true;
    }
    pub fn update(&mut self, v: &Value, agent: &str, older: bool) {
        self.error = false;
        if let Some(cwd) = v["cwd"].as_str() {
            self.workspace = Some(cwd.into());
        }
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
        self.context = v["context"].clone();
        self.autoresume = v["autoresume"].clone();
        self.owned = v["owned"].as_bool().unwrap_or(false);
        self.steer = v["steer"]
            .as_str()
            .filter(|_| self.owned)
            .map(str::to_owned);
        let key = v["question"]["key"]
            .as_str()
            .filter(|_| self.steer.is_some());
        if self.question.as_ref().map(|q| q.key.as_str()) != key {
            self.question = key.and_then(|_| serde_json::from_value(v["question"].clone()).ok());
        }
        let receipts = v["followups"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let priority = receipts
            .iter()
            .find(|r| matches!(field(r, "state"), "rejected" | "unconfirmed"))
            .or_else(|| receipts.first());
        self.followup = priority.and_then(|r| match field(r, "state") {
            "sending" => Some("Follow-up sent to host   ·   Awaiting agent receipt"),
            "accepted" if self.owned && agent.eq_ignore_ascii_case("claude") => {
                Some("Follow-up written to Claude   ·   Awaiting transcript")
            }
            "accepted" if self.owned => Some("Follow-up accepted   ·   Awaiting transcript"),
            "recorded" if self.owned => Some("Follow-up recorded in this turn"),
            "rejected" => Some("Follow-up not delivered   ·   Copy it from the chat to resend"),
            "unconfirmed" => Some("Follow-up delivery unconfirmed   ·   Check before resending"),
            _ => None,
        });
        self.state = field(v, "state").into();
        self.action = latest_action(v, &page);
        self.action_time = if let Some(age) = v["progress"]["age"].as_u64() {
            match age {
                0..=4 => "Just now".to_owned(),
                5..=59 => format!("{age}s ago"),
                _ => format!("{}m ago", age / 60),
            }
        } else {
            page.last()
                .and_then(|m| m.stamp.rsplit_once(' '))
                .map_or_else(String::new, |(_, stamp)| format!("Updated {stamp}"))
        };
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
        self.unread_version = v["unread_version"].as_i64();
        self.deferred_tail = false;
        self.source = field(v, "source").into();
        // A transcript can lag the acknowledgement while the CLI starts up.
        // Keep the local echo until this specific prompt reaches the provider.
        let tail = self
            .messages
            .iter()
            .rposition(|m| !m.key.starts_with("sending:"))
            .map_or(0, |i| i + 1);
        let mut echoes = self.messages.split_off(tail);
        for receipt in receipts.iter().rev() {
            if receipt["draft"].is_object()
                && let Some(draft) = Message::parse(&receipt["draft"], 0)
                && draft.key.starts_with("sending:")
                && !echoes.iter().any(|m| m.key == draft.key)
            {
                echoes.push(draft);
            }
        }
        // Refresh just the overlapping tail. Older pages and measured heights survive polls.
        let cut = start.unwrap_or(0);
        if cut == 0 {
            self.before = cursor;
        }
        for (new, old) in page.iter_mut().zip(&self.messages[cut..]) {
            if new.key == old.key
                && new.role == old.role
                && new.text == old.text
                && new.questions == old.questions
                && new.kind == old.kind
                && new.pictures == old.pictures
            {
                new.height = old.height;
            }
        }
        // Agent mail can move past a new prompt as the provider catches up.
        // Only previously seen user rows can delimit new user input.
        let prior: HashSet<_> = self.messages[cut..]
            .iter()
            .filter(|m| m.role == "You")
            .map(|m| (m.key.as_str(), m.text.trim()))
            .collect();
        let mut first_new = 0;
        echoes.retain_mut(|m| {
            let key = m.key.trim_start_matches("sending:");
            let receipt = receipts.iter().find(|r| r["key"] == key);
            if receipt.is_some_and(|r| matches!(field(r, "transcript"), "visible" | "earlier")) {
                return false;
            }
            if receipt.is_some_and(|r| r["state"] == "rejected") {
                m.stamp = "Not delivered".into();
                return true;
            }
            // Consume each observed user row once. Two identical follow-ups
            // can arrive before the reader sees the first provider entry.
            // A host with a Claude input ID can tell these apart even after
            // reopening a conversation with identical earlier prompts.
            if !receipt.is_some_and(|r| {
                r["transcript"] == "pending" || r["state"] == "sending" && r["draft"].is_object()
            }) && let Some(pos) = page[first_new..].iter().position(|row| {
                row.role == "You"
                    && !prior.contains(&(row.key.as_str(), row.text.trim()))
                    && (row.text.trim() == m.text.trim()
                        || (!m.uploads.is_empty()
                            && row.pictures.len() == m.uploads.len()
                            && row.text.starts_with(m.text.trim())))
            }) {
                first_new += pos + 1;
                return false;
            }
            if let Some(r) = receipt {
                m.stamp = match field(r, "state") {
                    "recorded" => "Recorded",
                    "accepted" if agent.eq_ignore_ascii_case("claude") => "Written to Claude",
                    "accepted" => "Accepted",
                    "unconfirmed" => "Delivery unconfirmed",
                    _ => "Steering…",
                }
                .into();
                return true;
            }
            self.owned
        });
        self.messages.truncate(cut);
        self.messages.extend(page);
        self.messages.extend(echoes);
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
