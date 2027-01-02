#![windows_subsystem = "windows"]
//! Native desktop chat. The renderer holds the open conversation only.
//! Paired hosts stay authoritative for session membership and writes.
mod fonts;
mod glass;
mod history;
mod library;
mod local_time;
mod markdown;
mod pairing;
mod pictures;
mod settings;
mod transport;
mod update;
mod view;
mod voice;

use egui::{self, Context};
use nightwire_mesh::config;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use transport::Transport;

type Target = (usize, String);
const NEW: &str = "new:codex";
struct Job {
    images: Vec<pictures::Upload>,
    native_images: bool,
    target: Target,
    serial: u64,
    body: Value,
}
type Reply = (Job, Option<Value>);
fn field<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

// A previous host can still send unread fields for both native subagents and
// external sessions that discovery attached to another agent.
fn unread_lead(row: &Value) -> bool {
    row["unread"] == true && row["parent"].is_null() && !field(row, "id").starts_with("child:")
}

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
struct Draft {
    #[serde(skip)]
    replies: Option<Box<history::DraftReplies>>,
    #[serde(default)]
    images: Vec<pictures::Upload>,
    #[serde(default)]
    folder: String,
    #[serde(skip)]
    loading: usize,
    text: String,
    retry: Option<(history::Message, String)>,
    #[serde(default)]
    retry_turn: Option<String>,
    #[serde(skip)]
    writing: bool,
    notice: String,
    choices: Option<settings::Settings>,
}
impl Draft {
    fn has_content(&self) -> bool {
        !self.text.trim().is_empty() || !self.images.is_empty()
    }
    fn sending(&self) -> bool {
        self.writing && self.retry.is_some()
    }
}

#[derive(Default)]
struct Home {
    open: bool,
    supported: bool,
    job: Option<u64>,
    next: Option<Instant>,
    failed: bool,
    data: Value,
}
struct State {
    voice: voice::Voice,
    home: Home,
    phone: Option<pairing::Panel>,
    intake: pictures::Intake,
    native_images: bool,
    session_folders: bool,
    transport: Transport,
    machines: Vec<String>,
    endpoints: Vec<String>,
    library: library::Library,
    shared: library::Shared,
    local: Option<usize>,
    target: Target,
    sessions: Vec<Value>,
    list_version: u64,
    catalog: Value,
    settings: settings::Settings,
    drafts: HashMap<Target, Draft>,
    history: history::History,
    health: String,
    desktop_access: Option<&'static str>,
    online: bool,
    list_job: Option<u64>,
    read_job: Option<u64>,
    serial: u64,
    next_list: Instant,
    next_read: Instant,
    focus_editor: bool,
    recent: bool,
    discord: bool,
    reopen: Option<(String, bool)>,
    replay: Option<(Target, String)>,
    open_url: Option<String>,
}

