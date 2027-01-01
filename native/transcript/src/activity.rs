//! Small, structured activity for the authenticated transcript view only.
//! Never forward command lines, script bodies, tool I/O, summaries or reasoning.
use super::*;

fn filename(path: Option<&str>, fallback: &str) -> String {
    let Some(name) = path.and_then(|p| p.rsplit(['/', '\\']).next()).filter(|n| {
        !n.is_empty()
            && n.len() <= 100
            && n.chars()
                .all(|c| c.is_alphanumeric() || " ._-()+".contains(c))
    }) else {
        return fallback.to_owned();
    };
    name.to_owned()
}

fn file_action(verb: &str, path: Option<&str>) -> String {
    format!("{verb} {}", filename(path, "file"))
}

// Only use a known program and subcommand. Shell strings often include entire
// file contents, URLs with credentials, environment assignments and prompts.
fn command(raw: &Value) -> String {
    let parts;
    let input = if let Some(argv) = raw.as_array() {
        parts = argv
            .iter()
            .filter_map(Value::as_str)
            .take(16)
            .collect::<Vec<_>>()
            .join(" ");
        parts.as_str()
    } else {
        raw.as_str().unwrap_or_default()
    };
    let input = input
        .get(..input.floor_char_boundary(input.len().min(4096)))
        .unwrap_or_default();
    let lower = input.to_ascii_lowercase();
    let mut script = lower.as_str();
    for flag in [" -command ", " -c ", " -lc ", " /c "] {
        if let Some((_, body)) = script.split_once(flag) {
            script = body;
            break;
        }
    }
    for segment in script.split([';', '\n', '&', '|']).take(32) {
        let mut words = segment
            .trim_start_matches([' ', '\t', '"', '\'', '('])
            .split_ascii_whitespace();
        let Some(first) = words.next() else {
            continue;
        };
        let program = first
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .trim_end_matches(['"', '\'']);
        let program = program.strip_suffix(".exe").unwrap_or(program);
        let next = words
            .next()
            .unwrap_or_default()
            .trim_end_matches(['"', '\'']);
        match program {
            "cd" | "set-location" | "pushd" | "push-location" | "export" | "set" => continue,
            "rg" | "grep" | "findstr" | "select-string" => return "Searching files".into(),
            "cat" | "get-content" | "head" | "tail" | "type" => return "Reading files".into(),
            "ls" | "dir" | "get-childitem" => return "Listing files".into(),
            "cargo" | "git" | "rustup" | "pnpm" | "npm" | "yarn" | "uv" | "dotnet" | "go"
            | "gh" | "python" | "python3" | "node" | "rustc" | "pytest" | "cmake" | "make"
            | "pip" | "gradle" | "curl" | "build.cmd" => {
                let sub = match next {
                    "test" | "check" | "fmt" | "clippy" | "build" | "status" | "diff" | "push"
                    | "add" | "run" | "commit" | "log" | "show" | "fetch" | "pull" | "switch"
                    | "checkout" | "rev-parse" | "ls-files" | "remote" | "branch" | "version"
                    | "list" | "install" | "lint" | "restore" | "publish" | "pr" | "api"
                    | "--version" => format!(" {next}"),
                    _ => String::new(),
                };
                return format!("{program}{sub}");
            }
            _ => {}
        }
    }
    "Shell command".into()
}

fn summary() -> Value {
    json!({"kind":"compaction","text":"Older context was summarized"})
}
fn tool(label: String, status: &str, shell: bool) -> Value {
    json!({"kind":"tool","text":label,"status":status,"shell":shell})
}

