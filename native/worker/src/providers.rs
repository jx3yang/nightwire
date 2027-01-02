//! Local provider metadata. Keep transcript text out of Discord discovery.
use super::*;
use nightwire_transcript::koji;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
struct Saved {
    cwd: PathBuf,
    id: String,
    modified: std::time::SystemTime,
}

fn claude(path: &Path, id: &str) -> Result<PathBuf> {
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
    cwd.context("No session metadata")
}
fn scan(agent: &str, target: Option<&str>) -> Result<Vec<Saved>> {
    let home = PathBuf::from(env::var_os("USERPROFILE").context("home")?);
    let (root, ext) = match agent {
        "koji" => (koji::root(&home), "json"),
        "claude" => (home.join(".claude/projects"), "jsonl"),
        _ => anyhow::bail!("Unknown provider"),
    };
    let mut rows = vec![];
    let roots = std::iter::once(root).chain((agent == "koji").then(|| koji::basalt_root(&home)));
    for folder in roots.flat_map(|p| fs::read_dir(p).into_iter().flatten().flatten()) {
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
                "koji" if koji::valid(id) => koji::metadata(&path).map(|(cwd, _)| cwd),
                "claude" if history::valid(id) => claude(&path, id),
                _ => continue,
            };
            if let Ok(cwd) = result {
                rows.push(Saved {
                    cwd,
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
pub fn other(agent: &str) -> Result<Value> {
    Ok(Value::Array(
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
    ))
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
        assert!(claude(&path, "other").is_err());
        assert_eq!(claude(&path, "expected")?, dir.path());
        let snapshot = nightwire_transcript::context::sample(
            &mut fs::File::open(&path)?,
            "claude",
            "expected",
            None,
            0,
        );
        assert_eq!(snapshot["used"], 5);
        assert_eq!(snapshot["output"], 3);
        Ok(())
    }
}
