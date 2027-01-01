use super::*;
use rusqlite::{OptionalExtension, params};

// Allow up to five minutes for clock skew in provider reset timestamps.
pub(crate) const MAX_WINDOW: u64 = 5 * 3600 + 300;
pub(crate) const CONTINUE: &str = "The five-hour usage window reset. Continue the unfinished task in this session from your last checkpoint. Check what already completed before acting. Do not repeat completed actions. If the task is already complete, report that and stop.";

pub fn setting(s: &Store, tid: &str, enabled: Option<bool>) -> Result<String> {
    if !matches!(s.agent(tid)?.as_str(), "claude" | "codex") {
        return Ok("Automatic quota resume supports Codex and Claude.".into());
    }
    let db = s.db()?;
    if let Some(on) = enabled {
        if on {
            db.execute(
                "INSERT OR IGNORE INTO quota_resume(tid,owner) VALUES(?,?)",
                params![tid, s.owner],
            )?;
            if s.agent(tid)? == "claude" {
                crate::node::limits::arm_prior(s, tid)?;
            }
        } else {
            db.execute(
                "DELETE FROM quota_resume WHERE tid=? AND owner=?",
                params![tid, s.owner],
            )?;
        }
    }
    let due: Option<Option<i64>> = db
        .query_row(
            "SELECT due FROM quota_resume WHERE tid=? AND owner=?",
            params![tid, s.owner],
            |r| r.get(0),
        )
        .optional()?;
    Ok(match due{
        None=>"Five-hour auto-resume is off.".into(),
        Some(None)=>"Five-hour auto-resume is on for this thread. Solo turns continue after a confirmed reset. Use !autoresume off to cancel.".into(),
        Some(Some(t))=>format!("Five-hour auto-resume is on. Waiting until <t:{t}:f>. Use !autoresume off to cancel."),
    })
}
pub fn cancel(s: &Store, tid: &str) -> Result<bool> {
    Ok(s.db()?.execute(
        "UPDATE quota_resume SET due=NULL,session=NULL WHERE tid=? AND owner=? AND due IS NOT NULL",
        params![tid, s.owner],
    )? == 1)
}
pub fn arm(s: &Store, tid: &str, due: u64, now: i64) -> Result<bool> {
    let Ok(due) = i64::try_from(due) else {
        return Ok(false);
    };
    if due <= now || due.abs_diff(now) > MAX_WINDOW {
        return Ok(false);
    }
    Ok(s.db()?.execute("UPDATE quota_resume SET due=?3,session=t.session,agent=t.agent FROM threads t JOIN prefs p ON t.id=p.tid WHERE quota_resume.tid=?1 AND quota_resume.owner=?2 AND t.id=?1 AND t.owner=?2 AND t.session IS NOT NULL AND p.strategy='solo'",params![tid,s.owner,due])?==1)
}

fn claim(s: &Store, tid: &str, sid: &str, agent: &str, now: i64) -> Result<bool> {
    Ok(s.db()?.execute("UPDATE quota_resume SET due=NULL,session=NULL WHERE tid=? AND owner=? AND session=? AND agent=? AND due<=?",params![tid,s.owner,sid,agent,now])?==1)
}
fn resume(app: &Arc<App>, tid: &str, now: i64) -> Result<bool> {
    let mut live = app.live.lock().unwrap();
    if live.contains_key(tid) || app.draining.load(Ordering::Acquire) {
        return Ok(false);
    }
    let s = &app.store;
    let settings = s.turn(tid, CONTINUE.into())?;
    let Some(id) = settings.request.session.as_deref() else {
        return Ok(false);
    };
    if settings.strategy != "solo"
        || history::occupied(&settings.agent, id)
        || !claim(s, tid, id, &settings.agent, now)?
    {
        return Ok(false);
    }
    recovery::starting(s, tid)?;
    let (tx, rx) = mpsc::unbounded_channel();
    live.insert(tid.into(), tx);
    app.drive(tid.into(), settings, rx, false, None);
    Ok(true)
}
pub async fn tick(app: &Arc<App>) -> Result<()> {
    let s = &app.store;
    let now = epoch();
    let rows = s
        .db()?
        .prepare("SELECT tid FROM quota_resume WHERE owner=? AND due<=?")?
        .query_map(params![s.owner, now], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for tid in rows {
        let Ok(_guard) = app.launches.try_read() else {
            break;
        };
        if app.api.paused() {
            if !crate::node::bound_thread(s, &tid) {
                continue;
            }
        } else if app.api.check(s, &tid).await.is_err() {
            continue;
        }
        match resume(app, &tid, now) {
            Ok(true) => {
                let _ = app
                    .api
                    .send(
                        s,
                        &tid,
                        "Five-hour reset reached. Resuming this session.",
                        false,
                    )
                    .await;
            }
            Ok(false) => {}
            Err(_) => log_event("Quota resume check deferred"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opt_in_session_bound_one_shot() -> Result<()> {
        let (root, s) = crate::tests::fixture();
        let sid = "11111111-1111-4111-8111-111111111111";
        s.bind_agent(
            "claude",
            "100",
            root.path(),
            Some(sid),
            ("write", true),
            None,
        )?;
        assert!(!arm(&s, "100", 200, 100)?);
        setting(&s, "100", Some(true))?;
        assert!(!arm(&s, "100", 100, 100)?);
        assert!(!arm(&s, "100", 70000, 100)?);
        assert!(arm(&s, "100", 200, 100)?);
        assert!(!claim(&s, "100", sid, "claude", 199)?);
        assert!(!claim(&s, "100", "different", "claude", 200)?);
        assert!(claim(&s, "100", sid, "claude", 201)?);
        assert!(!claim(&s, "100", sid, "claude", 202)?);
        assert!(arm(&s, "100", 300, 202)?);
        setting(&s, "100", Some(false))?;
        assert!(!claim(&s, "100", sid, "claude", 301)?);
        Ok(())
    }
}
