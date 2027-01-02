use anyhow::{Context, Result, bail, ensure};
use nightwire_agent::{Access, Command, Event, Request};
use nightwire_jobs::{Job, SPAWN_FLAGS};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdout, Command as Process},
    sync::mpsc::{UnboundedReceiver, UnboundedSender},
};

// Native JSONL transport. Never dispatch through the Python root launcher.
const EXE: &str = r"C:\Projects\koji-code\target\release\koji-code.exe";
const LEGACY: &str = r"C:\Projects\koji-code\rust\target\release\koji-code.exe";
pub fn executable() -> &'static str {
    if Path::new(EXE).is_file() {
        EXE
    } else {
        LEGACY
    }
}

pub fn installed() -> bool {
    Path::new(executable()).is_file()
}
pub const MISSING: &str = "Koji’s Rust executable is missing. Build koji-code from its repository root with `cargo build --locked --release`.";

fn bridge(local: bool) -> Process {
    let mut cmd = Process::new(if local { EXE } else { executable() });
    if local {
        cmd.arg("--basalt");
    }
    cmd.arg("bridge");
    cmd
}
fn valid(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

pub(super) use nightwire_jobs::paths;
pub(crate) fn clean(cmd: &mut std::process::Command) -> Result<()> {
    cmd.env_clear().env("PATH", env::join_paths(paths())?);
    let keys = "HOME LANG LC_ALL SYSTEMROOT SYSTEMDRIVE WINDIR COMSPEC PATHEXT
        USERPROFILE HOMEDRIVE HOMEPATH USERNAME USERDOMAIN APPDATA LOCALAPPDATA
        PROGRAMDATA PROGRAMFILES PROGRAMFILES(X86) PROGRAMW6432 TEMP TMP
        PROCESSOR_ARCHITECTURE NUMBER_OF_PROCESSORS PSMODULEPATH XDG_STATE_HOME";
    for key in keys.split_whitespace() {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    Ok(())
}

pub fn locate(sid: &str) -> Result<PathBuf> {
    ensure!(valid(sid));
    crate::providers::locate(sid, "koji")
}

fn sandbox() -> Result<Value> {
    let exe = paths()
        .iter()
        .find_map(|dir| nightwire_agent::program(dir))
        .context("Codex missing")?;
    let path = PathBuf::from(env::var_os("USERPROFILE").context("missing profile")?)
        .join(".codex/config.toml");
    let config = if path.exists() {
        fs::read_to_string(path)?.parse::<toml::Table>()?
    } else {
        toml::Table::new()
    };
    let backend = config
        .get("windows")
        .and_then(|w| w.get("sandbox"))
        .and_then(|v| v.as_str())
        .unwrap_or("unelevated");
    ensure!(matches!(backend, "elevated" | "unelevated"));
    Ok(json!([
        exe,
        "sandbox",
        "-c",
        format!("windows.sandbox=\"{backend}\"")
    ]))
}

fn payload(req: &Request) -> Result<Value> {
    let full = req.access == Access::FullHost;
    let sandbox = if full { Value::Null } else { sandbox()? };
    Ok(
        json!({"prompt":req.prompt,"session":req.session,"model":req.model,"effort":req.effort,"images":req.images,
 "writable":req.access!=Access::ReadOnly,"network":matches!(req.access,Access::WorkspaceOnline|Access::FullHost),
 "windows_access":false,"full_host":full,"sandbox":sandbox}),
    )
}

// Only a negotiated Koji bridge may receive correction frames.
#[derive(Default)]
struct Steering {
    enabled: bool,
    pending: std::collections::VecDeque<(nightwire_agent::Receipt, String)>,
}
fn late(text: String, mid: Option<i64>) -> Event {
    match mid {
        Some(n) if n < 0 => Event::SteerRejected(n),
        _ => Event::SteerFailed(text),
    }
}
pub(super) struct Pipe {
    child: Child,
    steering: Steering,
    pub(super) lines: tokio::io::Lines<BufReader<ChildStdout>>,
    _job: Job,
    pub(super) commands: UnboundedReceiver<Command>,
    events: UnboundedSender<Event>,
}
impl Pipe {
    pub fn spawn(
        mut cmd: Process,
        req: &Request,
        commands: UnboundedReceiver<Command>,
        events: UnboundedSender<Event>,
    ) -> Result<Self> {
        clean(cmd.as_std_mut())?;
        if [EXE, LEGACY]
            .iter()
            .any(|p| cmd.as_std().get_program() == *p)
        {
            cmd.env("KOJI_NIGHTWIRE_EVENTS", "1")
                .env("KOJI_NIGHTWIRE_ACTIVITY", "1");
        }
        let job = Job::new()?;
        let mut child = cmd
            .current_dir(&req.cwd)
            .creation_flags(SPAWN_FLAGS)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        job.attach_and_resume(child.id().context("agent unavailable")?)?;
        let lines = BufReader::new(child.stdout.take().context("agent stdout")?).lines();
        Ok(Self {
            child,
            lines,
            _job: job,
            steering: Steering::default(),
            commands,
            events,
        })
    }
    pub fn emit(&self, event: Event) -> Result<()> {
        self.events
            .send(event)
            .map_err(|_| anyhow::anyhow!("disconnected"))
    }
    pub async fn send(&mut self, value: Value) -> Result<()> {
        self.write_input(serde_json::to_vec(&value)?).await
    }
    pub async fn write_input(&mut self, mut bytes: Vec<u8>) -> Result<()> {
        bytes.push(b'\n');
        self.child
            .stdin
            .as_mut()
            .context("agent stdin")?
            .write_all(&bytes)
            .await?;
        Ok(())
    }
    pub async fn shutdown_input(&mut self) -> Result<()> {
        self.child
            .stdin
            .take()
            .context("agent stdin")?
            .shutdown()
            .await?;
        Ok(())
    }
    fn unsupported(&self) -> Result<()> {
        self.emit(Event::Commentary(
            "This agent cannot accept live images. Please resend after the turn.".into(),
        ))
    }
    async fn steer(&mut self, text: String, message: Option<i64>) -> Result<()> {
        if !self.steering.enabled {
            return self.emit(late(text, message));
        }
        let id = nightwire_mesh::config::random()?[..32].to_owned();
        let receipt = nightwire_agent::Receipt {
            client_id: id.clone(),
            message,
            accepted: None,
            recorded: None,
            sent: std::time::Instant::now(),
        };
        let frame = json!({"type":"steer","id":id,"text":text});
        self.steering.pending.push_back((receipt, text));
        // A completed bridge may have already closed stdin. Drain stdout for the result.
        if let Err(e) = self.send(frame).await {
            if !e
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe)
            {
                return Err(e);
            }
            self.steering.enabled = false;
        }
        Ok(())
    }
    fn checkpoint(&mut self, id: &str) -> Result<()> {
        let Some(i) = self
            .steering
            .pending
            .iter()
            .position(|(r, _)| r.client_id == id)
        else {
            return Ok(());
        };
        let (mut receipt, _) = self.steering.pending.remove(i).unwrap();
        receipt.client_id.insert_str(0, "koji:");
        receipt.accepted = Some(crate::epoch() as u64);
        receipt.recorded = receipt.accepted;
        self.emit(Event::Steered(receipt))
    }
    pub async fn next(&mut self) -> Result<Option<Value>> {
        loop {
            tokio::select! {
                biased;
                c = self.commands.recv() => match c {
                    Some(Command::Steer(prompt,mid)) => self.steer(prompt,mid).await?,
                    Some(Command::Images(..)) => self.unsupported()?,
                    _ => {
                        self.emit(Event::Stopped)?;
                        return Ok(None);
                    }
                },
                line = self.lines.next_line() => {
                    return Ok(Some(serde_json::from_str(&line?.context("agent exited")?)?));
                }
            }
        }
    }
    pub async fn ask(&mut self, question: String) -> Result<Option<String>> {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        self.emit(Event::Choice(
            question,
            vec!["Allow once".into(), "Deny".into()],
            tx,
        ))?;
        loop {
            let command = tokio::select! {
                reply=&mut rx=>return Ok(reply.ok()),
                command=self.commands.recv()=>command,
            };
            match command {
                Some(Command::Steer(input, mid)) => {
                    self.steer(input, mid).await?;
                    return Ok(Some("Deny".into()));
                }
                Some(Command::Images(..)) => self.unsupported()?,
                _ => {
                    self.emit(Event::Stopped)?;
                    return Ok(None);
                }
            }
        }
    }
    pub fn finish(&mut self, answer: &str) -> Result<()> {
        ensure!(!answer.trim().is_empty());
        self.commands.close();
        while let Some((receipt, text)) = self.steering.pending.pop_front() {
            self.emit(late(text, receipt.message))?;
        }
        while let Ok(command) = self.commands.try_recv() {
            match command {
                Command::Steer(input, mid) => self.emit(late(input, mid))?,
                Command::Images(..) => self.unsupported()?,
                Command::Stop => {}
            }
        }
        self.emit(Event::Answer(answer.trim().into()))
    }
}

fn activity_label(v: &Value) -> Option<String> {
    let key = if v["type"] == "progress" {
        "text"
    } else {
        "summary"
    };
    let label = v[key]
        .as_str()?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if label.is_empty() {
        return None;
    }
    let label = label.chars().take(160).collect::<String>();
    Some(if v["type"] == "tool_end" {
        let status = match v["status"].as_str() {
            Some("completed") => "Completed",
            Some("denied") => "Denied",
            Some("interrupted") => "Interrupted",
            Some("failed") => "Failed",
            _ => return None,
        };
        format!("{status} · {label}")
    } else {
        label
    })
}

#[test]
fn activity_exposes_only_public_labels() {
    assert_eq!(
        activity_label(&json!({"type":"progress","text":"Reading files"})).unwrap(),
        "Reading files"
    );
    assert_eq!(
        activity_label(
            &json!({"type":"tool_end","summary":"Bash","status":"failed","output":"private"})
        )
        .unwrap(),
        "Failed · Bash"
    );
    assert!(activity_label(&json!({"type":"tool_start","arguments":"private"})).is_none());
}

const FAILURES: &[(&str, &str)] = &[
    ("image", "Koji rejected the image. Local Qwen4 is text only"),
    (
        "basalt_offline",
        "Local Qwen4 unavailable. Start Basalt on 127.0.0.1:18212",
    ),
    (
        "basalt_error",
        "Local Qwen4 request failed. Check the Basalt server",
    ),
    (
        "context_length_exceeded",
        "Local context full. Use /clear or shorten the input",
    ),
    ("credits", "OpenAI API credits exhausted"),
    (
        "quota",
        "OpenAI API quota exceeded. Check billing and limits",
    ),
    ("rate_limit", "OpenAI request rate limit reached"),
    ("http_429", "OpenAI HTTP 429. Check quota and rate limits"),
    ("auth", "Koji API credentials unavailable or rejected"),
    ("access", "OpenAI project or model access denied"),
    ("model", "OpenAI model unavailable"),
    ("server", "OpenAI service error"),
    ("connection", "Koji lost the model connection"),
    ("session", "Koji could not open or save the session"),
    ("turn_limit", "Koji turn request limit reached"),
    ("io", "Koji input or output failed"),
    ("sandbox", "Koji sandbox setup failed"),
    ("api", "Koji API error. Check credits and provider status"),
    (
        "bridge",
        "Koji bridge failed. Check the executable and session",
    ),
    ("missing", MISSING),
];
pub(crate) fn safe_failure(text: &str) -> Option<&'static str> {
    FAILURES
        .iter()
        .find(|(_, label)| *label == text)
        .map(|(_, label)| *label)
}
fn reason(code: &str) -> &'static str {
    FAILURES.iter().find(|(tag, _)| *tag == code).map_or(
        "Koji bridge failed. Check the executable and session",
        |(_, label)| *label,
    )
}

