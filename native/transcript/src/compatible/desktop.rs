//! During a rolling desktop upgrade only the current user's loopback
//! standalone inventory can be augmented. Never touch a remote machine's list
//! or dispatch input without a host that supports external sessions.
use super::*;
use discovery::Inventory;

fn local() -> &'static Inventory {
    static INDEX: std::sync::OnceLock<Inventory> = std::sync::OnceLock::new();
    INDEX.get_or_init(Inventory::local)
}

pub fn eligible(v: &Value) -> bool {
    v.get("discovery").is_none()
        && v["sessions"]
            .as_array()
            .is_some_and(|items| items.iter().any(|r| r["id"] == "new:codex"))
}

fn bindings(file: &Path, items: &[Value], linked: bool, leads: &mut Vec<Lead>) -> Result<()> {
    let ids = items
        .iter()
        .filter_map(|r| r["id"].as_str())
        .filter_map(|id| {
            if linked {
                id.strip_prefix("linked:")
            } else {
                (!id.contains(':')).then_some(id)
            }
        })
        .collect::<HashSet<_>>();
    if ids.is_empty() {
        return Ok(());
    }
    ensure!(history::regular(file, false));
    let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut q=db.prepare(if linked{
        "SELECT t.id,t.agent,t.session,t.cwd FROM threads t JOIN discord_cursor c ON c.tid=t.id WHERE t.session IS NOT NULL"
    }else{
        "SELECT id,agent,sid,cwd FROM sessions WHERE sid IS NOT NULL"
    })?;
    let mut rows = q.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        if ids.contains(id.as_str()) {
            leads.push(Lead {
                tid: if linked { id } else { format!("local-{id}") },
                agent: row.get(1)?,
                sid: row.get(2)?,
                cwd: PathBuf::from(row.get::<_, String>(3)?),
            });
        }
    }
    Ok(())
}

pub fn extend(dir: &Path, reply: &mut Value) -> Result<()> {
    ensure!(eligible(reply));
    let items = reply["sessions"]
        .as_array_mut()
        .context("Missing inventory")?;
    let mut known = Vec::new();
    bindings(&dir.join("node.sqlite"), items, false, &mut known)?;
    bindings(
        &dir.with_file_name("sessions.sqlite"),
        items,
        true,
        &mut known,
    )?;
    let start = items.len();
    local().append(known, items)?;
    for row in &mut items[start..] {
        if row["id"].as_str().is_some_and(external) {
            row["archive"] = true.into();
        }
    }
    Ok(())
}

pub fn external(id: &str) -> bool {
    id.starts_with(discovery::PREFIX) || id.starts_with("child:local-external-")
}

pub fn has_entry(id: &str) -> bool {
    binding(id).is_ok()
}

pub(super) fn binding(id: &str) -> Result<(Lead, Option<&str>)> {
    let (target, child) = if let Some((id, sid)) = id
        .strip_prefix("child:local-")
        .and_then(|raw| raw.split_once(':'))
    {
        (id, Some(sid))
    } else {
        (id, None)
    };
    Ok((
        local().lookup(target).context("Unknown archive session")?,
        child,
    ))
}

pub fn read(body: &Value) -> Result<Value> {
    ensure!(body["op"] == "read" && body["archive"] == true);
    let (lead, child) = binding(field(body, "id")?)?;
    let before = body["before"].as_str();
    if let Some(sid) = child {
        return child_page(lead, sid, before, true);
    }
    let mut page = lead_page(lead, before, true)?;
    page["source"] = "provider".into();
    page["state"] = "Saved".into();
    Ok(page)
}

#[test]
fn only_standalone_legacy_lists_are_augmented() {
    let mut v = json!({"sessions":[{"id":"linked:1"}]});
    assert!(!eligible(&v));
    v["sessions"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"new:codex"}));
    assert!(eligible(&v));
    v["discovery"] = 1.into();
    assert!(!eligible(&v));
    assert!(binding("unknown").is_err());
    assert!(read(&json!({"op":"send","id":"unknown","archive":true})).is_err());
}
