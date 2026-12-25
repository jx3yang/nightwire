//! Resident Windows supervisor. A worker and all its tools share one kill-on-close job.
#![cfg_attr(not(test), windows_subsystem = "windows")]
use nightwire_jobs::Job;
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
    request: Option<Value>,
    uptime: Duration,
}

impl App {
    fn parse() -> io::Result<Self> {
        let (mut config, mut source, mut worker) = (None, None, None);
        let mut args = env::args_os().skip(1);
        while let Some(flag) = args.next() {
            let path = std::path::absolute(args.next().ok_or_else(invalid)?)?;
            match flag.to_str() {
                Some("--config") if path.is_file() => config = Some(path),
                Some("--source") if path.is_dir() => source = Some(path),
                Some("--worker") if path.is_file() => worker = Some(path),
                _ => return Err(invalid()),
            }
        }
        let config = config.ok_or_else(invalid)?;
        let runtime = config.parent().ok_or_else(invalid)?.join("runtime");
        Ok(Self {
            config,
            runtime,
            source: source.ok_or_else(invalid)?,
            worker,
        })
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

    fn release(&self, name: &Value) -> io::Result<PathBuf> {
        let name = name.as_str().ok_or_else(invalid)?;
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(invalid());
        }
        let root = self.runtime.join("releases").join(name);
        if fs::symlink_metadata(&root)?.file_attributes() & 0x400 != 0
            || !root.join("nightwire/__main__.py").is_file()
            || !root.join(".venv/Scripts/python.exe").is_file()
        {
            return Err(invalid());
        }
        Ok(root)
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

    // Keep the tested, frozen snapshot builder out of the resident process.
    fn build(&self, mode: &str) -> io::Result<Value> {
        let launcher = self.runtime.join("launcher");
        let scratch = Builder::new().prefix("build-").tempdir_in(&self.runtime)?;
        let result = scratch.path().join("target.json");
        let mut cmd = command(&self.source.join(".venv/Scripts/python.exe"), &launcher);
        cmd.args([
            "-I",
            "-B",
            "-X",
            "utf8",
            "-c",
            r#"
import sys, json
from pathlib import Path
sys.path.insert(0, str(Path.cwd()))
from releases import build
target = build(Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3])
Path(sys.argv[4]).write_text(json.dumps(target.name))
"#,
        ])
        .arg(&self.source)
        .arg(self.runtime.join("releases"))
        .arg(mode)
        .arg(&result);
        let job = Job::new()?;
        let mut child = job.spawn(&mut cmd)?;
        loop {
            if let Some(status) = child.try_wait()? {
                if !status.success() {
                    return Err(Error::other("build failed"));
                }
                let target = read(&result)?;
                self.release(&target)?;
                return Ok(target);
            }
            if self.stopped() {
                return Err(ErrorKind::Interrupted.into());
            }
            sleep(POLL);
        }
    }

