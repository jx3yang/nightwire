//! Extract a bounded, numeric snapshot from the authorized session only.
//! Session totals include repeated input and must never feed the gauge.
use super::*;

pub(super) fn attach(result: Result<Value>, sample: Option<Value>) -> Result<Value> {
    let mut page = result?;
    if let Some(snapshot) = sample {
        page["context"] = snapshot;
    }
    Ok(page)
}

pub fn for_lead(lead: &Lead) -> Result<Value> {
    if lead.agent == "koji" {
        return koji::usage(lead);
    }
    let mut file = lead_file(lead)?;
    Ok(sample(&mut file, &lead.agent, &lead.sid, None, 0))
}

fn name(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| {
        !s.is_empty()
            && s.len() <= 128
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._:+-/[]".contains(&b))
    })
}
fn positive(v: &Value) -> Option<u64> {
    v.as_u64().filter(|&n| n > 0)
}
fn observe(out: &mut Value, row: &Value, agent: &str, sid: &str, side: Option<&str>) -> bool {
    if agent == "claude" {
        if row["sessionId"] != sid
            || (row["isSidechain"] == true) != side.is_some()
            || side.is_some_and(|id| row["agentId"] != id)
        {
            return false;
        }
        if (row["type"] == "system" && row["subtype"] == "compact_boundary")
            || row["isCompactSummary"] == true
        {
            out["compacted"] = true.into();
            return true;
        }
        if row["type"] != "assistant"
            || row["isApiErrorMessage"] == true
            || !row["parent_tool_use_id"].is_null()
        {
            return false;
        }
        let m = &row["message"];
        let u = &m["usage"];
        let Some(input) = u["input_tokens"].as_u64() else {
            return false;
        };
        let cached = u["cache_read_input_tokens"].as_u64().unwrap_or_default();
        let created = u["cache_creation_input_tokens"]
            .as_u64()
            .unwrap_or_default();
        let used = input.saturating_add(cached).saturating_add(created);
        if used == 0 {
            return false;
        }
        out["model"] = name(&m["model"]).into();
        out["effort"] = name(&row["perTurnEffort"])
            .or_else(|| name(&row["effort"]))
            .into();
        out["used"] = used.into();
        out["input"] = input.into();
        out["cached"] = cached.into();
        out["cache_write"] = created.into();
        out["output"] = u["output_tokens"].as_u64().into();
        out["window"] = positive(&u["context_window_size"]).into();
        out["compact_at"] = positive(&u["auto_compact_token_limit"]).into();
        return true;
    }

    let p = &row["payload"];
    if row["type"] == "compacted"
        || (row["type"] == "event_msg"
            && (p["type"] == "context_compacted"
                || (p["type"] == "item_completed"
                    && matches!(
                        p["item"]["type"].as_str(),
                        Some("contextCompaction" | "ContextCompaction")
                    ))))
    {
        if out["used"].is_null() {
            out["compacted"] = true.into();
        }
        return true;
    }
    if row["type"] == "turn_context" {
        if out["model"].is_null() {
            out["model"] = name(&p["model"]).into();
        }
        if out["compact_at"].is_null() {
            out["compact_at"] = positive(&p["model_auto_compact_token_limit"]).into();
        }
        return !out["used"].is_null();
    }
    if row["type"] != "event_msg" || p["type"] != "token_count" || !out["used"].is_null() {
        return false;
    }
    let info = &p["info"];
    let last = &info["last_token_usage"];
    let Some(used) = last["total_tokens"].as_u64() else {
        return false;
    };
    out["used"] = used.into();
    out["model"] = name(&info["model"]).into();
    out["window"] = positive(&info["model_context_window"]).into();
    out["compact_at"] = positive(&info["auto_compact_token_limit"])
        .or_else(|| positive(&info["model_auto_compact_token_limit"]))
        .into();
    for (k, label) in [
        ("input_tokens", "input"),
        ("cached_input_tokens", "cached"),
        ("output_tokens", "output"),
        ("reasoning_output_tokens", "reasoning"),
    ] {
        out[label] = last[k].as_u64().into();
    }
    out["cumulative"] = info["total_token_usage"]["total_tokens"].as_u64().into();
    false
}