impl State {
    fn new(machines: Vec<String>, transport: Transport, recent: bool) -> Self {
        let now = Instant::now();
        Self {
            home: Home::default(),
            phone: None,
            intake: Default::default(),
            voice: Default::default(),
            native_images: false,
            session_folders: false,
            transport,
            machines,
            endpoints: Vec::new(),
            library: Default::default(),
            shared: Default::default(),
            local: None,
            target: (0, String::new()),
            sessions: vec![],
            list_version: 0,
            catalog: Value::Null,
            settings: Default::default(),
            drafts: HashMap::new(),
            history: Default::default(),
            health: String::new(),
            desktop_access: None,
            online: false,
            list_job: None,
            read_job: None,
            serial: 0,
            next_list: now,
            next_read: now,
            focus_editor: false,
            recent,
            discord: false,
            reopen: None,
            replay: None,
            open_url: None,
        }
    }
    fn row(&self) -> Option<&Value> {
        self.sessions.iter().find(|row| row["id"] == self.target.1)
    }
    fn is_new(&self) -> bool {
        self.target.1 == NEW
    }
    fn is_linked(&self) -> bool {
        self.target.1.starts_with("linked:") || self.row().is_some_and(|r| r["linked"] == true)
    }
    fn is_child(&self) -> bool {
        self.target.1.starts_with("child:") || self.row().is_some_and(|r| r["parent"].is_string())
    }
    // Reply only through the owning lead. Nested child IDs are never send targets.
    fn lead(&self) -> Option<&Value> {
        let mut row = self.row()?;
        for _ in 0..self.sessions.len() {
            let Some(parent) = row["parent"].as_str() else {
                return (!field(row, "id").starts_with("child:")).then_some(row);
            };
            row = self.sessions.iter().find(|r| r["id"] == parent)?;
        }
        None
    }
    fn return_to_lead(&mut self) -> bool {
        if !self.is_child() {
            return true;
        }
        let Some(id) = self.lead().map(|r| field(r, "id").to_owned()) else {
            return false;
        };
        self.select(&id);
        true
    }
    fn reading(&self) -> bool {
        self.read_job.is_some()
    }
    fn draft(&mut self) -> &mut Draft {
        self.drafts.entry(self.target.clone()).or_default()
    }
    fn status(&self) -> &str {
        if self.is_child() {
            "Subagent"
        } else if !self.history.state.is_empty() {
            &self.history.state
        } else {
            self.row().map_or("", |s| field(s, "state"))
        }
    }
    fn active(&self) -> bool {
        matches!(
            self.status(),
            "Running" | "Working" | "Queued" | "Waiting" | "Starting"
        )
    }
    fn service_session(&self) -> bool {
        // The integrated Discord endpoint already routes ordinary sends
        // through its live runner. Standalone hosts use a turn capability.
        self.is_linked() && !self.target.1.starts_with("linked:")
    }
    fn can_send(&self) -> bool {
        !self.is_child()
            && !self.archive()
            && ((!self.active() && !self.history.owned)
                || self.history.steer.is_some()
                || self.service_session())
    }
    fn archive(&self) -> bool {
        self.row().is_some_and(|row| row["archive"] == true)
    }
    fn request(&mut self, body: Value) -> u64 {
        self.serial += 1;
        let job = Job {
            images: if body["op"] == "send" || body["op"] == "steer" {
                self.draft()
                    .retry
                    .as_ref()
                    .map(|(m, _)| m.uploads.clone())
                    .unwrap_or_default()
            } else {
                vec![]
            },
            native_images: self.native_images,
            target: self.target.clone(),
            serial: self.serial,
            body,
        };
        if let Err(unsent) = self.transport.jobs.send(job) {
            self.online = false;
            if matches!(
                field(&unsent.0.body, "op"),
                "send" | "steer" | "stop" | "clear"
            ) {
                self.write_reply(unsent.0, None);
            } else if unsent.0.body["op"] == "answer" {
                self.reply((unsent.0, None));
            }
        }
        self.serial
    }
    fn refresh(&mut self) {
        if !self.machines.is_empty() && self.list_job.is_none() {
            self.list_job = Some(self.request(json!({"op":"list"})));
        }
    }
    fn read(&mut self, older: bool) {
        if self.home.open || self.reading() || self.target.1.is_empty() || self.is_new() {
            return;
        }
        let mut body = json!({"op":"read","id":self.target.1});
        if self.archive() {
            body["archive"] = true.into();
        }
        if older {
            let Some(before) = &self.history.before else {
                return;
            };
            body["before"] = before.clone().into();
        }
        if self.is_linked() {
            body["source"] = if self.discord { "discord" } else { "provider" }.into();
        }
        if !self.discord {
            body["timeline"] = true.into();
        }
        self.read_job = Some(self.request(body));
    }
    fn reset_history(&mut self) {
        self.history = Default::default();
        self.read_job = None;
        self.read(false);
    }
    fn start_in(&mut self, folder: &str) {
        self.home.open = false;
        self.select(NEW);
        self.focus_editor = true;
        if !self.draft().writing {
            self.draft().folder = folder.into();
        }
    }
    fn select(&mut self, id: &str) {
        self.select_from(id, false);
    }
    fn select_from(&mut self, id: &str, discord: bool) {
        if self.target.1 == id {
            return;
        }
        self.stash_settings();
        self.target.1 = id.to_owned();
        if let Some(choices) = self
            .drafts
            .get_mut(&self.target)
            .and_then(|d| d.choices.take())
        {
            self.settings = choices;
        }
        self.discord = discord && self.is_linked();
        self.focus_editor = !self.is_child();
        self.sync_settings();
        self.reset_history();
    }
    fn stash_settings(&mut self) {
        if let Some(choices) = self.settings.take_staged() {
            self.draft().choices = Some(choices);
        }
    }
    fn sync_settings(&mut self) {
        if let Some(row) = self.sessions.iter().find(|s| s["id"] == self.target.1) {
            self.settings.update(self.target.0, row, &self.catalog);
        }
    }
    fn switch(&mut self, index: usize) {
        if index == self.target.0 || index >= self.machines.len() {
            return;
        }
        self.close_phone();
        self.stash_settings();
        self.home = Home {
            open: self.home.open,
            ..Default::default()
        };
        self.target = (index, String::new());
        self.native_images = false;
        self.session_folders = false;
        self.shared = Default::default();
        self.library = self
            .endpoints
            .get(index)
            .map(|e| library::Library::load(e))
            .unwrap_or_default();
        self.discord = false;
        self.recent = true;
        self.reopen = None;
        self.health.clear();
        self.desktop_access = None;
        self.online = false;
        self.list_job = None;
        self.sessions.clear();
        self.list_version += 1;
        self.reset_history();
        self.refresh();
    }
    fn clear_context(&mut self) {
        if self.is_child() || self.archive() || self.row().is_none() || self.draft().writing {
            return;
        }
        let notice = if self.is_new() || self.history.context["cleared"] == true {
            "This chat already has a fresh context."
        } else if self.active() || self.history.owned || self.status() == "External" {
            "Finish or stop this turn first. Nothing was sent."
        } else if self.draft().loading > 0 || !self.draft().images.is_empty() {
            "Remove the attachments before clearing context."
        } else if !self.online {
            "Host offline. Context unchanged."
        } else {
            ""
        };
        if !notice.is_empty() {
            self.draft().notice = notice.into();
            return;
        }
        let Ok(key) = config::random() else {
            self.draft().notice = "Could not create a request ID.".into();
            return;
        };
        let draft = self.draft();
        // A clear request never becomes a message, including on older hosts.
        if draft.text.trim().eq_ignore_ascii_case("/clear") {
            draft.text.clear();
        }
        draft.writing = true;
        draft.retry = None;
        draft.retry_turn = None;
        draft.notice = "Clearing context…".into();
        self.request(json!({"op":"clear","id":self.target.1,"request_id":&key[..32]}));
    }
    fn write(&mut self, stop: bool) {
        if self.is_child() || self.row().is_none() || self.draft().writing {
            return;
        }
        if !stop && self.draft().text.trim().eq_ignore_ascii_case("/resend") {
            self.draft().text.clear();
            if let Some(row) = self.history.messages.iter().rev().find(|m| {
                matches!(m.kind, history::Kind::Chat)
                    && matches!(
                        m.role.to_ascii_lowercase().as_str(),
                        "codex"
                            | "claude"
                            | "claude code"
                            | "koji"
                            | "qwen"
                            | "qwen code"
                            | "assistant"
                    )
                    && !m.text.trim().is_empty()
            }) {
                self.replay = Some((self.target.clone(), row.text.clone()));
            } else {
                self.draft().notice = "No agent reply loaded yet.".into();
            }
            return;
        }
        if !stop && self.draft().text.trim().eq_ignore_ascii_case("/clear") {
            self.clear_context();
            return;
        }
        if !stop && !self.can_send() {
            return;
        }
        let mut turn = self.history.steer.clone();
        let mut body = json!({"op":if stop{"stop"}else{"send"},"id":self.target.1});
        if stop && let Some(token) = &turn {
            body["target_turn"] = token.clone().into();
        }
        if !stop && self.is_new() && !self.draft().folder.is_empty() {
            let folder = self.draft().folder.clone();
            if !self.library.folders.contains_key(&folder) {
                self.draft().notice =
                    "Folder changed. Choose a folder using +. Your draft is saved.".into();
                return;
            }
            if self.session_folders {
                body["folder"] = folder.into();
            }
        }
        let draft = self.draft();
        if !stop && (!draft.has_content() || draft.loading > 0) {
            return;
        }
        let Ok(key) = config::random() else {
            draft.notice = "Could not create a request ID.".into();
            return;
        };
        let mut key = key[..32].to_string();
        if !stop {
            if let Some((message, retry)) = &draft.retry
                && message.text == draft.text
                && message.uploads == draft.images
            {
                key = retry.clone();
                turn = draft.retry_turn.clone();
            }
            if let Some(token) = &turn {
                body["op"] = "steer".into();
                body["steer"] = token.clone().into();
            }
            draft.retry_turn = turn.clone();
            // Clear the editor in this frame. Text typed while the host is
            // responding is the *next* draft, never part of this request.
            let prompt = std::mem::take(&mut draft.text);
            draft.replies = None;
            body["prompt"] = prompt.clone().into();
            let mut bubble = history::Message::outgoing(prompt, &key, "Sending…");
            bubble.uploads = std::mem::take(&mut draft.images);
            draft.retry = Some((bubble, key.clone()));
        } else {
            draft.retry = None;
        }
        draft.writing = true;
        draft.notice = if stop { "Stopping…" } else { "Sending…" }.into();
        body["request_id"] = key.into();
        if !stop {
            self.history.jump = true;
            // A provider page can beat the send receipt. Refresh it once
            // the echo exists so an early read cannot duplicate a follow-up.
            self.read_job = None;
            if turn.is_none() && !self.active() {
                self.settings.apply(&mut body);
            }
        }
        self.request(body);
    }

