use super::*;
use rusqlite::{Connection, OptionalExtension, params};

const DAY: i64 = 86400;
const QUIET: i64 = DAY - 600;

#[derive(Default)]
struct Power {
    active: usize,
    request: Option<power::Awake>,
}
static POWER: Mutex<Power> = Mutex::new(Power {
    active: 0,
    request: None,
});
pub struct Working;
impl Drop for Working {
    fn drop(&mut self) {
        let mut p = POWER.lock().unwrap();
        p.active -= 1;
        if p.active == 0 {
            p.request = None;
        }
    }
}

fn power_setting(
    db: &Connection,
    owner: &str,
    p: &mut Power,
    enabled: Option<bool>,
) -> Result<bool> {
    if let Some(on) = enabled {
        db.execute(
            "INSERT OR REPLACE INTO power_preferences VALUES(?,?)",
            params![owner, on],
        )?;
    }
    let on: bool = db.query_row(
        "SELECT coalesce((SELECT enabled FROM power_preferences WHERE owner=?),1)",
        [owner],
        |r| r.get(0),
    )?;
    if !on {
        p.request = None;
    } else if p.active > 0 && p.request.is_none() {
        p.request = power::Awake::new().ok();
    }
    Ok(on)
}

pub fn working(app: &App) -> Result<Working> {
    let db = app.store.db()?;
    let mut p = POWER.lock().unwrap();
    p.active += 1;
    if let Err(e) = power_setting(&db, &app.store.owner, &mut p, None) {
        p.active -= 1;
        return Err(e);
    }
    Ok(Working)
}

fn summary(db: &Connection, owner: &str, now: i64) -> Result<String> {
    let since = now - DAY;
    let mut text=db.query_row("SELECT count(*) FILTER (WHERE outcome='Done'),count(*) FILTER (WHERE outcome='Failed'),count(*) FILTER (WHERE outcome='Stopped')
            FROM events e JOIN threads t ON e.tid=t.id WHERE owner=? AND stamp>=?",params![owner,since],|r|Ok(format!("**Nightwire · past 24 hours**\n{} done · {} failed · {} stopped",r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?)))?;
    let mut q = db.prepare(
        "SELECT t.id,t.agent,a.state,a.updated,s.due,s.remaining
            FROM threads t JOIN activity a ON a.tid=t.id
            LEFT JOIN schedules s ON s.tid=t.id
            WHERE t.owner=? AND a.updated>=? ORDER BY a.updated DESC LIMIT 10",
    )?;
    let mut rows = q.query(params![owner, since])?;
    while let Some(r) = rows.next()? {
        let tid: String = r.get(0)?;
        let agent: String = r.get(1)?;
        let state: String = r.get(2)?;
        let time: i64 = r.get(3)?;
        text += &format!("\n<#{tid}> · {agent} · {state} <t:{time}:R>");
        if let Some(due) = r.get::<_, Option<i64>>(4)? {
            text += &format!(" · next <t:{due}:R> ×{}", r.get::<_, i64>(5)?);
        }
    }
    Ok(text)
}

fn enabled(db: &Connection, tid: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT coalesce((SELECT enabled FROM thread_keepalive WHERE tid=?),1)",
        [tid],
        |r| r.get(0),
    )?)
}