// Old profiles and in-flight runners may have no failure record.
pub(crate) fn remember(
    db: &rusqlite::Connection,
    id: &str,
    label: &str,
    linked: bool,
) -> Result<()> {
    let Some(reason) = safe_failure(label) else {
        return Ok(());
    };
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS koji_failure(id TEXT PRIMARY KEY,reason TEXT NOT NULL)",
    )?;
    db.execute_batch(if linked {
        "CREATE TRIGGER IF NOT EXISTS reset_koji_failure AFTER INSERT ON activity WHEN NEW.state!='Failed' BEGIN DELETE FROM koji_failure WHERE id=NEW.tid; END"
    } else {
        "CREATE TRIGGER IF NOT EXISTS reset_koji_failure AFTER UPDATE OF state ON sessions WHEN NEW.state!='Failed' BEGIN DELETE FROM koji_failure WHERE id=NEW.id; END"
    })?;
    db.execute(
        "INSERT OR REPLACE INTO koji_failure VALUES(?,?)",
        [id, reason],
    )?;
    Ok(())
}

pub(crate) fn annotate(db: &rusqlite::Connection, rows: &mut [Value]) {
    if !rows
        .iter()
        .any(|r| r["agent"] == "koji" && r["state"] == "Failed")
    {
        return;
    }
    let Ok(mut query) = db.prepare("SELECT reason FROM koji_failure WHERE id=?") else {
        return;
    };
    for row in rows {
        if row["agent"] == "koji"
            && row["state"] == "Failed"
            && let Some(id) = row["id"].as_str()
            && let Ok(label) = query.query_row([id], |r| r.get::<_, String>(0))
            && let Some(label) = safe_failure(&label)
        {
            row["failure_reason"] = label.into();
        }
    }
}

