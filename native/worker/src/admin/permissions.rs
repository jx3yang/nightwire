use super::*;
use rusqlite::{Connection, OptionalExtension, params};
type Live = HashMap<String, UnboundedSender<Command>>;

fn change(
    db: &Connection,
    s: &Store,
    tid: &str,
    mode: &str,
    explicit: bool,
    live: &Live,
) -> Result<bool> {
    let blocked: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM backlog WHERE tid=?1
         UNION ALL SELECT 1 FROM native_queue WHERE tid=?1
         UNION ALL SELECT 1 FROM schedules WHERE tid=?1 AND ?2)",
        params![tid, mode != "read"],
        |r| r.get(0),
    )?;
    if live.contains_key(tid) || blocked {
        return Ok(false);
    }
    ensure!(
        db.execute(
            "UPDATE threads SET writable=? WHERE owner=? AND id=?",
            params![mode != "read", s.owner, tid]
        )? == 1
    );
    db.execute(
        "INSERT OR REPLACE INTO codex_modes VALUES(?,?,?)",
        params![tid, mode, explicit],
    )?;
    Ok(true)
}

pub fn configure(s: &Store, tid: &str, opts: &Value, live: &Live) -> Result<String> {
    let default = opts["scope"] == "codex-default";
    let mode = opts["mode"].as_str();
    if let Some(mode) = mode {
        ensure!(matches!(mode, "write" | "ask" | "read"));
    }
    let network = opts["network"].as_bool();
    let full = opts["full_host"].as_bool();
    if network.is_some() && !default {
        return Ok("Set network using scope codex-default.".into());
    }
    if !opts["windows"].is_null() {
        return Ok("Windows is native. Use full_host for unrestricted host access.".into());
    }
    if full.is_some() && (mode.is_some() || network.is_some()) {
        return Ok("Set full_host separately.".into());
    }
    if !default {
        s.agent(tid)?;
    }
    let mut db = s.db()?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let key = [&s.owner, &s.guild, &s.parent];
    let scope = if default { "" } else { tid };
    let mut online: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM codex_network WHERE owner=? AND guild=? AND channel=?)",
        key,
        |r| r.get(0),
    )?;
    if (network == Some(true) && !online || full == Some(true)) && tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM threads WHERE owner=?1 AND writable=1
         AND (?2='' OR id=?2) AND id IN (SELECT tid FROM backlog UNION ALL SELECT tid FROM native_queue))",
        params![s.owner,scope],|r|r.get::<_,bool>(0)
    )?{
        return Ok("Resolve queued writable replies before expanding access.".into());
    }
    if let Some(enabled) = network {
        tx.execute(
            if enabled {
                "INSERT OR IGNORE INTO codex_network VALUES(?,?,?)"
            } else {
                "DELETE FROM codex_network WHERE owner=? AND guild=? AND channel=?"
            },
            key,
        )?;
        online = enabled;
    }
    if let Some(enabled) = full {
        if default && !enabled {
            tx.execute(
                "DELETE FROM codex_full_host WHERE owner=? AND guild=? AND channel=? AND enabled=1",
                key,
            )?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO codex_full_host VALUES(?,?,?,?,?)",
            params![s.owner, s.guild, s.parent, scope, enabled],
        )?;
    }
    let host=tx.query_row("SELECT enabled FROM codex_full_host WHERE owner=? AND guild=? AND channel=? AND tid IN ('',?) ORDER BY tid DESC LIMIT 1",params![s.owner,s.guild,s.parent,scope],|r|r.get::<_,bool>(0)).optional()?.unwrap_or(true);
    let mut extra = String::new();
    if let Some(mode) = mode {
        if default {
            tx.execute(
                "INSERT OR REPLACE INTO codex_defaults VALUES(?,?,?,?)",
                params![s.owner, s.guild, s.parent, mode],
            )?;
            let ids=tx.prepare("SELECT id FROM threads LEFT JOIN codex_modes ON tid=id WHERE owner=? AND writable=1 AND coalesce(explicit,0)=0")?.query_map([&s.owner],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            let mut n = 0;
            for id in &ids {
                if change(&tx, s, id, mode, false, live)? {
                    n += 1;
                }
            }
            extra = format!(
                "\nUpdated {n} writable threads. Skipped {} busy or scheduled threads. Explicit modes and read-only threads preserved.",
                ids.len() - n
            );
        } else if !change(&tx, s, tid, mode, true, live)? {
            return Ok(
                "Resolve active turns, pending replies and conflicting schedules first.".into(),
            );
        }
    }
    tx.commit()?;
    let name = if default { "Default" } else { "Thread" };
    let access = if default {
        s.default_mode()?
    } else {
        s.mode(tid, None)?
    };
    let host = if host && online && access != "read" {
        "full host"
    } else {
        "sandboxed"
    };
    let net = if online { "on" } else { "off" };
    Ok(format!(
        "{name} · **{access}** · {host} · network preference {net}{extra}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defaults_keep_explicit_and_backlogged_threads() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let s = Store {
            file: tmp.path().join("s.sqlite"),
            owner: "1".into(),
            guild: "2".into(),
            parent: "3".into(),
            hourly: false,
        };
        let db = Connection::open(&s.file)?;
        db.execute_batch(include_str!("../schema.sql"))?;
        s.init()?;
        for (tid, explicit) in [("21", true), ("22", false), ("23", false)] {
            s.bind_agent("codex", tid, tmp.path(), None, ("write", explicit), true)?;
        }
        s.enqueue("23", "later")?;
        let live = Live::new();
        let report = configure(
            &s,
            &s.parent,
            &json!({"scope":"codex-default","mode":"ask"}),
            &live,
        )?;
        assert!(report.contains("Updated 1 writable"));
        assert_eq!(s.mode("21", None)?, "write");
        assert_eq!(s.mode("22", None)?, "ask");
        assert_eq!(s.mode("23", None)?, "write");
        let report = configure(&s, "23", &json!({"full_host":true}), &live)?;
        assert!(report.contains("queued"));
        configure(&s, "22", &json!({"mode":"read"}), &live)?;
        assert_eq!(s.mode("22", None)?, "read");
        Ok(())
    }
}
