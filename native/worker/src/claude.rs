//! One non-interactive Claude Code stream-json turn.
use crate::koji::{Pipe, paths};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use nightwire_agent::Receipt;
use nightwire_agent::{Access, Command, Event, Request};
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, time::Instant};

pub const LEVELS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
pub fn level(s: &str) -> bool {
    LEVELS.contains(&s)
}
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

fn program() -> Option<PathBuf> {
    paths()
        .iter()
        .map(|dir| dir.join("claude.exe"))
        .find(|exe| exe.is_file())
}
pub fn installed() -> bool {
    program().is_some()
}

use crate::history::valid;
pub fn locate(sid: &str) -> Result<PathBuf> {
    ensure!(valid(sid));
    crate::providers::locate(sid, "claude")
}

fn args(req: &Request) -> Result<Vec<String>> {
    let mut args: Vec<String> = [
        "-p",
        "--verbose",
        "--include-partial-messages",
        "--replay-user-messages",
        "--output-format",
        "stream-json",
        "--input-format",
        "stream-json",
    ]
    .map(String::from)
    .into();
    if req.access == Access::FullHost {
        args.extend(["--permission-mode", "bypassPermissions"].map(String::from));
    } else {
        let read = req.access == Access::ReadOnly;
        let tools = if read {
            "Read,Glob,Grep"
        } else {
            "Read,Glob,Grep,Edit,Write"
        };
        args.extend(
            [
                "--restricted",
                "--disable-slash-commands",
                "--disallowedTools",
                "mcp__*",
                "--tools",
                tools,
                "--permission-mode",
                if read { "dontAsk" } else { "acceptEdits" },
            ]
            .map(String::from),
        );
    }
    if let Some(m) = &req.model {
        ensure!(
            m.len() <= 128
                && m.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                && m.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_.:+/[]-".contains(&c))
        );
        args.extend(["--model".into(), m.clone()]);
    }
    if let Some(e) = &req.effort {
        ensure!(level(e));
        args.extend(["--effort".into(), e.clone()]);
    }
    if let Some(sid) = &req.session {
        ensure!(valid(sid));
        args.extend(["--resume".into(), sid.clone()]);
    }
    Ok(args)
}

async fn input(prompt: &str, images: &[PathBuf]) -> Result<Value> {
    let mut items = Vec::new();
    for path in images {
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .context("image extension")?;
        let data = STANDARD.encode(tokio::fs::read(path).await?);
        items.push(json!({"type":"image","source":{"type":"base64","media_type":format!("image/{ext}"),"data":data}}));
    }
    items.push(json!({"type":"text","text":prompt}));
    Ok(json!({"type":"user","message":{"role":"user","content":items}}))
}

async fn converse(
    req: Request,
    commands: UnboundedReceiver<Command>,
    events: UnboundedSender<Event>,
) -> Result<()> {
    let mut cmd = tokio::process::Command::new(program().context("Claude CLI unavailable")?);
    cmd.args(args(&req)?);
    let data = input(&req.prompt, &req.images).await?;
    let mut pipe = Pipe::spawn(cmd, &req, commands, events)?;
    pipe.send(data).await?;
    stream(&mut pipe, req.session).await
}

