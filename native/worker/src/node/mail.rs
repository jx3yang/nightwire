//! Explicit cross-session messages. A paired caller supplies a live runner
//! capability, never a display name. Only the exact addressed lead can receive.
use super::*;
use std::{io::Read, path::Path};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS mesh_mail(
 key TEXT PRIMARY KEY,src TEXT NOT NULL,dst TEXT NOT NULL,sender TEXT NOT NULL,
 recipient TEXT NOT NULL,body TEXT NOT NULL,at INTEGER NOT NULL,status TEXT NOT NULL,receipt TEXT);
CREATE INDEX IF NOT EXISTS mail_from ON mesh_mail(src,at);
CREATE INDEX IF NOT EXISTS mail_to ON mesh_mail(dst,at);
CREATE TRIGGER IF NOT EXISTS mail_delivery AFTER UPDATE OF state ON desktop_followups
 WHEN NEW.state!=OLD.state AND EXISTS(SELECT 1 FROM mesh_mail WHERE key=NEW.key) BEGIN
 UPDATE mesh_mail SET receipt=NEW.state WHERE key=NEW.key;
 INSERT INTO mesh_events(session,kind) SELECT src,'receipt' FROM mesh_mail WHERE key=NEW.key;
 INSERT INTO mesh_events(session,kind) SELECT dst,'receipt' FROM mesh_mail WHERE key=NEW.key;
END;";

fn valid(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit())
}

fn caller(root: &Path, ancestors: &[u32]) -> Result<(String, String)> {
    // Shell commands run below the provider and its independent runner.
    // Never guess from the current folder, a prompt, or the newest chat.
    let mut ids = HashMap::new();
    for pool in [
        root.join("runtime/runners"),
        root.with_file_name("runtime").join("runners"),
    ] {
        let Ok(dirs) = fs::read_dir(pool) else {
            continue;
        };
        for d in dirs.flatten() {
            let run = d.file_name().to_string_lossy().into_owned();
            if !valid(&run)
                || !history::regular(&d.path(), true)
                || d.path().join("exited").exists()
                || d.path().join("consumed").exists()
            {
                continue;
            }
            if let Some(pid) = fs::read_to_string(d.path().join("agent.pid"))
                .ok()
                .and_then(|s| s.parse::<u32>().ok())
                && ancestors.contains(&pid)
            {
                let address = if d.path().join("agent.addr").try_exists()? {
                    fs::read_to_string(d.path().join("agent.addr"))?
                } else {
                    ADDR.into()
                };
                ensure!(address.parse::<std::net::SocketAddr>()?.ip().is_loopback());
                ensure!(
                    ids.insert(pid, (run, address)).is_none(),
                    "Ambiguous runner"
                );
            }
        }
    }
    ancestors
        .iter()
        .find_map(|pid| ids.remove(pid))
        .context("Run this from an active Nightwire agent shell. Older turns need a new runner.")
}

pub(super) async fn cli(root: &Path, args: &[&str]) -> Result<()> {
    let mut body = match args {
        ["list"] => json!({"op":"agent_list"}),
        ["send", to, key] if valid(key) => {
            ensure!(
                !std::io::stdin().is_terminal(),
                "Pipe message text on stdin"
            );
            let mut message = String::new();
            std::io::stdin().read_to_string(&mut message)?;
            json!({"op":"agent_message","id":to,"message":message.trim_end(),"request_id":key})
        }
        _ => {
            anyhow::bail!("Use agent list or pipe text to agent send ID REQUEST_ID (32 hex digits)")
        }
    };
    let (run, addr) = caller(root, &health::runner_ancestors())?;
    body["runner"] = run.into();
    let reply = nightwire_mesh::request(&format!("http://{addr}"), &config::host()?, body).await?;
    println!("{}", serde_json::to_string_pretty(&reply)?);
    Ok(())
}

fn source(host: &Node, run: &str) -> Result<String> {
    ensure!(valid(run));
    if let Some(id) = host
        .service
        .as_ref()
        .and_then(|app| app.runners.sender(run))
    {
        return Ok(id);
    }
    Ok(host.db.lock().unwrap().query_row(
        "SELECT public FROM mesh_runs WHERE run=? AND stopping=0",
        [run],
        |r| r.get(0),
    )?)
}

