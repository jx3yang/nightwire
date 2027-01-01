//! Discord-side turn ownership. An attachment never starts a provider a second time.
use super::*;
use std::{collections::HashSet, path::Path};

#[derive(Default)]
pub struct Registry {
    pub sessions: node::unified::Sessions,
    restored: Mutex<HashSet<String>>,
    turns: Mutex<HashMap<String, (PathBuf, bool)>>,
    pub gate: tokio::sync::RwLock<()>,
    pub frozen: AtomicBool,
}

pub fn enabled() -> bool {
    env::var_os("NIGHTWIRE_RUNNERS").is_some()
}

impl Registry {
    pub fn status(&self) -> String {
        if !enabled() {
            return "In-process agents · updates wait for idle".into();
        }
        let total = self.turns.lock().unwrap().len();
        let resumed = self.restored.lock().unwrap().len();
        format!(
            "Independent runners · {total} active · {resumed} reconnected{}",
            self.sessions.status()
        )
    }
    pub(crate) fn sender(&self, run: &str) -> Option<String> {
        self.turns
            .lock()
            .unwrap()
            .iter()
            .find(|(_, (path, done))| {
                !*done
                    && path.file_name().and_then(|s| s.to_str()) == Some(run)
                    && !path.join("exited").exists()
            })
            .map(|(tid, _)| format!("linked:{tid}"))
    }
    pub fn resumed(&self, tid: &str) -> bool {
        self.restored.lock().unwrap().contains(tid)
    }
    pub fn cancel(&self) {
        for (dir, _) in self.turns.lock().unwrap().values() {
            for name in ["detach", "detached"] {
                let _ = fs::remove_file(dir.join(name));
            }
        }
        self.frozen.store(false, Ordering::Release);
    }
    pub fn pin(&self, tid: &str, files: &mut tempfile::TempDir) -> Result<()> {
        if let Some((dir, _)) = self.turns.lock().unwrap().get(tid) {
            pin(dir, files)?;
        }
        Ok(())
    }
    pub fn register(&self, tid: &str, dir: &Path) {
        self.turns
            .lock()
            .unwrap()
            .insert(tid.into(), (dir.into(), false));
    }
    pub fn finishing(&self, tid: &str) {
        if let Some((_, done)) = self.turns.lock().unwrap().get_mut(tid) {
            *done = true;
        }
    }
    pub fn complete(&self, tid: &str, failed: bool) {
        self.restored.lock().unwrap().remove(tid);
        if let Some((dir, _)) = self.turns.lock().unwrap().remove(tid) {
            if failed {
                let _ = fs::write(dir.join("kill"), []);
            }
            cleanup(&dir);
            let _ = fs::write(dir.join("consumed"), []);
        }
    }
    pub fn transferable(&self, live: &HashMap<String, UnboundedSender<Command>>) -> bool {
        let turns = self.turns.lock().unwrap();
        live.keys().all(|tid| {
            turns.get(tid).is_some_and(|(dir, done)| {
                !done && dir.join("started").exists() && !dir.join("exited").exists()
            })
        })
    }
    pub async fn detach(&self) -> Result<()> {
        let dirs: Vec<_> = self
            .turns
            .lock()
            .unwrap()
            .values()
            .map(|(d, _)| d.clone())
            .collect();
        for dir in &dirs {
            fs::write(dir.join("detach"), [])?;
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        for dir in dirs {
            while !dir.join("detached").exists() && !dir.join("exited").exists() && dir.exists() {
                ensure!(Instant::now() < deadline, "runner handoff unavailable");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        Ok(())
    }
}

// Uploads keep their original absolute paths while an application is replaced.
// Only directories allocated inside the private uploads root can be transferred.
fn pin(dir: &Path, files: &mut tempfile::TempDir) -> Result<()> {
    let root = dir.parent().context("runner root")?.join("uploads");
    ensure!(files.path().parent() == Some(root.as_path()));
    let name = files.path().file_name().context("upload name")?;
    fs::write(dir.join(name), [])?;
    files.disable_cleanup(true);
    Ok(())
}
fn cleanup(dir: &Path) {
    let Some(parent) = dir.parent() else { return };
    let root = parent.join("uploads");
    if !history::regular(&root, true) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name
            .to_string_lossy()
            .strip_prefix("nightwire-images-")
            .is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            let path = root.join(name);
            if history::regular(&path, true) {
                let _ = fs::remove_dir_all(path);
            }
        }
    }
}

pub struct Saved {
    pub dir: PathBuf,
    pub data: Value,
}

pub async fn start(
    app: &App,
    tid: &str,
    settings: &store::TurnSettings,
    card: &Card,
    ship: bool,
) -> Result<PathBuf> {
    let (dir, warm) =
        runner_pool::allocate(app, &settings.agent, &settings.strategy, &settings.request)?;
    let mut data = card.snapshot().await;
    data["identity"] = json!([app.store.owner, app.store.guild, app.store.parent]);
    data["thread"] = json!(tid);
    data["turn_key"] = json!(app.runners.sessions.token(tid));
    data["agent"] = json!(settings.agent);
    data["strategy"] = json!(settings.strategy);
    data["notify"] = json!(settings.notify);
    data["approval"] = json!(settings.approval);
    data["ship"] = json!(ship);
    let result = (|| -> Result<()> {
        app.runners.register(tid, &dir);
        if let Some(files) = app.images.lock().unwrap().get_mut(tid) {
            for file in files {
                pin(&dir, file)?;
            }
        }
        runner::atomic(&dir.join("turn.json"), &serde_json::to_vec(&data)?)?;
        runner::prepare(
            &dir,
            &settings.agent,
            &settings.strategy,
            &settings.request,
            tid,
            &app.store.file,
        )?;
        runner_pool::launch(app, &dir, warm)?;
        Ok(())
    })();
    if let Err(e) = result {
        app.runners.complete(tid, true);
        return Err(e);
    }
    Ok(dir)
}

pub async fn update(dir: &Path, card: &Card, receipts: &HashMap<String, String>) -> Result<()> {
    let path = dir.join("turn.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&path)?)?;
    let snapshot = card.snapshot().await;
    for name in ["card", "model", "effort"] {
        data[name] = snapshot[name].clone();
    }
    data["receipts"] = json!(receipts);
    runner::atomic(&path, &serde_json::to_vec(&data)?)
}

pub fn discover(store: &Store) -> Result<Vec<Saved>> {
    let Some(root) = env::var_os("NIGHTWIRE_RUNNERS") else {
        return Ok(vec![]);
    };
    scan(store, Path::new(&root))
}
pub(crate) fn scan(store: &Store, root: &Path) -> Result<Vec<Saved>> {
    let mut sessions = Vec::new();
    let mut seen = HashSet::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let dir = entry.path();
        let name = entry.file_name();
        let id = name.to_string_lossy();
        if id.len() != 32
            || !id.bytes().all(|b| b.is_ascii_hexdigit())
            || !history::regular(&dir, true)
            || dir.join("consumed").exists()
            || !dir.join("turn.json").exists()
            || !dir.join("request.json").exists()
        {
            continue;
        }
        let data: Value = serde_json::from_slice(&fs::read(dir.join("turn.json"))?)?;
        // Validate the provider protocol before the trial signals readiness.
        runner::request(&dir)?;
        let tid = field(&data, "thread")?;
        ensure!(data["identity"] == json!([store.owner, store.guild, store.parent]));
        ensure!(seen.insert(tid.to_owned()), "Duplicate runner");
        sessions.push(Saved { dir, data });
    }
    Ok(sessions)
}

pub fn restore(app: &Arc<App>, sessions: Vec<Saved>) -> Result<()> {
    for saved in sessions {
        let tid = field(&saved.data, "thread")?.to_owned();
        let request = runner::request(&saved.dir)?;
        let bound = app
            .store
            .agent(&tid)
            .is_ok_and(|a| saved.data["agent"] == a)
            && app.store.db()?.query_row(
                "SELECT EXISTS(SELECT 1 FROM threads WHERE id=? AND owner=? AND cwd=?)",
                rusqlite::params![tid, app.store.owner, request.cwd.to_string_lossy()],
                |r| r.get::<_, bool>(0),
            )?;
        if !bound {
            fs::write(saved.dir.join("kill"), [])?;
            cleanup(&saved.dir);
            fs::write(saved.dir.join("consumed"), [])?;
            continue;
        }
        let settings = store::TurnSettings {
            request,
            agent: field(&saved.data, "agent")?.to_owned(),
            strategy: field(&saved.data, "strategy")?.to_owned(),
            approval: saved.data["approval"] == true,
            notify: saved.data["notify"] == true,
        };
        for file in ["detach", "detached"] {
            let path = saved.dir.join(file);
            if path.try_exists()? {
                fs::remove_file(path)?;
            }
        }
        let (tx, rx) = mpsc::unbounded_channel();
        app.runners.restored.lock().unwrap().insert(tid.clone());
        app.runners.register(&tid, &saved.dir);
        ensure!(app.live.lock().unwrap().insert(tid.clone(), tx).is_none());
        app.drive(tid, settings, rx, saved.data["ship"] == true, Some(saved));
    }
    Ok(())
}

#[test]
fn transferred_upload_lives_until_completion() -> Result<()> {
    let root = tempfile::tempdir()?;
    let uploads = root.path().join("uploads");
    let dir = root.path().join("turn");
    fs::create_dir(&dir)?;
    fs::create_dir(&uploads)?;
    let mut files = tempfile::Builder::new()
        .prefix("nightwire-images-")
        .rand_bytes(16)
        .tempdir_in(&uploads)?;
    let path = files.path().join("image.png");
    fs::write(&path, b"fixture")?;
    pin(&dir, &mut files)?;
    drop(files);
    assert_eq!(fs::read(&path)?, b"fixture");
    cleanup(&dir);
    assert!(!path.exists());
    Ok(())
}