    // A staged release with a native manifest must pass the same package and
    // profile checks as the legacy handoff. Verification runs in the release's
    // venv, exits before gateway startup, and never provides a free-form command.
    fn release_command(&self, root: &Path, control: &Path) -> io::Result<Command> {
        let python = root.join(".venv/Scripts/python.exe");
        if root.join("nightwire/native_boot.py").try_exists()?
            || root.join("nightwire/native_build.py").try_exists()?
        {
            let mut preflight = command(&python, root);
            let result = control.join("worker.json");
            preflight
                .args([
                    "-I",
                    "-B",
                    "-X",
                    "utf8",
                    "-c",
                    r#"
import json, sys
from pathlib import Path
release = Path.cwd()
sys.path.insert(0, str(release))
from nightwire import config, private, native_boot
from nightwire.native_build import BINARY_SHA256, SOURCE_SHA256
source = Path(sys.argv[1]).resolve(strict=True)
profile = Path(sys.argv[2])
config.load(profile)
for name in ('token', 'sessions.sqlite'):
    if not private.is_private(profile.with_name(name)):
        raise ValueError('Unsafe or missing local state.')
worker = native_boot.select_worker(source, release, SOURCE_SHA256, BINARY_SHA256)
if worker is None or worker != release / 'nightwire.exe':
    raise ValueError('Missing native worker.')
Path(sys.argv[3]).write_text(json.dumps(worker.name))
"#,
                ])
                .arg(&self.source)
                .arg(&self.config)
                .arg(&result);
            let job = Job::new()?;
            let mut child = job.spawn(&mut preflight)?;
            let start = Instant::now();
            loop {
                if self.stopped() {
                    return Err(ErrorKind::Interrupted.into());
                }
                if let Some(status) = child.try_wait()? {
                    if !status.success() || read(&result)? != "nightwire.exe" {
                        return Err(Error::other("Native worker verification failed"));
                    }
                    break;
                }
                if start.elapsed() >= STARTUP {
                    return Err(ErrorKind::TimedOut.into());
                }
                sleep(POLL);
            }
            let worker = root.join("nightwire.exe");
            let meta = fs::symlink_metadata(&worker)?;
            if !meta.is_file() || meta.file_attributes() & 0x400 != 0 {
                return Err(invalid());
            }
            self.log("Verified native worker");
            return Ok(command(&worker, root));
        }
        let mut cmd = command(&python, root);
        cmd.args(["-m", "nightwire", "run"])
            .env("PYTHONUTF8", "1")
            .env("PYTHONNOUSERSITE", "1")
            .env("PYTHONDONTWRITEBYTECODE", "1");
        Ok(cmd)
    }

    fn boot(&self, state: &mut Value, target: &Value, notice: &Value) -> io::Result<Exit> {
        let tmp = Builder::new().prefix("boot-").tempdir_in(&self.runtime)?;
        let control = tmp.path();
        let pending = control.join("notice.json");
        if notice.is_object() {
            fs::write(&pending, serde_json::to_vec(notice)?)?;
        }
        let trial = state["current"] != *target;
        let mut cmd = if let Some(worker) = &self.worker {
            command(worker, &self.source)
        } else {
            let root = self.release(target)?;
            let mut cmd = self.release_command(&root, control)?;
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
        let job = Job::new()?;
        self.log("Starting worker");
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
                    request,
                    uptime: ready.map_or(Duration::ZERO, |r: Instant| r.elapsed()),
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
            sleep(if healthy {
                Duration::from_secs(1)
            } else {
                POLL
            });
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
        let _lock = match lock(&self.runtime) {
            Ok(lock) => lock,
            Err(err) => {
                let Ok(nonce) = fs::read_to_string(self.runtime.join("transfer.request")) else {
                    return Err(err);
                };
                if nonce.len() != 32 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(err);
                }
                let state = read(&self.state_path())?;
                self.release(&state["current"])?;
                fs::write(self.runtime.join("transfer.ack"), nonce)?;
                let start = Instant::now();
                loop {
                    if start.elapsed() > Duration::from_secs(60) {
                        return Err(err);
                    }
                    sleep(POLL);
                    if let Ok(guard) = lock(&self.runtime) {
                        break guard;
                    }
                }
            }
        };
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
            let exit = self.boot(&mut state, &target, &notice).unwrap_or_else(|e| {
                self.log(&format!("Worker boot error {:?}", e.kind()));
                Exit {
                    healthy: false,
                    code: 1,
                    request: None,
                    uptime: Duration::ZERO,
                }
            });
            if self.stopped() || (exit.healthy && exit.code == 0) {
                return Ok(());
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
                (target, notice) = self.prepare(&mut state, req)?;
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
                self.log("Crash retry budget exhausted");
                return Err(Error::other("repeated worker failures"));
            }
            if !native && !fallback && failures >= 2 && self.release(&state["previous"]).is_ok() {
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
}

fn main() {
    if let Err(e) = App::parse().and_then(|app| app.run()) {
        eprintln!(
            "Supervisor failed ({:?}). Check --source DIR --config PATH [--worker EXE] and the runtime lock.",
            e.kind()
        );
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests;
