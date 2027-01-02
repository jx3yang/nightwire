//! Read the current user's existing Koji checkpoints. Only public chat
//! messages enter a desktop page. No plaintext checkpoint is written.
use super::*;
use sha2::{Digest, Sha256};
pub(super) fn checkpoint(path: &Path) -> Result<(PathBuf, Value)> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptUnprotectData},
    };
    ensure!(
        history::regular(path, false)
            && path.ancestors().skip(1).all(|p| history::regular(p, true))
    );
    let mut data = fs::read(path)?;
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len().try_into()?,
        pbData: data.as_mut_ptr(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // DPAPI allocates the output buffer for this user. Copy before releasing it.
    let value: Value = unsafe {
        ensure!(CryptUnprotectData(&input, null_mut(), null(), null(), null(), 1, &mut out) != 0);
        let parsed =
            serde_json::from_slice(std::slice::from_raw_parts(out.pbData, out.cbData as usize));
        LocalFree(out.pbData.cast());
        parsed?
    };
    ensure!(value["version"] == 1);
    let raw = field(&value, "cwd")?;
    ensure!(
        path.parent()
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
            == Some(format!("{:x}", Sha256::digest(raw.as_bytes())).as_str())
    );
    let cwd = history::workspace(raw).context("Folder unavailable")?;
    Ok((cwd, value))
}

pub fn metadata(path: &Path) -> Result<(PathBuf, Option<String>)> {
    let (cwd, value) = checkpoint(path)?;
    let usage = &value["usage"];
    Ok((
        cwd,
        usage["input_tokens"]
            .as_u64()
            .zip(usage["output_tokens"].as_u64())
            .map(|(i, o)| format!("Koji · API session total · {i} input · {o} output tokens")),
    ))
}

pub fn valid(sid: &str) -> bool {
    sid.len() == 32 && sid.bytes().all(|c| c.is_ascii_hexdigit())
}

pub fn root(home: &Path) -> PathBuf {
    env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/state"))
        .join("koji-code")
}

pub fn basalt_root(home: &Path) -> PathBuf {
    root(home).with_file_name("koji-basalt").join("koji-code")
}
pub fn is_basalt(cwd: &Path, sid: &str) -> bool {
    valid(sid)
        && env::var_os("USERPROFILE").is_some_and(|home| {
            let folder = format!("{:x}", Sha256::digest(cwd.as_os_str().as_encoded_bytes()));
            basalt_root(Path::new(&home))
                .join(folder)
                .join(format!("{sid}.json"))
                .is_file()
        })
}