pub(super) fn codex(item: &Value) -> Option<Value> {
    let kind = item["type"].as_str()?;
    let mut shell = false;
    let label = match kind {
        "commandExecution" | "CommandExecution" => {
            shell = true;
            command(&item["command"])
        }
        "fileChange" | "FileChange" => {
            let changes = &item["changes"];
            let (count, path) = if let Some(rows) = changes.as_array() {
                (rows.len(), rows.first().and_then(|r| r["path"].as_str()))
            } else if let Some(map) = changes.as_object() {
                (map.len(), map.keys().next().map(String::as_str))
            } else {
                (0, None)
            };
            if count > 1 {
                format!("Editing {count} files")
            } else {
                file_action("Editing", path)
            }
        }
        "imageView" | "ImageView" => file_action("Viewing", item["path"].as_str()),
        "webSearch" | "WebSearch" => "Searching the web".to_owned(),
        "mcpToolCall" | "McpToolCall" | "dynamicToolCall" | "DynamicToolCall" => {
            format!("Calling {}", filename(item["tool"].as_str(), "a tool"))
        }
        "collabAgentToolCall" | "CollabAgentToolCall" => "Coordinating agents".into(),
        "subAgentActivity" | "SubAgentActivity" => match item["kind"].as_str()? {
            "started" => "Started a subagent",
            "interacted" => "Contacted a subagent",
            "completed" => "Subagent finished",
            "interrupted" => "Subagent interrupted",
            _ => return None,
        }
        .to_owned(),
        "contextCompaction" | "ContextCompaction" => return Some(summary()),
        _ => return None,
    };
    let exit = item["exitCode"]
        .as_i64()
        .or_else(|| item["exit_code"].as_i64());
    let status = match item["status"].as_str() {
        Some("failed" | "Failed" | "declined" | "Declined" | "interrupted" | "Interrupted") => {
            "failed"
        }
        _ if exit.is_some_and(|n| n != 0) => "failed",
        Some("completed" | "Completed") => "done",
        Some("inProgress" | "in_progress" | "InProgress") => "running",
        _ => "recorded",
    };
    let mut row = tool(label, status, shell);
    let duration = item["durationMs"].as_u64().or_else(|| {
        let d = &item["duration"];
        d["secs"]
            .as_u64()?
            .checked_mul(1000)?
            .checked_add(d["nanos"].as_u64()? / 1_000_000)
    });
    if let Some(ms) = duration {
        row["duration_ms"] = ms.into();
    }
    if let Some(code) = exit {
        row["exit"] = code.into();
    }
    Some(row)
}