pub async fn handle(app: &Arc<App>, v: &Value, tid: &str, cmd: &str) -> Result<String> {
    let s = &app.store;
    let db = s.db()?;
    let now = epoch();
    let toggle = option(v, "enabled").as_bool();
    if cmd == "awake" {
        let mut p = POWER.lock().unwrap();
        let on = power_setting(&db, &s.owner, &mut p, toggle)?;
        let state = if !on {
            "off"
        } else if p.active == 0 {
            "automatic · idle"
        } else if p.request.is_some() {
            "active"
        } else {
            "unavailable"
        };
        let mut report = format!("Keep awake · {state} · Windows · {} working", p.active);
        if option(v, "test") == true {
            report += if p.request.is_some() {
                "\nHost sleep request already active."
            } else if power::Awake::new().is_ok() {
                "\nHost accepted the test request. Test released."
            } else {
                "\nHost declined the sleep request."
            };
        }
        return Ok(report);
    }
    if cmd == "digest" {
        let mut text = summary(&db, &s.owner, now)?;
        if let Some(hour) = option(v, "hour").as_i64() {
            ensure!((-1..24).contains(&hour));
            if hour == -1 {
                db.execute("DELETE FROM digest WHERE owner=?", [&s.owner])?;
                text += "\nDaily digest disabled.";
            } else {
                db.execute(
                    "INSERT OR REPLACE INTO digest VALUES (?,?,?)",
                    params![s.owner, hour, (now - hour * 3600) / DAY],
                )?;
                text +=
                    &format!("\nDaily digest enabled for {hour:02}:00 UTC in the parent channel.");
            }
        }
        return Ok(text);
    }
    ensure!(tid != s.parent);
    s.agent(tid)?;
    match cmd {
        "keepalive" => {
            if let Some(on) = toggle {
                db.execute(
                    "INSERT INTO thread_keepalive(tid,enabled) VALUES (?,?)
            ON CONFLICT(tid) DO UPDATE SET enabled=excluded.enabled",
                    params![tid, on],
                )?;
            }
            Ok(if enabled(&db,tid)? {
                    "Keepalive **on** · After 23h 50m of silence, Nightwire posts a quiet reminder. No agent runs."
                }else{
                    "Keepalive **off** · This thread can archive normally."
                }.into())
        }
        "unschedule" => Ok(
            if db.execute("DELETE FROM schedules WHERE tid=?", [tid])? > 0 {
                "Schedule removed."
            } else {
                "No schedule in this thread."
            }
            .into(),
        ),
        "schedule" => {
            let prompt = option(v, "prompt").as_str().context("missing prompt")?;
            let minutes = option(v, "minutes").as_i64().context("missing minutes")?;
            let runs = option(v, "runs").as_i64().unwrap_or(1);
            let period = match option(v, "repeat").as_str().unwrap_or("once") {
                "once" => 0,
                "daily" => DAY,
                "weekly" => 7 * DAY,
                _ => anyhow::bail!("unsupported interval"),
            };
            ensure!((1..=525600).contains(&minutes) && !prompt.trim().is_empty());
            if runs < 1 || period == 0 && runs != 1 {
                return Ok("Choose a positive run count. A one-time job runs once.".into());
            }
            let due = now + minutes * 60;
            let active = app.live.lock().unwrap();
            if active.contains_key(tid) || s.queued(tid)? > 0 {
                return Ok("Wait for pending work to finish or use /stop first.".into());
            }
            if db.execute(
                "INSERT OR REPLACE INTO schedules SELECT id,?,?,?,? FROM threads
            WHERE id=? AND owner=? AND writable=0
            AND NOT EXISTS(SELECT 1 FROM backlog WHERE tid=?)",
                params![prompt, due, period, runs, tid, s.owner, tid],
            )? == 0
            {
                return Ok(
                    "Schedules require an idle read-only thread. Check /permissions and /queue."
                        .into(),
                );
            }
            Ok(format!(
                "Next run <t:{due}:F> · {runs} total. /unschedule cancels it."
            ))
        }
        _ => anyhow::bail!("unknown command"),
    }
}

fn claim(db: &Connection, tid: &str, owner: &str, now: i64) -> Result<Option<String>> {
    let Some((prompt, due, period, left)) = db
        .query_row(
            "SELECT prompt,due,period,remaining
            FROM schedules s JOIN threads t ON s.tid=t.id
            WHERE s.tid=? AND t.owner=? AND s.due<=? AND t.writable=0
            AND NOT EXISTS(SELECT 1 FROM backlog WHERE tid=t.id)
            AND NOT EXISTS(SELECT 1 FROM native_queue WHERE tid=t.id)",
            params![tid, owner, now],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(None);
    };
    // Consume before starting a model turn. Skip missed intervals after sleep.
    let changed = if left == 1 {
        db.execute(
            "DELETE FROM schedules WHERE tid=? AND due=? AND prompt=? AND period=? AND remaining=1",
            params![tid, due, prompt, period],
        )?
    } else {
        ensure!(left > 1 && [DAY, 7 * DAY].contains(&period));
        let next = due + (1 + (now - due) / period) * period;
        db.execute(
            "UPDATE schedules SET remaining=remaining-1,due=?
            WHERE tid=? AND due=? AND prompt=? AND period=? AND remaining=?",
            params![next, tid, due, prompt, period, left],
        )?
    };
    Ok((changed == 1).then_some(prompt))
}

fn created(id: &str) -> Result<i64> {
    Ok(((id.parse::<i64>()? >> 22) + 1_420_070_400_000) / 1000)
}

