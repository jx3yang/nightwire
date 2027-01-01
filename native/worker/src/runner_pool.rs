//! One speculative agent runner per Discord application. Only the process
//! owning the hint may adopt it. The supervisor retires unassigned hints
//! when that application exits, even on an abrupt gateway process crash.
use super::*;
use nightwire_agent::{Access, Request, Warmup};
use std::path::Path;

struct Slot {
    agent: String,
    dir: PathBuf,
    db: PathBuf,
    cwd: PathBuf,
    access: Access,
    expires: Instant,
}

impl Slot {
    fn matches(&self, agent: &str, root: &Path, cwd: &Path, access: Access) -> bool {
        self.agent == agent
            && self.dir.parent() == Some(root)
            && self.cwd == cwd
            && self.access == access
            && Instant::now() < self.expires
            && self.dir.is_dir()
            && !self.dir.join("exited").exists()
            && !self.dir.join("kill").exists()
    }

    fn discard(self, metric: &'static str) {
        let _ = fs::File::create_new(self.dir.join("kill"));
        let _ = fs::File::create_new(self.dir.join("consumed"));
        // Replacing the complete process bypasses Warmup's in-process counters.
        tokio::task::spawn_blocking(move || {
            if let Ok(db) = rusqlite::Connection::open_with_flags(
                self.db,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
            ) {
                health::record(&db, metric, Duration::from_secs(1));
            }
        });
    }
}

static SLOT: Mutex<Option<Slot>> = Mutex::new(None);
const IDLE: Duration = Duration::from_secs(30);

pub(crate) fn fresh(root: &Path) -> Result<PathBuf> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("Random source unavailable"))?;
    let dir = root.join(format!("{:032x}", u128::from_be_bytes(bytes)));
    fs::create_dir(&dir)?;
    Ok(dir)
}

pub(crate) fn signal(control: &Path, dir: &Path) -> Result<()> {
    let token = control
        .file_name()
        .and_then(|s| s.to_str())
        .context("Missing runner owner")?;
    fs::write(dir.join("launch.tmp"), token)?;
    fs::rename(dir.join("launch.tmp"), dir.join("launch"))?;
    Ok(())
}

pub fn warm(app: &App, agent: &str, cwd: &Path, access: Access) -> bool {
    let Some(root) = env::var_os("NIGHTWIRE_RUNNERS").map(PathBuf::from) else {
        return false;
    };
    if reserve(agent, &app.control, &root, &app.store.file, cwd, access).is_err() {
        log_event("Agent runner prewarm unavailable");
    }
    true
}

fn reserve(
    agent: &str,
    control: &Path,
    root: &Path,
    db: &Path,
    cwd: &Path,
    access: Access,
) -> Result<()> {
    let mut slot = SLOT.lock().unwrap();
    if slot
        .as_ref()
        .is_some_and(|s| s.matches(agent, root, cwd, access))
    {
        return Ok(());
    }
    if let Some(old) = slot.take() {
        old.discard("pre_replaced");
    }
    let dir = fresh(root)?;
    let next = Slot {
        agent: agent.into(),
        dir: dir.clone(),
        db: db.to_owned(),
        cwd: cwd.to_owned(),
        access,
        expires: Instant::now() + IDLE,
    };
    let start = || -> Result<()> {
        // No draft, session or model settings are stored during speculation.
        fs::write(
            dir.join("warm.json"),
            serde_json::to_vec(&(db, cwd, access, agent))?,
        )?;
        signal(control, &dir)
    };
    if let Err(e) = start() {
        next.discard("pre_failed");
        return Err(e);
    }
    *slot = Some(next);
    tokio::spawn(async move {
        tokio::time::sleep(IDLE).await;
        // Checkout and expiration take the same lock. A stale timer cannot
        // interrupt an adopted runner, or dispose of a replacement.
        let mut slot = SLOT.lock().unwrap();
        if slot.as_ref().is_some_and(|s| s.dir == dir)
            && let Some(old) = slot.take()
        {
            old.discard("pre_expired");
        }
    });
    Ok(())
}