    fn write_reply(&mut self, job: Job, reply: Option<Value>) {
        let stop = job.body["op"] == "stop";
        let result = reply.unwrap_or_default();
        let status = field(&result, "status");
        if job.body["op"] == "clear" {
            let draft = self.drafts.entry(job.target.clone()).or_default();
            draft.writing = false;
            draft.notice = match status {
                "cleared" => "Context cleared. Your next message starts fresh.",
                "duplicate" => "This clear request was already handled.",
                "busy" => "Active or queued work remains. Context unchanged.",
                "service required" => {
                    "Clear this linked chat in Discord or update the shared host."
                }
                _ => "Clear unconfirmed. Check the chat and host version before retrying.",
            }
            .into();
            if self.target == job.target {
                self.focus_editor = true;
                if matches!(status, "cleared" | "duplicate") {
                    self.reset_history();
                } else {
                    self.next_read = Instant::now();
                }
            }
            return;
        }
        let ok = matches!(
            status,
            "accepted" | "started" | "steering" | "queued" | "held" | "duplicate"
        );
        let draft = self.drafts.entry(job.target.clone()).or_default();
        draft.writing = false;
        if !stop && !ok {
            let mut original = field(&job.body, "prompt").to_owned();
            if !draft.text.is_empty() {
                if !original.is_empty() {
                    original.push('\n');
                }
                original.push_str(&draft.text);
            }
            draft.text = original;
            draft.images.splice(0..0, job.images.iter().cloned());
        }
        let destination = if !stop && ok && job.target.1 == NEW {
            draft.choices = None;
            std::mem::take(&mut draft.folder)
        } else {
            String::new()
        };
        if !stop && !status.is_empty() {
            draft.retry = None;
            draft.retry_turn = None;
        }
        draft.notice = match status {
            "images unsupported" => {
                "Update the receiving host to send images. Your draft is saved."
            }
            "image failed" => "Couldn’t prepare the images. Your draft is saved.",
            "images too large" => "Images too large for one send. Split them into smaller groups.",
            "busy" => "This session is working in another turn. Your draft is saved.",
            "folder unavailable" => "Folder changed. Choose a folder using +. Your draft is saved.",
            "session unavailable" => {
                "Check the saved session and its original folder. Your draft is saved."
            }
            "turn ended" => "That turn ended. Your draft is saved. Send again to start a new turn.",
            "approval required" => {
                "Confirm this session’s approval setting in Discord. Draft saved."
            }
            "missing session, start a new one" => {
                "This session no longer has a saved conversation."
            }
            "idle" => "No desktop turn to stop.",
            "queued" => "Queued for the next turn.",
            "held" => "Saved. Review the queue in Discord.",
            "stop requested" | "stopped" | "stopping" | "queue cleared" => "Stop requested.",
            "duplicate" => "Already received.",
            "accepted" | "started" | "steering" => "",
            _ => "Delivery unconfirmed. Check the conversation before retrying.",
        }
        .into();
        if job.target.0 != self.target.0 {
            return;
        }
        if self.target == job.target {
            if !stop
                && ok
                && job.target.1 == NEW
                && let Some(id) = result["id"].as_str()
            {
                // Keep the composer on screen between the send receipt and the next list.
                if !self.sessions.iter().any(|r| r["id"] == id) {
                    let title = field(&job.body, "prompt");
                    let name = if title.trim().is_empty() {
                        "Image"
                    } else {
                        title
                    }
                    .chars()
                    .take(60)
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .collect::<String>();
                    let agent = field(&job.body, "id")
                        .strip_prefix("new:")
                        .unwrap_or("codex");
                    self.sessions.push(json!({"id":id,"name":name,"agent":agent,"state":"Running","model":job.body["model"],"effort":job.body["effort"]}));
                    self.list_version += 1;
                }
                // Any text typed during creation belongs in the new chat.
                // Don't overwrite a pre-existing draft on a duplicate receipt.
                let next = (self.target.0, id.to_owned());
                if (draft.has_content() || draft.loading > 0) && !self.drafts.contains_key(&next) {
                    let draft = std::mem::take(self.draft());
                    self.intake.retarget(&job.target, &next);
                    self.drafts.insert(next, draft);
                }
                self.settings = Default::default();
                self.select(id);
            }
            self.focus_editor = true;
            if !stop
                && matches!(status, "started" | "accepted" | "steering")
                && (self.target == job.target || job.target.1 == NEW)
            {
                self.history.acknowledge(
                    field(&job.body, "prompt"),
                    field(&job.body, "request_id"),
                    job.images,
                    result["steer"].as_str(),
                    status == "steering",
                );
            }
            if (ok || stop) && self.target == job.target {
                self.read_job = None;
                self.history.jump = true;
                self.read(false);
            }
        }
        if !destination.is_empty()
            && status == "accepted"
            && let Some(id) = result["id"].as_str()
        {
            self.place_created(id, &destination, job.body["folder"].is_string());
        }
        // Drop the result of any pre-write list. It cannot contain a new session.
        self.list_job = None;
        self.refresh();
    }