async fn thread(app: &Arc<App>, tid: &str, scheduled: bool, now: i64) -> Result<()> {
    let Ok(_launch) = app.launches.try_read() else {
        return Ok(());
    };
    if app.draining.load(Ordering::Acquire) {
        return Ok(());
    }
    let s = &app.store;
    if !scheduled
        && (created(tid)? + QUIET > now
            || s.db()?.execute(
                "INSERT INTO thread_keepalive(tid,next_due) VALUES (?,?)
            ON CONFLICT(tid) DO UPDATE SET next_due=excluded.next_due
            WHERE enabled=1 AND next_due<=?",
                params![tid, now + 600, now],
            )? == 0)
    {
        return Ok(());
    }
    app.api.check(s, tid).await?;
    let info = app
        .api
        .api(Method::GET, &format!("channels/{tid}"), Value::Null)
        .await?;
    if app.draining.load(Ordering::Acquire) || info["thread_metadata"]["locked"] != false {
        return Ok(());
    }
    if scheduled {
        if app.live.lock().unwrap().contains_key(tid) || app.runners.sessions.inherited(tid) {
            return Ok(());
        }
        let (req, _) = s.request(tid, String::new())?;
        if let Some(id) = &req.session
            && history::occupied(&s.agent(tid)?, id)
        {
            return Ok(());
        }
        if let Some(prompt) = claim(&s.db()?, tid, &s.owner, now)?
            && app.submit_if_idle(tid.into(), prompt).is_err()
        {
            app.api
                .send(
                    s,
                    tid,
                    "Scheduled turn could not start. Check /status and /schedule.",
                    false,
                )
                .await?;
        }
    } else {
        let mut due = created(info["last_message_id"].as_str().unwrap_or(tid))? + QUIET;
        if due <= now && enabled(&s.db()?, tid)? {
            app.api
                .send(
                    s,
                    tid,
                    "🌙 Keeping this thread visible · Disable with `/keepalive enabled:False`",
                    false,
                )
                .await?;
            due = epoch() + QUIET;
        }
        s.db()?.execute(
            "UPDATE thread_keepalive SET next_due=? WHERE tid=?",
            params![due, tid],
        )?;
    }
    Ok(())
}

// Commit before calling Discord. If Discord accepts the request but the app
// loses the response, another generation must not send that occurrence again.
fn claim_digest(db: &mut Connection, owner: &str, now: i64) -> Result<Option<String>> {
    let tx = db.transaction()?;
    let changed = tx.execute(
        "UPDATE digest SET last_day=?1 WHERE owner=?2 AND last_day<?1 AND hour<=?3",
        params![now / DAY, owner, now % DAY / 3600],
    )?;
    if changed == 0 {
        return Ok(None);
    }
    let text = summary(&tx, owner, now)?;
    tx.commit()?;
    Ok(Some(text))
}