#[derive(Default)]
pub(super) struct Scan {
    // JSONL is read newest first. Resolve Claude results before the matching call.
    results: HashMap<String, bool>,
    at_tail: bool,
    compaction: bool,
}
impl Scan {
    pub(super) fn new(at_tail: bool) -> Self {
        Self {
            at_tail,
            ..Default::default()
        }
    }
    pub(super) fn rows(
        &mut self,
        agent: &str,
        sid: &str,
        side: Option<&str>,
        v: &Value,
    ) -> Vec<(usize, Value)> {
        let mut rows = Vec::new();
        if agent == "codex" {
            let p = &v["payload"];
            if v["type"] == "event_msg" && p["type"] == "item_completed" && p["thread_id"] == sid {
                if let Some(row) = codex(&p["item"]) {
                    rows.push((0, row));
                }
            } else if v["type"] == "compacted"
                || (v["type"] == "event_msg"
                    && p["type"] == "context_compacted"
                    && p.get("thread_id").is_none_or(|id| id == sid))
            {
                rows.push((0, summary()));
            }
        } else if agent == "claude"
            && v["sessionId"] == sid
            && v["isSidechain"] == side.is_some()
            && side.is_none_or(|id| v["agentId"] == id)
            && v["parent_tool_use_id"].is_null()
        {
            if (v["type"] == "system" && v["subtype"] == "compact_boundary")
                || v["isCompactSummary"] == true
            {
                rows.push((0, summary()));
            } else if v["isMeta"] != true && v["isApiErrorMessage"] != true {
                let message = &v["message"];
                for (idx, block) in message["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .take(256)
                {
                    if v["type"] == "user"
                        && message["role"] == "user"
                        && block["type"] == "tool_result"
                    {
                        if self.results.len() < 1024
                            && let Some(id) =
                                block["tool_use_id"].as_str().filter(|s| s.len() < 200)
                        {
                            self.results.insert(id.into(), block["is_error"] == true);
                        }
                    } else if v["type"] == "assistant"
                        && message["role"] == "assistant"
                        && (v["madeBy"].is_null() || v["madeBy"] == "model")
                        && block["type"] == "tool_use"
                        && let Some(name) = block["name"].as_str()
                    {
                        let input = &block["input"];
                        let path = input["file_path"]
                            .as_str()
                            .or_else(|| input["notebook_path"].as_str());
                        let shell = matches!(name, "Bash" | "PowerShell");
                        let label = match name {
                            "Bash" | "PowerShell" => command(&input["command"]),
                            "Read" => file_action("Reading", path),
                            "Write" => file_action("Writing", path),
                            "Edit" | "MultiEdit" | "NotebookEdit" => file_action("Editing", path),
                            "Glob" | "Grep" => "Searching files".into(),
                            "WebSearch" | "WebFetch" => "Checking the web".into(),
                            "Agent" | "Task" => "Running a subagent".into(),
                            _ => format!("Calling {}", filename(Some(name), "a tool")),
                        };
                        let status =
                            match block["id"].as_str().and_then(|id| self.results.remove(id)) {
                                Some(true) => "failed",
                                Some(false) => "done",
                                None if self.at_tail => "pending",
                                None => "recorded",
                            };
                        rows.push((idx, tool(label, status, shell)));
                    }
                }
            }
        }
        if rows.first().is_some_and(|(_, r)| r["kind"] == "compaction") {
            if self.compaction {
                rows.clear();
            }
            self.compaction = true;
        } else if !rows.is_empty() {
            self.compaction = false;
        }
        if !rows.is_empty() {
            self.at_tail = false;
        }
        rows
    }

    pub(super) fn message(&mut self) {
        self.at_tail = false;
        self.compaction = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn tool_previews_use_only_the_operation_and_result() {
        let cmd = json!({"type":"commandExecution","command":"powershell.exe -NoProfile -Command \"Set-Location C:/private; cargo test --token canary\"","status":"failed","exitCode":3,"durationMs":143,"aggregatedOutput":"canary"});
        let got = codex(&cmd).unwrap();
        assert_eq!(
            got,
            json!({"kind":"tool","shell":true,"text":"cargo test","status":"failed","exit":3,"duration_ms":143})
        );
        let unix = json!({"type":"CommandExecution","command":["bash","-lc","cd /tmp && git diff private_file"],"exit_code":0,"status":"Completed","duration":{"secs":1,"nanos":543000000}});
        let row = codex(&unix).unwrap();
        assert_eq!(row["text"], "git diff");
        assert_eq!(row["duration_ms"], 1543);
        assert_eq!(row["status"], "done");
        let edit =
            json!({"type":"fileChange","changes":[{"path":"D:\\private\\app.rs","diff":"canary"}]});
        assert_eq!(codex(&edit).unwrap()["text"], "Editing app.rs");
        let mcp = json!({"type":"mcpToolCall","tool":"search","arguments":{"query":"canary"},"result":"canary"});
        assert!(!codex(&mcp).unwrap().to_string().contains("canary"));
        for item in [
            "reasoning",
            "Reasoning",
            "system",
            "plan",
            "function_call_output",
        ] {
            assert!(codex(&json!({"type":item,"text":"canary"})).is_none());
        }
    }

    #[test]
    fn codex_index_adds_tools_without_leaking_drafts_or_breaking_paging() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE thread_items(thread_id,rollout_ordinal,created_at_ms,item_type,item_json)")?;
        let insert = |n, row: Value| {
            db.execute(
                "INSERT INTO thread_items VALUES ('s',?,4000,?,?)",
                params![n, row["type"].as_str(), row.to_string()],
            )
        };
        insert(1, json!({"type":"agentMessage","text":"Hello"}))?;
        for i in 2..=164 {
            insert(
                i,
                json!({"type":"commandExecution","status":"completed","command":"git status canary"}),
            )?;
        }
        insert(165, json!({"type":"reasoning","summary":"canary"}))?;
        insert(166, json!({"type":"contextCompaction","summary":"canary"}))?;
        let legacy = items(&db, "s", 0, None, View::lead(false))?;
        assert_eq!(legacy["messages"].as_array().unwrap().len(), 1);
        let latest = items(&db, "s", 0, None, View::lead(true))?;
        assert_eq!(latest["messages"][159]["kind"], "compaction");
        assert_eq!(latest["messages"][0]["mid"], "item:6");
        assert_eq!(latest["messages"][0]["text"], "git status");
        assert!(!latest.to_string().contains("canary"));
        let earlier = items(&db, "s", 1, latest["before"].as_str(), View::branch(true))?;
        assert_eq!(earlier["messages"].as_array().unwrap().len(), 4);
        assert_eq!(earlier["messages"][3]["mid"], "item:5");
        Ok(())
    }

    #[test]
    fn raw_codex_compacted_and_completion_form_one_marker() -> Result<()> {
        let mut file = tempfile::tempfile()?;
        for v in [
            json!({"type":"event_msg","payload":{"type":"item_completed","thread_id":"another","item":{"type":"ImageView","path":"canary.png"}}}),
            json!({"type":"event_msg","payload":{"type":"item_completed","thread_id":"s","item":{"type":"FileChange","changes":{"D:/dir/mod.rs":{"diff":"canary"}}}}}),
            json!({"type":"compacted","payload":{"message":"canary"}}),
            json!({"type":"event_msg","timestamp":"2026-12-30T15:02:00Z","payload":{"thread_id":"s","type":"item_completed","item":{"type":"ContextCompaction"}}}),
            json!({"type":"response_item","payload":{"type":"function_call","name":"canary"}}),
        ] {
            writeln!(file, "{v}")?;
        }
        let len = file.metadata()?.len();
        let result = page(&mut file, 0, len, "codex", "s", None, View::lead(true))?;
        let records = result["messages"].as_array().unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0]["text"], "Editing mod.rs");
        assert_eq!(records[1]["kind"], "compaction");
        assert_eq!(records[1]["timestamp"], "2026-12-30T15:02:00Z");
        assert!(!result.to_string().contains("canary"));
        Ok(())
    }

    #[test]
    fn claude_multiple_calls_results_and_compaction_stay_in_order() -> Result<()> {
        let mut file = tempfile::tempfile()?;
        let use_one = json!({"type":"tool_use","name":"Write","input":{"file_path":"C:/private/main.rs","content":"canary"},"id":"one"});
        let use_two = json!({"type":"tool_use","name":"Bash","input":{"command":"git status --canary"},"id":"two"});
        let assistant = |content: Value| json!({"type":"assistant","message":{"role":"assistant","content":content}});
        for mut row in [
            assistant(
                json!([{"type":"text","text":"Starting."},{"type":"thinking","thinking":"canary"},use_one,use_two]),
            ),
            json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"two","content":"canary","is_error":true},{"type":"tool_result","tool_use_id":"one","content":"canary"}]},"toolUseResult":"canary"}),
            json!({"type":"system","subtype":"compact_boundary","summary":"canary"}),
            json!({"type":"user","isCompactSummary":true,"message":{"role":"user","content":"canary"}}),
            assistant(
                json!([{"type":"tool_use","name":"Read","input":{"file_path":"C:/private/notes.md"},"id":"three"}]),
            ),
        ] {
            row["sessionId"] = "s".into();
            row["isSidechain"] = false.into();
            writeln!(file, "{row}")?;
        }
        let len = file.metadata()?.len();
        let result = page(&mut file, 0, len, "claude", "s", None, View::lead(true))?;
        let items = result["messages"].as_array().unwrap();
        assert_eq!(items.len(), 5);
        assert_eq!(items[0]["text"], "Starting.");
        assert_eq!(items[1]["text"], "Writing main.rs");
        assert_eq!(items[1]["status"], "done");
        assert_eq!(items[2]["status"], "failed");
        assert_ne!(items[1]["mid"], items[2]["mid"]);
        assert_eq!(items[3]["kind"], "compaction");
        assert_eq!(items[4]["status"], "pending");
        assert!(!result.to_string().contains("canary"));
        for (sid, other) in [("s", Some("agent")), ("wrong", None)] {
            assert_eq!(
                page(&mut file, 0, len, "claude", sid, other, View::branch(true))?["messages"],
                json!([])
            );
        }
        Ok(())
    }
}
