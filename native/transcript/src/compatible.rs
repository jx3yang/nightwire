//! During a desktop-only upgrade an older host may return a text-only page.
//! Only enrich an already authorized, local provider page. Every public chat
//! row must match the host verbatim. A different cursor space, changed binding
//! or racing append leaves the original response intact.
use super::*;
pub mod desktop;

pub fn eligible(request: &Value, reply: &Value) -> bool {
    request["op"] == "read"
        && request["timeline"] == true
        // A host from the first timeline release has tool rows but no
        // working directory or image references. The transport has already
        // checked that this local host didn't advertise image support.
        && (reply.get("timeline").is_none()
            || (reply["timeline"] == true && reply.get("cwd").is_none()
                && reply["messages"].as_array().is_some_and(|rows|
                    rows.iter().all(|row| row.get("pictures").is_none()))))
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
    let (lead, child) = binding(file, id)?;
    let before = request["before"].as_str();
    let rich = match child {
        Some(sid) => child_page(lead, sid, before, true)?,
        None => lead_page(lead, before, true)?,
    };
    merge(reply, rich)
}
pub fn picture(file: &Path, id: &str, mid: &str, index: usize) -> Result<Vec<u8>> {
    let (lead, child) = if desktop::external(id) {
        desktop::binding(id)?
    } else {
        binding(file, id)?
    };
    pictures::read(lead, child, mid, index)
}
fn binding<'a>(file: &Path, id: &'a str) -> Result<(Lead, Option<&'a str>)> {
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
    Ok((lead, child))
}

fn merge(reply: &mut Value, mut rich: Value) -> Result<()> {
    let approved = reply["messages"].as_array().context("No authorized page")?;
    let rows = rich["messages"].as_array().context("No local page")?;
    let mut chat = rows.iter().rev().filter(|v| v["kind"].is_null()).peekable();
    ensure!(chat.peek().is_some());
    let mut original = approved.iter().rev().filter(|v| v["kind"].is_null());
    let mut matched = false;
    for row in chat {
        if row["text"] == "" && row["pictures"].is_array() {
            continue;
        }
        let prev = original.next().context("Different page")?;
        matched = true;
        ensure!(
            row["mid"].is_string()
                && row["mid"] == prev["mid"]
                && row["role"] == prev["role"]
                && row["text"] == prev["text"]
        );
    }
    ensure!(matched && (rich["before"].is_string() || original.next().is_none()));
    reply["messages"] = rich["messages"].take();
    reply["before"] = rich["before"].take();
    if let Some(cwd) = rich["cwd"].as_str() {
        reply["cwd"] = cwd.into();
    }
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
            ("timeline", json!(false)),
            ("messages", json!([])),
        ] {
            let mut other = reply.clone();
            other[key] = value;
            assert!(!eligible(&request, &other));
        }
        let rich = json!({"cwd":"C:/Example","messages":[{"mid":"item:5","role":"You","text":"go"},{"mid":"item:6","kind":"tool","text":"cargo test"}],"state":"Idle","before":"item:5"});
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

    #[test]
    fn a_legacy_timeline_only_gains_images_when_the_visible_chat_matches() {
        let request = json!({"op":"read","id":"linked:1","source":"provider","timeline":true});
        let mut page = json!({"source":"provider","timeline":true,"messages":[
            {"mid":"item:4","role":"You","text":"see this"},
            {"mid":"item:5","kind":"tool","text":"work"}
        ]});
        assert!(eligible(&request, &page));
        let photo = json!({"mid":"item:3","role":"Codex","text":"","pictures":[{"index":0}]});
        assert!(merge(&mut page, json!({"messages":[photo],"before":"item:3"})).is_err());
        let mut rich = page.clone();
        rich["messages"][0]["pictures"] = json!([{"index":0}]);
        rich["messages"].as_array_mut().unwrap().insert(0, photo);
        merge(&mut page, rich).unwrap();
        assert_eq!(page["messages"][1]["pictures"][0]["index"], 0);
        assert!(!eligible(&request, &page));
    }
}
