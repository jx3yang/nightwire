//! Each agent tree is a sibling of the Discord process. The profile lock
//! protects launch claims and survives application handoffs.
use super::*;
use std::{collections::HashMap, io::Read, process::Child};

const PROTOCOL: &[u8] = b"nightwire-runner-protocol-v1";

// Probe the verified executable, including releases packaged by older installers.
pub(super) fn compatible(exe: &Path) -> io::Result<bool> {
    let mut f = File::open(exe)?;
    let mut buf = vec![0; 65536];
    let mut tail = 0;
    loop {
        let n = f.read(&mut buf[tail..])?;
        if n == 0 {
            return Ok(false);
        }
        let end = tail + n;
        if buf[..end].windows(PROTOCOL.len()).any(|w| w == PROTOCOL) {
            return Ok(true);
        }
        tail = (PROTOCOL.len() - 1).min(end);
        buf.copy_within(end - tail..end, 0);
    }
}

fn regular(path: &Path, directory: bool) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| {
        m.file_attributes() & 0x400 == 0 && if directory { m.is_dir() } else { m.is_file() }
    })
}

fn sessions(root: &Path) -> io::Result<impl Iterator<Item = PathBuf> + use<>> {
    if !regular(root, true) {
        return Err(invalid());
    }
    Ok(fs::read_dir(root)?.flatten().filter_map(|entry| {
        let name = entry.file_name();
        let id = name.to_str()?;
        (id.len() == 32
            && id
                .bytes()
                .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
            && regular(&entry.path(), true))
        .then(|| entry.path())
    }))
}

pub(super) struct Owner<'a> {
    pub control: &'a Path,
    pub exe: &'a Path,
    pub release: &'a Value,
}

pub(super) struct Runners {
    pub root: PathBuf,
    children: HashMap<PathBuf, (Job, Child)>,
}

impl Runners {
    pub fn new(app: &App) -> io::Result<Self> {
        let root = app.runtime.join("runners");
        fs::create_dir_all(&root)?;
        let mut pool = Self {
            root,
            children: HashMap::new(),
        };
        // A previous supervisor lost its kill-on-close handles. No process
        // from that incarnation may be relaunched from its saved prompt.
        pool.detach(app)?;
        Ok(pool)
    }

    pub fn pending(&self) -> bool {
        let Ok(mut dirs) = sessions(&self.root) else {
            return true;
        };
        dirs.any(|d| {
            !d.join("consumed").exists()
                && (d.join("request.json").exists()
                    || (!d.join("warm.json").exists()
                        && (d.join("launch").exists() || d.join("claimed").exists())))
        })
    }

    pub fn active(&self) -> bool {
        !self.children.is_empty()
    }

    // Call only once the old Discord process can no longer assign a turn.
    pub fn detach(&mut self, app: &App) -> io::Result<()> {
        for d in sessions(&self.root)? {
            if regular(&d.join("warm.json"), false) && !d.join("request.json").try_exists()? {
                let _ = File::create_new(d.join("kill"));
                let _ = File::create_new(d.join("consumed"));
            } else if regular(&d.join("request.json"), false)
                && !self.children.contains_key(&d)
                && !d.join("claimed").try_exists()?
                && !d.join("launch").try_exists()?
            {
                // The app died between persisting a request and publishing its launch.
                // Preserve it for review but never start it speculatively.
                let _ = File::create_new(d.join("exited"));
            }
        }
        self.poll(app, None)
    }

    fn spawn(&mut self, app: &App, d: &Path, owner: &Owner<'_>) -> io::Result<()> {
        let mut cmd = command(owner.exe, owner.exe.parent().ok_or_else(invalid)?);
        cmd.arg("runner")
            .arg(d)
            .env("NIGHTWIRE_RUNNERS", &self.root)
            .env("NIGHTWIRE_SOURCE", &app.source)
            .env(
                "NIGHTWIRE_RELEASE",
                owner.release.as_str().ok_or_else(invalid)?,
            );
        let job = Job::new()?;
        let child = job.spawn(&mut cmd)?;
        self.children.insert(d.to_owned(), (job, child));
        Ok(())
    }

