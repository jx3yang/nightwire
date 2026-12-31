//! Local provider metadata. Keep transcript text out of Discord discovery.
use super::*;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
struct Saved {
    cwd: PathBuf,
    id: String,
    usage: Option<String>,
    modified: std::time::SystemTime,
}

fn koji(path: &Path) -> Result<(PathBuf, Option<String>)> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptUnprotectData},
    };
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
    let usage = &value["usage"];
    Ok((
        cwd,
        usage["input_tokens"]
            .as_u64()
            .zip(usage["output_tokens"].as_u64())
            .map(|(i, o)| format!("Koji · API session total · {i} input · {o} output tokens")),
    ))
}
fn claude(path: &Path, id: &str, detail: bool) -> Result<(PathBuf, Option<String>)> {
    use std::io::{Seek, SeekFrom};
    let file = fs::File::open(path)?;
    let mut cwd = None;
    for line in BufReader::new((&file).take(2 * 1024 * 1024))
        .lines()
        .take(64)
    {
        let event: Value = serde_json::from_str(&line?)?;
        if let Some(raw) = event["cwd"].as_str() {
            ensure!(event["sessionId"] == id && event["isSidechain"] != true);
            cwd = history::workspace(raw);
            break;
        }
    }
    let cwd = cwd.context("No session metadata")?;
    let mut usage = None;
    let mut last = None;
    if detail {
        let mut file = file;
        file.seek(SeekFrom::Start(
            file.metadata()?.len().saturating_sub(2048 * 1024),
        ))?;
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            let Ok(event) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if event["type"] != "assistant"
                || event["sessionId"] != id
                || event["isSidechain"] == true
            {
                continue;
            }
            let msg = &event["message"];
            let data = &msg["usage"];
            if data["input_tokens"].as_u64().is_none() {
                continue;
            }
            let used = [
                "input_tokens",
                "cache_read_input_tokens",
                "cache_creation_input_tokens",
                "output_tokens",
            ]
            .iter()
            .fold(0u64, |n, k| {
                n.saturating_add(data[*k].as_u64().unwrap_or(0))
            });
            let model = msg["model"]
                .as_str()
                .filter(|s| {
                    s.len() <= 64
                        && s.bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"._:-+".contains(&c))
                })
                .unwrap_or("Claude");
            let effort = event["perTurnEffort"]
                .as_str()
                .or_else(|| event["effort"].as_str())
                .filter(|s| crate::claude::level(s))
                .map(|v| format!(" / {v} effort"))
                .unwrap_or_default();
            last = Some((model.to_string(), effort, used));
        }
        if let Some((model, effort, used)) = last {
            let context = crate::commands::catalog::Catalog::window(&model)
                .map(|max| format!("~{:.1}% of {max} context", 100.0 * used as f64 / max as f64))
                .unwrap_or_else(|| "window unknown".to_owned());
            usage = Some(format!("{model}{effort} / {used} tokens / {context}"));
        }
    }
    Ok((cwd, usage))
}
fn scan(agent: &str, target: Option<&str>) -> Result<Vec<Saved>> {
    let home = PathBuf::from(env::var_os("USERPROFILE").context("home")?);
    let (root, ext) = match agent {
        "koji" => (
            env::var_os("XDG_STATE_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".local/state"))
                .join("koji-code"),
            "json",
        ),
        "claude" => (home.join(".claude/projects"), "jsonl"),
        _ => anyhow::bail!("Unknown provider"),
    };
    let mut rows = vec![];
    for folder in fs::read_dir(root).into_iter().flatten().flatten() {
        if !history::regular(&folder.path(), true) {
            continue;
        }
        for entry in fs::read_dir(folder.path()).into_iter().flatten().flatten() {
            let path = entry.path();
            let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if target.is_some_and(|sid| sid != id)
                || path.extension().is_none_or(|e| e != ext)
                || !history::regular(&path, false)
            {
                continue;
            }
            let result = match agent {
                "koji" if id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()) => {
                    koji(&path)
                }
                "claude" if history::valid(id) => claude(&path, id, target.is_some()),
                _ => continue,
            };
            if let Ok((cwd, usage)) = result {
                rows.push(Saved {
                    cwd,
                    usage,
                    id: id.into(),
                    modified: entry.metadata()?.modified()?,
                });
            }
        }
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.modified));
    Ok(rows)
}
pub fn locate(sid: &str, agent: &str) -> Result<PathBuf> {
    let mut rows = scan(agent, Some(sid))?;
    ensure!(rows.len() == 1);
    Ok(rows.remove(0).cwd)
}
pub fn other(args: &[&str]) -> Result<Value> {
    match args {
        [agent] => Ok(Value::Array(
            scan(agent, None)?
                .into_iter()
                .map(|r| {
                    json!([
                        r.id,
                        r.cwd.file_name().unwrap_or_default().to_string_lossy(),
                        r.modified
                            .duration_since(std::time::UNIX_EPOCH)
                            .ok()
                            .map(|t| t.as_secs())
                    ])
                })
                .collect(),
        )),
        [agent, sid, cwd] => Ok(json!(
            scan(agent, Some(sid))?
                .into_iter()
                .find(|r| r.cwd == Path::new(cwd))
                .and_then(|r| r.usage)
        )),
        _ => anyhow::bail!("Invalid history request"),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn claude_session_scope() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("log");
        let row = json!({"cwd":dir.path(),"type":"assistant","sessionId":"expected","message":{"model":"local","usage":{"input_tokens":5,"output_tokens":3}}});
        fs::write(&path, row.to_string())?;
        assert!(claude(&path, "other", true).is_err());
        assert!(
            claude(&path, "expected", true)?
                .1
                .unwrap()
                .contains("8 tokens")
        );
        Ok(())
    }
}
