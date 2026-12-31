#![windows_subsystem = "windows"]
//! One Win32 message loop, one I/O thread, no embedded browser.
mod settings;
mod view;
use anyhow::{Result, ensure};
use nightwire_mesh::{config, request};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::mpsc};
use view::*;

type Target = (usize, String);
struct Job {
    target: Target,
    body: Value,
}
type Reply = (Job, Option<Value>);
#[derive(Default)]
struct Draft {
    text: String,
    retry: Option<String>,
}
struct Client {
    settings: settings::Settings,
    catalog: Value,
    ui: View,
    tx: mpsc::Sender<Job>,
    target: Target,
    sessions: Vec<Value>,
    drafts: HashMap<Target, Draft>,
    reading: bool,
    writing: bool,
    answer: String,
}
fn field<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}
fn chat(v: &Value, agent: &str) -> Conversation {
    let mut out = Conversation::default();
    if let Some(rows) = v["messages"].as_array() {
        for row in rows {
            out.push(field(row, "role"), field(row, "text"));
        }
        if out.text.is_empty() {
            out.push("Nightwire", "No recent messages in this thread.");
        }
    } else {
        out.push("You", field(v, "prompt"));
        out.push(
            match agent {
                "claude" => "Claude",
                "koji" => "Koji",
                _ => "Codex",
            },
            field(v, "answer"),
        );
    }
    out
}
fn controls(ui: &View, locked: bool) {
    for id in [
        MACHINE, SESSIONS, INPUT, SEND, REFRESH, STOP, AGENT, MODEL, EFFORT,
    ] {
        ui.enable(id, !locked);
    }
}
impl Client {
    fn send(&self, body: Value) {
        let _ = self.tx.send(Job {
            target: self.target.clone(),
            body,
        });
    }
    fn refresh(&mut self) {
        if !self.reading && !self.writing {
            self.reading = true;
            self.send(json!({"op":"list"}));
        }
    }
    fn select(&mut self, new: Target) {
        if new == self.target {
            return;
        }
        let text = self.ui.prompt();
        if text.is_empty() {
            self.drafts.remove(&self.target);
        } else {
            let draft = self.drafts.entry(self.target.clone()).or_default();
            if draft.text != text {
                draft.text = text;
                draft.retry = None;
            }
        }
        let linked = new.1.starts_with("linked:");
        self.ui
            .mode(new.1.starts_with("new:") || new.1.is_empty(), linked);
        self.target = new;
        self.ui
            .text(INPUT, self.drafts.get(&self.target).map_or("", |d| &d.text));
        self.ui.text(
            STATUS,
            if linked {
                "Discord   ·   Read-only   ·   Recent messages"
            } else {
                ""
            },
        );
        self.ui.text(CHAT, "");
        self.ui.text(TITLE, "Loading…");
        self.answer.clear();
    }
    fn render_settings(&self) {
        for id in [AGENT, MODEL, EFFORT] {
            self.ui.text(id, &self.settings.label(id));
            self.ui.enable(
                id,
                !self.target.1.is_empty() && self.settings.options(id).len() > 1,
            );
        }
    }
    fn sync_settings(&mut self) {
        if let Some(row) = self
            .sessions
            .iter()
            .find(|s| field(s, "id") == self.target.1)
        {
            self.settings.update(self.target.0, row, &self.catalog);
            self.render_settings();
        }
    }
    fn chosen(&mut self, id: usize, idx: usize) {
        if self.writing {
            return;
        }
        if id == MACHINE {
            if idx == self.target.0 {
                return;
            }
            self.ui.machine_selected(idx);
            self.select((idx, String::new()));
            self.sessions.clear();
            self.ui.options(SESSIONS, &[], 0);
            self.ui.text(HEALTH, "");
            self.refresh();
        } else if !self.target.1.starts_with("linked:") && idx < self.settings.options(id).len() {
            self.settings.choose(id, idx);
            self.render_settings();
            self.ui.text(STATUS, "Selections apply on the next turn.");
            self.ui.focus_input();
        }
    }
    fn click(&mut self, id: usize) {
        if self.writing {
            return;
        }
        match id {
            NEW_SESSION
                if self
                    .sessions
                    .first()
                    .is_some_and(|s| field(s, "id").starts_with("new:")) =>
            {
                self.ui.first_session();
                self.click(SESSIONS);
                self.ui.focus_input();
            }
            AGENT | MODEL | EFFORT => {
                let options = self.settings.options(id);
                self.ui.menu(id, &options, self.settings.selected(id));
            }
            MACHINE => self.ui.machine_menu(),
            SESSIONS => {
                if let Some(s) = self.sessions.get(self.ui.selected(SESSIONS)) {
                    self.select((self.target.0, field(s, "id").to_owned()));
                    self.sync_settings();
                    self.refresh();
                }
            }
            REFRESH => self.refresh(),
            SEND | STOP if !self.target.1.is_empty() && !self.target.1.starts_with("linked:") => {
                if self.ui.selected(MACHINE) != self.target.0
                    || self
                        .sessions
                        .get(self.ui.selected(SESSIONS))
                        .is_none_or(|v| field(v, "id") != self.target.1)
                {
                    return;
                }
                let Ok(stop_key) = config::random() else {
                    return;
                };
                let mut body = json!({"op":"stop","id":self.target.1,"request_id":&stop_key[..32]});
                if id == SEND {
                    let prompt = self.ui.prompt();
                    if prompt.trim().is_empty() {
                        return;
                    }
                    let draft = self.drafts.entry(self.target.clone()).or_default();
                    if draft.text != prompt || draft.retry.is_none() {
                        let Ok(key) = config::random() else {
                            self.ui.text(STATUS, "Could not create a request ID.");
                            return;
                        };
                        draft.retry = Some(key[..32].to_string());
                        draft.text = prompt;
                    }
                    body = json!({"op":"send","prompt":draft.text,"id":self.target.1,"request_id":draft.retry});
                }
                if id == SEND {
                    self.settings.apply(&mut body);
                }
                self.writing = true;
                controls(&self.ui, true);
                self.ui.text(STATUS, "Contacting machine…");
                self.send(body);
            }
            _ => {}
        }
    }
    fn reply(&mut self, (job, result): Reply) {
        let op = field(&job.body, "op");
        if op == "send" || op == "stop" {
            self.writing = false;
            controls(&self.ui, false);
            self.render_settings();
            self.ui.focus_input();
            let status = result.as_ref().map_or("", |v| field(v, "status"));
            let label = match status {
                "accepted" | "started" | "held" | "queued" | "duplicate" if op == "send" => {
                    self.ui.text(INPUT, "");
                    self.drafts.remove(&self.target);
                    if let Some(id) = result.as_ref().and_then(|v| v["id"].as_str()) {
                        self.select((self.target.0, id.into()));
                    }
                    match status {
                        "held" => "Saved. Review /queue on Discord.",
                        "queued" => "Queued for the next turn.",
                        "duplicate" => "Already received. Check session state.",
                        _ => "Accepted by machine.",
                    }
                }
                "busy" => "Session busy. Draft kept. Retry when idle.",
                "idle" => "Already idle.",
                "queue cleared" => "Queue cleared.",
                "duplicate" => "Already received. Check session state.",
                "missing session, start a new one" => "Missing session. Start a new one.",
                "stop requested" | "stopped" | "stopping" | "accepted" => "Stop requested.",
                _ => "Delivery unconfirmed. Check the session before retrying.",
            };
            if status == "busy" {
                self.drafts.remove(&self.target);
            }
            self.ui.text(STATUS, label);
            self.refresh();
            return;
        }
        self.reading = false;
        if self.writing {
            return;
        }
        if job.target != self.target {
            self.refresh();
            return;
        }
        let Some(v) = result else {
            self.ui
                .text(HEALTH, "Could not refresh. Check the machine and pairing.");
            self.ui.timer(12000);
            return;
        };
        if op == "list" {
            self.ui
                .text(HEALTH, &field(&v, "health").replace('\n', "    "));
            let mut rows = v["sessions"].as_array().cloned().unwrap_or_default();
            self.catalog = v["catalog"].clone();
            let mut starter = false;
            rows.retain_mut(|s| {
                if !field(s, "id").starts_with("new:") {
                    return true;
                }
                if starter {
                    return false;
                }
                starter = true;
                *s = json!({"id":"new:codex","name":"New session","agent":"codex","state":"New"});
                true
            });
            let idx = rows
                .iter()
                .position(|s| field(s, "id") == self.target.1)
                .unwrap_or(0);
            if self.sessions != rows || self.ui.selected(SESSIONS) != idx {
                let labels = rows
                    .iter()
                    .map(|s| {
                        if field(s, "id").starts_with("new:") {
                            "new   ·   New session".to_owned()
                        } else {
                            format!("{}   ·   {}", field(s, "agent"), field(s, "name"))
                        }
                    })
                    .collect::<Vec<_>>();
                self.ui.options(SESSIONS, &labels, idx);
            }
            self.sessions = rows;
            let Some(row) = self.sessions.get(idx) else {
                self.select((self.target.0, String::new()));
                self.ui.text(TITLE, "No sessions");
                return;
            };
            let id = field(row, "id").to_owned();
            let title = field(row, "name").to_owned();
            self.select((self.target.0, id));
            self.sync_settings();
            self.ui.text(TITLE, &title);
            if self.target.1.starts_with("new:") {
                self.ui.timer(12000);
            } else {
                self.reading = true;
                self.send(json!({"op":"read","id":self.target.1}));
            }
        } else {
            let state = field(&v, "state");
            let title = self
                .sessions
                .iter()
                .find(|s| field(s, "id") == self.target.1)
                .map_or("", |s| field(s, "name"));
            self.ui.text(TITLE, &format!("{title}   ·   {state}"));
            self.ui.timer(if self.target.1.starts_with("linked:") {
                12000
            } else if matches!(state, "Running" | "Queued" | "Working") {
                1500
            } else {
                12000
            });
            let agent = self
                .sessions
                .get(self.ui.selected(SESSIONS))
                .map_or("", |s| field(s, "agent"));
            let next = chat(&v, agent);
            if next.text != self.answer {
                self.ui.conversation(&next, self.answer.is_empty());
                self.answer = next.text;
            }
        }
    }
}

