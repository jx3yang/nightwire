//! Only public message records. Keep tool results, internal prompts and
//! reasoning outside both the chat renderer and the Discord mirror.
use super::*;

pub type CodexFiles = std::sync::OnceLock<Vec<(std::time::SystemTime, String, PathBuf)>>;

pub fn resolve(agent: &str, sid: &str, cwd: &Path, index: &CodexFiles) -> Option<PathBuf> {
    if !history::valid(sid) {
        return None;
    }
    if agent == "codex" {
        let mut paths = index
            .get_or_init(|| history::files().unwrap_or_default())
            .iter()
            .filter(|(_, id, _)| id == sid);
        let path = &paths.next()?.2;
        return (paths.next().is_none() && history::metadata(path, sid)? == cwd)
            .then(|| path.clone());
    }
    let root = PathBuf::from(env::var_os("USERPROFILE")?).join(".claude/projects");
    let mut paths = fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| history::regular(p, true))
        .map(|p| p.join(format!("{}.jsonl", sid)))
        .filter(|p| history::regular(p, false));
    let path = paths.next()?;
    if paths.next().is_some() {
        return None;
    }
    (claude_workspace(&path, sid)? == cwd).then_some(path)
}

pub(super) fn claude_workspace(path: &Path, sid: &str) -> Option<PathBuf> {
    for line in BufReader::new(fs::File::open(path).ok()?.take(2097152))
        .lines()
        .take(64)
    {
        let v: Value = serde_json::from_str(&line.ok()?).ok()?;
        if let Some(raw) = v["cwd"].as_str() {
            return (v["sessionId"] == sid && v["isSidechain"] == false)
                .then(|| history::workspace(raw))
                .flatten();
        }
    }
    None
}

/// Public Codex async prompts have no pending RPC. Copy only their display
/// fields, never a tool's arguments or arbitrary Markdown from the message.
pub(super) fn suggestions(
    row: &mut Value,
    item: &Value,
    text: &mut String,
    page_bytes: &mut usize,
) {
    if item["delivery"] != "async"
        || !matches!(item["type"].as_str(), Some("agentMessage" | "AgentMessage"))
    {
        return;
    }
    let Some(items) = item["questions"].as_array() else {
        return;
    };
    let mut questions = Vec::new();
    let mut bytes = 0;
    for q in items {
        let Some(title) = q["title"].as_str().filter(|s| !s.trim().is_empty()) else {
            return;
        };
        let options = match &q["options"] {
            Value::Null => &[][..],
            Value::Array(values) => values.as_slice(),
            _ => return,
        };
        bytes += title.len() + 2;
        for option in options {
            let Some(label) = option.as_str().filter(|s| !s.trim().is_empty()) else {
                return;
            };
            bytes += label.len() + 3;
        }
        // Keep malformed metadata from multiplying the bounded transcript page.
        if bytes > 100_000 {
            return;
        }
        questions.push(json!({"title":title,"options":options}));
    }
    if questions
        .iter()
        .any(|q| q["options"].as_array().is_some_and(|a| !a.is_empty()))
    {
        if text.trim().is_empty() {
            text.clear();
            for question in &questions {
                if !text.is_empty() {
                    text.push_str("\n\n");
                }
                text.push_str(question["title"].as_str().unwrap_or_default());
                for option in question["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    text.push_str("\n- ");
                    text.push_str(option);
                }
            }
        }
        *page_bytes += bytes;
        row["questions"] = questions.into();
    }
}

