use super::*;

const FIRST: &str = "10000000-0000-4000-8000-000000000001";
const SECOND: &str = "20000000-0000-4000-8000-000000000002";
const THIRD: &str = "30000000-0000-4000-8000-000000000003";

fn database(home: &Path) -> Result<Connection> {
    let dir = home.join(".codex/sessions");
    fs::create_dir_all(&dir)?;
    let db = Connection::open(home.join(".codex/state_5.sqlite"))?;
    db.execute_batch("CREATE TABLE threads(id TEXT PRIMARY KEY,rollout_path TEXT,created_at INTEGER,agent_nickname TEXT,agent_path TEXT,title TEXT,source TEXT,archived INTEGER);
    CREATE TABLE thread_spawn_edges(parent_thread_id TEXT,child_thread_id TEXT);")?;
    for (sid, src, archived) in [
        (FIRST, json!("cli"), false),
        (SECOND, json!({"subagent":{}}), false),
        (THIRD, json!("cli"), true),
    ] {
        let path = dir.join(format!("rollout-{sid}.jsonl"));
        let meta = json!({"type":"session_meta","payload":{"cwd":home,"id":sid,"source":src,"timestamp":"2026-01-01T00:00:01Z"}});
        fs::write(&path, format!("{meta}\n"))?;
        db.execute(
            "INSERT INTO threads VALUES(?,?,0,NULL,NULL,?,?,?)",
            params![
                sid,
                path.to_str(),
                "Project review",
                src.to_string(),
                archived
            ],
        )?;
    }
    db.execute(
        "INSERT INTO thread_spawn_edges VALUES(?,?)",
        params![FIRST, SECOND],
    )?;
    Ok(db)
}

#[test]
fn saved_threads_deduplicate_and_keep_their_tree_when_already_bound() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let db = database(home)?;
    let idx = Inventory::for_profile(home.into());
    let mut rows = vec![];
    idx.append(vec![], &mut rows)?;
    assert_eq!(rows.len(), 2);
    let id = field(&rows[0], "id")?.to_owned();
    assert_eq!(rows[1]["parent"], id);
    assert!(rows[0]["parent"].is_null());
    assert!(rows[0].get("folder").is_none());
    assert_eq!(rows[0]["name"], "Project review");
    let (mut lead, _) = idx.resume(&id)?;
    assert_eq!(lead.sid, FIRST);
    assert_eq!(lead.cwd, home);
    assert!(idx.resume("external-not-from-list").is_err());
    let mut linked = vec![json!({"id":"linked:100","name":"Keep my label","agent":"codex"})];
    lead.tid = "100".into();
    idx.append(vec![lead], &mut linked)?;
    assert_eq!(linked.len(), 2);
    assert_eq!(linked[0]["name"], "Keep my label");
    assert_eq!(linked[1]["parent"], "linked:100");
    assert!(idx.resume(&id).is_err());
    db.execute("UPDATE threads SET archived=1 WHERE id=?", [FIRST])?;
    rows.clear();
    idx.append(vec![], &mut rows)?;
    assert!(rows.is_empty());
    Ok(())
}

fn claude(sid: &str, home: &Path, at: &str) -> Value {
    json!({"type":"user","timestamp":at,"sessionId":sid,"cwd":home,"isSidechain":false,"message":{"role":"user","content":"Good morning"}})
}

#[test]
fn incremental_claude_discovery_joins_only_matching_tool_results_and_preserves_branches()
-> Result<()> {
    use std::io::Write;
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let root = home.join(".claude/projects/project");
    let sub = root.join(FIRST).join("subagents");
    fs::create_dir_all(&sub)?;
    let parent = claude(FIRST, home, "2026-01-01T00:00:00Z");
    let child = claude(SECOND, home, "2026-01-01T00:00:02Z");
    fs::write(root.join(format!("{FIRST}.jsonl")), format!("{parent}\n"))?;
    fs::write(root.join(format!("{SECOND}.jsonl")), format!("{child}\n"))?;
    let side = "aabbcc";
    let owner = json!({"type":"assistant","timestamp":"2026-01-01T00:00:01Z","sessionId":FIRST,"isSidechain":true,"agentId":side,
        "message":{"content":[{"type":"tool_use","name":"Bash","id":"abc","input":{"command":"python spawnterm.py claude"}}]}});
    let mut result = json!({"type":"user","timestamp":"2026-01-01T00:00:03Z","sessionId":FIRST,"agentId":side,"isSidechain":true,
        "message":{"content":[{"type":"tool_result","tool_use_id":"other","content":format!("created claude:{SECOND} in {}",home.display())}]}});
    let file = sub.join(format!("agent-{side}.jsonl"));
    fs::write(&file, format!("{owner}\n{result}\n"))?;
    let idx = Inventory::for_profile(home.into());
    let mut rows = vec![];
    idx.append(vec![], &mut rows)?;
    assert_eq!(rows.iter().filter(|r| r["parent"].is_null()).count(), 2);
    let original = rows.iter().find(|r| r["state"] == "Subagent").unwrap()["id"].clone();
    result["message"]["content"][0]["tool_use_id"] = "abc".into();
    let mut file = fs::OpenOptions::new().append(true).open(file)?;
    write!(file, "{result}")?;
    rows.clear();
    idx.append(vec![], &mut rows)?;
    assert_eq!(rows.iter().filter(|r| r["parent"].is_null()).count(), 2);
    writeln!(file)?;
    for _ in 0..2 {
        rows.clear();
        idx.append(vec![], &mut rows)?;
        assert_eq!(rows.len(), 3);
        let indirect = rows.iter().find(|r| r["parent"] == original).unwrap();
        assert_eq!(indirect["state"], "Subagent");
        assert!(idx.resume(field(indirect, "id")?).is_err());
    }
    Ok(())
}