pub(crate) fn due(s: &Store, now: i64) -> Result<Vec<(String, bool)>> {
    let rows = s
        .db()?
        .prepare(
            "SELECT t.id,1 FROM threads t JOIN schedules s ON t.id=s.tid
            WHERE t.owner=?1 AND t.writable=0 AND s.due<=?2 AND NOT EXISTS(SELECT 1 FROM quota_resume q WHERE q.tid=t.id AND q.due IS NOT NULL)
            UNION ALL SELECT t.id,0 FROM threads t LEFT JOIN thread_keepalive k ON t.id=k.tid
            WHERE t.owner=?1 AND coalesce(k.enabled,1)=1 AND coalesce(k.next_due,0)<=?2",
        )?
        .query_map(params![s.owner, now], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}
pub(crate) async fn tick(app: &Arc<App>) -> Result<()> {
    dispatch(app, due(&app.store, epoch())?).await
}
pub(crate) async fn dispatch(app: &Arc<App>, rows: Vec<(String, bool)>) -> Result<()> {
    let now = epoch();
    let s = &app.store;
    {
        let Ok(_launch) = app.launches.try_read() else {
            return Ok(());
        };
        if app.draining.load(Ordering::Acquire) {
            return Ok(());
        }
        let digest = claim_digest(&mut s.db()?, &s.owner, now)?;
        if let Some(text) = digest
            && app.api.send(s, &s.parent, &text, false).await.is_err()
        {
            crate::log_event("Daily digest delivery unconfirmed, skipping replay");
        }
    }
    for (tid, scheduled) in rows {
        if app.draining.load(Ordering::Acquire) {
            break;
        }
        if thread(app, &tid, scheduled, now).await.is_err() {
            crate::log_event("Scheduled thread check deferred");
        }
    }
    Ok(())
}

pub async fn watch(app: Arc<App>) {
    loop {
        if !app.draining.load(Ordering::Acquire) && crate::quota::tick(&app).await.is_err() {
            crate::log_event("Quota resume check deferred");
        }
        if !app.draining.load(Ordering::Acquire) && tick(&app).await.is_err() {
            crate::log_event("Schedule check deferred");
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema(db: &Connection) -> Result<()> {
        db.execute_batch("CREATE TABLE threads (id TEXT, owner TEXT, agent TEXT, writable INTEGER);
            CREATE TABLE schedules(tid TEXT PRIMARY KEY,prompt TEXT,due INTEGER,period INTEGER,remaining INTEGER);
            CREATE TABLE native_queue(tid TEXT);
            CREATE TABLE backlog(tid TEXT);
            CREATE TABLE events(tid TEXT,outcome TEXT, stamp INTEGER);
            CREATE TABLE digest(owner TEXT PRIMARY KEY,hour INTEGER,last_day INTEGER);
            CREATE TABLE activity(tid TEXT,state TEXT, updated INTEGER);
            CREATE TABLE power_preferences(owner TEXT PRIMARY KEY,enabled INTEGER);
            CREATE TABLE thread_keepalive(tid TEXT PRIMARY KEY,enabled INTEGER DEFAULT 1,next_due INTEGER DEFAULT 0);
            INSERT INTO threads VALUES ('4','3','codex',0),('5','6','koji',0);
            INSERT INTO schedules VALUES('4','hello',100,86400,2);")?;
        Ok(())
    }
    fn db() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        schema(&db)?;
        Ok(db)
    }

    #[test]
    fn concurrent_generations_claim_digest_once_after_sleep() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("schedule.sqlite");
        let mut one = Connection::open(&path)?;
        schema(&one)?;
        one.execute("INSERT INTO digest VALUES ('3',6,1)", [])?;
        let due = DAY * 10 + 6 * 3600;
        assert!(claim_digest(&mut one, "3", due - 1)?.is_none());
        assert!(claim_digest(&mut one, "other", due)?.is_none());
        let mut two = Connection::open(&path)?;
        let barrier = std::sync::Barrier::new(2);
        let attempt = |db: &mut Connection| -> Result<usize> {
            barrier.wait();
            Ok(usize::from(claim_digest(db, "3", due)?.is_some()))
        };
        let count = std::thread::scope(|scope| -> Result<usize> {
            let peer = scope.spawn(|| attempt(&mut two));
            Ok(attempt(&mut one)? + peer.join().unwrap()?)
        })?;
        assert_eq!(count, 1);
        assert!(claim_digest(&mut one, "3", due + 1)?.is_none());
        assert!(claim_digest(&mut two, "3", due + DAY)?.is_some());
        Ok(())
    }

    #[test]
    fn one_claim_after_sleep() -> Result<()> {
        let db = db()?;
        let now = DAY * 10 + 123;
        assert!(claim(&db, "4", "6", now)?.is_none());
        assert_eq!(claim(&db, "4", "3", now)?.as_deref(), Some("hello"));
        assert!(claim(&db, "4", "3", now)?.is_none());
        assert!(claim(&db, "4", "3", 11 * DAY + 99)?.is_none());
        assert!(claim(&db, "4", "3", 11 * DAY + 100)?.is_some());
        assert!(claim(&db, "4", "3", 12 * DAY + 100)?.is_none());
        Ok(())
    }

    #[test]
    fn queued_and_writable_are_skipped() -> Result<()> {
        let db = db()?;
        db.execute_batch("INSERT INTO native_queue VALUES('4')")?;
        assert!(claim(&db, "4", "3", 101)?.is_none());
        db.execute_batch("DELETE FROM native_queue; UPDATE threads SET writable=1")?;
        assert!(claim(&db, "4", "3", 101)?.is_none());
        Ok(())
    }

    #[test]
    fn digest_scoped_to_owner_and_time() -> Result<()> {
        let db = db()?;
        db.execute_batch(
            "INSERT INTO events VALUES ('4','Done',3600),('4','Stopped',12),('5','Failed',3600);
            INSERT INTO activity VALUES ('4','Done',3600),('5','Failed',3600)",
        )?;
        let report = summary(&db, "3", DAY + 100)?;
        assert!(
            report.contains("1 done")
                && report.contains("0 failed")
                && report.contains("0 stopped")
        );
        assert!(report.contains("<#4>") && !report.contains("<#5>"));
        Ok(())
    }

    #[test]
    fn preferences_and_snowflake() -> Result<()> {
        let db = db()?;
        assert!(enabled(&db, "4")?);
        db.execute_batch("INSERT INTO thread_keepalive VALUES ('4',0,0)")?;
        assert!(!enabled(&db, "4")?);
        let id = (1234i64 << 22) | 0x3fffff;
        assert_eq!(created(&id.to_string())?, 1420070401);
        let mut p = Power::default();
        assert!(power_setting(&db, "3", &mut p, None)?);
        assert!(p.request.is_none());
        p.active = 1;
        assert!(!power_setting(&db, "3", &mut p, Some(false))?);
        assert!(p.request.is_none());
        assert!(power_setting(&db, "3", &mut p, Some(true))?);
        assert!(p.request.is_some());
        assert!(!power_setting(&db, "3", &mut p, Some(false))?);
        assert!(p.request.is_none());
        Ok(())
    }
}