fn uuid() -> Result<String> {
    let mut b = [0; 16];
    getrandom::fill(&mut b).map_err(|_| anyhow::anyhow!("random ID unavailable"))?;
    b[6] = (b[6] & 15) | 64;
    b[8] = (b[8] & 63) | 128;
    let hex = format!("{:032x}", u128::from_be_bytes(b));
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

/// Lives in the Discord process so legacy runners can also report activity.
/// Count signals, never infer a completed task or expose tool inputs.
#[derive(Default)]
pub struct Activity {
    last_post: std::time::Duration,
    signals: u64,
    legacy_announced: bool,
}
impl Activity {
    pub fn observe(&mut self, event: &Event, elapsed: std::time::Duration) -> Option<String> {
        match event {
            Event::Commentary(_) | Event::PeerCommentary(..) => {
                self.last_post = elapsed;
                self.signals = 0;
            }
            Event::Progress(text) => {
                self.signals += 1;
                let legacy = text == "Claude is working.";
                if legacy && !self.legacy_announced {
                    self.legacy_announced = true;
                    self.last_post = elapsed;
                    self.signals = 0;
                    return Some("Activity report: this turn is still on an older runner. Claude reported activity, but this runner cannot forward its progress text. New turns use the updated integration.".into());
                }
                let secs = elapsed.saturating_sub(self.last_post).as_secs();
                if secs >= 180 {
                    let n = std::mem::take(&mut self.signals);
                    self.last_post = elapsed;
                    let label = match text.as_str() {
                        "Reading files..."
                        | "Running a command..."
                        | "Editing files..."
                        | "Searching files..."
                        | "Running a subagent..."
                        | "Checking the web..."
                        | "Updating the plan..."
                        | "Using a tool..."
                        | "Subagent working..."
                        | "Subagent reported back."
                        | "Compacting context..."
                        | "Writing a response..." => text.as_str(),
                        _ => "Waiting for the next response.",
                    };
                    return Some(format!(
                        "Activity report: {n} signals in the last {}m. Latest: {label}",
                        secs / 60
                    ));
                }
            }
            _ => {}
        }
        None
    }
}

#[derive(Default)]
struct Display {
    pending: Vec<String>,
    model: Option<String>,
    effort: Option<String>,
    started: bool,
    last_child_update: Option<Instant>,
    streamed_tool: Option<String>,
}
impl Display {
    fn activity(&mut self, v: &Value, mut emit: impl FnMut(Event) -> Result<()>) -> Result<()> {
        if !v["parent_tool_use_id"].is_null() {
            // Child text and settings belong to a different conversation.
            if matches!(v["type"].as_str(), Some("assistant" | "tool_progress"))
                && self
                    .last_child_update
                    .is_none_or(|t| t.elapsed().as_secs() >= 15)
            {
                self.last_child_update = Some(Instant::now());
                emit(Event::Progress("Subagent working...".into()))?;
            }
            return Ok(());
        }
        let msg = &v["message"];
        let kind = v["type"].as_str().unwrap_or("");
        if kind == "assistant" || (kind == "system" && v["subtype"] == "init") {
            let m = msg["model"]
                .as_str()
                .or_else(|| v["model"].as_str())
                .filter(|s| crate::commands::valid_model(s));
            let e = v["perTurnEffort"]
                .as_str()
                .or_else(|| v["effort"].as_str())
                .filter(|e| level(e));
            if m.is_some_and(|s| Some(s) != self.model.as_deref())
                || e.is_some_and(|s| Some(s) != self.effort.as_deref())
            {
                if let Some(m) = m {
                    self.model = Some(m.into())
                }
                if let Some(e) = e {
                    self.effort = Some(e.into())
                }
                emit(Event::AgentSettings(
                    self.model.clone(),
                    self.effort.clone(),
                ))?;
            }
        }
        match kind {
            "stream_event" => {
                let ev = &v["event"];
                if ev["type"] == "message_start" {
                    // Another lead response means any earlier text was intermediate.
                    self.flush(&mut emit)?;
                    self.streamed_tool = None;
                    self.started = false
                }
                if ev["delta"]["type"] == "text_delta" && !self.started {
                    self.started = true;
                    emit(Event::TextStarted)?;
                    emit(Event::Progress("Writing a response...".into()))?;
                }
                if ev["type"] == "content_block_start" && ev["content_block"]["type"] == "tool_use"
                {
                    self.streamed_tool = ev["content_block"]["id"].as_str().map(str::to_owned);
                    self.tool(&ev["content_block"]["name"], &mut emit)?;
                }
            }
            "assistant" if v["is_error"] != true && v["error"].is_null() => {
                for block in msg["content"].as_array().into_iter().flatten() {
                    if block["type"] == "text"
                        && let Some(t) = block["text"]
                            .as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    {
                        self.pending.push(t.into());
                    }
                    if block["type"] == "tool_use"
                        && !self
                            .streamed_tool
                            .take()
                            .is_some_and(|id| block["id"] == id)
                    {
                        self.tool(&block["name"], &mut emit)?
                    }
                }
                if msg["stop_reason"] == "tool_use" {
                    self.flush(&mut emit)?
                }
            }
            "tool_progress" => self.tool(&v["tool_name"], &mut emit)?,
            "system" => match v["subtype"].as_str() {
                Some("status") if v["status"] == "compacting" => {
                    emit(Event::Progress("Compacting context...".into()))?
                }
                Some("task_started" | "task_progress") => {
                    emit(Event::Progress("Subagent working...".into()))?
                }
                Some("task_notification") => {
                    emit(Event::Progress("Subagent reported back.".into()))?
                }
                _ => {}
            },
            _ => {}
        }
        Ok(())
    }
    fn flush(&mut self, emit: &mut impl FnMut(Event) -> Result<()>) -> Result<()> {
        if !self.pending.is_empty() {
            emit(Event::Commentary(
                std::mem::take(&mut self.pending).join("\n\n"),
            ))?
        }
        Ok(())
    }
    fn tool(&mut self, name: &Value, emit: &mut impl FnMut(Event) -> Result<()>) -> Result<()> {
        self.flush(emit)?;
        let label = match name.as_str() {
            Some("Read") => "Reading files",
            Some("Bash" | "PowerShell") => "Running a command",
            Some("Edit" | "Write" | "NotebookEdit") => "Editing files",
            Some("Glob" | "Grep") => "Searching files",
            Some("Agent" | "Task") => "Running a subagent",
            Some("WebSearch" | "WebFetch") => "Checking the web",
            Some("TodoWrite" | "TaskUpdate" | "TaskCreate") => "Updating the plan",
            _ => "Using a tool",
        };
        emit(Event::Progress(format!("{label}...")))
    }
}

fn rejected_window(v: &Value) -> Option<u64> {
    let info = &v["rate_limit_info"];
    if info["status"] != "rejected" || info["rateLimitType"] != "five_hour" {
        return None;
    }
    info["resetsAt"].as_u64()
}

async fn stream(pipe: &mut Pipe, mut current: Option<String>) -> Result<()> {
    let mut reset = None;
    let mut display = Display::default();
    let mut pending = HashMap::<String, Receipt>::new();
    // Claude may return a result before it starts a follow-up received
    // during final text. Keep stdin available for the queued continuation.
    let mut queued = std::collections::HashSet::<String>::new();
    let mut answer: Option<String> = None;
    loop {
        tokio::select! {
            cmd=pipe.commands.recv()=>{
                let (prompt,images,message)=match cmd{
                    Some(Command::Steer(p,m))=>(p,vec![],m),
                    Some(Command::Images(p,i,m))=>(p,i,m),
                    _=>return pipe.emit(Event::Stopped),
                };
                if answer.is_some(){
                    if images.is_empty(){pipe.emit(Event::SteerFailed(prompt))?}
                    else{pipe.emit(Event::Commentary("Claude finished before the files arrived. Please resend.".into()))?}
                    continue
                }
                let sent=Instant::now();
                let id=uuid()?;
                let mut data=input(&prompt,&images).await?;
                data["uuid"]=json!(id);
                pipe.send(data).await?;
                let receipt=Receipt{client_id:format!("claude:{id}"),message,accepted:Some(crate::epoch() as u64),recorded:None,sent};
                pipe.emit(Event::Steered(receipt.clone()))?;
                pending.insert(id,receipt);
            }
            line=pipe.lines.next_line()=>{
                let Some(line)=line? else{
                    return pipe.finish(&answer.context("missing Claude result")?)
                };
                let v:Value=serde_json::from_str(&line)?;
                if !v["parent_tool_use_id"].is_null(){
                    display.activity(&v,|event|pipe.emit(event))?;
                    continue
                }
                if (v["type"]=="system" && v["subtype"]=="init") || v["type"]=="result"{
                    let id=v["session_id"].as_str().context("missing session")?;
                    ensure!(valid(id) && current.as_deref().is_none_or(|s|s==id));
                    current=Some(id.into());
                    pipe.emit(Event::Session(id.into()))?;
                }
                if v["type"]=="command_lifecycle" && current.is_some() && v["session_id"].as_str()==current.as_deref()
                    && let Some(id)=v["command_uuid"].as_str() {
                    match v["state"].as_str(){
                        Some("queued") if pending.contains_key(id)=>{queued.insert(id.to_owned());}
                        Some("started"|"completed"|"cancelled"|"failed")=>{queued.remove(id);}
                        _=>{}
                    }
                }
                if v["type"]=="user" && v["session_id"].as_str()==current.as_deref() && current.is_some()
                    && let Some(id)=v["uuid"].as_str() && let Some(mut r)=pending.remove(id){
                    queued.remove(id);
                    r.recorded=Some(crate::epoch() as u64);
                    pipe.emit(Event::Steered(r))?;
                }
                if v["type"]=="rate_limit_event"{reset=rejected_window(&v);}
                if v["type"]=="result"{
                    if v["is_error"]==true && let Some(at)=reset.filter(|t|*t>crate::epoch() as u64 && *t<=crate::epoch() as u64+18300){
                        return pipe.emit(Event::FiveHourLimit(at))
                    }
                    reset=None;
                    ensure!(v["subtype"]=="success" && v["is_error"]!=true);
                    let text=v["result"].as_str().context("missing result")?;
                    display.pending.clear();
                    if !queued.is_empty() && answer.is_none(){
                        pipe.emit(Event::Commentary(text.into()))?;
                        pipe.emit(Event::Progress("Claude queued your follow-up. Waiting for it to start...".into()))?;
                        continue
                    }
                    // Older CLIs without command events can still emit another result after EOF.
                    if let Some(first)=answer.replace(text.into()){pipe.emit(Event::Commentary(first))?}
                    else{pipe.shutdown_input().await?}
                }else{display.activity(&v,|event|pipe.emit(event))?}
            }
        }
    }
}

pub async fn run(
    req: Request,
    commands: UnboundedReceiver<Command>,
    events: UnboundedSender<Event>,
) -> Result<(), String> {
    converse(req, commands, events)
        .await
        .map_err(|_| "Claude failed. Check the local CLI version, login and session.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn req() -> Request {
        Request {
            access: Access::ReadOnly,
            prompt: "private input".into(),
            session: None,
            model: None,
            effort: None,
            images: vec![],
            cwd: PathBuf::new(),
        }
    }
    #[test]
    fn activity_reports_are_bounded_and_reset_after_commentary() {
        let mut state = Activity::default();
        let mut observe = |t, evt| state.observe(&evt, std::time::Duration::from_secs(t));
        let legacy = || Event::Progress("Claude is working.".into());
        assert!(observe(1, legacy()).unwrap().contains("older runner"));
        assert!(observe(2, legacy()).is_none());
        assert!(observe(180, Event::Commentary("update".into())).is_none());
        assert!(observe(181, legacy()).is_none());
        let report = observe(360, Event::Progress("private".into())).unwrap();
        assert!(!report.contains("private"));
        assert!(report.contains("2 signals"));
        assert!(observe(361, legacy()).is_none());
        assert!(
            observe(540, Event::Progress("Editing files...".into()))
                .unwrap()
                .contains("Editing files")
        );
    }

    #[test]
    fn visible_text_and_tools_only() -> Result<()> {
        let mut display = Display::default();
        let mut events = vec![];
        for v in [
            json!({"type":"system","subtype":"init","model":"claude-example","effort":"medium"}),
            json!({"type":"assistant","parent_tool_use_id":"hidden","message":{"content":[{"type":"text","text":"private"}]}}),
            json!({"type":"stream_event","event":{"delta":{"type":"thinking_delta","thinking":"private"}}}),
            json!({"type":"assistant","message":{"content":[{"type":"thinking","thinking":"private"},{"type":"text","text":"Checking tests."}]}}),
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"private"}}]}}),
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"Final."}]}}),
        ] {
            display.activity(&v, |e| {
                events.push(e);
                Ok(())
            })?;
        }
        assert!(
            matches!(events.as_slice(),[Event::AgentSettings(Some(m),Some(e)),Event::Progress(child),Event::Commentary(t),Event::Progress(p)] if child=="Subagent working..." && m=="claude-example" && e=="medium" && t=="Checking tests." && p=="Running a command...")
        );
        Ok(())
    }

    #[test]
    fn stream_keeps_intermediate_text_and_reports_each_tool_once() -> Result<()> {
        let mut d = Display::default();
        let mut events = vec![];
        for v in [
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"Earlier response"}]}}),
            json!({"type":"stream_event","event":{"type":"message_start"}}),
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"Checking"}]}}),
            json!({"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"tool_use","id":"a","name":"Read"}}}),
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"a","name":"Read"}]}}),
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"Final"}]}}),
        ] {
            d.activity(&v, |e| {
                events.push(e);
                Ok(())
            })?;
        }
        assert!(
            matches!(events.as_slice(),[Event::Commentary(a),Event::Commentary(b),Event::Progress(c)] if a=="Earlier response" && b=="Checking" && c=="Reading files...")
        );
        Ok(())
    }

    #[tokio::test]
    async fn live_pipe_correlates_replay_and_drains_late_results() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut r = req();
        r.cwd = tmp.path().to_owned();
        let mut cmd = tokio::process::Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            r#"
          $id='11111111-1111-4111-8111-111111111111'
          @{type='system';subtype='init';session_id=$id}|ConvertTo-Json -Compress
          $m=[Console]::ReadLine()|ConvertFrom-Json
          if ($m.message.content[0].type -ne 'image') {exit 1}
          @{type='user';uuid='other';session_id=$id}|ConvertTo-Json -Compress
          @{type='command_lifecycle';state='queued';command_uuid=$m.uuid;session_id=$id}|ConvertTo-Json -Compress
          @{type='result';session_id=$id;subtype='success';result='first'}|ConvertTo-Json -Compress
          @{type='user';uuid=$m.uuid;session_id=$id}|ConvertTo-Json -Compress
          $next=[Console]::ReadLine()|ConvertFrom-Json
          if ($null -eq $next.uuid) {exit 2}
          @{type='user';uuid=$next.uuid;session_id=$id}|ConvertTo-Json -Compress
          @{type='result';session_id=$id;subtype='success';result='second'}|ConvertTo-Json -Compress
          [void][Console]::In.ReadToEnd()
        "#,
        ]);
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (out, mut events) = tokio::sync::mpsc::unbounded_channel();
        let mut pipe = Pipe::spawn(cmd, &r, rx, out)?;
        let image = r.cwd.join("sample.png");
        std::fs::write(&image, b"synthetic")?;
        tx.send(Command::Images("question".into(), vec![image], Some(123)))
            .unwrap();
        let (copy, mut observed) = tokio::sync::mpsc::unbounded_channel();
        let drive = async {
            while let Some(e) = events.recv().await {
                if matches!(e, Event::Commentary(_)) {
                    tx.send(Command::Steer("change".into(), Some(124))).unwrap();
                }
                let done = matches!(e, Event::Answer(_));
                copy.send(e).unwrap();
                if done {
                    break;
                }
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            tokio::try_join!(stream(&mut pipe, None), async {
                drive.await;
                Ok(())
            })
        })
        .await??;
        let mut receipts = vec![];
        let mut text = vec![];
        while let Ok(e) = observed.try_recv() {
            match e {
                Event::Steered(r) => receipts.push(r),
                Event::Commentary(s) => text.push(format!("update {s}")),
                Event::Answer(s) => text.push(s),
                _ => {}
            }
        }
        assert_eq!(text, ["update first", "second"]);
        assert_eq!(receipts.len(), 4);
        // Both sends can precede either replay. Match the original Discord message.
        for mid in [123, 124] {
            let pair = receipts
                .iter()
                .filter(|r| r.message == Some(mid))
                .collect::<Vec<_>>();
            assert_eq!(pair.len(), 2);
            assert_eq!(pair[0].client_id, pair[1].client_id);
            assert!(pair[0].recorded.is_none() && pair[1].recorded.is_some());
        }
        assert_ne!(
            receipts.first().unwrap().client_id,
            receipts.last().unwrap().client_id
        );
        Ok(())
    }

    #[test]
    fn only_rejected_five_hour_windows_trigger_resume() {
        let event = |status: &str, kind: &str| json!({"rate_limit_info":{"status":status,"rateLimitType":kind,"resetsAt":123}});
        assert_eq!(rejected_window(&event("rejected", "five_hour")), Some(123));
        assert_eq!(
            rejected_window(&event("allowed_warning", "five_hour")),
            None
        );
        assert_eq!(rejected_window(&event("rejected", "seven_day")), None);
    }
    #[test]
    fn cli_policy() {
        let mut r = req();
        let read = args(&r).unwrap();
        assert!(!read.contains(&r.prompt));
        assert!(read.contains(&"dontAsk".into()));
        assert!(!read.contains(&"bypassPermissions".into()));
        r.access = Access::FullHost;
        assert!(args(&r).unwrap().contains(&"bypassPermissions".into()));
        r.model = Some("--other-flag".into());
        assert!(args(&r).is_err());
    }
    #[tokio::test]
    async fn attachment() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("sample.jpeg");
        std::fs::write(&path, b"hello").unwrap();
        let mut r = req();
        r.images.push(path);
        let data = input(&r.prompt, &r.images).await.unwrap();
        assert_eq!(data["message"]["content"][0]["source"]["data"], "aGVsbG8=");
        assert_eq!(data["message"]["content"][1]["text"], r.prompt);
    }
}