fn run() -> Result<()> {
    let machines = config::machines()?;
    ensure!(!machines.is_empty());
    let ui = View::new()?;
    ui.options(
        MACHINE,
        &machines.iter().map(|m| m.name.clone()).collect::<Vec<_>>(),
        0,
    );
    let handle = ui.handle();
    let (tx, rx) = mpsc::channel::<Job>();
    let (done, replies) = mpsc::channel::<Reply>();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    std::thread::Builder::new().spawn(move || {
        for job in rx {
            let Some(m) = machines.get(job.target.0) else {
                break;
            };
            let result = runtime
                .block_on(request(&m.url, &m.secret, job.body.clone()))
                .ok();
            if done.send((job, result)).is_err() {
                break;
            }
            wake(handle);
        }
    })?;
    let mut client = Client {
        settings: Default::default(),
        catalog: Value::Null,
        ui,
        tx,
        target: (0, String::new()),
        sessions: Vec::new(),
        drafts: HashMap::new(),
        reading: false,
        writing: false,
        answer: String::new(),
    };
    client.ui.show();
    client.ui.timer(12000);
    client.refresh();
    loop {
        match client.ui.next() {
            Event::Click(id) => client.click(id),
            Event::Chosen(id, idx) => client.chosen(id, idx),
            Event::Ready => {
                while let Ok(reply) = replies.try_recv() {
                    client.reply(reply);
                }
            }
            Event::Tick => client.refresh(),
            Event::Quit => break,
        }
    }
    Ok(())
}
fn main() {
    if run().is_err() {
        alert();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hidden_window_keeps_drafts_and_retries_scoped_to_target() -> Result<()> {
        let ui = View::new()?;
        let (tx, rx) = mpsc::channel();
        ui.options(MACHINE, &["alpha".into(), "beta".into()], 0);
        let mut c = Client {
            settings: Default::default(),
            catalog: Value::Null,
            ui,
            tx,
            target: (0, String::new()),
            sessions: Vec::new(),
            drafts: HashMap::new(),
            reading: false,
            writing: false,
            answer: String::new(),
        };
        c.refresh();
        c.reply((
            rx.try_recv()?,
            Some(json!({"sessions":[{"id":"new:codex","agent":"codex"},{"id":"new:claude","agent":"claude"},{"id":"new:koji","agent":"koji"}]})),
        ));
        assert_eq!(c.sessions.len(), 1);
        assert_eq!(c.sessions[0]["name"], "New session");
        c.ui.text(INPUT, "first");
        c.click(SEND);
        let first = rx.try_recv()?;
        assert_eq!(first.body["prompt"], "first");
        let key = first.body["request_id"].clone();
        assert_eq!(key.as_str().unwrap().len(), 32);
        c.reply((first, None));
        c.reply((rx.try_recv()?, None));
        c.select((1, "new:codex".into()));
        assert_eq!(c.ui.prompt(), "");
        c.ui.text(INPUT, "second");
        c.select((0, "new:codex".into()));
        assert_eq!(c.ui.prompt(), "first");
        c.click(SEND);
        let retry = rx.try_recv()?;
        assert_eq!(retry.body["request_id"], key);
        c.reply((retry, Some(json!({"status":"accepted","id":"created"}))));
        assert_eq!(c.target.1, "created");
        assert!(c.ui.prompt().is_empty());
        c.reply((
            rx.try_recv()?,
            Some(json!({"sessions":[{"id":"linked:1","agent":"codex"}]})),
        ));
        let read = rx.try_recv()?;
        assert_eq!(read.body, json!({"op":"read","id":"linked:1"}));
        c.reply((
            read,
            Some(json!({"messages":[{"role":"You","text":"Hello"}]})),
        ));
        assert_eq!(c.answer, "You\r\nHello");
        c.ui.text(INPUT, "hidden");
        c.click(SEND);
        c.click(STOP);
        assert!(rx.try_recv().is_err());
        Ok(())
    }
    #[test]
    fn linked_conversation_preserves_speaker_order_and_unicode() {
        let v = json!({"messages":[{"role":"You","text":"Test 🦀\nline two"},{"role":"Claude","text":"yes"}]});
        assert_eq!(
            chat(&v, "claude").text,
            "You\r\nTest 🦀\r\nline two\r\n\r\nClaude\r\nyes"
        );
    }
    #[test]
    fn normalizes_windows_newlines() {
        assert_eq!(
            chat(&json!({"prompt":"a\nb","answer":"c\r\nd"}), "codex").text,
            "You\r\na\r\nb\r\n\r\nCodex\r\nc\r\nd"
        );
    }
}
