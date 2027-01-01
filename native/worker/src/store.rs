use anyhow::{Result, ensure};
use nightwire_agent::{Access, Request};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::path::{Path, PathBuf};

pub struct TurnSettings {
    pub request: Request,
    pub agent: String,
    pub strategy: String,
    pub notify: bool,
    pub approval: bool,
}

#[derive(Clone)]
pub struct Store {
    pub file: PathBuf,
    pub hourly: bool,
    pub owner: String,
    pub guild: String,
    pub parent: String,
}
impl Store {
    pub fn load(config: &Path) -> Result<Self> {
        let v: toml::Value = std::fs::read_to_string(config)?.parse()?;
        let id = |k: &str| -> Result<String> {
            let n = v.get(k).and_then(|x| x.as_integer()).unwrap_or_default();
            ensure!(n >= 10_000_000_000_000_000, "invalid id");
            Ok(n.to_string())
        };
        Ok(Self {
            hourly: v
                .get("codex_hourly")
                .and_then(|x| x.as_bool())
                .unwrap_or(false),
            file: config.with_file_name("sessions.sqlite"),
            owner: id("owner_id")?,
            guild: id("guild_id")?,
            parent: id("channel_id")?,
        })
    }
    pub fn db(&self) -> Result<Connection> {
        Ok(Connection::open_with_flags(
            &self.file,
            OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?)
    }
    pub fn check(&self) -> Result<i64> {
        let db = Connection::open_with_flags(&self.file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        Ok(db.query_row(
            "SELECT count(*) FROM threads WHERE owner=? AND agent='codex'",
            [&self.owner],
            |r| r.get(0),
        )?)
    }
    pub fn default_mode(&self) -> Result<String> {
        self.default_mode_in(&self.db()?)
    }
    fn default_mode_in(&self, db: &Connection) -> Result<String> {
        Ok(db
            .query_row(
                "SELECT mode FROM codex_defaults WHERE owner=? AND guild=? AND channel=?",
                params![self.owner, self.guild, self.parent],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_else(|| "write".into()))
    }
    /// Local chats on a linked host share the owner's defaults. No thread
    /// override applies. An explicit "ask" still needs an approval surface.
    pub fn desktop_access(&self) -> Result<Option<Access>> {
        let mut db = self.db()?;
        let tx = db.transaction()?;
        let mode = self.default_mode_in(&tx)?;
        if mode == "ask" {
            return Ok(None);
        }
        Ok(Some(self.access(&tx, "", &mode)?))
    }
    pub fn bound(&self, sid: &str) -> Result<Option<String>> {
        Ok(self
            .db()?
            .query_row(
                "SELECT id FROM threads WHERE session=? AND owner=?",
                params![sid, self.owner],
                |r| r.get(0),
            )
            .optional()?)
    }
    pub fn alerts(&self, tid: &str) -> Result<bool> {
        Ok(self
            .db()?
            .query_row("SELECT notify IS 1 FROM prefs WHERE tid=?", [tid], |r| {
                r.get(0)
            })?)
    }
    #[cfg(test)]
    pub fn bind_agent(
        &self,
        agent: &str,
        tid: &str,
        cwd: &Path,
        session: Option<&str>,
        access: (&str, bool),
        notify: impl Into<Option<bool>>,
    ) -> Result<()> {
        self.bind_named((agent, tid, cwd, session), None, access, notify)
    }
    pub fn bind_named(
        &self,
        binding: (&str, &str, &Path, Option<&str>),
        name: Option<&str>,
        access: (&str, bool),
        notify: impl Into<Option<bool>>,
    ) -> Result<()> {
        let (agent, tid, cwd, session) = binding;
        let (mode, explicit) = access;
        ensure!(matches!(agent, "codex" | "koji" | "claude"));
        let mut db = self.db()?;
        let tx = db.transaction()?;
        ensure!(matches!(mode, "ask" | "read" | "write"));
        if let Some(s) = session {
            ensure!(!tx.query_row("SELECT EXISTS(SELECT 1 FROM threads WHERE session=?1 UNION ALL SELECT 1 FROM peers WHERE session=?1)",[s],|r|r.get::<_,bool>(0))?);
        }
        tx.execute("INSERT INTO threads(id,owner,agent,project,cwd,writable,session) VALUES(?,?,?,?,?,?,?)",params![tid,self.owner,agent,cwd.file_name().unwrap_or_default().to_string_lossy(),cwd.to_string_lossy(),mode!="read",session])?;
        tx.execute(
            "INSERT INTO prefs(tid,notify) VALUES(?,?)",
            params![
                tid,
                match notify.into() {
                    None => Some(0),
                    Some(true) => Some(1),
                    Some(false) => None,
                }
            ],
        )?;
        tx.execute(
            "INSERT INTO codex_modes VALUES(?,?,?)",
            params![tid, mode, explicit],
        )?;
        tx.execute(
            "INSERT INTO discord_cursor VALUES(?,?,?,?)",
            params![tid, self.guild, self.parent, tid.parse::<i64>()?],
        )?;
        if let Some(title) = name {
            tx.execute(
                "INSERT INTO linked_titles(tid,name) VALUES(?,?)",
                params![tid, title],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn agent(&self, tid: &str) -> Result<String> {
        Ok(self.db()?.query_row(
            "SELECT agent FROM threads WHERE id=? AND owner=?",
            params![tid, self.owner],
            |r| r.get(0),
        )?)
    }
    pub fn request(&self, tid: &str, prompt: String) -> Result<(Request, bool)> {
        let settings = self.turn(tid, prompt)?;
        ensure!(!settings.approval, "approval required");
        Ok((settings.request, settings.notify))
    }
    pub fn access(&self, db: &Connection, tid: &str, mode: &str) -> Result<Access> {
        Ok(if mode == "read" {
            Access::ReadOnly
        } else {
            ensure!(mode == "write" || mode == "ask", "approval required");
            let network:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM codex_network WHERE owner=? AND guild=? AND channel=?)", params![self.owner,self.guild,self.parent],|r|r.get(0))?;
            let full:Option<bool>=db.query_row("SELECT enabled FROM codex_full_host WHERE owner=? AND guild=? AND channel=? AND tid IN ('',?) ORDER BY tid DESC LIMIT 1",params![self.owner,self.guild,self.parent,tid],|r|r.get(0)).optional()?;
            match (network, full.unwrap_or(true)) {
                (true, true) => Access::FullHost,
                (true, false) => Access::WorkspaceOnline,
                _ => Access::WorkspaceWrite,
            }
        })
    }
    pub fn turn(&self, tid: &str, prompt: String) -> Result<TurnSettings> {
        let db = self.db()?;
        let (mut request, writable, mode, notify, agent, strategy, persona) = db.query_row(
            "SELECT t.cwd,t.session,t.writable,coalesce(c.mode,'ask'),p.model,p.effort,
                    p.notify IS NOT NULL,t.agent,p.strategy,p.persona
             FROM threads t JOIN prefs p ON p.tid=t.id LEFT JOIN codex_modes c ON c.tid=t.id
             WHERE t.id=? AND t.owner=? AND t.agent IN ('codex','koji','claude')
             AND NOT EXISTS(SELECT 1 FROM backlog b WHERE b.tid=t.id)",
            params![tid, self.owner],
            |r| {
                let request = Request {
                    cwd: PathBuf::from(r.get::<_, String>(0)?),
                    session: r.get(1)?,
                    prompt,
                    access: Access::ReadOnly,
                    model: r.get(4)?,
                    effort: r.get(5)?,
                    images: vec![],
                };
                Ok((
                    request,
                    r.get::<_, bool>(2)?,
                    r.get::<_, String>(3)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?,
                ))
            },
        )?;
        request.access = self.access(&db, tid, if writable { &mode } else { "read" })?;
        ensure!(request.cwd.is_absolute() && request.cwd.is_dir());
        crate::commands::persona(&persona, &mut request)?;
        if strategy == "compare" {
            request.access = Access::ReadOnly;
        }
        let approval = mode == "ask" && request.access != Access::ReadOnly;
        Ok(TurnSettings {
            request,
            agent,
            strategy,
            notify,
            approval,
        })
    }
    pub fn session(&self, tid: &str, sid: &str) -> Result<()> {
        ensure!(self.db()?.execute("UPDATE threads SET session=?1 WHERE id=?2 AND owner=?3 AND (session IS NULL OR session=?1)",params![sid,tid,self.owner])?==1);
        Ok(())
    }
    pub fn save(&self, tid: &str, answer: &str) -> Result<()> {
        self.db()?.execute(
            "INSERT OR REPLACE INTO native_answers VALUES (?,?,?)",
            params![tid, self.owner, answer],
        )?;
        Ok(())
    }
    pub fn last(&self, tid: &str) -> Result<String> {
        Ok(self.db()?.query_row(
            "SELECT answer FROM native_answers WHERE tid=? AND owner=?",
            params![tid, self.owner],
            |r| r.get(0),
        )?)
    }

    pub fn remember_names<'a>(
        &self,
        names: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<()> {
        let mut db = self.db()?;
        let tx = db.transaction()?;
        {
            let mut save = tx.prepare(
                "INSERT INTO linked_titles(tid,name)
                SELECT t.id,?2 FROM threads t JOIN discord_cursor c ON c.tid=t.id
                WHERE t.id=?1 AND t.owner=?3 AND c.guild=?4 AND c.channel=?5
                ON CONFLICT(tid) DO UPDATE SET name=excluded.name WHERE name<>excluded.name",
            )?;
            for (id, name) in names {
                if !name.trim().is_empty() && !name.chars().any(char::is_control) {
                    save.execute(params![id, name, self.owner, self.guild, self.parent])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn init(&self) -> Result<()> {
        self.db()?.execute_batch(crate::node::clear::SCHEMA)?;
        self.db()?.execute_batch("
            CREATE TABLE IF NOT EXISTS linked_titles(tid TEXT PRIMARY KEY,name TEXT NOT NULL);
            CREATE TRIGGER IF NOT EXISTS forget_linked_title AFTER DELETE ON threads BEGIN
              DELETE FROM linked_titles WHERE tid=OLD.id;
            END;
            CREATE TRIGGER IF NOT EXISTS finish_context_clear AFTER UPDATE OF session ON threads
            WHEN NEW.session IS NOT NULL BEGIN UPDATE context_clears SET fresh=0 WHERE chat=NEW.id AND fresh=1; END;
            CREATE TABLE IF NOT EXISTS transcript_cursor(tid TEXT PRIMARY KEY,owner TEXT NOT NULL,sid TEXT NOT NULL,pos INTEGER);
            CREATE TABLE IF NOT EXISTS quota_resume(tid TEXT PRIMARY KEY,owner TEXT NOT NULL,session TEXT,agent TEXT,due INTEGER);
            CREATE TABLE IF NOT EXISTS native_answers(tid TEXT PRIMARY KEY,owner TEXT,answer TEXT);
            CREATE TABLE IF NOT EXISTS native_queue(seq INTEGER PRIMARY KEY,tid TEXT,owner TEXT,prompt TEXT);
        ")?;
        Ok(())
    }
    pub fn enqueue(&self, tid: &str, prompt: &str) -> Result<()> {
        self.db()?.execute(
            "INSERT INTO native_queue(tid,owner,prompt) VALUES(?,?,?)",
            params![tid, self.owner, prompt],
        )?;
        Ok(())
    }
    #[cfg(test)]
    pub fn take(&self, tid: &str) -> Result<Option<String>> {
        Ok(self.db()?.query_row("DELETE FROM native_queue WHERE seq=(SELECT min(seq) FROM native_queue WHERE tid=? AND owner=?) RETURNING prompt",params![tid,self.owner],|r|r.get(0)).optional()?)
    }
    pub fn pending(&self, tid: &str) -> Result<usize> {
        Ok(self.queued(tid)?
            + self
                .db()?
                .query_row("SELECT count(*) FROM backlog WHERE tid=?", [tid], |r| {
                    r.get::<_, usize>(0)
                })?)
    }
    pub fn queued(&self, tid: &str) -> Result<usize> {
        Ok(self.db()?.query_row(
            "SELECT count(*) FROM native_queue WHERE tid=? AND owner=?",
            params![tid, self.owner],
            |r| r.get(0),
        )?)
    }
    pub fn reporting(&self, now: i64, toggle: Option<bool>, claim: bool) -> Result<bool> {
        let db = self.db()?;
        let next = (now / 3600 + 1) * 3600;
        if let Some(enabled) = toggle {
            db.execute("INSERT INTO usage_reports(owner,guild,channel,enabled,next_due) VALUES(?,?,?,?,?)
            ON CONFLICT(owner,guild,channel) DO UPDATE SET enabled=excluded.enabled,next_due=excluded.next_due",
            params![self.owner,self.guild,self.parent,enabled,next])?;
        } else if self.hourly {
            db.execute(
                "INSERT OR IGNORE INTO usage_reports(owner,guild,channel,next_due) VALUES(?,?,?,?)",
                params![self.owner, self.guild, self.parent, next],
            )?;
        }
        if claim {
            return Ok(db.execute("UPDATE usage_reports SET next_due=? WHERE owner=? AND guild=? AND channel=? AND coalesce(enabled,?) AND next_due<=?",
                params![next,self.owner,self.guild,self.parent,self.hourly,now])?==1);
        }
        Ok(db.query_row("SELECT coalesce(enabled,?) FROM usage_reports WHERE owner=? AND guild=? AND channel=?",
            params![self.hourly,self.owner,self.guild,self.parent],|r|r.get(0)).optional()?.unwrap_or(false))
    }

    pub fn mode(&self, tid: &str, requested: Option<&str>) -> Result<String> {
        let mut db = self.db()?;
        let tx = db.transaction()?;
        let current: String = tx.query_row(
            "SELECT CASE WHEN t.writable THEN coalesce(m.mode,'ask') ELSE 'read' END
             FROM threads t LEFT JOIN codex_modes m ON t.id=m.tid
             WHERE t.id=? AND t.owner=? AND t.agent IN ('codex','koji','claude')",
            params![tid, self.owner],
            |r| r.get(0),
        )?;
        let Some(mode) = requested else {
            return Ok(current);
        };
        ensure!(matches!(mode, "read" | "write"));
        let blocked: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM backlog WHERE tid=?1 UNION ALL
                           SELECT 1 FROM native_queue WHERE tid=?1 UNION ALL
                           SELECT 1 FROM schedules WHERE tid=?1 AND ?2)",
            params![tid, mode == "write"],
            |r| r.get(0),
        )?;
        ensure!(!blocked);
        tx.execute(
            "UPDATE threads SET writable=? WHERE id=? AND owner=?",
            params![mode == "write", tid, self.owner],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO codex_modes VALUES(?,?,1)",
            params![tid, mode],
        )?;
        tx.commit()?;
        Ok(mode.into())
    }
}
