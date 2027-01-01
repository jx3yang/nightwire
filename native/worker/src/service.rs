//! Windows installation and Task Scheduler integration. No shell scripts.
use super::*;
use std::{io::Write, path::Path, process::Command as Process, thread::sleep};

fn tool(name: &str) -> Process {
    Process::new(
        PathBuf::from(env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
            .join("System32")
            .join(name),
    )
}
fn account() -> Result<String> {
    let user = tool("whoami.exe")
        .args(["/user", "/fo", "csv", "/nh"])
        .output()?;
    let text = String::from_utf8_lossy(&user.stdout);
    let sid = text
        .trim()
        .rsplit(',')
        .next()
        .context("account")?
        .trim_matches('"');
    ensure!(sid.starts_with("S-1-") && sid[1..].bytes().all(|b| b.is_ascii_digit() || b == b'-'));
    Ok(sid.into())
}
fn task(name: &str, action: &str) -> Process {
    let mut cmd = tool("schtasks.exe");
    cmd.args([action, "/TN", name]);
    cmd
}
fn register(name: &str, file: &Path) -> Result<()> {
    ensure!(
        task(name, "/Create")
            .arg("/XML")
            .arg(file)
            .arg("/F")
            .status()?
            .success(),
        "Cannot register Windows task"
    );
    Ok(())
}
fn start(name: &str) -> Result<()> {
    ensure!(task(name, "/Run").status()?.success(), "Cannot launch task");
    Ok(())
}
pub(crate) fn running(runtime: &Path) -> Result<bool> {
    let lock = runtime.join("supervisor.lock");
    if !lock.exists() {
        return Ok(false);
    }
    let f = fs::OpenOptions::new().read(true).write(true).open(lock)?;
    match f.try_lock() {
        Ok(()) => Ok(false),
        Err(fs::TryLockError::WouldBlock) => Ok(true),
        Err(e) => Err(e.into()),
    }
}
fn stop(runtime: &Path) -> Result<()> {
    if running(runtime)? {
        fs::write(runtime.join("stop"), [])?;
        for _ in 0..150 {
            sleep(Duration::from_millis(250));
            if !running(runtime)? {
                sleep(Duration::from_secs(2));
                return Ok(());
            }
        }
        anyhow::bail!("Supervisor is still running. No task replacement attempted.")
    }
    Ok(())
}
fn xml(value: &Path) -> String {
    value
        .to_string_lossy()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
fn definition(sid: &str, exe: &Path, source: &Path, cfg: &Path) -> Vec<u8> {
    let body = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.3" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
<Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{sid}</UserId></LogonTrigger></Triggers>
<Principals><Principal id="Owner"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
<Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><ExecutionTimeLimit>PT0S</ExecutionTimeLimit><RestartOnFailure><Interval>PT1M</Interval><Count>3</Count></RestartOnFailure></Settings>
<Actions Context="Owner"><Exec><Command>{}</Command><Arguments>--config "{}" --source "{}"</Arguments><WorkingDirectory>{}</WorkingDirectory></Exec></Actions>
</Task>"#,
        xml(exe),
        xml(cfg),
        xml(source),
        xml(source)
    );
    std::iter::once(0xfeff)
        .chain(body.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect()
}
pub fn secure(dir: &Path) -> Result<()> {
    if !dir.exists() {
        fs::create_dir_all(dir)?;
    }
    ensure!(history::regular(dir, true));
    let grant = format!("*{}:(OI)(CI)F", account()?);
    ensure!(
        tool("icacls.exe")
            .arg(dir)
            .args(["/inheritance:r", "/grant:r", &grant, "/Q"])
            .output()?
            .status
            .success(),
        "Cannot secure profile"
    );
    Ok(())
}
fn package(source: &Path, config: &Path, runtime: &Path, worker: &Path) -> Result<PathBuf> {
    use sha2::{Digest, Sha256};
    let supervisor = worker.with_file_name("nightwire-supervisor.exe");
    let launcher = runtime.join("launcher");
    fs::create_dir_all(&launcher)?;
    let bytes = fs::read(supervisor)?;
    let exe = launcher.join(format!(
        "nightwire-supervisor-{:x}.exe",
        Sha256::digest(&bytes)
    ));
    if !exe.exists() {
        fs::File::create_new(&exe)?.write_all(&bytes)?;
    }
    ensure!(fs::read(&exe)? == bytes);
    let tmp = tempfile::tempdir_in(runtime)?;
    fs::copy(worker, tmp.path().join("nightwire.exe"))?;
    fs::copy(&exe, tmp.path().join("nightwire-supervisor.exe"))?;
    ensure!(
        Process::new(&exe)
            .arg("--source")
            .arg(source)
            .arg("--config")
            .arg(config)
            .arg("--install")
            .arg(tmp.path())
            .status()?
            .success(),
        "Release installation failed"
    );
    Ok(exe)
}
fn install(
    source: &Path,
    config: &Path,
    runtime: &Path,
    name: &str,
    sid: &str,
    worker: &Path,
) -> Result<()> {
    let old = task(name, "/Query").arg("/XML").output()?;
    let backup = tempfile::tempdir_in(runtime)?;
    let previous = backup.path().join("previous.xml");
    if old.status.success() {
        let text = if old.stdout.starts_with(&[255, 254]) || old.stdout.get(1) == Some(&0) {
            String::from_utf16_lossy(
                &old.stdout
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|p| u16::from_le_bytes([p[0], p[1]]))
                    .collect::<Vec<_>>(),
            )
        } else {
            String::from_utf8(old.stdout)?
        };
        ensure!(
            text.contains("windows_watch.py") || text.contains("nightwire-supervisor-"),
            "Unexpected task action"
        );
        fs::write(
            &previous,
            std::iter::once(0xfeff)
                .chain(text.trim_start_matches('\u{feff}').encode_utf16())
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )?;
        fs::copy(&previous, runtime.join("task.before-install.xml"))?;
    }
    let was_running = running(runtime)?;
    if was_running {
        ensure!(previous.exists(), "Stop the foreground supervisor first");
        let db = rusqlite::Connection::open_with_flags(
            config.with_file_name("sessions.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let active: i64 = db.query_row(
            "SELECT count(*) FROM activity WHERE state IN ('Running','Needs input')",
            [],
            |r| r.get(0),
        )?;
        ensure!(
            active == 0,
            "Active turns detected. Run migration when idle."
        );
    }
    let mesh = config.with_file_name("mesh");
    if was_running && mesh.join("unified.json").exists() && mesh.join("node.sqlite").exists() {
        let db = rusqlite::Connection::open_with_flags(
            mesh.join("node.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        ensure!(
            !db.query_row("SELECT EXISTS(SELECT 1 FROM mesh_runs)", [], |r| r
                .get::<_, bool>(0))?,
            "Active desktop turns detected. Run migration when idle."
        );
    }
    let state = runtime.join("state.json");
    stop(runtime)?;
    let snapshot = fs::read(&state).ok();
    let attempt = (|| -> Result<()> {
        let exe = package(source, config, runtime, worker)?;
        let path = backup.path().join("task.xml");
        fs::write(&path, definition(sid, &exe, source, config))?;
        register(name, &path)?;
        let marker = runtime.join("native-online");
        if marker.exists() {
            fs::remove_file(&marker)?;
        }
        start(name)?;
        for _ in 0..120 {
            sleep(Duration::from_secs(1));
            if marker.is_file() && running(runtime)? {
                println!("Rust supervisor and Discord worker online.");
                return Ok(());
            }
        }
        anyhow::bail!("No worker acknowledgement")
    })();
    if let Err(error) = attempt {
        stop(runtime)?;
        if let Some(bytes) = snapshot {
            fs::write(&state, bytes)?;
        }
        if previous.exists() {
            register(name, &previous)?;
            if was_running {
                start(name)?;
            }
        }
        return Err(error);
    }
    Ok(())
}
pub async fn run(action: &str) -> Result<()> {
    let home = PathBuf::from(env::var_os("LOCALAPPDATA").context("profile")?).join("Nightwire");
    if matches!(action, "phone" | "phone-off") {
        return phone::pair(&home, action == "phone").await;
    }
    if action == "dashboard" {
        return dashboard::write(&home.join("sessions.sqlite"));
    }
    let cfg = home.join("config.toml");
    let runtime = home.join("runtime");
    let sid = account()?;
    let name = format!("Nightwire-{sid}");
    match action {
        "status" => {
            println!("Supervisor lock held: {}", running(&runtime)?);
            Ok(())
        }
        "start" => start(&name),
        "stop" => stop(&runtime),
        "restart" => {
            stop(&runtime)?;
            start(&name)
        }
        "uninstall" => {
            stop(&runtime)?;
            ensure!(task(&name, "/Delete").arg("/F").status()?.success());
            Ok(())
        }
        "doctor" => preflight(&cfg).await,
        "register" => setup::run(&cfg, false).await,
        "install" | "migrate" => {
            let source = env::current_dir()?;
            ensure!(
                source.join("native/Cargo.toml").is_file() && source.join(".git").exists(),
                "Run from the Nightwire checkout"
            );
            if action == "install" {
                setup::run(&cfg, true).await?;
            }
            preflight(&cfg).await?;
            fs::create_dir_all(&runtime)?;
            install(&source, &cfg, &runtime, &name, &sid, &env::current_exe()?)
        }
        _ => anyhow::bail!(
            "Use install, migrate, doctor, register, status, start, stop, restart or uninstall."
        ),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Windows desktop integration with a disposable scheduled task"]
    fn scheduled_transfer() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let sid = account()?;
        let name = format!(
            "NightwireTrial-{}",
            root.file_name().unwrap().to_string_lossy()
        );
        let runtime = root.join("runtime");
        fs::create_dir(&runtime)?;
        let cfg = root.join("config.toml");
        fs::write(&cfg, [])?;
        rusqlite::Connection::open(root.join("sessions.sqlite"))?
            .execute_batch("CREATE TABLE activity(state TEXT);")?;
        let worker = root.join("nightwire.exe");
        let supervisor = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/release/nightwire-supervisor.exe");
        fs::copy(supervisor, root.join("nightwire-supervisor.exe"))?;
        fs::write(
            root.join("mock.rs"),
            r#"
        use std::{env,fs,path::PathBuf,thread::sleep,time::Duration};
        fn main(){
            let control=PathBuf::from(env::var_os("NIGHTWIRE_CONTROL").unwrap());
            fs::write(control.join("ready"),[]).unwrap();
            while !control.join("accepted").exists(){sleep(Duration::from_millis(50));}
            fs::write(control.parent().unwrap().join("native-online"),[]).unwrap();
            while !control.join("stop").exists(){sleep(Duration::from_millis(50));}
        }
        "#,
        )?;
        ensure!(
            Process::new("rustc")
                .current_dir(root)
                .args(["mock.rs", "-o"])
                .arg(&worker)
                .status()?
                .success()
        );
        ensure!(!task(&name, "/Query").output()?.status.success());
        let attempt = (|| -> Result<()> {
            install(root, &cfg, &runtime, &name, &sid, &worker)?;
            install(root, &cfg, &runtime, &name, &sid, &worker)?;
            Ok(())
        })();
        stop(&runtime)?;
        let removed = task(&name, "/Delete").arg("/F").status()?;
        attempt?;
        ensure!(removed.success());
        Ok(())
    }
    #[test]
    fn task_uses_interactive_account() {
        let b = definition(
            "S-1-5",
            Path::new("a&b"),
            Path::new("src"),
            Path::new("profile"),
        );
        let text = String::from_utf16(
            &b.as_chunks::<2>()
                .0
                .iter()
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert!(
            text.contains("a&amp;b")
                && text.contains("LeastPrivilege")
                && text.contains("InteractiveToken")
        );
    }
}
