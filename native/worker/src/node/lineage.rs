//! Resolve the authorized lead from the host before reading provider data.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use nightwire_transcript::{Lead, child_page, lead_page_with_inputs};
use rusqlite::OpenFlags;
use std::path::Path;

fn leads(store: &Store) -> Result<Vec<Lead>> {
    let db = Connection::open_with_flags(&store.file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut query=db.prepare("SELECT t.id,t.agent,t.session,t.cwd FROM threads t JOIN discord_cursor c ON c.tid=t.id
        WHERE t.owner=? AND c.guild=? AND c.channel=? AND t.agent IN ('codex','claude','koji') AND t.session IS NOT NULL")?;
    let rows = query.query_map(params![store.owner, store.guild, store.parent], |r| {
        Ok(Lead {
            tid: r.get(0)?,
            agent: r.get(1)?,
            sid: r.get(2)?,
            cwd: PathBuf::from(r.get::<_, String>(3)?),
        })
    })?;
    let mut leads = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    leads.retain(valid);
    Ok(leads)
}

fn valid(l: &Lead) -> bool {
    if l.agent == "koji" {
        nightwire_transcript::koji::valid(&l.sid)
    } else {
        history::valid(&l.sid)
    }
}

fn local_leads(db: &Connection, cwd: &Path) -> Result<Vec<Lead>> {
    let mut stmt=db.prepare("SELECT id, agent, sid FROM sessions WHERE cwd=? AND id NOT LIKE 'linked:%' AND id NOT LIKE 'external-%' AND agent IN ('codex','claude','koji') AND sid IS NOT NULL")?;
    let rows = stmt.query_map([cwd.to_str().context("Invalid workspace")?], |row| {
        Ok(Lead {
            tid: format!("local-{}", row.get::<_, String>(0)?),
            agent: row.get(1)?,
            sid: row.get(2)?,
            cwd: cwd.into(),
        })
    })?;
    let mut leads = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    leads.retain(valid);
    Ok(leads)
}
pub(crate) fn append(
    store: Option<&Store>,
    node: Option<&Node>,
    rows: &mut Vec<Value>,
) -> Result<()> {
    let mut all = match store {
        Some(s) => leads(s)?,
        None => vec![],
    };
    if let Some(node) = node {
        all.extend(local_leads(&node.db.lock().unwrap(), &node.cwd)?);
        let saved = clear::continuations(store, node)?;
        let sources = node.inventory.current(all, rows, saved)?;
        super::inbox::decorate(node, rows, sources)?;
        let db = node.db.lock().unwrap();
        let mut settings = db.prepare_cached(
            "SELECT state,model,effort FROM sessions LEFT JOIN preferences USING(id) WHERE id=?",
        )?;
        for row in rows
            .iter_mut()
            .filter(|r| r["external"] == true && r["parent"].is_null())
        {
            let mut found = settings.query([row["id"].as_str()])?;
            if let Some(saved) = found.next()? {
                let state: String = saved.get(0)?;
                if state == "Running" || row["state"] != "External" {
                    row["state"] = state.into();
                }
                row["model"] = saved.get::<_, Option<String>>(1)?.into();
                row["effort"] = saved.get::<_, Option<String>>(2)?.into();
            }
        }
        return Ok(());
    }
    nightwire_transcript::append(all, rows, false)
}

fn resolve(store: Option<&Store>, node: Option<&Node>, tid: &str) -> Result<Lead> {
    let catalog = if let Some(id) = tid.strip_prefix("local-") {
        let host = node.context("Local session missing")?;
        if id.starts_with(PREFIX) {
            let mut lead = host
                .inventory
                .lookup(id)
                .context("Unknown external session")?;
            clear::external(&host.db.lock().unwrap(), id, &mut lead)?;
            return Ok(lead);
        }
        local_leads(&host.db.lock().unwrap(), &host.cwd)?
    } else {
        leads(store.context("Linked sessions disabled")?)?
    };
    catalog
        .into_iter()
        .find(|l| l.tid == tid)
        .context("Unknown lead")
}

// Callers have already checked the linked Discord binding, when present.
// Never take an OS path or session file from the network.
pub(crate) fn picture(store: Option<&Store>, node: Option<&Node>, req: &Value) -> Result<Value> {
    let id = field(req, "id")?;
    let (root, child) = if let Some(pair) = id.strip_prefix("child:") {
        let (tid, sid) = pair.split_once(':').context("Invalid child")?;
        (tid.to_owned(), Some(sid))
    } else if let Some(host) = node {
        if let Some(tid) = id.strip_prefix("linked:") {
            (tid.to_owned(), None)
        } else {
            ensure!(
                host.inventory.lookup(id).is_some()
                    || host.db.lock().unwrap().query_row(
                        "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=? AND cwd=?)",
                        params![id, host.cwd.to_str()],
                        |r| r.get::<_, bool>(0)
                    )?
            );
            (format!("local-{id}"), None)
        }
    } else {
        (id.to_owned(), None)
    };
    if let Some(source) = req["mermaid"].as_str() {
        // Both entry points already run picture requests on blocking threads.
        // Bound layout work independently of the much larger upload allowance.
        ensure!(source.len() <= 16_384 && source.lines().count() <= 256);
        let bytes = crate::output::render_png(source.trim(), true)?;
        ensure!(bytes.len() <= pictures::MAX_BYTES);
        return Ok(json!({"data":STANDARD.encode(bytes)}));
    }
    if let Some(stored) = req["stored"].as_str() {
        let node = node.context("Desktop history unavailable")?;
        ensure!(child.is_none());
        let key = if let Some(tid) = id.strip_prefix("linked:") {
            dispatch::binding(store.context("Linked sessions disabled")?, tid)?.key
        } else {
            id.to_owned()
        };
        let db = node.db.lock().unwrap();
        // A re-opened chat can show a pending image before the provider
        // accepts it. Only an actual upload in this chat grants access.
        let exists = {
            let mut q =
                db.prepare("SELECT prompt FROM desktop_history WHERE id=?1 AND instr(prompt,?2)>0
                    UNION ALL SELECT prompt FROM desktop_followups WHERE id=?1 AND state IN ('sending','unconfirmed','rejected') AND instr(prompt,?2)>0")?;
            q.query_map(params![key, stored], |r| r.get::<_, String>(0))?
                .any(|prompt| {
                    prompt.ok().is_some_and(|p| {
                        pictures::unpack(&p).is_some_and(|(_, files)| {
                            files.iter().any(|f| f["nightwire_picture"] == stored)
                        })
                    })
                })
        };
        drop(db);
        ensure!(exists);
        return Ok(json!({"data":STANDARD.encode(pictures::read(&node.picture_dir()?,stored)?)}));
    }
    let mid = field(req, "mid")?;
    let (lead, mid) = if child.is_none() && mid.starts_with("past:") {
        clear::picture(store, node, &root, mid)?
    } else {
        (resolve(store, node, &root)?, mid)
    };
    let index = req["index"]
        .as_u64()
        .context("Image index required")?
        .try_into()?;
    let bytes = nightwire_transcript::pictures::read(lead, child, mid, index)?;
    ensure!(bytes.len() <= pictures::MAX_BYTES);
    Ok(json!({"data":STANDARD.encode(bytes)}))
}

#[test]
fn mermaid_picture_uses_the_discord_renderer() -> Result<()> {
    for source in ["flowchart TD\nA --> B", "sequenceDiagram\nPhone->>PC: Send"] {
        let result = picture(None, None, &json!({"id":"1","mermaid":source}))?;
        let bytes = STANDARD.decode(result["data"].as_str().unwrap())?;
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    }
    assert!(picture(None, None, &json!({"id":"1","mermaid":"x".repeat(16385)})).is_err());
    Ok(())
}

pub(crate) fn lead(
    store: &Store,
    tid: &str,
    before: Option<&str>,
    timeline: bool,
) -> Result<(Value, Vec<String>)> {
    let mut inputs = Vec::new();
    let page = clear::page(Some(store), None, tid, before, timeline, || {
        let lead = leads(store)?
            .into_iter()
            .find(|l| l.tid == tid)
            .context("Unknown lead")?;
        provider_page(lead, before, timeline, &mut inputs)
    })?;
    Ok((page, inputs))
}

fn provider_page(
    lead: Lead,
    before: Option<&str>,
    timeline: bool,
    inputs: &mut Vec<String>,
) -> Result<Value> {
    let koji = (lead.agent == "koji" && before.is_none()).then(|| lead.sid.clone());
    let (mut page, ids) = lead_page_with_inputs(lead, before, timeline)?;
    *inputs = ids;
    if let Some(sid) = koji {
        crate::context::load_koji(&mut page["context"], &sid);
    }
    Ok(page)
}

pub(super) fn context(node: &Node, id: &str) -> Option<Value> {
    if let Some(tid) = id.strip_prefix("linked:") {
        return crate::context::for_thread(&node.linked.as_ref()?.store, tid);
    }
    let lead = resolve(None, Some(node), &format!("local-{id}")).ok()?;
    crate::context::read(&lead.agent, &lead.sid, &lead.cwd)
}

pub(super) fn local(node: &Node, id: &str, before: Option<&str>) -> Result<(Value, Vec<String>)> {
    let mut inputs = Vec::new();
    let page = clear::page(None, Some(node), id, before, true, || {
        let lead = resolve(None, Some(node), &format!("local-{id}"))?;
        let mut state: String = node
            .db
            .lock()
            .unwrap()
            .query_row("SELECT state FROM sessions WHERE id=?", [id], |r| r.get(0))
            .optional()?
            .unwrap_or_else(|| "Saved".into());
        if state != "Running" && id.starts_with(PREFIX) && history::occupied(&lead.agent, &lead.sid)
        {
            state = "External".into();
        }
        let mut result = provider_page(lead, before, true, &mut inputs)?;
        // A terminal can create its rollout before it receives any input.
        // These sessions have no desktop history to fall back to yet.
        ensure!(
            before.is_some()
                || matches!(state.as_str(), "Saved" | "External")
                || result["messages"].as_array().is_some_and(|m| !m.is_empty())
        );
        result["owned"] = (state == "Running").into();
        result["state"] = state.into();
        result["source"] = "provider".into();
        Ok(result)
    })?;
    Ok((page, inputs))
}

pub(crate) fn read(
    store: Option<&Store>,
    node: Option<&Node>,
    id: &str,
    before: Option<&str>,
    timeline: bool,
) -> Result<Value> {
    let (tid, sid) = id
        .strip_prefix("child:")
        .and_then(|s| s.split_once(':'))
        .context("Unknown subagent")?;
    child_page(resolve(store, node, tid)?, sid, before, timeline)
}
