//! Locate only a named Codex session. Read its metadata and leave history to Codex.
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    env,
    fs::{self, File},
    io::{BufRead, BufReader, Read},
    path::{Component, Path, PathBuf},
};

pub fn valid(sid: &str) -> bool {
    sid.len() == 36
        && sid.bytes().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit() && !c.is_ascii_uppercase()
            }
        })
}

pub fn home() -> Result<PathBuf> {
    Ok(PathBuf::from(
        env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .context("Cannot find the local profile.")?,
    )
    .join(".codex"))
}

pub fn regular(path: &Path, directory: bool) -> bool {
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    if directory {
        meta.is_dir()
    } else {
        meta.is_file()
    }
}

// Historical launch receipts can outlive a temporary working directory.
// This check only validates syntax. Never launch an agent from it.
fn recorded_path(raw: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    let raw = raw.strip_prefix(r"\\?\").unwrap_or(raw);
    let path = Path::new(raw);
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        // Reject shares, device paths, and NTFS streams before any filesystem access.
        if !matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
            || raw[2..].contains(':')
            || raw.split(['/', '\\']).any(|s| s.ends_with([' ', '.']))
        {
            return None;
        }
    }
    Some(path.to_owned())
}

pub fn workspace(raw: &str) -> Option<PathBuf> {
    let path = recorded_path(raw)?;
    if !path
        .ancestors()
        .skip(1)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .all(|p| regular(p, true))
        || !regular(&path, true)
    {
        return None;
    }
    Some(path)
}

pub fn metadata(path: &Path, sid: &str) -> Option<PathBuf> {
    let (_, event) = header(path, sid)?;
    workspace(event["payload"]["cwd"].as_str()?)
}

pub(super) fn header(path: &Path, sid: &str) -> Option<(PathBuf, Value)> {
    let mut buf = Vec::new();
    let mut file = BufReader::new(File::open(path).ok()?.take(1024 * 1024));
    if file.read_until(b'\n', &mut buf).ok()? >= 1024 * 1024 {
        return None;
    }
    let event: Value = serde_json::from_slice(&buf).ok()?;
    let meta = &event["payload"];
    if event["type"] != "session_meta" || meta["id"] != sid || meta["source"].is_object() {
        return None;
    }
    Some((recorded_path(meta["cwd"].as_str()?)?, event))
}

pub fn locate(sid: &str) -> Result<PathBuf> {
    find(&home()?.join("sessions"), sid)
}

fn find(root: &Path, sid: &str) -> Result<PathBuf> {
    ensure!(valid(sid), "Use a complete lowercase Codex session UUID.");
    let mut dirs = vec![root.to_owned()];
    for len in [4, 2, 2] {
        let mut next = Vec::new();
        for dir in dirs {
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name.len() == len
                    && name.as_encoded_bytes().iter().all(u8::is_ascii_digit)
                    && regular(&entry.path(), true)
                {
                    next.push(entry.path());
                }
            }
        }
        dirs = next;
    }
    let suffix = format!("-{sid}.jsonl");
    let mut found = None;
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !name.starts_with("rollout-")
                || !name.ends_with(&suffix)
                || !regular(&entry.path(), false)
            {
                continue;
            }
            if let Some(cwd) = metadata(&entry.path(), sid) {
                ensure!(
                    found.as_ref().is_none_or(|old| old == &cwd),
                    "Ambiguous session ID."
                );
                found = Some(cwd);
            }
        }
    }
    found.context("No matching local Codex session with an available workspace.")
}

// Best effort. Codex is authoritative if the lock is absent or unsupported.
pub fn occupied(agent: &str, sid: &str) -> bool {
    match agent {
        "codex" => busy(sid),
        "claude" if valid(sid) => env::var_os("USERPROFILE")
            .is_some_and(|root| claude_open(&PathBuf::from(root).join(".claude/sessions"), sid)),
        _ => false,
    }
}

fn claude_open(root: &Path, sid: &str) -> bool {
    fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            let path = entry.path();
            if path.extension().is_none_or(|s| s != "json") || !regular(&path, false) {
                return false;
            }
            let Some(record) = fs::read(path)
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            else {
                return false;
            };
            record["sessionId"] == sid
                && record["pid"]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .and_then(process_start)
                    .is_some_and(|start| {
                        record["procStart"]
                            .as_str()
                            .and_then(|s| s.parse::<u64>().ok())
                            == Some(start)
                    })
        })
}

