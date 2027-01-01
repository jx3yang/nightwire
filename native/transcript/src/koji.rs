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
    let path = root(&profile)
        .join(folder)
        .join(format!("{}.json", lead.sid));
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

fn project(data: &Value, before: Option<&str>, timeline: bool) -> Result<Value> {
    let rows = data["history"].as_array().context("Missing Koji history")?;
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
        let row = if let Some(t) = tool {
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
        } else {
            let Some((role, text)) = visible(&rows[index]) else {
                continue;
            };
            json!({"role":role,"text":text,"mid":format!("koji:{index}")})
        };
        let text = row["text"].as_str().unwrap_or_default();
        if page.len() >= 60 || bytes + text.len() > 1024 * 1024 {
            next = Some(format!("item:{}", i + 1));
            break;
        }
        bytes += text.len();
        page.push(row);
    }
    page.reverse();
    Ok(json!({"messages":page,"before":next,"timeline":true}))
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