/// Never cache transcript bytes. Reuse a reading only for an already opened,
/// validated file whose identity, length and modification time still match.
pub fn sample(file: &mut File, agent: &str, sid: &str, side: Option<&str>, first: u64) -> Value {
    use std::sync::{LazyLock, Mutex};
    use std::time::SystemTime;
    type Identity = (String, String, Option<String>, u64);
    type Fingerprint = (SystemTime, SystemTime, u64);
    type Cache = HashMap<Identity, (Fingerprint, Value)>;
    static READINGS: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);
    let fingerprint = |file: &File| {
        let m = file.metadata().ok()?;
        Some((m.created().ok()?, m.modified().ok()?, m.len()))
    };
    let Some(stamp) = fingerprint(file).filter(|_| history::valid(sid)) else {
        return scan(file, agent, sid, side, first);
    };
    let key = (
        agent.to_owned(),
        sid.to_owned(),
        side.map(str::to_owned),
        first,
    );
    if let Some((seen, snapshot)) = READINGS.lock().unwrap().get(&key)
        && *seen == stamp
    {
        return snapshot.clone();
    }
    let result = scan(file, agent, sid, side, first);
    if fingerprint(file) == Some(stamp) {
        let mut cache = READINGS.lock().unwrap();
        if cache.len() >= 128 && !cache.contains_key(&key) {
            cache.clear();
        }
        cache.insert(key, (stamp, result.clone()));
    }
    result
}