    fn answer(&mut self, text: String) {
        let Some(q) = &mut self.history.question else {
            return;
        };
        if q.sending || text.trim().is_empty() {
            return;
        }
        let Ok(id) = config::random() else { return };
        q.sending = true;
        q.uncertain = false;
        q.answer = text;
        let body = json!({"op":"answer", "id":self.target.1, "steer":self.history.steer,
            "question":q.key, "prompt":q.answer, "request_id":&id[..32]});
        self.request(body);
    }

    fn mark_visible(&mut self, focused: bool) {
        if self.home.open
            || !focused
            || self.history.reading_back
            || self.history.deferred_tail
            || self.history.error
            || self.history.messages.is_empty()
        {
            return;
        }
        if let Some(version) = self.history.unread_version.take()
            && !self.is_child()
        {
            self.request(json!({"op":"seen","id":self.target.1,"version":version}));
        }
    }

    fn reply(&mut self, (job, result): Reply) {
        let op = field(&job.body, "op");
        if op == "open_link" {
            if self.target == job.target {
                self.open_url=result.as_ref().and_then(|r|r["url"].as_str()).filter(|s|{
                    url::Url::parse(s).is_ok_and(|u|u.scheme()=="http" && u.username().is_empty() && u.password().is_none() && matches!(u.host(),Some(url::Host::Ipv4(ip)) if matches!(ip.octets(),[100,64..=127,_,_])))
                }).map(str::to_owned);
                self.draft().notice = if self.open_url.is_none() {
                    "File unavailable. Check Tailscale and the host path.".into()
                } else {
                    String::new()
                };
            }
            return;
        }
        if matches!(op, "phone_address" | "phone_pair") {
            self.phone_reply(job, result);
            return;
        }
        if op == "home" {
            if job.target.0 == self.target.0 && self.home.job == Some(job.serial) {
                self.home.job = None;
                self.home.failed = result.is_none();
                let mut delay = 15;
                if let Some(v) = result {
                    if v["codex"]["loading"] == true || v["system"]["rust_cpu"].is_null() {
                        delay = 2;
                    }
                    self.home.data = v;
                }
                self.home.next = Some(Instant::now() + Duration::from_secs(delay));
            }
            return;
        }
        if op == "autoresume" {
            if job.target == self.target {
                if let Some(value) =
                    result.and_then(|mut reply| reply.get_mut("autoresume").map(Value::take))
                {
                    self.history.autoresume = value;
                    self.draft().notice = if job.body["enabled"] == true {
                        "Five-hour auto-resume enabled."
                    } else {
                        "Five-hour auto-resume off. Any pending continuation was cancelled."
                    }
                    .into();
                } else {
                    self.draft().notice =
                        "Couldn’t confirm auto-resume. Refresh the conversation.".into();
                }
                self.read(false);
            }
            return;
        }
        if op == "seen" {
            if job.target.0 == self.target.0
                && result.as_ref().is_some_and(|v| v["unread"] == false)
                && let Some(row) = self
                    .sessions
                    .iter_mut()
                    .find(|r| r["id"] == job.target.1 && r["version"] == job.body["version"])
            {
                row["unread"] = false.into();
                self.list_version += 1;
            }
            return;
        }
        if matches!(op, "events" | "organize") {
            self.shared_reply(job, result);
            return;
        }
        if op == "answer" {
            if job.target == self.target
                && let Some(q) = &mut self.history.question
                && job.body["question"] == q.key
            {
                if matches!(
                    result.as_ref().map(|r| field(r, "status")),
                    Some("answered" | "turn ended" | "question ended" | "duplicate")
                ) {
                    self.history.question = None;
                    self.focus_editor = true;
                } else {
                    q.sending = false;
                    q.uncertain = true;
                }
                self.read_job = None;
                self.read(false);
            }
            return;
        }
        if matches!(op, "send" | "steer" | "stop" | "clear") {
            self.write_reply(job, result);
            return;
        }
        if op == "list" {
            if self.list_job != Some(job.serial) || self.target.0 != job.target.0 {
                return;
            }
            self.list_job = None;
            self.online = result.is_some();
            self.desktop_access = None;
            self.next_list = Instant::now() + Duration::from_secs(if self.online { 18 } else { 6 });
            let Some(mut v) = result else {
                return;
            };
            self.synchronize(&v);
            if v["home"] != 1 {
                self.home = Home {
                    open: self.home.open,
                    ..Default::default()
                };
            } else {
                self.home.supported = true;
            }
            self.health = field(&v, "health").replace('\n', "   ·   ");
            self.desktop_access = match field(&v, "desktop_access") {
                "full" => Some("Full host"),
                "workspace" => Some("Workspace write"),
                "workspace-online" => Some("Workspace + network"),
                "read" => Some("Read-only"),
                "ask" => Some("Approval required"),
                _ => None,
            };
            self.native_images = v["pictures"] == 1;
            self.session_folders = v["session_folders"] == 1;
            self.catalog = v["catalog"].take();
            let mut rows = v["sessions"]
                .take()
                .as_array_mut()
                .map(std::mem::take)
                .unwrap_or_default();
            let mut new = false;
            rows.retain_mut(|s| {
                if !field(s, "id").starts_with("new:") {
                    if !self.native_images
                        && let Some(title) = pictures::legacy_title(field(s, "name"))
                    {
                        s["name"] = title.into();
                    }
                    return true;
                }
                if new {
                    return false;
                }
                new = true;
                *s = json!({"id":NEW,"agent":"codex","name":"New session","state":"New"});
                true
            });
            if rows.iter().any(|row| {
                row["id"] == self.target.1
                    && unread_lead(row)
                    && row["version"].as_i64() != self.history.unread_version
            }) {
                self.next_read = Instant::now();
            }
            if self.sessions != rows {
                self.sessions = rows;
                self.list_version += 1;
            }
            if let Some((id, discord)) = self.reopen.take()
                && self.sessions.iter().any(|v| v["id"] == id)
            {
                self.select_from(&id, discord);
            }
            if self.row().is_none() {
                let recent = std::mem::take(&mut self.recent);
                let first = if recent {
                    self.sessions
                        .iter()
                        .find(|v| !field(v, "id").starts_with("new:") && v["parent"].is_null())
                } else {
                    None
                };
                let id = first
                    .or_else(|| self.sessions.first())
                    .map(|v| field(v, "id").to_owned())
                    .unwrap_or_default();
                self.select(&id);
            }
            self.sync_settings();
            return;
        }
        if job.target != self.target {
            return;
        }
        if self.history.preview_job == Some(job.serial) {
            self.history.preview_job = None;
            if let Some(v) = result {
                self.history.preview_inputs(&v);
            }
            return;
        }
        if self.read_job != Some(job.serial) {
            return;
        }
        self.read_job = None;
        let older = job.body.get("before").is_some();
        if let Some(v) = result {
            self.history
                .update(&v, &self.settings.label(view::AGENT), older);
            if !older && !self.discord && self.is_linked() {
                let live = self.active()
                    && self.history.source == "provider"
                    && !self.history.deferred_tail;
                if self
                    .history
                    .track_inputs(if live { &v } else { &Value::Null })
                {
                    self.history.preview_job = Some(
                        self.request(json!({"op":"read","id":self.target.1,"source":"discord"})),
                    );
                }
            }
        } else {
            self.history.error = true;
        }
        let delay = if self.history.error {
            12
        } else if self.history.owned {
            2
        } else if self.active() || self.status() == "External" {
            4
        } else if self.is_child() {
            20
        } else {
            12
        };
        self.next_read = Instant::now() + Duration::from_secs(delay);
    }
    fn tick(&mut self, ctx: &Context) {
        while let Ok(reply) = self.transport.replies.try_recv() {
            self.reply(reply);
        }
        if let Some(url) = self.open_url.take() {
            ctx.open_url(egui::OpenUrl::new_tab(url));
        }
        if self.machines.is_empty() {
            return;
        }
        let now = Instant::now();
        if self.next_list <= now {
            self.refresh();
        }
        let poll = !self.home.open
            && !self.is_new()
            && !self.target.1.is_empty()
            && !self.drafts.get(&self.target).is_some_and(Draft::sending);
        if poll && self.next_read <= now {
            self.read(false);
        }
        let mut next = Duration::from_secs(30);
        if self.home.open
            && self.home.supported
            && self.online
            && self.home.job.is_none()
            && ctx.input(|i| i.viewport().minimized != Some(true))
        {
            let due = self.home.next.unwrap_or(now);
            if due <= now {
                self.home.job = Some(self.request(json!({"op":"home"})));
            } else {
                next = next.min(due.saturating_duration_since(now));
            }
        }
        if self.list_job.is_none() {
            next = next.min(self.next_list.saturating_duration_since(now));
        }
        if poll && !self.reading() {
            next = next.min(self.next_read.saturating_duration_since(now));
        }
        ctx.request_repaint_after(next);
    }
}