#[test]
fn failures_are_allowlisted_and_cleared_next_run() -> Result<()> {
    for linked in [true, false] {
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE activity(tid TEXT,state TEXT); CREATE TABLE sessions(id TEXT,state TEXT); INSERT INTO sessions VALUES('a','Running')")?;
        let mut rows = [json!({"id":"a","agent":"koji","state":"Failed"})];
        remember(&db, "a", "private", linked)?;
        annotate(&db, &mut rows);
        assert!(rows[0]["failure_reason"].is_null());
        remember(&db, "a", reason("credits"), linked)?;
        annotate(&db, &mut rows);
        assert_eq!(rows[0]["failure_reason"], "OpenAI API credits exhausted");
        db.execute_batch(
            "INSERT INTO activity VALUES('a','Running'); UPDATE sessions SET state='Running'",
        )?;
        rows[0]["failure_reason"] = Value::Null;
        annotate(&db, &mut rows);
        assert!(rows[0]["failure_reason"].is_null());
    }
    Ok(())
}

async fn converse(
    req: Request,
    commands: UnboundedReceiver<Command>,
    events: UnboundedSender<Event>,
) -> Result<()> {
    ensure!(installed() && req.session.as_deref().is_none_or(valid));
    let data = payload(&req)?;
    let local = req.model.as_deref() == Some("qwen4");
    let mut pipe = Pipe::spawn(bridge(local), &req, commands, events)?;
    pipe.send(data).await?;
    let mut current = None;
    let mut model = req.model;
    let mut window = None;
    let mut compact_at = None;
    let mut activity = false;
    while let Some(v) = pipe.next().await? {
        match v["type"].as_str() {
            Some("started") if current.is_none() => {
                ensure!(!local || v["model"] == "qwen4");
                let id = v["session"].as_str().context("session missing")?;
                ensure!(valid(id) && req.session.as_deref().is_none_or(|s| s == id));
                current = Some(id.to_owned());
                activity = v["activity"] == true;
                pipe.steering.enabled = v["steering"] == true;
                pipe.emit(Event::Session(id.into()))?;
                window = v["context_window"].as_u64();
                compact_at = v["compact_at"].as_u64();
                if let Some(name) = v["model"].as_str() {
                    model = Some(name.to_owned());
                    pipe.emit(Event::AgentSettings(
                        model.clone(),
                        v["effort"].as_str().map(str::to_owned),
                    ))?;
                }
            }
            Some("progress" | "tool_start" | "tool_end") if activity && current.is_some() => {
                if let Some(label) = activity_label(&v) {
                    pipe.emit(Event::Progress(label))?;
                }
            }
            Some("preview") if current.is_some() => pipe.emit(Event::Draft(
                v["text"].as_str().context("missing preview")?.to_owned(),
            ))?,
            Some("steered") if current.is_some() => {
                pipe.checkpoint(v["id"].as_str().context("missing steer id")?)?
            }
            Some("timing") if current.is_some() => {
                let elapsed =
                    std::time::Duration::from_millis(v["ms"].as_u64().context("missing duration")?);
                let api = match v["kind"].as_str() {
                    Some("api") => Some((
                        v["input_tokens"].as_u64().context("missing usage")?,
                        v["saved_bytes"].as_u64().context("missing savings")?,
                    )),
                    Some("shell") => None,
                    _ => bail!("invalid timing"),
                };
                if let (Some((input, _)), Some(sid)) = (api, current.as_deref())
                    && input > 0
                    && !cfg!(test)
                {
                    let _ =
                        crate::context::save_koji(sid, model.as_deref(), input, window, compact_at);
                }
                pipe.emit(Event::KojiTiming { elapsed, api })?;
            }
            Some("commentary") if current.is_some() => pipe.emit(Event::Commentary(
                v["text"].as_str().context("missing text")?.to_owned(),
            ))?,
            Some("approval") if current.is_some() => {
                let allow = if !pipe.steering.pending.is_empty() {
                    false
                } else if v["strict"].as_bool().context("missing policy")? {
                    let command = v["command"].as_str().context("missing command")?;
                    let question = format!(
                        "Koji requests approval for:\n{command}\nReply **Allow once** or **Deny**."
                    );
                    let Some(reply) = pipe.ask(question).await? else {
                        return Ok(());
                    };
                    reply.trim().eq_ignore_ascii_case("allow once")
                } else {
                    true
                };
                pipe.child
                    .stdin
                    .as_mut()
                    .context("agent stdin")?
                    .write_all(if allow { b"yes\n" } else { b"no\n" })
                    .await?;
                pipe.emit(Event::Progress(
                    if allow {
                        "Koji is working."
                    } else {
                        "Tool denied."
                    }
                    .into(),
                ))?;
            }
            Some("result") if current.is_some() && v["session"].as_str() == current.as_deref() => {
                let answer = v["answer"].as_str().context("missing answer")?;
                ensure!(pipe.child.wait().await?.success());
                return pipe.finish(answer);
            }
            Some("error") => bail!("{}", reason(v["reason"].as_str().unwrap_or_default())),
            _ => bail!("Koji failed"),
        }
    }
    Ok(())
}