fn process_start(pid: u32) -> Option<u64> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, FILETIME},
        System::Threading::{
            GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        },
    };
    let [mut born, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: the handle is query-only and closed once, all four output buffers are valid.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let ok = GetProcessTimes(h, &mut born, &mut exit, &mut kernel, &mut user);
        let mut code = 0;
        let active = GetExitCodeProcess(h, &mut code) != 0 && code == 259; // STILL_ACTIVE
        CloseHandle(h);
        (ok != 0 && active)
            .then_some((u64::from(born.dwHighDateTime) << 32) | u64::from(born.dwLowDateTime))
    }
}

pub fn busy(sid: &str) -> bool {
    valid(sid)
        && home()
            .is_ok_and(|root| locked(&root.join("thread-writer-locks").join(format!("{sid}.lock"))))
}

fn locked(path: &Path) -> bool {
    regular(path, false)
        && File::open(path)
            .is_ok_and(|file| matches!(file.try_lock_shared(), Err(fs::TryLockError::WouldBlock)))
}

pub fn files() -> Result<Vec<(std::time::SystemTime, String, PathBuf)>> {
    files_in(&home()?)
}
pub(super) fn files_in(root: &Path) -> Result<Vec<(std::time::SystemTime, String, PathBuf)>> {
    let mut dirs = vec![root.join("sessions")];
    for length in [4, 2, 2] {
        let mut next = vec![];
        for dir in dirs {
            for e in fs::read_dir(dir).into_iter().flatten().flatten() {
                let name = e.file_name();
                if name.len() == length
                    && name.as_encoded_bytes().iter().all(u8::is_ascii_digit)
                    && regular(&e.path(), true)
                {
                    next.push(e.path());
                }
            }
        }
        dirs = next;
    }
    let mut rows = vec![];
    for dir in dirs {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = e.path();
            if path.extension().is_some_and(|ext| ext == "jsonl")
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                && stem.starts_with("rollout-")
                && let Some(id) = stem.get(stem.len().saturating_sub(36)..)
                && valid(id)
                && regular(&path, false)
                && let Ok(time) = e.metadata().and_then(|m| m.modified())
            {
                rows.push((time, id.to_owned(), path));
            }
        }
    }
    rows.sort_unstable_by(|a, b| b.cmp(a));
    Ok(rows)
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const ID: &str = "00000000-0000-0000-0000-000000000001";
    #[test]
    fn claude_registry_ignores_stale_pids() -> Result<()> {
        let root = tempfile::tempdir()?;
        let pid = std::process::id();
        let start = process_start(pid).unwrap();
        for (stamp, expected) in [(start, true), (start - 1, false)] {
            fs::write(
                root.path().join("entry.json"),
                json!({"sessionId":ID,"pid":pid,"procStart":stamp.to_string()}).to_string(),
            )?;
            assert_eq!(claude_open(root.path(), ID), expected);
            assert!(!claude_open(root.path(), "another"));
        }
        Ok(())
    }
    #[test]
    fn synthetic_session() -> Result<()> {
        let tmp = env::temp_dir().join(format!(
            "nw-history-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        fs::create_dir(&tmp)?;
        let day = tmp.join("2026/12/25");
        fs::create_dir_all(&day)?;
        let path = day.join(format!("rollout-demo-{ID}.jsonl"));
        let mut data = json!({"type":"session_meta","payload":{"id":ID,"cwd":tmp.canonicalize()?,"source":"cli"}});
        fs::write(&path, format!("{data}\nnot a transcript"))?;
        assert_eq!(find(&tmp, ID)?.canonicalize()?, tmp.canonicalize()?);
        assert!(find(&tmp, "../bad").is_err());
        data["payload"]["source"] = json!({"subagent":"test"});
        fs::write(&path, data.to_string())?;
        assert!(find(&tmp, ID).is_err());
        data["payload"]["source"] = json!("cli");
        data["payload"]["id"] = json!("mismatch");
        fs::write(&path, data.to_string())?;
        assert!(find(&tmp, ID).is_err());
        let lock = tmp.join("dummy.lock");
        assert!(!locked(&lock));
        assert!(!lock.exists());
        let writer = File::create(&lock)?;
        writer.try_lock()?;
        assert!(locked(&lock));
        drop(writer);
        assert!(!locked(&lock));
        fs::remove_file(lock)?;
        fs::remove_file(path)?;
        fs::remove_dir(&day)?;
        fs::remove_dir(day.parent().unwrap())?;
        fs::remove_dir(tmp.join("2026"))?;
        fs::remove_dir(tmp)?;
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn no_device_or_network_paths() {
        for path in [
            r"\\?\UNC\host\folder",
            r"\\host\folder",
            r"\\.\C:\folder",
            r"C:\dir:stream",
            r"relative",
        ] {
            assert!(workspace(path).is_none());
        }
    }
}