pub(super) fn visible(item: &Value) -> Option<(&'static str, String)> {
    if !matches!(item["type"].as_str(), None | Some("message")) {
        return None;
    }
    let role = match item["role"].as_str()? {
        "user" => "You",
        "assistant" => "Koji",
        _ => return None,
    };
    let content = &item["content"];
    let text = if let Some(s) = content.as_str() {
        s.to_owned()
    } else {
        content
            .as_array()?
            .iter()
            .filter(|v| {
                matches!(
                    v["type"].as_str(),
                    Some("input_text" | "output_text" | "text")
                )
            })
            .filter_map(|v| v["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    };
    (!text.trim().is_empty()).then(|| (role, bounded(&text)))
}

pub(super) fn describe(path: &Path) -> Result<(PathBuf, String)> {
    let (cwd, value) = checkpoint(path)?;
    let title = value["history"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| v["role"] == "user")
        .find_map(visible)
        .map(|(_, s)| label(s.trim()))
        .unwrap_or_default();
    Ok((cwd, title))
}

fn read(lead: &Lead) -> Result<Value> {
    ensure!(valid(&lead.sid));
    let profile = PathBuf::from(env::var_os("USERPROFILE").context("Missing profile")?);
    let folder = format!(
        "{:x}",
        Sha256::digest(lead.cwd.to_str().context("Missing workspace")?.as_bytes())
    );
    let base = if is_basalt(&lead.cwd, &lead.sid) {
        basalt_root(&profile)
    } else {
        root(&profile)
    };
    let path = base.join(folder).join(format!("{}.json", lead.sid));
    let (cwd, data) = checkpoint(&path)?;
    ensure!(cwd == lead.cwd);
    Ok(data)
}

fn snapshot(data: &Value) -> Value {
    json!({"agent":"koji","model":data["model"].as_str().filter(|s|s.len()<=128 && s.bytes().all(|c|c.is_ascii_alphanumeric() || b"._-:/".contains(&c))),
        "used":data["last_usage"]["input_tokens"].as_u64(),
        "window":data["context_window"].as_u64(),
        "cumulative_input":data["usage"]["input_tokens"].as_u64(),
        "cumulative_output":data["usage"]["output_tokens"].as_u64()})
}
pub(super) fn usage(lead: &Lead) -> Result<Value> {
    Ok(snapshot(&read(lead)?))
}
pub(super) fn page(lead: &Lead, before: Option<&str>, timeline: bool) -> Result<Value> {
    let data = read(lead)?;
    context::attach(
        project(&data, before, timeline),
        before.is_none().then(|| snapshot(&data)),
    )
}

// Keep only the receipt ID. The host verifies it against this chat's outbox.
fn mail_receipt(item: &Value) -> Option<String> {
    if item["type"] != "function_call_output" {
        return None;
    }
    let raw = item["output"].as_str()?;
    if !raw.contains("request_id") {
        return None;
    }
    let result: Value = serde_json::from_str(raw).ok()?;
    if result["exit_code"] != 0 {
        return None;
    }
    let text = result["output"].as_str()?;
    let reply: Value = serde_json::from_str(text[text.find('{')?..].trim()).ok()?;
    let key = reply["request_id"].as_str()?;
    (reply["status"].is_string() && reply["id"].is_string() && valid(key)).then(|| key.into())
}

fn project(data: &Value, before: Option<&str>, timeline: bool) -> Result<Value> {
    let rows = data["history"].as_array().context("Missing Koji history")?;
    let meta: std::collections::HashMap<_, _> = data["history_meta"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| Some((m["history_index"].as_u64()? as usize, m)))
        .collect();
    let mut items: Vec<_> = (0..rows.len()).map(|i| (i, None)).collect();
    if timeline && let Some(tools) = data["tool_records"].as_array() {
        for tool in tools {
            if let Some(i) = tool["history_index"]
                .as_u64()
                .filter(|n| *n <= rows.len() as u64)
            {
                items.push((i as usize, Some(tool)));
            }
        }
        items.sort_by_key(|(i, tool)| (*i, tool.is_none()));
    }
    let end = before
        .map(|s| {
            s.strip_prefix("item:")
                .context("Invalid cursor")?
                .parse::<usize>()
                .context("Invalid cursor")
        })
        .transpose()?
        .unwrap_or(items.len());
    ensure!(end <= items.len());
    let mut page = vec![];
    let mut next = None;
    let mut bytes = 0;
    for i in (0..end).rev() {
        let (index, tool) = items[i];
        let mut row = if let Some(t) = tool {
            let Some(id) = t["id"].as_str().filter(|s| !s.is_empty() && s.len() <= 128) else {
                continue;
            };
            let Some(label) = t["summary"].as_str().filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            let status = match t["status"].as_str() {
                Some("running") => "running",
                Some("completed") => "done",
                _ => "failed",
            };
            json!({"kind":"tool","text":label.chars().take(200).collect::<String>(),"shell":t["name"]=="bash","mid":format!("koji-tool:{id}"),"duration_ms":t["duration_ms"].as_u64(),"status":status})
        } else if timeline && rows[index]["type"] == "compaction" {
            json!({"kind":"compaction","text":"Older context was compacted","mid":format!("koji:{index}")})
        } else if let Some(key) = mail_receipt(&rows[index]) {
            json!({"koji_mail":key})
        } else {
            let Some((role, text)) = visible(&rows[index]) else {
                continue;
            };
            json!({"role":role,"text":text,"mid":format!("koji:{index}")})
        };
        if let Some(m) = tool.or_else(|| meta.get(&index).copied()) {
            if let Some(ms) = m["unix_ms"].as_u64().filter(|n| *n > 0) {
                row["unix"] = json!(ms / 1000);
            }
            if tool.is_none() {
                if let Some(id) = m["id"].as_str().filter(|v| {
                    !v.is_empty()
                        && v.len() <= 128
                        && v.bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"-_:.".contains(&c))
                }) {
                    row["mid"] = json!(format!("koji:msg:{id}"));
                }
                if row["role"] == "You"
                    && let Some(input) = m["input_id"].as_str().filter(|s| valid(s))
                {
                    row["_koji_input"] = json!(format!("koji:{input}"));
                }
            }
        }
        let text = row["text"].as_str().unwrap_or_default();
        if page.len() >= 60 || bytes + text.len() > 1024 * 1024 {
            next = Some(format!("item:{}", i + 1));
            break;
        }
        bytes += text.len();
        page.push(row);
    }
    page.reverse();
    let mut anchors = json!({});
    let mut pos = 0;
    page.retain(|row| {
        if let Some(key) = row["koji_mail"].as_str() {
            anchors[key] = json!(pos);
            false
        } else {
            pos += 1;
            true
        }
    });
    Ok(json!({"messages":page,"before":next,"timeline":true,"koji_mail":anchors}))
}

#[test]
fn timed_rows_expose_only_safe_compaction_marker_and_exact_input() {
    let data = json!({"history":[{"role":"user","content":"one"},{"type":"compaction","encrypted_content":"secret"}],
        "history_meta":[{"history_index":0,"unix_ms":123456,"id":"msg-1","input_id":"b".repeat(32)}],
        "tool_records":[{"history_index":1,"id":"a","unix_ms":133456,"summary":"Checking","status":"completed"}]});
    let mut p = project(&data, None, true).unwrap();
    assert_eq!(
        take_inputs(&mut p),
        vec![format!("koji:{}", "b".repeat(32))]
    );
    assert_eq!(p["messages"][0]["mid"], "koji:msg:msg-1");
    assert_eq!(p["messages"][0]["unix"], 123);
    assert_eq!(p["messages"][1]["unix"], 133);
    assert_eq!(p["messages"][2]["kind"], "compaction");
    assert!(!p.to_string().contains("secret"));
}

#[test]
fn outgoing_mail_has_position_but_no_tool_output() {
    let id = "a".repeat(32);
    let response = json!({"id":"recipient","status":"steering","request_id":id,"private":"secret"});
    let output = json!({"exit_code":0,"output":format!("{id}\r\n{response}\n")});
    let data = json!({"history":[{"role":"user","content":"one"},{"type":"function_call_output","output":output.to_string()},{"role":"user","content":"two"}]});
    let page = project(&data, None, true).unwrap();
    assert_eq!(page["koji_mail"][&id], 1);
    assert_eq!(page["messages"].as_array().unwrap().len(), 2);
    assert!(!page.to_string().contains("secret"));
}
#[test]
fn checkpoints_only_project_conversation_rows() {
    let data = json!({"history":[{"role":"user","content":[{"type":"input_text","text":"start"}]},
        {"type":"function_call_output","role":"assistant","content":"ignore"},
        {"role":"developer","content":"ignore"},
        {"role":"assistant","type":"message","content":[{"type":"output_text","text":"done"}]}]});
    let page = project(&data, None, true).unwrap();
    assert_eq!(page["messages"].as_array().unwrap().len(), 2);
    let mut saved = data.clone();
    saved["tool_records"] = json!([{"name":"bash","summary":"Checking files","id":"a","history_index":1,"status":"completed","output":"secret"}]);
    let detailed = project(&saved, None, true).unwrap();
    assert_eq!(detailed["messages"][1]["kind"], "tool");
    assert_eq!(detailed["messages"][2], page["messages"][1]);
    assert!(!detailed.to_string().contains("secret"));
    assert_eq!(
        project(&saved, None, false).unwrap()["messages"],
        page["messages"]
    );
    assert_eq!(page["messages"][1]["text"], "done");
    assert!(!page.to_string().contains("ignore"));
    assert!(project(&data, Some("item:99"), true).is_err());
}
