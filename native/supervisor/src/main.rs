//! Resident Windows supervisor. The Discord app and each runner have separate jobs.
#![cfg_attr(not(test), windows_subsystem = "windows")]
mod desktop;
mod releases;
mod runners;
use nightwire_jobs::Job;
use runners::{Owner, Runners};
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Error, ErrorKind, Write},
    os::windows::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant, SystemTime},
};
use tempfile::{Builder, NamedTempFile};

const POLL: Duration = Duration::from_millis(200);
const STARTUP: Duration = Duration::from_secs(90);
const PROBATION: Duration = Duration::from_secs(3);
const OFFLINE: i32 = 76;
const MAINTENANCE: i32 = 75;

struct App {
    config: PathBuf,
    source: PathBuf,
    worker: Option<PathBuf>,
    runtime: PathBuf,
}

fn invalid() -> Error {
    Error::new(ErrorKind::InvalidData, "invalid supervisor input")
}

fn read(path: &Path) -> io::Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn request(raw: &Value) -> Option<Value> {
    let action = raw["action"].as_str()?;
    if !matches!(action, "restart" | "rollback" | "local" | "update") {
        return None;
    }
    let mut clean = json!({"action": action});
    for key in ["guild_id", "owner_id", "channel_id"] {
        clean[key] = json!(raw[key].as_u64().filter(|id| *id > 0)?);
    }
    Some(clean)
}

fn lock(runtime: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(runtime.join("supervisor.lock"))?;
    // Conflicts with the legacy launcher's msvcrt byte lock, too.
    file.try_lock()?;
    Ok(file)
}

fn command(exe: &Path, cwd: &Path) -> Command {
    let mut cmd = Command::new(exe);
    cmd.current_dir(cwd)
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (key, _) in env::vars_os() {
        let k = key.to_string_lossy().to_ascii_uppercase();
        if k.starts_with("NIGHTWIRE_") || k.starts_with("PYTHON") || k == "VIRTUAL_ENV" {
            cmd.env_remove(key);
        }
    }
    cmd
}

struct Exit {
    healthy: bool,
    code: i32,
    request: Option<Handoff>,
    uptime: Duration,
}

struct Handoff {
    request: Value,
    // Keep the read-only Discord listener alive until preparation finishes.
    listener: Option<(Job, std::process::Child, tempfile::TempDir)>,
}