pub fn visible_message(
    agent: &str,
    sid: &str,
    sidechain: Option<&str>,
    v: &Value,
) -> Option<(bool, String)> {
    if agent == "codex" {
        // response_item duplicates event_msg and also carries system context.
        if v["type"] != "event_msg" {
            return None;
        }
        let p = &v["payload"];
        if p["type"] == "item_completed" {
            if p["thread_id"] != sid {
                return None;
            }
            let item = &p["item"];
            let user = match item["type"].as_str()? {
                "UserMessage" => true,
                "AgentMessage" => false,
                _ => return None,
            };
            let text = item["content"]
                .as_array()?
                .iter()
                .filter(|c| matches!(c["type"].as_str(), Some("text" | "Text")))
                .filter_map(|c| c["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n");
            return Some((user, text.trim().to_owned()));
        }
        let user = match p["type"].as_str()? {
            "user_message" => true,
            "agent_message" => false,
            _ => return None,
        };
        return Some((user, p["message"].as_str()?.trim().to_owned()));
    }
    if v["sessionId"] != sid
        || v["isSidechain"] != sidechain.is_some()
        || sidechain.is_some_and(|id| v["agentId"] != id)
        || v["isMeta"] == true
        || v["isCompactSummary"] == true
        || v["isApiErrorMessage"] == true
        || !v["parent_tool_use_id"].is_null()
    {
        return None;
    }
    let m = &v["message"];
    let (user, content) = match v["type"].as_str()? {
        "user" if m["role"] == "user" && v["toolUseResult"].is_null() => (true, &m["content"]),
        "assistant"
            if m["role"] == "assistant" && (v["madeBy"].is_null() || v["madeBy"] == "model") =>
        {
            (false, &m["content"])
        }
        // Mid-turn Claude prompts are stored here instead of in a user row.
        // Queue bookkeeping can repeat the text, and task notifications share
        // this attachment type. Neither is a user message.
        "attachment"
            if agent == "claude" && sidechain.is_none() && v["toolUseResult"].is_null() =>
        {
            let a = &v["attachment"];
            if a["type"] != "queued_command"
                || a["commandMode"] != "prompt"
                || a["rowSource"] != "local"
                || a["isMeta"] == true
                || !a["origin"].is_null()
            {
                return None;
            }
            (true, &a["prompt"])
        }
        _ => return None,
    };
    let text = if let Some(s) = content.as_str() {
        s.to_owned()
    } else {
        let blocks = content.as_array()?;
        if user && blocks.iter().any(|b| b["type"] == "tool_result") {
            return None;
        }
        blocks
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    let text = text.trim();
    if user
        && [
            "<system-reminder>",
            "<task-notification>",
            "<local-command-",
            "<command-name>",
            "<teammate-message",
        ]
        .iter()
        .any(|start| text.starts_with(start))
    {
        return None;
    }
    Some((user, text.into()))
}

#[test]
fn only_local_claude_prompts_are_visible_steers() {
    let row = json!({
        "type":"attachment","sessionId":"root","isSidechain":false,
        "attachment":{"type":"queued_command","commandMode":"prompt","rowSource":"local",
            "prompt":[{"type":"text","text":"hello"},{"type":"text","text":"world"}]}
    });
    let read = |v: &Value| visible_message("claude", "root", None, v);
    assert_eq!(read(&row), Some((true, "hello\n\nworld".into())));
    for (path, value) in [
        ("/type", json!("queue-operation")),
        ("/sessionId", json!("another")),
        ("/isSidechain", json!(true)),
        ("/attachment/type", json!("environment")),
        ("/attachment/commandMode", json!("task-notification")),
        ("/attachment/rowSource", json!("recorded")),
        ("/attachment/prompt", json!("<system-reminder>hidden")),
        (
            "/attachment/prompt",
            json!([{"type":"tool_result"},{"type":"text","text":"hidden"}]),
        ),
    ] {
        let mut changed = row.clone();
        *changed.pointer_mut(path).unwrap() = value;
        assert!(read(&changed).is_none(), "{path}");
    }
    for key in ["origin", "isMeta"] {
        let mut changed = row.clone();
        changed["attachment"][key] = true.into();
        assert!(read(&changed).is_none());
    }
    let mut child = row;
    child["agentId"] = "child".into();
    child["isSidechain"] = true.into();
    assert!(visible_message("claude", "root", Some("child"), &child).is_none());
}