// Optional local timing probe. Print aggregate counts only.
#[test]
fn inventory_timings() -> Result<()> {
    if env::var_os("NIGHTWIRE_INVENTORY_BENCH").is_none() {
        return Ok(());
    }
    let index = Inventory::local();
    for pass in 0..3 {
        let mut rows = vec![];
        let start = std::time::Instant::now();
        index.append(vec![], &mut rows)?;
        let ms = start.elapsed().as_millis();
        let roots = |agent: &str| {
            rows.iter()
                .filter(|r| r["agent"] == agent && r["parent"].is_null())
                .count()
        };
        let indirect = rows
            .iter()
            .filter(|r| r["external"] == true && r["parent"].is_string())
            .count();
        let children = rows.iter().filter(|r| r["parent"].is_string()).count();
        eprintln!(
            "Inventory pass {pass} in {ms} ms. Codex {} Claude {} Koji {} children {children} indirect {indirect}",
            roots("codex"),
            roots("claude"),
            roots("koji")
        );
        if pass == 2 {
            for agent in ["codex", "claude", "koji"] {
                let mut count = 0;
                let mut nonempty = 0;
                let mut unreadable = 0;
                let mut linked = 0;
                for item in rows
                    .iter()
                    .filter(|r| r["external"] == true && r["agent"] == agent)
                {
                    count += 1;
                    let Some(lead) = item["id"].as_str().and_then(|id| index.lookup(id)) else {
                        continue;
                    };
                    let Ok(page) = lead_page(lead, None, true) else {
                        unreadable += 1;
                        continue;
                    };
                    if page["messages"].as_array().is_some_and(|m| !m.is_empty()) {
                        nonempty += 1;
                        if item["parent"].is_string() {
                            linked += 1;
                        }
                    }
                }
                eprintln!(
                    "Inventory pass {agent} nonempty pages {nonempty} of {count}, including {linked} indirect children, read errors {unreadable}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn truncated_launch_receipts_require_matching_owners_and_times() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let file = root.join("test.jsonl");
    fs::write(&file, "")?;
    let parent = Entry::new("claude", FIRST, root.into(), &file, "one").unwrap();
    let mut child = Entry::new("codex", SECOND, root.into(), &file, "two").unwrap();
    let owner = lineage::Owner {
        root: FIRST.into(),
        side: None,
    };
    let mut evidence = lineage::Evidence::default();
    evidence.observe(&owner,&json!({"type":"assistant","timestamp":"2026-01-01T00:00:00Z","message":{"content":[{"type":"tool_use","name":"PowerShell","input":{"command":"codex exec"},"id":"launch"}]}}));
    let notice = format!(
        "stdout: {{\"method\":\"thread/started\",\"params\":{{\"thread\":{{\"id\":\"{SECOND}\", ..."
    );
    evidence.observe(&owner,&json!({"type":"user","timestamp":"2026-01-01T00:00:02Z","message":{"content":[{"type":"tool_result","tool_use_id":"launch","content":notice}]}}));
    let mut claims = lineage::Claims::new(root);
    claims.add(&owner, &evidence);
    let pid = desktop_id(&parent.lead);
    let cid = desktop_id(&child.lead);
    let mut rows = vec![json!({"id":pid}), json!({"id":cid,"external":true})];
    let leads = vec![parent.lead.clone(), child.lead.clone()];
    child.started = sources::millis(&json!("2026-01-01T00:00:03Z"));
    lineage::attach(&leads, &[child.clone()], &claims, &mut rows);
    assert!(rows[1]["parent"].is_null());
    child.started = sources::millis(&json!("2026-01-01T00:00:01Z"));
    lineage::attach(&leads, &[child.clone()], &claims, &mut rows);
    assert_eq!(rows[1]["parent"], pid);
    claims.add(
        &lineage::Owner {
            root: SECOND.into(),
            side: None,
        },
        &evidence,
    );
    rows[1]["parent"] = Value::Null;
    lineage::attach(&leads, &[child], &claims, &mut rows);
    assert!(rows[1]["parent"].is_null());
    Ok(())
}

#[test]
fn cleared_chat_stays_in_place_when_a_new_provider_rollout_appears() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let db = database(home)?;
    let inventory = Inventory::for_profile(home.into());
    let mut rows = Vec::new();
    inventory.append(vec![], &mut rows)?;
    let original = field(&rows[0], "id")?.to_owned();
    for next in [None, Some(THIRD.to_owned())] {
        if next.is_some() {
            db.execute("UPDATE threads SET archived=0 WHERE id=?", [THIRD])?;
        }
        let mut saved = Continuations::default();
        saved.archived.insert(("codex".into(), FIRST.into()));
        saved.external.insert(original.clone(), next.clone());
        rows.clear();
        let sources = inventory.current(vec![], &mut rows, saved)?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], original);
        assert_eq!(sources.contains_key(&original), next.is_some());
        assert_eq!(inventory.resume(&original)?.0.cwd, home);
    }
    let mut saved = Continuations::default();
    saved.archived.insert(("codex".into(), FIRST.into()));
    rows.clear();
    inventory.current(vec![], &mut rows, saved)?;
    assert_eq!(rows.len(), 1);
    assert_ne!(rows[0]["id"], original);
    Ok(())
}
