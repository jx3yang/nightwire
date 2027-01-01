//! During a desktop-only upgrade an older host may return a text-only page.
//! Only enrich an already authorized, local provider page. Every public chat
//! row must match the host verbatim. A different cursor space, changed binding
//! or racing append leaves the original response intact.
use super::*;

pub fn eligible(request: &Value, reply: &Value) -> bool {
    request["op"] == "read"
        && request["timeline"] == true
        && reply.get("timeline").is_none()
        && (reply["source"] == "provider" && request["source"] == "provider"
            || reply["state"] == "Subagent"
                && request["id"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("child:")))
        && reply["messages"].as_array().is_some_and(|m| !m.is_empty())
}

pub fn enrich(file: &Path, request: &Value, reply: &mut Value) -> Result<()> {
    ensure!(eligible(request, reply));
    let id = field(request, "id")?;
    let (tid, child) = if let Some(pair) = id.strip_prefix("child:") {
        let (root, child) = pair.split_once(':').context("Invalid branch")?;
        (root, Some(child))
    } else {
        (id.strip_prefix("linked:").unwrap_or(id), None)
    };
    ensure!(!tid.is_empty() && tid.bytes().all(|b| b.is_ascii_digit()));
    ensure!(history::regular(file, false));
    let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let lead = db.query_row(
        "SELECT t.agent,t.session,t.cwd FROM threads t JOIN discord_cursor c ON c.tid=t.id
        WHERE t.id=? AND t.agent IN ('codex','claude') AND t.session IS NOT NULL",
        [tid],
        |row| {
            Ok(Lead {
                tid: tid.into(),
                agent: row.get(0)?,
                sid: row.get(1)?,
                cwd: PathBuf::from(row.get::<_, String>(2)?),
            })
        },
    )?;
    drop(db);
    let before = request["before"].as_str();
    let rich = match child {
        Some(sid) => child_page(lead, sid, before, true)?,
        None => lead_page(lead, before, true)?,
    };
    merge(reply, rich)
}

fn merge(reply: &mut Value, mut rich: Value) -> Result<()> {
    let approved = reply["messages"].as_array().context("No authorized page")?;
    let rows = rich["messages"].as_array().context("No local page")?;
    let mut chat = rows.iter().rev().filter(|v| v["kind"].is_null()).peekable();
    ensure!(chat.peek().is_some());
    let mut original = approved.iter().rev();
    for row in chat {
        let prev = original.next().context("Different page")?;
        ensure!(
            row["mid"].is_string()
                && row["mid"] == prev["mid"]
                && row["role"] == prev["role"]
                && row["text"] == prev["text"]
        );
    }
    ensure!(rich["before"].is_string() || original.next().is_none());
    reply["messages"] = rich["messages"].take();
    reply["before"] = rich["before"].take();
    reply["timeline"] = true.into();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_authorized_local_text_page_can_gain_activity() {
        let request = json!({"op":"read","id":"linked:1","source":"provider","timeline":true});
        let mut reply = json!({"messages":[{"mid":"item:5","role":"You","text":"go"}],"owned":true,"state":"Running","source":"provider"});
        assert!(eligible(&request, &reply));
        for (key, value) in [
            ("source", json!("discord")),
            ("timeline", json!(true)),
            ("messages", json!([])),
        ] {
            let mut other = reply.clone();
            other[key] = value;
            assert!(!eligible(&request, &other));
        }
        let rich = json!({"messages":[{"mid":"item:5","role":"You","text":"go"},{"mid":"item:6","kind":"tool","text":"cargo test"}],"state":"Idle","before":"item:5"});
        for (key, value) in [("mid", "line:5"), ("text", "unrelated"), ("role", "Claude")] {
            let mut other = rich.clone();
            other["messages"][0][key] = value.into();
            assert!(merge(&mut reply, other).is_err());
            assert_eq!(reply["messages"].as_array().unwrap().len(), 1);
        }
        assert!(merge(&mut reply, json!({"messages":[rich["messages"][1]]})).is_err());
        merge(&mut reply, rich).unwrap();
        assert_eq!(reply["messages"][1]["kind"], "tool");
        assert_eq!(reply["before"], "item:5");
        assert_eq!(reply["state"], "Running");
        assert_eq!(reply["owned"], true);
        assert!(!eligible(&request, &reply));
    }
}