pub async fn run(
    req: Request,
    commands: UnboundedReceiver<Command>,
    events: UnboundedSender<Event>,
) -> Result<(), String> {
    if !installed() {
        return Err(MISSING.into());
    }
    converse(req, commands, events).await.map_err(|e| {
        safe_failure(&e.to_string())
            .unwrap_or(reason("bridge"))
            .to_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids() {
        assert!(valid(&"af".repeat(16)));
        assert!(!valid(&"F".repeat(32)));
        assert!(!valid("../agent.json"));
    }
    #[test]
    fn full_host_payload() {
        let req = Request {
            access: Access::FullHost,
            prompt: "question".into(),
            session: None,
            model: None,
            effort: None,
            images: vec![],
            cwd: PathBuf::new(),
        };
        let p = payload(&req).unwrap();
        assert!(p["sandbox"].is_null());
        for key in ["network", "writable", "full_host"] {
            assert_eq!(p[key], true);
        }
        assert_eq!(p["windows_access"], false);
    }

    #[tokio::test]
    async fn native_bridge_validates_session_before_api_access() -> Result<()> {
        let local = bridge(true);
        assert_eq!(
            local.as_std().get_args().collect::<Vec<_>>(),
            ["--basalt", "bridge"]
        );
        let cmd = bridge(false);
        assert_eq!(cmd.as_std().get_program(), executable());
        assert_eq!(cmd.as_std().get_args().collect::<Vec<_>>(), ["bridge"]);
        if !installed() {
            return Ok(());
        }
        let cwd = tempfile::tempdir()?;
        let req = Request {
            cwd: cwd.path().to_owned(),
            session: Some("invalid".into()),
            prompt: "offline probe".into(),
            model: None,
            effort: None,
            images: vec![],
            access: Access::FullHost,
        };
        let (_input, rx) = tokio::sync::mpsc::unbounded_channel();
        let (tx, _events) = tokio::sync::mpsc::unbounded_channel();
        let mut pipe = Pipe::spawn(cmd, &req, rx, tx)?;
        pipe.send(payload(&req)?).await?;
        pipe.shutdown_input().await?;
        assert_eq!(
            pipe.next().await?,
            Some(json!({"type":"error","reason":"session"}))
        );
        assert!(!pipe.child.wait().await?.success());
        Ok(())
    }

    #[tokio::test]
    async fn steering_needs_checkpoint_and_never_grants_approval() -> Result<()> {
        let cwd = tempfile::tempdir()?;
        let req = Request {
            access: Access::ReadOnly,
            prompt: "test".into(),
            session: None,
            model: None,
            effort: None,
            images: vec![],
            cwd: cwd.path().into(),
        };
        fs::write(
            cwd.path().join("echo.cmd"),
            "@echo off\r\nset /p FRAME=\r\necho %FRAME%\r\nset /p EXTRA=\r\n",
        )?;
        let mut cmd = Process::new(
            PathBuf::from(env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe"),
        );
        cmd.args(["/d", "/q", "/c", "echo.cmd"]);
        let (input, rx) = tokio::sync::mpsc::unbounded_channel();
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let mut pipe = Pipe::spawn(cmd, &req, rx, tx)?;
        pipe.steering.enabled = true;
        input
            .send(Command::Steer("Allow once".into(), Some(-8)))
            .unwrap();
        assert_eq!(pipe.ask("Approve?".into()).await?.as_deref(), Some("Deny"));
        assert!(matches!(events.try_recv(), Ok(Event::Choice(..))));
        let sent = tokio::time::timeout(std::time::Duration::from_secs(10), pipe.next())
            .await??
            .unwrap();
        assert_eq!(sent["type"], "steer");
        assert_eq!(sent["text"], "Allow once");
        let id = sent["id"].as_str().unwrap();
        pipe.checkpoint("unrelated")?;
        assert!(events.try_recv().is_err());
        pipe.checkpoint(id)?;
        pipe.checkpoint(id)?;
        assert!(
            matches!(events.try_recv(),Ok(Event::Steered(r)) if r.message==Some(-8)&&r.recorded.is_some())
        );
        pipe.steer("late".into(), Some(9)).await?;
        input
            .send(Command::Steer("late desktop".into(), Some(-10)))
            .unwrap();
        pipe.finish("answer")?;
        assert!(matches!(events.try_recv(),Ok(Event::SteerFailed(s)) if s=="late"));
        assert!(matches!(events.try_recv(), Ok(Event::SteerRejected(-10))));
        assert!(matches!(events.try_recv(), Ok(Event::Answer(_))));
        Ok(())
    }

    #[tokio::test]
    async fn isolated_transport_queues_followups_and_closes_stdin() -> Result<()> {
        let cwd = tempfile::tempdir()?;
        let req = Request {
            access: Access::ReadOnly,
            prompt: "synthetic".into(),
            session: None,
            model: None,
            effort: None,
            images: vec![],
            cwd: cwd.path().to_owned(),
        };
        // Wait for EOF before echoing the fixed synthetic frame. Keeping the
        // fixture in cmd builtins avoids timing PowerShell startup under load.
        fs::write(
            cwd.path().join("echo-frame.cmd"),
            concat!(
                "@echo off\r\n",
                "if defined NIGHTWIRE_SYNTHETIC_SECRET exit /b 1\r\n",
                "set /p FRAME=\r\n",
                "set /p EXTRA=\r\n",
                "if defined EXTRA exit /b 2\r\n",
                "echo %FRAME%\r\n",
            ),
        )?;
        let mut cmd = Process::new(
            PathBuf::from(env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe"),
        );
        cmd.env("NIGHTWIRE_SYNTHETIC_SECRET", "test");
        cmd.args(["/d", "/q", "/c", "echo-frame.cmd"]);
        let (input, rx) = tokio::sync::mpsc::unbounded_channel();
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let mut pipe = Pipe::spawn(cmd, &req, rx, tx)?;
        let frame = json!({"type":"echo","prompt":req.prompt});
        pipe.send(frame.clone()).await?;
        input.send(Command::Steer("followup".into(), None)).unwrap();
        pipe.shutdown_input().await?;
        let result =
            tokio::time::timeout(std::time::Duration::from_secs(15), pipe.next()).await??;
        assert_eq!(result, Some(frame));
        assert!(matches!(events.try_recv(),Ok(Event::SteerFailed(s)) if s=="followup"));
        input.send(Command::Stop).unwrap();
        assert!(pipe.next().await?.is_none());
        assert!(matches!(events.try_recv(), Ok(Event::Stopped)));
        Ok(())
    }
}