fn checkout(root: &Path, agent: &str, strategy: &str, req: &Request) -> Result<(PathBuf, bool)> {
    if matches!(agent, "codex" | "claude") && strategy == "solo" {
        let mut slot = SLOT.lock().unwrap();
        if slot
            .as_ref()
            .is_some_and(|s| s.matches(agent, root, &req.cwd, req.access))
            && let Some(old) = slot.take()
        {
            return Ok((old.dir, true));
        }
    }
    Ok((fresh(root)?, false))
}

pub fn allocate(_app: &App, agent: &str, strategy: &str, req: &Request) -> Result<(PathBuf, bool)> {
    let root = PathBuf::from(env::var_os("NIGHTWIRE_RUNNERS").context("Missing runner root")?);
    checkout(&root, agent, strategy, req)
}

pub fn launch(app: &App, dir: &Path, warm: bool) -> Result<()> {
    ensure!(dir.join("request.json").is_file());
    if !warm {
        signal(&app.control, dir)?;
    }
    Ok(())
}

pub async fn preboot(dir: &Path) -> Result<Option<Warmup>> {
    if !dir.join("warm.json").try_exists()? {
        return Ok(None);
    }
    let (db, cwd, access, agent): (PathBuf, PathBuf, Access, String) =
        serde_json::from_slice(&fs::read(dir.join("warm.json"))?)?;
    let warm = if agent == "codex" {
        let w = health::monitor(db);
        w.start(cwd, access);
        Some(w)
    } else {
        // The Claude CLI can run session hooks on startup. Warm only the
        // independent runner until a submitted request supplies final settings.
        ensure!(agent == "claude");
        None
    };
    while !dir.join("request.json").try_exists()? {
        ensure!(!dir.join("kill").exists(), "Prewarm cancelled");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Ok(warm)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn warm_runner_only_adopted_once_for_matching_solo_access() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let hint = || {
            reserve(
                "codex",
                Path::new("boot-test"),
                root,
                &root.join("db"),
                root,
                Access::ReadOnly,
            )
        };
        hint()?;
        hint()?;
        assert_eq!(fs::read_dir(root)?.count(), 1);
        let replaced = fs::read_dir(root)?.next().unwrap()?.path();
        reserve(
            "codex",
            Path::new("boot-test"),
            root,
            &root.join("db"),
            root,
            Access::WorkspaceWrite,
        )?;
        assert!(replaced.join("kill").is_file() && replaced.join("consumed").is_file());
        hint()?;
        let mut request = Request {
            cwd: root.to_owned(),
            session: None,
            access: Access::FullHost,
            prompt: "private request".into(),
            images: vec![],
            model: Some("fresh model".into()),
            effort: None,
        };
        assert!(!checkout(root, "codex", "solo", &request)?.1);
        request.access = Access::ReadOnly;
        assert!(!checkout(root, "koji", "solo", &request)?.1);
        assert!(!checkout(root, "codex", "review", &request)?.1);
        let (dir, hit) = checkout(root, "codex", "solo", &request)?;
        assert!(hit);
        assert_eq!(fs::read_to_string(dir.join("launch"))?, "boot-test");
        assert!(!fs::read_to_string(dir.join("warm.json"))?.contains("private request"));
        assert!(!checkout(root, "codex", "solo", &request)?.1);
        reserve(
            "claude",
            Path::new("boot-test"),
            root,
            &root.join("db"),
            root,
            Access::ReadOnly,
        )?;
        assert!(!checkout(root, "codex", "solo", &request)?.1);
        let (dir, hit) = checkout(root, "claude", "solo", &request)?;
        assert!(hit);
        fs::write(dir.join("request.json"), "{}")?;
        assert!(preboot(&dir).await?.is_none());
        Ok(())
    }
}
