//! One non-interactive Claude Code stream-json turn. Follow-ups stay in the queue.
use crate::koji::{Pipe, paths};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use nightwire_agent::{Access, Command, Event, Request};
use serde_json::{Value, json};
use std::path::PathBuf;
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

fn valid(sid: &str) -> bool {
    sid.len() == 36
        && sid.bytes().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit() && !c.is_ascii_uppercase()
            }
        })
}
pub fn locate(sid: &str) -> Result<PathBuf> {
    ensure!(valid(sid));
    crate::providers::locate(sid, "claude")
}

fn args(req: &Request) -> Result<Vec<String>> {
    let mut args: Vec<String> = [
        "-p",
        "--verbose",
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
        ensure!(matches!(
            e.as_str(),
            "low" | "medium" | "high" | "xhigh" | "max" | "ultracode"
        ));
        args.extend(["--effort".into(), e.clone()]);
    }
    if let Some(sid) = &req.session {
        ensure!(valid(sid));
        args.extend(["--resume".into(), sid.clone()]);
    }
    Ok(args)
}

async fn input(req: &Request) -> Result<Value> {
    let mut items = Vec::new();
    for path in &req.images {
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .context("image extension")?;
        let data = STANDARD.encode(tokio::fs::read(path).await?);
        items.push(json!({"type":"image","source":{"type":"base64","media_type":format!("image/{ext}"),"data":data}}));
    }
    items.push(json!({"type":"text","text":req.prompt}));
    Ok(json!({"type":"user","message":{"role":"user","content":items}}))
}

async fn converse(
    req: Request,
    commands: UnboundedReceiver<Command>,
    events: UnboundedSender<Event>,
) -> Result<()> {
    let mut cmd = tokio::process::Command::new(program().context("Claude CLI unavailable")?);
    cmd.args(args(&req)?);
    let data = input(&req).await?;
    let mut pipe = Pipe::spawn(cmd, &req, commands, events)?;
    pipe.send(data).await?;
    pipe.shutdown_input().await?;
    let mut current = req.session.clone();
    while let Some(v) = pipe.next().await? {
        match v["type"].as_str() {
            Some("system") if v["subtype"] == "init" => {
                let id = v["session_id"].as_str().context("missing session")?;
                ensure!(valid(id) && current.as_deref().is_none_or(|s| s == id));
                current = Some(id.to_owned());
                pipe.emit(Event::Session(id.into()))?;
            }
            Some("assistant") => pipe.emit(Event::Progress("Claude is working.".into()))?,
            Some("result") => {
                ensure!(v["subtype"] == "success" && v["is_error"] != true);
                let id = v["session_id"].as_str().context("missing session")?;
                ensure!(valid(id) && current.as_deref().is_none_or(|s| s == id));
                let answer = v["result"].as_str().context("missing result")?;
                pipe.emit(Event::Session(id.into()))?;
                return pipe.finish(answer);
            }
            _ => {}
        }
    }
    Ok(())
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
        let data = input(&r).await.unwrap();
        assert_eq!(data["message"]["content"][0]["source"]["data"], "aGVsbG8=");
        assert_eq!(data["message"]["content"][1]["text"], r.prompt);
    }
}
