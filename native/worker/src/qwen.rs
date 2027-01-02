//! Qwen Code headless mode, pinned to Basalt's loopback endpoint.
use crate::{
    history::valid,
    koji::{Pipe, paths},
};
use anyhow::{Context, Result, ensure};
use nightwire_agent::{Access, Command, Event, Request};
use std::{env, path::PathBuf};
use tokio::{
    process::Command as Process,
    sync::mpsc::{UnboundedReceiver, UnboundedSender},
};

fn command(req: &Request) -> Result<Process> {
    ensure!(
        req.images.is_empty()
            && req.model.as_deref().is_none_or(|s| s == "qwen4")
            && req.effort.is_none()
    );
    let cli = PathBuf::from(env::var_os("APPDATA").context("profile")?)
        .join("npm/node_modules/@qwen-code/qwen-code/cli-entry.js");
    let node = paths()
        .into_iter()
        .map(|p| p.join("node.exe"))
        .find(|p| p.is_file())
        .context("Node.js")?;
    let mut cmd = Process::new(node);
    cmd.arg(cli).args([
        "--auth-type",
        "openai",
        "--openai-base-url",
        "http://127.0.0.1:18212/v1",
        "--openai-api-key",
        "local",
        "--model",
        "qwen4",
        "--output-format",
        "stream-json",
        "--telemetry=false",
        "--safe-mode",
        "--chat-recording",
        "--approval-mode",
        match req.access {
            Access::ReadOnly => "plan",
            Access::FullHost => "yolo",
            Access::WorkspaceWrite | Access::WorkspaceOnline => "auto-edit",
        },
    ]);
    if let Some(id) = &req.session {
        ensure!(valid(id));
        cmd.arg("--resume").arg(id);
    }
    Ok(cmd)
}
async fn converse(
    req: Request,
    rx: UnboundedReceiver<Command>,
    tx: UnboundedSender<Event>,
) -> Result<()> {
    let mut pipe = Pipe::spawn(command(&req)?, &req, rx, tx)?;
    pipe.write_input(req.prompt.into_bytes()).await?;
    pipe.shutdown_input().await?;
    let mut session = req.session;
    while let Some(v) = pipe.next().await? {
        if !v["parent_tool_use_id"].is_null() {
            continue;
        }
        if v["type"] == "system" && v["subtype"] == "init" || v["type"] == "result" {
            let id = v["session_id"].as_str().context("session")?;
            ensure!(valid(id) && session.as_deref().is_none_or(|s| s == id));
            session = Some(id.into());
            pipe.emit(Event::Session(id.into()))?;
        }
        if v["type"] == "assistant"
            && v["message"]["content"]
                .as_array()
                .is_some_and(|a| a.iter().any(|b| b["type"] == "tool_use"))
        {
            pipe.emit(Event::Progress("Qwen Code is using a tool".into()))?;
        }
        if v["type"] == "result" {
            ensure!(v["is_error"] == false && v["subtype"] == "success");
            return pipe.finish(v["result"].as_str().context("answer")?);
        }
    }
    Ok(())
}
pub async fn run(
    req: Request,
    rx: UnboundedReceiver<Command>,
    tx: UnboundedSender<Event>,
) -> Result<(), String> {
    converse(req, rx, tx).await.map_err(|_| {
        "Qwen Code failed. Check Node.js, Qwen Code and local Basalt on port 18212.".into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires local Qwen Code and Basalt"]
    async fn basalt_resume() -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join("word.txt"), "apricot")?;
        let mut session = None;
        for prompt in [
            "Use the file reader to read word.txt here. Remember its contents as our codeword. Reply with just the codeword.",
            "Repeat the codeword from my previous message.",
        ] {
            let (_keep, rx) = tokio::sync::mpsc::unbounded_channel();
            let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
            converse(
                Request {
                    cwd: dir.path().into(),
                    session: session.clone(),
                    prompt: prompt.into(),
                    access: Access::ReadOnly,
                    model: Some("qwen4".into()),
                    effort: None,
                    images: vec![],
                },
                rx,
                tx,
            )
            .await?;
            let mut answered = false;
            while let Some(e) = events.recv().await {
                match e {
                    Event::Session(s) => session = Some(s),
                    Event::Answer(s) => answered = s.to_lowercase().contains("apricot"),
                    _ => {}
                }
            }
            ensure!(session.is_some() && answered);
        }
        Ok(())
    }
}
