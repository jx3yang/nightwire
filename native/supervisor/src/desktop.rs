//! Stable owner of sibling Windows jobs for the session API and live turns.
//! No bot, schedule, service installation or Discord profile lock is involved.
use super::*;

struct Backend {
    _job: Job,
    process: std::process::Child,
    boot: tempfile::TempDir,
    exe: PathBuf,
    release: Value,
    since: Instant,
}
impl Backend {
    fn start(
        app: &App,
        pool: &Runners,
        release: &Value,
        mode: &str,
        addr: &str,
    ) -> io::Result<Self> {
        let exe = app.release(release)?.join("nightwire.exe");
        if !runners::compatible(&exe)? {
            return Err(invalid());
        }
        let boot = Builder::new().prefix("boot-").tempdir_in(&app.runtime)?;
        let mut cmd = command(&exe, &env::current_dir()?);
        cmd.args(["mesh", "serve"]);
        if mode != "workspace" {
            cmd.arg(mode);
        }
        cmd.env("NIGHTWIRE_DESKTOP_CONTROL", boot.path())
            .env("NIGHTWIRE_DESKTOP_ADDR", addr)
            .env("NIGHTWIRE_SOURCE", &app.source)
            .env("NIGHTWIRE_RELEASE", release.as_str().ok_or_else(invalid)?)
            .env("NIGHTWIRE_RUNNERS", &pool.root);
        let job = Job::new()?;
        let process = job.spawn(&mut cmd)?;
        Ok(Self {
            _job: job,
            process,
            boot,
            exe,
            release: release.clone(),
            since: Instant::now(),
        })
    }
    fn poll(&self, app: &App, pool: &mut Runners) {
        if pool
            .poll(
                app,
                Some(&Owner {
                    control: self.boot.path(),
                    exe: &self.exe,
                    release: &self.release,
                }),
            )
            .is_err()
        {
            app.log("Session runner scan deferred");
        }
    }
    fn end(mut self, app: &App, pool: &mut Runners) {
        let gate = self.boot.path();
        let _ = File::create_new(gate.join("drain"));
        let until = Instant::now() + Duration::from_secs(4);
        while !gate.join("drained").exists()
            && Instant::now() < until
            && matches!(self.process.try_wait(), Ok(None))
        {
            self.poll(app, pool);
            sleep(Duration::from_millis(40));
        }
        // No new turn can commit after drain. Publish all old-version
        // launches with the old owner, even if an HTTP reply was lost.
        self.poll(app, pool);
        let _ = self.process.kill();
        let _ = self.process.wait();
        self.poll(app, pool);
        let _ = pool.detach(app);
    }
}

fn state(app: &App, phase: &str, active: &Value, previous: &Value, receipt: &str) {
    if app.save(&json!({"phase":phase,"current":active,"previous":previous,"receipt":receipt,"supervisor":std::process::id()})).is_err(){
        app.log("Could not save desktop status");
    }
}

pub(super) fn serve(source: PathBuf, mode: &str, addr: &str, nonce: &str) -> io::Result<()> {
    if !matches!(mode, "workspace" | "--linked" | "--full-host")
        || !source.is_absolute()
        || !addr
            .parse::<std::net::SocketAddr>()
            .is_ok_and(|a| a.ip().is_loopback() && a.port() != 0)
        || !valid(nonce)
    {
        return Err(invalid());
    }
    let profile =
        PathBuf::from(env::var_os("LOCALAPPDATA").ok_or_else(invalid)?).join("Nightwire/mesh");
    let app = App {
        config: profile.join("host.key"),
        source,
        worker: None,
        runtime: profile.join("runtime"),
    };
    if !app.config.is_file() {
        return Err(invalid());
    }
    fs::create_dir_all(&app.runtime)?;
    let _only = lock(&app.runtime)?;
    let mut pool = Runners::new(&app)?;
    let request = app.runtime.join("request.json");
    let _ = fs::remove_file(&request);
    let mut receipt = nonce.to_owned();
    // Login uses the last accepted immutable API even during a checkout edit
    // or failed build. A new build alone must never activate a different API.
    let saved = read(&app.state_path()).unwrap_or(Value::Null);
    let mut previous = Value::Null;
    let mut current = if profile.join("primary.json").is_file()
        && let Some(chosen) = [&saved["current"], &saved["previous"]]
            .into_iter()
            .find(|id| app.release(id).is_ok())
    {
        if chosen == &saved["current"] && app.release(&saved["previous"]).is_ok() {
            previous = saved["previous"].clone();
        }
        chosen.clone()
    } else {
        app.desktop_release()?
    };
    let mut swapping = false;
    let mut restored = false;
    let mut first = true;
    loop {
        state(&app, "starting", &current, &previous, &receipt);
        if let Ok(mut host) = Backend::start(&app, &pool, &current, mode, addr) {
            let mut ready = false;
            let mut healthy_since = None;
            loop {
                host.poll(&app, &mut pool);
                if matches!(host.process.try_wait(), Ok(Some(_))) {
                    break;
                }
                if !ready {
                    if host.boot.path().join("ready").is_file() {
                        let since = healthy_since.get_or_insert_with(Instant::now);
                        if since.elapsed() >= PROBATION {
                            ready = true;
                            first = false;
                            swapping = false;
                            state(
                                &app,
                                if restored { "restored" } else { "online" },
                                &current,
                                &previous,
                                &receipt,
                            );
                        }
                    }
                    if host.since.elapsed() > STARTUP {
                        break;
                    }
                } else if request.is_file() {
                    let body = read(&request);
                    if fs::remove_file(&request).is_ok()
                        && let Ok(v) = body
                        && let Some(id) = v["nonce"].as_str().filter(|s| valid(s))
                    {
                        receipt = id.into();
                        let candidate = match v["action"].as_str() {
                            Some("update") => app.desktop_release(),
                            Some("restart") => app.release(&current).map(|_| current.clone()),
                            Some("github") => app.build("remote"),
                            Some("rollback") => app.release(&previous).map(|_| previous.clone()),
                            _ => Err(invalid()),
                        };
                        match candidate {
                            Ok(next) => {
                                if current != next {
                                    previous = std::mem::replace(&mut current, next);
                                }
                                swapping = true;
                                restored = false;
                                state(&app, "switching", &current, &previous, &receipt);
                                break;
                            }
                            Err(_) => state(&app, "rejected", &current, &previous, &receipt),
                        }
                    }
                }
                sleep(Duration::from_millis(80));
            }
            host.end(&app, &mut pool);
            if swapping && ready {
                continue;
            }
        }
        if swapping {
            current = previous.take();
            swapping = false;
            restored = true;
            app.log("Desktop candidate failed. Restoring previous API");
        } else if first && !pool.active() {
            state(&app, "failed", &current, &previous, &receipt);
            return Err(invalid());
        } else {
            app.log("Desktop API exited. Keeping independent turns alive");
            sleep(Duration::from_secs(2));
        }
    }
}

fn valid(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit())
}