    pub fn poll(&mut self, app: &App, owner: Option<&Owner<'_>>) -> io::Result<()> {
        self.children.retain(|d, (_, child)| {
            if regular(&d.join("kill"), false) {
                let _ = child.kill();
            }
            !matches!(child.try_wait(), Ok(Some(_)))
        });
        for d in sessions(&self.root)? {
            let started = d.join("started");
            if self.children.contains_key(&d) {
                if !started.exists() {
                    let _ = File::create_new(started);
                }
                continue;
            }
            let claimed = d.join("claimed");
            let launch = d.join("launch");
            let exited = d.join("exited");
            if regular(&d.join("consumed"), false) {
                // Only a validated session directory of a dead process can
                // be retired. Never remove an unconsumed event stream.
                let _ = fs::remove_dir_all(&d);
                continue;
            }
            if exited.exists() {
                continue;
            }
            if !claimed.exists() {
                if !regular(&launch, false) {
                    continue;
                }
                let Ok(token) = fs::read_to_string(&launch) else {
                    continue;
                };
                if fs::rename(&launch, &claimed).is_err() {
                    continue;
                }
                if let Some(active) = owner
                    && active.control.file_name().and_then(|s| s.to_str()) == Some(token.as_str())
                    && !d.join("kill").exists()
                    && !d.join("consumed").exists()
                {
                    if self.spawn(app, &d, active).is_ok() {
                        let _ = File::create_new(started);
                        continue;
                    }
                    app.log("Runner process failed to start");
                }
            }
            let _ = File::create_new(exited);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supervisor_restart_never_replays_claims() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let app = App {
            config: tmp.path().join("config.toml"),
            worker: None,
            source: tmp.path().into(),
            runtime: tmp.path().join("runtime"),
        };
        let root = app.runtime.join("runners");
        let stale = root.join("a".repeat(32));
        let active = root.join("b".repeat(32));
        let unrelated = root.join("not-a-runner");
        let warm = root.join("c".repeat(32));
        let unfinished = root.join("d".repeat(32));
        for d in [&stale, &active, &unrelated, &warm, &unfinished] {
            fs::create_dir_all(d)?;
        }
        fs::write(stale.join("launch"), "boot-old")?;
        fs::write(unfinished.join("request.json"), "{}")?;
        fs::write(active.join("claimed"), "boot-old")?;
        fs::write(active.join("warm.json"), "{}")?;
        fs::write(active.join("request.json"), "{}")?;
        fs::write(warm.join("warm.json"), "{}")?;
        fs::write(unrelated.join("consumed"), [])?;
        let mut pool = Runners::new(&app)?;
        assert!(stale.join("exited").exists());
        assert!(unfinished.join("exited").exists());
        fs::write(unfinished.join("consumed"), [])?;
        assert!(active.join("exited").exists());
        assert!(!warm.exists());
        assert!(!pool.active());
        assert!(pool.pending());
        fs::write(stale.join("consumed"), [])?;
        pool.poll(&app, None)?;
        assert!(!stale.exists());
        assert!(pool.pending());
        fs::write(active.join("consumed"), [])?;
        pool.poll(&app, None)?;
        assert!(!pool.pending());
        assert!(unrelated.is_dir());
        Ok(())
    }

    #[test]
    fn compatibility_requires_full_marker_even_across_chunks() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let file = tmp.path().join("sample.exe");
        let mut contents = vec![0; 65530];
        contents.extend_from_slice(PROTOCOL);
        fs::write(&file, &contents)?;
        assert!(compatible(&file)?);
        contents.pop();
        fs::write(&file, contents)?;
        assert!(!compatible(&file)?);
        Ok(())
    }
}