// Stop at a compaction boundary, even when the first new sample hasn't arrived.
// Scan backwards to avoid decoding tool output and images in large rollouts.
fn scan(file: &mut File, agent: &str, sid: &str, side: Option<&str>, first: u64) -> Value {
    let mut out = json!({"agent":agent});
    let mut end = file.metadata().map_or(0, |m| m.len());
    let limit = first.max(end.saturating_sub(4 * 1024 * 1024));
    let mut tail = Vec::new();
    let mut chunk = vec![0u8; 32768];
    let mut skip = false;
    while end > limit {
        let pos = limit.max(end.saturating_sub(chunk.len() as u64));
        let block = &mut chunk[..(end - pos) as usize];
        if file
            .seek(SeekFrom::Start(pos))
            .and_then(|_| file.read_exact(block))
            .is_err()
        {
            break;
        }
        let mut right = block.len();
        for left in memchr::memrchr_iter(b'\n', block)
            .map(|n| n + 1)
            .chain(std::iter::once(0))
        {
            let bytes = &block[left..right];
            if left == 0 && pos > first {
                if tail.len() + bytes.len() > 512 * 1024 {
                    skip = true;
                    tail.clear();
                } else if !skip {
                    tail.extend(bytes.iter().rev());
                }
                break;
            }
            if !skip {
                let row = if tail.is_empty() {
                    bytes
                } else {
                    tail.extend(bytes.iter().rev());
                    tail.reverse();
                    &tail[..]
                };
                let has = |s: &[u8]| memchr::memmem::find(row, s).is_some();
                if (has(b"compact")
                    || has(b"Compact")
                    || if agent == "claude" {
                        has(b"\"usage\"")
                    } else {
                        has(b"\"token_count\"") || has(b"\"turn_context\"")
                    })
                    && let Ok(v) = serde_json::from_slice::<Value>(row)
                    && observe(&mut out, &v, agent, sid, side)
                {
                    return out;
                }
            }
            skip = false;
            tail.clear();
            right = left.saturating_sub(1);
        }
        end = pos;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(rows: &str, agent: &str, side: Option<&str>, first: u64) -> Value {
        use std::io::Write;
        let mut f = tempfile::tempfile().unwrap();
        f.write_all(rows.as_bytes()).unwrap();
        sample(&mut f, agent, "s", side, first)
    }
    fn tokens(n: u64) -> Value {
        json!({"type":"event_msg","payload":{"type":"token_count","info":{"model_context_window":258400,
            "last_token_usage":{"total_tokens":n,"input_tokens":n-2,"cached_input_tokens":13,"output_tokens":2},
            "total_token_usage":{"total_tokens":9000000}}}})
    }
    #[test]
    fn cached_reading_changes_on_append_and_never_crosses_a_child_boundary() {
        use std::io::Write;
        let sid = "ee100000-0000-4000-8000-000000000003";
        let mut f = tempfile::tempfile().unwrap();
        writeln!(f, "{}", tokens(10)).unwrap();
        let boundary = f.metadata().unwrap().len();
        assert_eq!(sample(&mut f, "codex", sid, None, 0)["used"], 10);
        f.rewind().unwrap();
        assert_eq!(sample(&mut f, "codex", sid, None, 0)["used"], 10);
        assert!(sample(&mut f, "codex", sid, None, boundary)["used"].is_null());
        f.seek(SeekFrom::End(0)).unwrap();
        writeln!(f, "{}", tokens(20)).unwrap();
        assert_eq!(sample(&mut f, "codex", sid, None, 0)["used"], 20);
        assert_eq!(sample(&mut f, "codex", sid, None, boundary)["used"], 20);
    }
    #[test]
    fn split_rows_partial_writes_and_large_images_do_not_reveal_payloads() {
        let model =
            json!({"type":"turn_context","payload":{"model":"astra","instructions":"secret"}});
        for size in [0, 32765, 32801, 80_123, 600_000] {
            let data = format!(
                "{model}\r\n{}\n{}\n{}\n{{\"type\":\"event_msg\"",
                tokens(90),
                tokens(144640),
                "x".repeat(size)
            );
            let v = parse(&data, "codex", None, 0);
            assert_eq!(v["used"], 144640);
            assert_eq!(v["model"], "astra");
            assert_eq!(v["cumulative"], 9_000_000);
            assert!(!v.to_string().contains("secret"));
        }
    }
    #[test]
    fn compaction_cancels_old_samples_and_a_new_reading_wins() {
        let old = tokens(800).to_string();
        for boundary in [
            json!({"type":"compacted"}),
            json!({"type":"event_msg","payload":{"type":"context_compacted"}}),
        ] {
            let data = format!("{old}\n{boundary}\n");
            let out = parse(&data, "codex", None, 0);
            assert_eq!(out["compacted"], true);
            assert!(out["used"].is_null());
            assert_eq!(
                parse(&format!("{data}{}\n", tokens(20)), "codex", None, 0)["used"],
                20
            );
        }
        let first = old.len() as u64 + 1;
        assert!(parse(&format!("{old}\n{{}}\n"), "codex", None, first)["used"].is_null());
    }
    #[test]
    fn claude_input_includes_cache_once_and_excludes_output_and_other_agents() {
        let row = |s: &str, side: bool, n: u64| {
            json!({"sessionId":s,"isSidechain":side,"agentId":"sub","type":"assistant",
            "message":{"model":"claude-test","content":"private","usage":{"input_tokens":n,"output_tokens":5000,
                "cache_creation_input_tokens":7,"cache_read_input_tokens":20}}})
        };
        let data = format!(
            "{}\n{}\n{}\n",
            row("s", false, 13),
            row("s", true, 99),
            row("other", false, 10)
        );
        let out = parse(&data, "claude", None, 0);
        assert_eq!(out["used"], 40);
        assert_eq!(out["output"], 5000);
        assert!(!out.to_string().contains("private"));
        assert_eq!(parse(&data, "claude", Some("sub"), 0)["used"], 126);
        assert!(parse(&data, "claude", Some("wrong"), 0)["used"].is_null());
        let marker = json!({"type":"system","subtype":"compact_boundary","sessionId":"s"});
        assert!(parse(&format!("{data}{marker}"), "claude", None, 0)["used"].is_null());
    }
}
