//! Resolve the authorized lead from the host before reading provider data.
use super::*;
use nightwire_transcript::{Lead, child_page, lead_page};
use rusqlite::OpenFlags;
use std::path::Path;

fn leads(store: &Store) -> Result<Vec<Lead>> {
    let db = Connection::open_with_flags(&store.file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut query=db.prepare("SELECT t.id,t.agent,t.session,t.cwd FROM threads t JOIN discord_cursor c ON c.tid=t.id
        WHERE t.owner=? AND c.guild=? AND c.channel=? AND t.agent IN ('codex','claude') AND t.session IS NOT NULL")?;
    let rows = query.query_map(params![store.owner, store.guild, store.parent], |r| {
        Ok(Lead {
            tid: r.get(0)?,
            agent: r.get(1)?,
            sid: r.get(2)?,
            cwd: PathBuf::from(r.get::<_, String>(3)?),
        })
    })?;
    let mut leads = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    leads.retain(|r| history::valid(&r.sid));
    Ok(leads)
}

fn local_leads(db: &Connection, cwd: &Path) -> Result<Vec<Lead>> {
    let mut stmt=db.prepare("SELECT id, agent, sid FROM sessions WHERE cwd=? AND id NOT LIKE 'linked:%' AND agent IN ('codex','claude') AND sid IS NOT NULL")?;
    let rows = stmt.query_map([cwd.to_str().context("Invalid workspace")?], |row| {
        Ok(Lead {
            tid: format!("local-{}", row.get::<_, String>(0)?),
            agent: row.get(1)?,
            sid: row.get(2)?,
            cwd: cwd.into(),
        })
    })?;
    let mut leads = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    leads.retain(|l| history::valid(&l.sid));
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
    }
    nightwire_transcript::append(all, rows, node.is_some())
}

pub(crate) fn lead(
    store: &Store,
    tid: &str,
    before: Option<&str>,
    timeline: bool,
) -> Result<Value> {
    let lead = leads(store)?
        .into_iter()
        .find(|l| l.tid == tid)
        .context("Unknown lead")?;
    lead_page(lead, before, timeline)
}

pub(super) fn local(node: &Node, id: &str, before: Option<&str>) -> Result<Value> {
    let (lead, state) = {
        let db = node.db.lock().unwrap();
        let lead = local_leads(&db, &node.cwd)?
            .into_iter()
            .find(|l| l.tid.strip_prefix("local-") == Some(id))
            .context("Unknown local lead")?;
        let state: String =
            db.query_row("SELECT state FROM sessions WHERE id=?", [id], |r| r.get(0))?;
        (lead, state)
    };
    let mut result = lead_page(lead, before, true)?;
    ensure!(before.is_some() || result["messages"].as_array().is_some_and(|m| !m.is_empty()));
    result["owned"] = (state == "Running").into();
    result["state"] = state.into();
    result["source"] = "provider".into();
    Ok(result)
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
    let all = if tid.starts_with("local-") {
        let host = node.context("Local session missing")?;
        local_leads(&host.db.lock().unwrap(), &host.cwd)?
    } else {
        leads(store.context("Linked sessions disabled")?)?
    };
    let lead = all
        .into_iter()
        .find(|l| l.tid == tid)
        .context("Unknown lead")?;
    child_page(lead, sid, before, timeline)
}