impl Handoff {
    fn finish(self) {
        if let Some((_job, mut child, control)) = self.listener {
            let _ = File::create(control.path().join("stop"));
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(3) && matches!(child.try_wait(), Ok(None)) {
                sleep(POLL);
            }
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

enum Action {
    Run,
    Install(PathBuf),
    Stage(&'static str),
}
impl App {
    fn parse() -> io::Result<(Self, Action)> {
        let mut action = Action::Run;
        let (mut config, mut source, mut worker) = (None, None, None);
        let mut args = env::args_os().skip(1);
        while let Some(flag) = args.next() {
            let value = args.next().ok_or_else(invalid)?;
            if flag == "--stage" && matches!(action, Action::Run) {
                action = Action::Stage(match value.to_str() {
                    Some("local") => "local",
                    Some("remote") => "remote",
                    _ => return Err(invalid()),
                });
                continue;
            }
            let path = std::path::absolute(value)?;
            match flag.to_str() {
                Some("--install") if path.is_dir() && matches!(action, Action::Run) => {
                    action = Action::Install(path)
                }
                Some("--config") if path.is_file() => config = Some(path),
                Some("--source") if path.is_dir() => source = Some(path),
                Some("--worker") if path.is_file() => worker = Some(path),
                _ => return Err(invalid()),
            }
        }
        let config = config.ok_or_else(invalid)?;
        let runtime = config.parent().ok_or_else(invalid)?.join("runtime");
        Ok((
            Self {
                config,
                runtime,
                source: source.ok_or_else(invalid)?,
                worker,
            },
            action,
        ))
    }

    fn log(&self, message: &str) {
        let path = self.runtime.join("supervisor-native.log");
        if path.metadata().is_ok_and(|m| m.len() >= 5 * 1024 * 1024) {
            let _ = fs::rename(&path, path.with_extension("log.1"));
        }
        let ts = SystemTime::UNIX_EPOCH
            .elapsed()
            .unwrap_or_default()
            .as_secs();
        if let Ok(mut f) = OpenOptions::new().append(true).create(true).open(path) {
            let _ = writeln!(f, "{ts} {message}");
        }
    }

    fn state_path(&self) -> PathBuf {
        self.runtime.join(if self.worker.is_some() {
            "native-state.json"
        } else {
            "state.json"
        })
    }

    fn save(&self, state: &Value) -> io::Result<()> {
        let mut tmp = NamedTempFile::new_in(&self.runtime)?;
        serde_json::to_writer(&mut tmp, state)?;
        tmp.as_file().sync_all()?;
        tmp.persist(self.state_path())?;
        Ok(())
    }

    fn stopped(&self) -> bool {
        self.runtime.join("stop").exists()
    }

    fn pause(&self, seconds: u64) {
        let start = Instant::now();
        while !self.stopped() && start.elapsed() < Duration::from_secs(seconds) {
            sleep(POLL);
        }
    }

    fn boot(
        &self,
        state: &mut Value,
        target: &Value,
        notice: &Value,
        runners: &mut Runners,
    ) -> io::Result<Exit> {
        let tmp = Builder::new().prefix("boot-").tempdir_in(&self.runtime)?;
        let control = tmp.path();
        File::create(control.join("listen-supported"))?;
        let pending = control.join("notice.json");
        if notice.is_object() {
            fs::write(&pending, serde_json::to_vec(notice)?)?;
        }
        let trial = state["current"] != *target;
        let mut cmd = if let Some(worker) = &self.worker {
            command(worker, &self.source)
        } else {
            let root = self.release(target)?;
            let mut cmd = command(&root.join("nightwire.exe"), &root);
            if let Some(prior) = state["migrated_from"].as_str() {
                cmd.env("NIGHTWIRE_MIGRATED_FROM", prior);
            }
            if let Some(prior) = state[if trial { "current" } else { "previous" }].as_str() {
                cmd.env("NIGHTWIRE_PREVIOUS", prior);
            }
            if trial {
                cmd.env("NIGHTWIRE_TRIAL", "1");
            }
            cmd
        };
        cmd.arg("--config")
            .arg(&self.config)
            .env("NIGHTWIRE_NATIVE_SUPERVISOR", "1")
            .env("NIGHTWIRE_CONTROL", control)
            .env("NIGHTWIRE_SOURCE", &self.source)
            .env("NIGHTWIRE_RELEASE", target.as_str().ok_or_else(invalid)?);
        let exe = PathBuf::from(cmd.get_program());
        let supports = runners::compatible(&exe)?;
        if supports {
            cmd.env("NIGHTWIRE_RUNNERS", &runners.root);
        } else if runners.pending() {
            self.log("Refused incompatible Discord app while runner results are pending");
            return Err(invalid());
        }
        let owner = Owner {
            control,
            exe: &exe,
            release: target,
        };
        let job = Job::new()?;
        self.log("Starting Discord application");
        let mut child = job.spawn(&mut cmd)?;
        let started = Instant::now();
        let mut ready = None;
        let mut healthy = false;
        loop {
            if healthy && !state["pending"].is_null() && !pending.exists() {
                state["pending"] = Value::Null;
                self.save(state)?;
            }
            if self.stopped() {
                File::create(control.join("stop"))?;
                let stop = Instant::now();
                while stop.elapsed().as_secs() < 15 && child.try_wait()?.is_none() {
                    sleep(POLL);
                }
                return Ok(Exit {
                    healthy,
                    code: 0,
                    request: None,
                    uptime: started.elapsed(),
                });
            }
            if let Some(status) = child.try_wait()? {
                let code = status.code().unwrap_or(1);
                self.log(&format!("Worker exited {code}, ready={healthy}"));
                let request = if code == MAINTENANCE && healthy {
                    read(&control.join("request.json"))
                        .ok()
                        .and_then(|raw| request(&raw))
                } else {
                    None
                };
                return Ok(Exit {
                    healthy,
                    code,
                    request: request.map(|request| Handoff {
                        request,
                        listener: None,
                    }),
                    uptime: ready.map_or(Duration::ZERO, |r: Instant| r.elapsed()),
                });
            }
            if healthy && control.join("prepare.json").is_file() {
                let request = request(&read(&control.join("prepare.json"))?).ok_or_else(invalid)?;
                self.log("Preparing update with Discord listener online");
                return Ok(Exit {
                    healthy,
                    code: MAINTENANCE,
                    request: Some(Handoff {
                        request,
                        listener: Some((job, child, tmp)),
                    }),
                    uptime: started.elapsed(),
                });
            }
            if !healthy {
                if control.join("ready").is_file() {
                    if ready.get_or_insert_with(Instant::now).elapsed() >= PROBATION {
                        if trial {
                            state["previous"] = state["current"].take();
                            state["current"] = target.clone();
                        }
                        state["pending"] = notice.clone();
                        state.as_object_mut().unwrap().remove("migrated_from");
                        self.save(state)?;
                        File::create(control.join("accepted"))?;
                        self.log("Worker accepted");
                        healthy = true;
                    }
                } else if started.elapsed() >= STARTUP {
                    self.log("Startup timed out");
                    let code = if control.join("disconnected").exists() {
                        OFFLINE
                    } else {
                        1
                    };
                    return Ok(Exit {
                        healthy,
                        code,
                        request: None,
                        uptime: Duration::ZERO,
                    });
                }
            }
            if healthy && supports {
                if runners.poll(self, Some(&owner)).is_err() {
                    self.log("Runner directory unavailable");
                    sleep(POLL);
                }
                sleep(Duration::from_millis(25));
            } else {
                sleep(if healthy {
                    Duration::from_secs(1)
                } else {
                    POLL
                });
            }
        }
    }

    fn prepare(&self, state: &mut Value, mut notice: Value) -> io::Result<(Value, Value)> {
        notice["outcome"] = json!("failed");
        notice["reason"] = json!("Maintenance was interrupted.");
        state["pending"] = notice.clone();
        self.save(state)?;
        let target = match notice["action"].as_str() {
            Some("restart") => Ok(state["current"].clone()),
            _ if self.worker.is_some() => Err(invalid()),
            Some("rollback") => self
                .release(&state["previous"])
                .map(|_| state["previous"].clone()),
            Some("local") => self.build("local"),
            Some("update") => self.build("remote"),
            _ => Err(invalid()),
        };
        match target {
            Ok(name) => {
                notice["outcome"] = json!("success");
                notice.as_object_mut().unwrap().remove("reason");
                Ok((name, notice))
            }
            Err(_) => {
                self.log("Preparation failed, keeping the current release");
                notice["reason"] = json!("Release preparation or tests failed.");
                Ok((state["current"].clone(), notice))
            }
        }
    }

    fn run(&self) -> io::Result<()> {
        fs::create_dir_all(&self.runtime)?;
        if fs::symlink_metadata(&self.runtime)?.file_attributes() & 0x400 != 0 {
            return Err(invalid());
        }
        let _lock = lock(&self.runtime)?;
        let mut runners = Runners::new(self)?;
        if self.stopped() {
            fs::remove_file(self.runtime.join("stop"))?;
        }
        let native = self.worker.is_some();
        let mut state = if native && !self.state_path().exists() {
            json!({"current":"native","previous":null,"pending":null})
        } else {
            read(&self.state_path())?
        };
        if !state.is_object() {
            return Err(invalid());
        }
        if !native && self.release(&state["current"]).is_err() {
            self.release(&state["previous"])?;
            state["current"] = state["previous"].take();
            state["pending"] = json!({"action":"recovery","outcome":"rollback"});
            self.save(&state)?;
        }
        let mut target = state["current"].clone();
        let mut notice = state["pending"].clone();
        let mut failures = 0;
        let mut offline = 0;
        let mut fallback = false;
        while !self.stopped() {
            let exit = self
                .boot(&mut state, &target, &notice, &mut runners)
                .unwrap_or_else(|e| {
                    self.log(&format!("Worker boot error {:?}", e.kind()));
                    Exit {
                        healthy: false,
                        code: 1,
                        request: None,
                        uptime: Duration::ZERO,
                    }
                });
            if self.stopped() || (exit.healthy && exit.code == 0 && !runners.active()) {
                return Ok(());
            }
            if exit.request.is_none() {
                runners.detach(self)?;
            }
            if exit.healthy {
                notice = state["pending"].clone();
            }
            if exit.code == OFFLINE && (target == state["current"] || offline == 0) {
                self.pause((1u64 << offline).min(60));
                offline = (offline + 1).min(6);
                continue;
            }
            offline = 0;
            if let Some(req) = exit.request {
                failures = 0;
                fallback = false;
                (target, notice) = self.prepare(&mut state, req.request.clone())?;
                req.finish();
                runners.detach(self)?;
                if target != state["current"]
                    && runners.pending()
                    && !self.supports_runners(&target)
                {
                    self.log("Skipped incompatible release while runner results are pending");
                    target = state["current"].clone();
                    notice["outcome"] = json!("failed");
                    notice["reason"] = json!("Incompatible runner protocol. Retry when idle.");
                }
                continue;
            }
            if target != state["current"] {
                self.log("Candidate failed, reverting");
                target = state["current"].clone();
                notice["outcome"] = json!("rollback");
                notice["reason"] = json!("Replacement failed startup checks.");
                state["pending"] = notice.clone();
                self.save(&state)?;
                continue;
            }
            if exit.uptime.as_secs() >= 60 {
                failures = 0;
                fallback = false;
            }
            failures += 1;
            if failures >= 5 {
                if runners.active() {
                    self.log("Continuing application recovery while agents are running");
                    self.pause(15);
                    failures = 0;
                    continue;
                }
                self.log("Crash retry budget exhausted");
                return Err(Error::other("repeated worker failures"));
            }
            if !native
                && !fallback
                && failures >= 2
                && self.release(&state["previous"]).is_ok()
                && (!runners.pending() || self.supports_runners(&state["previous"]))
            {
                fallback = true;
                target = state["previous"].clone();
                notice = json!({"action":"recovery","outcome":"rollback","reason":"Repeated worker failures."});
            } else if notice.is_null() {
                notice = json!({"action":"recovery","outcome":"success"});
            }
            self.pause(1 << (failures - 1));
        }
        Ok(())
    }

    fn supports_runners(&self, target: &Value) -> bool {
        self.release(target)
            .and_then(|p| runners::compatible(&p.join("nightwire.exe")))
            .unwrap_or(false)
    }
}

fn execute() -> io::Result<()> {
    let args = env::args_os().collect::<Vec<_>>();
    if args.len() == 3 && args[1] == "--check-ready" {
        return releases::check_ready(&std::path::absolute(&args[2])?);
    }
    if args.len() == 6 && args[1] == "--desktop" {
        return desktop::serve(
            PathBuf::from(&args[2]),
            &args[3].to_string_lossy(),
            &args[4].to_string_lossy(),
            &args[5].to_string_lossy(),
        );
    }
    if args.len() == 3 && args[1] == "--verify" {
        let temp = tempfile::tempdir()?;
        let app = App {
            source: std::path::absolute(&args[2])?,
            runtime: temp.path().join("runtime"),
            config: temp.path().join("config.toml"),
            worker: None,
        };
        return app.stage("local", true);
    }
    App::parse().and_then(|(app, action)| match action {
        Action::Install(dir) => app.install(&dir),
        Action::Stage(mode) => app.stage(mode, false),
        Action::Run if app.delegate()? => Ok(()),
        Action::Run => app.run(),
    })
}
fn main() {
    if let Err(e) = execute() {
        eprintln!(
            "Supervisor failed ({:?}). Check --source DIR --config PATH [--worker EXE | --install DIR | --stage local/remote] and the runtime lock.",
            e.kind()
        );
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests;