struct Client {
    state: State,
    desktop: view::Desktop,
    incoming: Option<update::Incoming>,
}
mod platform;
fn main() -> anyhow::Result<()> {
    // Keep the release launcher and every content-addressed reload on one taskbar pin.
    // Match System.AppUserModel.ID on the Windows shortcuts before creating any UI.
    unsafe {
        windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(windows_sys::w!(
            "Nightwire.Desktop.Client"
        ));
    }
    let ctx = Context::default();
    let recent = std::env::args().any(|a| a == "--recent");
    let incoming = update::incoming()?;
    if incoming.is_none() && update::redirect(recent) {
        return Ok(());
    }
    let machines = config::machines().unwrap_or_default();
    let local = machines.iter().position(|m| m.url == config::LOCAL);
    let names = machines.iter().map(|m| m.name.clone()).collect();
    let endpoints = machines.iter().map(|m| m.url.clone()).collect();
    let transport = Transport::connect(machines, ctx.clone())?;
    let mut state = State::new(names, transport, recent);
    state.home.open = !recent && incoming.is_none();
    state.endpoints = endpoints;
    if let Some(e) = state.endpoints.first() {
        state.library = library::Library::load(e);
    }
    state.local = local;
    let mut desktop = view::Desktop::new(&ctx);
    if let Some(packet) = incoming.as_ref() {
        packet.restore(&mut state, &mut desktop)?;
    }
    platform::run(
        ctx,
        Client {
            state,
            desktop,
            incoming,
        },
    )
}
#[cfg(test)]
mod tests;