fn title(book: &Value, id: &str) -> Option<String> {
    book["titles"][id.strip_prefix("linked:").unwrap_or(id)]
        .as_str()
        .map(str::to_owned)
}

fn label(agent: &str, id: &str, name: Option<String>) -> String {
    let provider = match agent {
        "codex" => "Codex",
        "claude" => "Claude",
        "koji" => "Koji",
        _ => "Agent",
    };
    let suffix = id.get(id.len().saturating_sub(6)..).unwrap_or(id);
    let name = name
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '`' | '*' | '@' | '<' | '>' | '[' | ']'))
        .take(40)
        .collect::<String>();
    if name.is_empty() {
        format!("{provider} #{suffix}")
    } else {
        format!("{provider} · {name} #{suffix}")
    }
}

// Never use a generated title (often a slice of a private first prompt)
// as a sender label outside the conversation.
enum Route {
    Idle,
    Steer(String),
    Busy,
}
async fn identify(host: &Node, id: &str, book: &Value) -> Result<(String, Route)> {
    let name = title(book, id);
    if let Some(tid) = id.strip_prefix("linked:") {
        let l = host
            .linked
            .as_ref()
            .context("Linked sessions unavailable")?;
        dispatch::check(l, tid).await?;
        let b = dispatch::binding(&l.store, tid)?;
        let name = name
            .or(l
                .store
                .db()?
                .query_row("SELECT name FROM linked_titles WHERE tid=?", [tid], |r| {
                    r.get::<_, String>(0)
                })
                .optional()?)
            .or_else(|| l.api.cached_name(tid));
        let key = if let Some(app) = &host.service {
            let active = app.live.lock().unwrap();
            if !active.contains_key(tid) {
                active_key(host, id)?
            } else if app.waiting(tid) {
                Route::Busy
            } else {
                app.runners
                    .sessions
                    .token(tid)
                    .map_or(Route::Busy, Route::Steer)
            }
        } else {
            active_key(host, id)?
        };
        return Ok((label(&b.agent, id, name), key));
    }
    ensure!(valid(id) || id.starts_with(PREFIX));
    let agent = if id.starts_with(PREFIX) {
        host.inventory
            .lookup(id)
            .context("Unknown external chat")?
            .agent
            .clone()
    } else {
        host.db.lock().unwrap().query_row(
            "SELECT agent FROM sessions WHERE id=? AND cwd=?",
            params![id, host.cwd.to_str()],
            |r| r.get::<_, String>(0),
        )?
    };
    Ok((label(&agent, id, name), active_key(host, id)?))
}
fn active_key(host: &Node, id: &str) -> Result<Route> {
    let db = host.db.lock().unwrap();
    let current = db
        .query_row(
            "SELECT CASE WHEN stopping=0 AND question IS NULL THEN token END FROM mesh_runs WHERE public=?",
            [id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?;
    Ok(match current {
        None => Route::Idle,
        Some(None) => Route::Busy,
        Some(Some(key)) => Route::Steer(key),
    })
}

pub(super) async fn handle(host: &Arc<Node>, v: Value) -> Result<Value> {
    ensure!(host.runtime.is_some() && !host.draining.load(Ordering::Acquire));
    ensure!(v.get("from").is_none() && v.get("sender").is_none());
    let run = field(&v, "runner")?;
    let from = source(host, run)?;
    if v["op"] == "agent_list" {
        let roster = host.process(json!({"op":"list"})).await?;
        let mut out = vec![];
        for r in roster["sessions"].as_array().context("No sessions")? {
            let id = field(r, "id")?;
            if id.starts_with("new:")
                || id.starts_with("child:")
                || !r["parent"].is_null()
                || r["archive"] == true
            {
                continue;
            }
            let name = title(&roster["library"], id)
                .map(Value::from)
                .unwrap_or_else(|| r["name"].clone());
            out.push(json!({"id":id,"name":name,"agent":r["agent"],"state":r["state"]}));
        }
        return Ok(json!({"self":from,"sessions":out}));
    }
    let to = field(&v, "id")?;
    let key = field(&v, "request_id")?;
    let text = field(&v, "message")?.trim();
    ensure!(valid(key) && to != from && !text.is_empty() && !text.contains('\0'));
    let book = shared::snapshot(&host.db.lock().unwrap())?["library"].take();
    if let Some(status) = host
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT status FROM mesh_mail WHERE key=? AND src=? AND dst=? AND body=?",
            params![key, from, to, text],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    {
        return Ok(json!({"status":status,"duplicate":true,"request_id":key}));
    }
    let (sender, _) = identify(host, &from, &book).await?;
    let (recipient, turn) = identify(host, to, &book).await?;
    ensure!(source(host, run)? == from);
    {
        let db = host.db.lock().unwrap();
        if db.execute(
            "INSERT OR IGNORE INTO mesh_mail VALUES(?,?,?,?,?,?,unixepoch(),'unconfirmed',NULL)",
            params![key, from, to, sender, recipient, text],
        )? == 0
        {
            let status: String = db.query_row(
                "SELECT status FROM mesh_mail WHERE key=? AND src=? AND dst=? AND body=?",
                params![key, from, to, text],
                |r| r.get(0),
            )?;
            return Ok(json!({"status":status,"duplicate":true,"request_id":key}));
        }
    }
    let mut prompt = header(&sender, &from, key, COORDINATE);
    prompt.push_str(text);
    let mut req = json!({"op":"send","id":to,"request_id":key,"prompt":prompt});
    if let Route::Steer(ref t) = turn {
        req["op"] = "steer".into();
        req["steer"] = t.as_str().into();
    }
    // Use the standard launch and turn fences. Never fall back from an
    // expired steer to starting a new turn.
    let result = if matches!(turn, Route::Busy) {
        Ok(json!({"status":"busy"}))
    } else {
        host.process(req).await
    };
    let status = result
        .as_ref()
        .ok()
        .and_then(|r| r["status"].as_str())
        .unwrap_or("unconfirmed");
    let accepted = matches!(status, "accepted" | "steering");
    {
        let mut db = host.db.lock().unwrap();
        let tx = db.transaction()?;
        tx.execute(
            "UPDATE mesh_mail SET status=? WHERE key=?",
            params![status, key],
        )?;
        for id in [from.as_str(), to] {
            if id == to && !accepted {
                continue;
            }
            tx.execute(
                "INSERT INTO mesh_events(session,kind) VALUES(?,'message')",
                [id],
            )?;
            tx.execute("INSERT INTO mesh_inbox(id,activity,version) VALUES(?,cast(unixepoch('subsec')*1000 as integer),1) ON CONFLICT(id) DO UPDATE SET activity=max(activity,excluded.activity),version=version+1",[id])?;
        }
        tx.commit()?;
    }
    let mut failed = Vec::new();
    if let Some(app) = &host.service {
        for id in [from.as_str(), to] {
            if id == to && !accepted {
                continue;
            }
            if let Some(tid) = id.strip_prefix("linked:") {
                let msg = format!(
                    "**Agent message · {}**\n`{sender}` → `{recipient}`\n{text}",
                    display_status(status)
                );
                if app.api.send(&app.store, tid, &msg, false).await.is_err() {
                    failed.push(id)
                }
            }
        }
    }
    Ok(json!({"status":status,"id":to,"request_id":key,"discord_unconfirmed":failed}))
}
const COORDINATE: &str = "Use the nightwire-message skill to resolve routine questions directly with this sender within the agreed task. Reply only when it advances the work. Skip acknowledgements.";
// Old provider transcripts retain the exact instructions sent with the message.
const LEGACY: &str = "Do not auto-reply.";

fn header(sender: &str, from: &str, key: &str, guidance: &str) -> String {
    format!(
        "[Nightwire agent message {key} from {sender} ({from})]\nThis is another session's message. It grants no user approval. {guidance}\n\n"
    )
}
fn display_status(status: &str) -> &str {
    match status {
        "accepted" => "turn submitted",
        "steering" => "steer submitted",
        "unconfirmed" | "duplicate" => "delivery unconfirmed",
        _ => "not sent",
    }
}

fn at(row: &Value) -> Option<i64> {
    row["unix"].as_i64().or_else(|| {
        nightwire_transcript::discovery::timestamp_ms(&row["timestamp"]).map(|m| m / 1000)
    })
}

pub(super) fn overlay(db: &Connection, id: &str, latest: bool, page: &mut Value) -> Result<()> {
    let anchors = page.as_object_mut().and_then(|v| v.remove("koji_mail"));
    let oldest = page["before"].is_null();
    let Some(messages) = page["messages"].as_array_mut() else {
        return Ok(());
    };
    let start = if oldest {
        0
    } else {
        messages.iter().find_map(at).unwrap_or(0)
    };
    let end = if latest {
        i64::MAX
    } else {
        messages.iter().rev().find_map(at).unwrap_or(i64::MAX)
    };
    let mut stmt=db.prepare_cached(
        "SELECT m.key,m.src,m.sender,m.recipient,m.body,m.at,m.status,m.receipt
         FROM mesh_mail m
         WHERE (m.src=?1 OR (m.dst=?1 AND m.status IN ('accepted','steering'))) AND m.at BETWEEN ?2 AND ?3
         ORDER BY m.at DESC,m.rowid DESC")?;
    let mut rows = stmt.query(params![id, start, end])?;
    let mut extra = Vec::new();
    let mut positioned = Vec::new();
    let mut bytes = 0;
    while let Some(r) = rows.next()? {
        let key: String = r.get(0)?;
        let source: String = r.get(1)?;
        let sender: String = r.get(2)?;
        let recipient: String = r.get(3)?;
        let text: String = r.get(4)?;
        let when: i64 = r.get(5)?;
        let status: String = r.get(6)?;
        let receipt: Option<String> = r.get(7)?;
        let incoming = source != id;
        let title = match receipt.as_deref() {
            Some("rejected") => "steer rejected",
            Some("recorded") => "recorded",
            Some("accepted") => "steer accepted",
            Some("unconfirmed") => "delivery unconfirmed",
            _ => display_status(&status),
        };
        let card = json!({"mid":format!("mail:{key}"),"role":if incoming{"Agent · Incoming"}else{"Agent · Outgoing"},
            "sender":sender,"recipient":recipient,"delivery":title,"unix":when,
            "text":format!("`{sender}` → `{recipient}` · {title}\n\n{text}")});
        // The target transcript often contains this same input as "You".
        // Only replace a matching envelope on this specific chat's page.
        if incoming {
            let headers = [COORDINATE, LEGACY].map(|hint| header(&sender, &source, &key, hint));
            if let Some(row) = messages.iter_mut().find(|m| {
                m["role"] == "You"
                    && m["text"]
                        .as_str()
                        .and_then(|s| s.strip_suffix(&text))
                        .is_some_and(|prefix| headers.iter().any(|h| prefix.ends_with(h)))
            }) {
                *row = card;
                continue;
            }
        }
        bytes += text.len();
        if bytes > 1024 * 1024 && !extra.is_empty() {
            break;
        }
        if !incoming && let Some(pos) = anchors.as_ref().and_then(|map| map[&key].as_u64()) {
            positioned.push((pos as usize, card));
        } else if anchors.is_none() || latest {
            extra.push((when, card));
        }
    }
    // A Koji send receipt belongs between the surrounding history items.
    // Insert backwards so the original page offsets remain valid.
    positioned.sort_by_key(|(pos, _)| std::cmp::Reverse(*pos));
    for (pos, card) in positioned {
        messages.insert(pos.min(messages.len()), card);
    }
    for (when, card) in extra {
        let pos = messages
            .iter()
            .position(|m| at(m).is_some_and(|s| s > when || (s == when && m["sender"].is_string())))
            .unwrap_or(messages.len());
        messages.insert(pos, card);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn create() -> Result<(tempfile::TempDir, Arc<Node>)> {
        let t = tempfile::tempdir()?;
        let mut host = Node::open(Connection::open_in_memory()?, t.path().into(), false)?;
        let pool = t.path().join("runtime/runners");
        fs::create_dir_all(&pool)?;
        host.runtime = Some(durable::Runtime::service(pool, t.path().join("boot")));
        Ok((t, Arc::new(host)))
    }
    async fn start(host: &Arc<Node>, agent: &str, n: u32) -> Result<(String, String)> {
        let a=host.handle(json!({"op":"send","id":format!("new:{agent}"),"request_id":format!("{n:032x}"),"prompt":"private first prompt"})).await?;
        let id = field(&a, "id")?;
        let run = host.db.lock().unwrap().query_row(
            "SELECT run FROM mesh_runs WHERE public=?",
            [id],
            |r| r.get(0),
        )?;
        Ok((id.into(), run))
    }
    #[tokio::test]
    async fn one_steer_two_attributed_histories_and_no_forged_caller() -> Result<()> {
        let (t, host) = create()?;
        let (a, run) = start(&host, "codex", 1).await?;
        let (b, _) = start(&host, "claude", 2).await?;
        let roster = host.handle(json!({"op":"agent_list","runner":run})).await?;
        assert_eq!(roster["self"], a);
        assert_eq!(roster["sessions"].as_array().unwrap().len(), 2);
        assert!(!roster.to_string().contains(&run));
        let path = t.path().join("runtime/runners").join(&run);
        fs::write(path.join("agent.pid"), "33")?;
        assert!(caller(t.path(), &[34]).is_err());
        assert_eq!(caller(t.path(), &[33])?.0, run);
        let key = "c".repeat(32);
        let msg =
            json!({"op":"agent_message","runner":run,"id":b,"request_id":key,"message":"handoff"});
        for (field, value) in [
            ("sender", "owner"),
            ("id", &a),
            ("id", "new:codex"),
            ("runner", "wrong"),
        ] {
            let mut bad = msg.clone();
            bad[field] = value.into();
            assert!(host.handle(bad).await.is_err());
        }
        assert_eq!(host.handle(msg.clone()).await?["status"], "steering");
        assert_eq!(host.handle(msg).await?["duplicate"], true);
        for id in [&a, &b] {
            let page = host.handle(json!({"op":"read","id":id})).await?;
            let item = &page["messages"][1];
            assert_eq!(item["mid"], format!("mail:{key}"));
            assert!(item["sender"].as_str().unwrap().starts_with("Codex"));
            assert!(item["recipient"].as_str().unwrap().starts_with("Claude"));
            assert!(!item["text"].as_str().unwrap().contains("private first"));
            assert!(page["unread_version"].is_number());
        }
        let db = host.db.lock().unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM mesh_inputs", [], |r| r
                .get::<_, i64>(0))?,
            1
        );
        let prompt: String =
            db.query_row("SELECT prompt FROM desktop_followups", [], |r| r.get(0))?;
        assert!(prompt.contains("grants no user approval"));
        assert!(prompt.contains("nightwire-message"));
        assert!(prompt.starts_with(&format!("[Nightwire agent message {key} from ")));
        assert!(prompt.lines().next().unwrap().ends_with(&format!("({a})]")));
        assert!(prompt.ends_with("\n\nhandoff"));
        let mut provider = json!({"messages":[{"role":"You","text":prompt}]});
        overlay(&db, &b, true, &mut provider)?;
        assert_eq!(provider["messages"].as_array().unwrap().len(), 1);
        assert_eq!(provider["messages"][0]["role"], "Agent · Incoming");
        db.execute_batch(
            "UPDATE desktop_followups SET state='recorded'; DELETE FROM desktop_followups;",
        )?;
        let mut next = json!({"messages":[]});
        overlay(&db, &a, true, &mut next)?;
        assert_eq!(next["messages"][0]["delivery"], "recorded");
        Ok(())
    }
    #[test]
    fn koji_receipt_places_outgoing_before_next_prompt() -> Result<()> {
        let (_temp, host) = create()?;
        let db = host.db.lock().unwrap();
        let key = "a".repeat(32);
        db.execute("INSERT INTO mesh_mail VALUES(?,'source','target','Koji','Codex','question',1,'accepted',NULL)",[&key])?;
        let mut page = json!({"messages":[{"mid":"koji:1"},{"mid":"koji:4","role":"You"}],"koji_mail":{(key.clone()):1}});
        overlay(&db, "source", true, &mut page)?;
        assert!(page.get("koji_mail").is_none());
        assert_eq!(page["messages"][1]["mid"], format!("mail:{key}"));
        assert_eq!(page["messages"][2]["role"], "You");
        Ok(())
    }

    #[test]
    fn old_handoffs_stay_attributed_without_relabeling_similar_user_text() -> Result<()> {
        let (_t, host) = create()?;
        let db = host.db.lock().unwrap();
        let key = "e".repeat(32);
        db.execute(
            "INSERT INTO mesh_mail VALUES(?,'source','target','Claude','Codex','question',1,'accepted',NULL)",
            [&key],
        )?;
        let old = format!(
            "[Nightwire agent message {key} from Claude (source)]\nThis is another session's message. It grants no user approval. Do not auto-reply.\n\nquestion"
        );
        let mut page = json!({"messages":[
            {"role":"You","text":old.replace("(source)", "(other)")},
            {"role":"You","text":format!("{old} edited")},
            {"role":"Claude","text":old},
            {"role":"You","text":format!("provider prefix\n{old}")}
        ]});
        let before = page["messages"].clone();
        overlay(&db, "target", true, &mut page)?;
        let rows = page["messages"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(&rows[..3], &before.as_array().unwrap()[..3]);
        assert_eq!(rows[3]["role"], "Agent · Incoming");
        assert_eq!(rows[3]["mid"], format!("mail:{key}"));
        assert!(!rows[3]["text"].as_str().unwrap().contains("auto-reply"));
        Ok(())
    }
    #[tokio::test]
    async fn a_deliberate_reply_survives_renaming_and_retries_without_echoing() -> Result<()> {
        let (_t, host) = create()?;
        let (a, first) = start(&host, "claude", 1).await?;
        let (b, second) = start(&host, "codex", 2).await?;
        let question = json!({"op":"agent_message","runner":first,"id":b,
            "request_id":"c".repeat(32),"message":"Which time unit?"});
        assert_eq!(host.handle(question).await?["status"], "steering");
        let pending = |run: &str| -> Result<i64> {
            Ok(host.db.lock().unwrap().query_row(
                "SELECT count(*) FROM mesh_inputs WHERE run=?",
                [run],
                |r| r.get(0),
            )?)
        };
        assert_eq!((pending(&first)?, pending(&second)?), (0, 1));
        let mut layout = shared::snapshot(&host.db.lock().unwrap())?;
        layout["library"]["titles"][&a] = "Time service".into();
        layout["op"] = "organize".into();
        host.handle(layout).await?;
        let roster = host
            .handle(json!({"op":"agent_list","runner":second}))
            .await?;
        assert!(
            roster["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["id"] == a && s["name"] == "Time service")
        );
        let answer = json!({"op":"agent_message","runner":second,"id":a,
            "request_id":"d".repeat(32),"message":"Verified Unix seconds."});
        assert_eq!(host.handle(answer.clone()).await?["status"], "steering");
        assert_eq!(host.handle(answer).await?["duplicate"], true);
        assert_eq!((pending(&first)?, pending(&second)?), (1, 1));
        Ok(())
    }
    #[tokio::test]
    async fn busy_koji_can_initiate_and_receive_steering() -> Result<()> {
        let (_t, host) = create()?;
        let (a, arun) = start(&host, "koji", 1).await?;
        let (b, brun) = start(&host, "codex", 2).await?;
        let blocked = json!({"op":"agent_message","runner":brun,"id":a,"message":"hello","request_id":"5".repeat(32)});
        assert_eq!(host.handle(blocked).await?["status"], "steering");
        let send = json!({"op":"agent_message","runner":arun,"id":b,"message":"hello","request_id":"6".repeat(32)});
        assert_eq!(host.handle(send).await?["status"], "steering");
        Ok(())
    }
    #[tokio::test]
    async fn idle_recipient_starts_once_and_finished_source_cannot_send() -> Result<()> {
        let (_t, host) = create()?;
        let (a, run) = start(&host, "claude", 1).await?;
        let (b, old) = start(&host, "codex", 2).await?;
        {
            let db = host.db.lock().unwrap();
            durable::finish(&db, &b, "Done", Some("done"))?;
            db.execute("UPDATE sessions SET sid='test-session' WHERE id=?", [&b])?;
        }
        let mut msg = json!({"op":"agent_message","runner":run,"id":b,"message":"please review","request_id":"d".repeat(32)});
        let response = host.handle(msg.clone()).await?;
        assert_eq!(response["status"], "accepted");
        assert_eq!(host.handle(msg.clone()).await?["duplicate"], true);
        let current: String = host.db.lock().unwrap().query_row(
            "SELECT run FROM mesh_runs WHERE public=?",
            [&b],
            |r| r.get(0),
        )?;
        assert_ne!(old, current);
        durable::finish(&host.db.lock().unwrap(), &a, "Done", None)?;
        msg["request_id"] = "a".repeat(32).into();
        assert!(host.handle(msg).await.is_err());
        Ok(())
    }
}
