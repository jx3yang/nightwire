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
pub const EXE: &str = r"C:\Projects\koji-code\rust\target\release\koji-code.exe";

pub fn installed() -> bool {
    Path::new(EXE).is_file()
}
pub const MISSING: &str = "Koji’s Rust executable is missing. Build koji-code from its rust directory with `cargo build --locked --release`.";

fn bridge() -> Process {
    let mut cmd = Process::new(EXE);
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

// Shared subprocess transport. Koji queues follow-ups, Claude multiplexes stdin.
pub(super) struct Pipe {
    child: Child,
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
        if cmd.as_std().get_program() == EXE {
            cmd.env("KOJI_NIGHTWIRE_EVENTS", "1");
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
        let mut bytes = serde_json::to_vec(&value)?;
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
    pub async fn next(&mut self) -> Result<Option<Value>> {
        loop {
            tokio::select! {
                biased;
                c = self.commands.recv() => match c {
                    Some(Command::Steer(prompt,_)) => self.emit(Event::SteerFailed(prompt))?,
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
                Some(Command::Steer(input, _)) => return Ok(Some(input)),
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
        while let Ok(command) = self.commands.try_recv() {
            match command {
                Command::Steer(input, _) => self.emit(Event::SteerFailed(input))?,
                Command::Images(..) => self.unsupported()?,
                Command::Stop => {}
            }
        }
        self.emit(Event::Answer(answer.trim().into()))
    }
}

async fn converse(
    req: Request,
    commands: UnboundedReceiver<Command>,
    events: UnboundedSender<Event>,
) -> Result<()> {
    ensure!(installed() && req.session.as_deref().is_none_or(valid));
    let data = payload(&req)?;
    let mut pipe = Pipe::spawn(bridge(), &req, commands, events)?;
    pipe.send(data).await?;
    let mut current = None;
    let mut model = req.model;
    let mut window = None;
    while let Some(v) = pipe.next().await? {
        match v["type"].as_str() {
            Some("started") if current.is_none() => {
                let id = v["session"].as_str().context("session missing")?;
                ensure!(valid(id) && req.session.as_deref().is_none_or(|s| s == id));
                current = Some(id.to_owned());
                pipe.emit(Event::Session(id.into()))?;
                window = v["context_window"].as_u64();
                if let Some(name) = v["model"].as_str() {
                    model = Some(name.to_owned());
                    pipe.emit(Event::AgentSettings(
                        model.clone(),
                        v["effort"].as_str().map(str::to_owned),
                    ))?;
                }
            }
            Some("preview") if current.is_some() => pipe.emit(Event::Draft(
                v["text"].as_str().context("missing preview")?.to_owned(),
            ))?,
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
                    let _ = crate::context::save_koji(sid, model.as_deref(), input, window);
                }
                pipe.emit(Event::KojiTiming { elapsed, api })?;
            }
            Some("commentary") if current.is_some() => pipe.emit(Event::Commentary(
                v["text"].as_str().context("missing text")?.to_owned(),
            ))?,
            Some("approval") if current.is_some() => {
                let allow = if v["strict"].as_bool().context("missing policy")? {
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
    converse(req, commands, events).await.map_err(|_| {
        "Koji failed. Check the Rust executable, checkpoint, credentials and Git Bash.".into()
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
        let cmd = bridge();
        assert_eq!(cmd.as_std().get_program(), EXE);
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
