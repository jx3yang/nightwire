//! A user-requested build is a single supervisor job, independent of the API
//! process. Keep its receipt outside the runner folder so supervisor cleanup,
//! a lost HTTP response or a phone reconnect cannot trigger a second build.
use super::{Release, published, verify};
use crate::{node::Node, runner, runner_pool};
use anyhow::{Context, Result, ensure};
use nightwire_agent::Access;
use nightwire_mesh::config;
use nightwire_transcript::history::regular;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::Ordering,
};

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS android_builds(
    id TEXT PRIMARY KEY, run TEXT UNIQUE NOT NULL, state TEXT NOT NULL,
    version_code INTEGER, sha256 TEXT);
CREATE UNIQUE INDEX IF NOT EXISTS android_active ON android_builds((1))
    WHERE state IN ('queued','building');";

fn valid(key: &str) -> bool {
    key.len() == 32
        && key
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
}

fn directory(path: &Path) -> bool {
    path.is_absolute() && path.ancestors().all(|p| regular(p, true))
}

// Only the supervisor supplies the checkout. A paired client cannot choose
// the program, source, arguments, version, release notes or signing key.
fn publisher(root: &Path, source: &Path, check_hash: bool) -> Result<Release> {
    let project = source.join("android");
    let keys = root.with_file_name("android-signing");
    ensure!(directory(&project) && directory(&keys));
    for name in ["build.ps1", "release.ps1", "tools.ps1", "test.ps1"] {
        ensure!(regular(&project.join(name), false));
    }
    for name in ["nightwire.p12", "password.dpapi"] {
        let key = keys.join(name);
        ensure!(regular(&key, false) && key.metadata()?.len() > 0);
    }
    let (release, mut apk) = published(&root.join("android"))?;
    if check_hash {
        verify(&release, &mut apk)?;
    }
    Ok(release)
}

fn source() -> Result<PathBuf> {
    Ok(env::var_os("NIGHTWIRE_SOURCE")
        .context("No checkout")?
        .into())
}

fn profile(node: &Node) -> Result<(PathBuf, &Path)> {
    let control = &node.runtime.as_ref().context("No supervisor")?.control;
    let root = config::root()?;
    // The one-shot component protocol is owned by the desktop supervisor.
    ensure!(control.parent() == Some(&root.join("runtime")) && directory(control));
    ensure!(regular(&root.join("runtime/runners"), true));
    Ok((root, control))
}

pub(crate) fn supported(node: &Node) -> bool {
    profile(node)
        .and_then(|(root, _)| publisher(&root, &source()?, false))
        .is_ok()
}

pub(crate) fn handle(node: &Node, v: &Value) -> Result<Value> {
    let unavailable = || json!({"status":"unavailable"});
    let Some(id) = v["request_id"].as_str().filter(|k| valid(k)) else {
        return Ok(unavailable());
    };
    if !v.as_object().is_some_and(|o| o.len() == 2)
        || node.desktop_access()? != Some(Access::FullHost)
    {
        return Ok(unavailable());
    }
    let Ok((root, control)) = profile(node) else {
        return Ok(unavailable());
    };
    let start = v["op"] == "android_build";
    if start
        && source()
            .and_then(|path| publisher(&root, &path, false))
            .is_err()
    {
        return Ok(unavailable());
    }
    let db = node.db.lock().unwrap();
    ensure!(!node.draining.load(Ordering::Acquire));
    submit(&db, &root, control, id, start)
}

fn submit(db: &Connection, root: &Path, control: &Path, id: &str, start: bool) -> Result<Value> {
    let runners = root.join("runtime/runners");
    let active: Option<String> = db
        .query_row(
            "SELECT run FROM android_builds WHERE state IN ('queued','building')",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(run) = active {
        ensure!(valid(&run));
        let d = runners.join(&run);
        if !regular(&d, true)
            || d.join("exited").exists()
            || d.join("consumed").exists()
            || (!d.join("launch").exists() && !d.join("claimed").exists())
        {
            db.execute("UPDATE android_builds SET state='interrupted' WHERE run=? AND state IN ('queued','building')",[run])?;
            if regular(&d, true) {
                let _ = fs::File::create_new(d.join("consumed"));
            }
        }
    }
    if let Some(reply) = db.query_row(
        "SELECT state,version_code,sha256 FROM android_builds WHERE id=?",[id],|r|
        Ok(json!({"status":r.get::<_,String>(0)?,"version_code":r.get::<_,Option<i32>>(1)?,"sha256":r.get::<_,Option<String>>(2)?}))
    ).optional()? { return Ok(reply); }
    if !start {
        return Ok(json!({"status":"unknown"}));
    }
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM android_builds WHERE state IN ('queued','building'))",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(json!({"status":"busy"}));
    }
    let d = runner_pool::fresh(&runners)?;
    let run = d.file_name().unwrap().to_str().unwrap();
    let launch = || -> Result<()> {
        runner::atomic(&d.join("component"), b"android-build")?;
        db.execute(
            "INSERT INTO android_builds(id,run,state) VALUES(?,?,'queued')",
            params![id, run],
        )?;
        runner_pool::signal(control, &d)
    };
    if launch().is_err() {
        let _ = fs::File::create_new(d.join("consumed"));
        db.execute(
            "UPDATE android_builds SET state='failed' WHERE run=?",
            [run],
        )?;
        return Ok(json!({"status":"failed"}));
    }
    Ok(json!({"status":"queued"}))
}

fn completed(root: &Path, run: &str, previous: i32) -> Result<Release> {
    let (release, mut apk) = published(&root.join("android"))?;
    ensure!(release.version_code > previous && release.job.as_deref() == Some(run));
    verify(&release, &mut apk)?;
    Ok(release)
}

async fn publish(root: &Path, run: &str) -> Result<Release> {
    let checkout = source()?;
    let previous = publisher(root, &checkout, true)?;
    let shell = PathBuf::from(env::var_os("SystemRoot").context("Windows")?)
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let status = tokio::process::Command::new(shell)
        .current_dir(checkout)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "RemoteSigned",
            "-File",
            r".\android\build.ps1",
            "-Action",
            "Publish",
        ])
        .env("NIGHTWIRE_ANDROID_JOB", run)
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await?;
    ensure!(status.success());
    completed(root, run, previous.version_code)
}

pub(crate) async fn run(root: &Path, dir: &Path) -> Result<()> {
    let run = dir
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|k| valid(k))
        .context("Invalid job")?;
    let db =
        Connection::open_with_flags(root.join("node.sqlite"), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    ensure!(
        db.execute(
            "UPDATE android_builds SET state='building' WHERE run=? AND state='queued'",
            [run]
        )? == 1
    );
    match publish(root, run).await {
        Ok(r) => db.execute(
            "UPDATE android_builds SET state='ready',version_code=?,sha256=? WHERE run=?",
            params![r.version_code, r.sha256, run],
        )?,
        Err(_) => db.execute(
            "UPDATE android_builds SET state='failed' WHERE run=?",
            [run],
        )?,
    };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sha2::{Digest, Sha256};

    fn fixture(root: &Path, source: &Path, code: i32, job: &str) -> Result<()> {
        let feed = root.join("android");
        let keys = root.with_file_name("android-signing");
        fs::create_dir_all(&feed)?;
        fs::create_dir_all(&keys)?;
        fs::create_dir_all(source.join("android"))?;
        for name in ["tools.ps1", "release.ps1", "build.ps1", "test.ps1"] {
            fs::write(source.join("android").join(name), b"not executable")?;
        }
        for name in ["nightwire.p12", "password.dpapi"] {
            fs::write(keys.join(name), b"fixture")?;
        }
        let hash = format!("{:x}", Sha256::digest(b"sample"));
        fs::write(feed.join(format!("{hash}.apk")), b"sample")?;
        fs::write(
            feed.join("current.json"),
            json!({"job":job,"version_code":code,"version_name":"Preview","size":6,"sha256":hash})
                .to_string(),
        )?;
        Ok(())
    }

    #[test]
    fn credentials_and_a_matching_local_release_are_required() -> Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path().join("mesh");
        let source = home.path().join("checkout");
        let run = "1".repeat(32);
        fixture(&root, &source, 7, &run)?;
        let r = publisher(&root, &source, true)?;
        assert!(completed(&root, &run, 6).is_ok());
        assert!(completed(&root, &run, 7).is_err());
        assert!(completed(&root, &"2".repeat(32), 6).is_err());
        assert!(publisher(&root, home.path(), true).is_err());
        fs::write(root.join(format!("android/{}.apk", r.sha256)), b"tamper")?;
        assert!(publisher(&root, &source, true).is_err());
        assert!(completed(&root, &run, 6).is_err());
        fs::remove_file(home.path().join("android-signing/password.dpapi"))?;
        assert!(publisher(&root, &source, false).is_err());
        Ok(())
    }

    #[test]
    fn active_build_is_claimed_once_and_an_interruption_is_not_replayed() -> Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path();
        let runners = root.join("runtime/runners");
        let control = root.join("runtime/test-owner");
        fs::create_dir_all(&runners)?;
        let db = Connection::open_in_memory()?;
        db.execute_batch(SCHEMA)?;
        let id = "0".repeat(32);
        let second = "1".repeat(32);
        let check = |id: &str, start| -> Result<String> {
            Ok(submit(&db, root, &control, id, start)?["status"]
                .as_str()
                .unwrap()
                .to_owned())
        };
        assert_eq!(check(&id, false)?, "unknown");
        assert_eq!(check(&id, true)?, "queued");
        assert_eq!(check(&id, true)?, "queued");
        assert_eq!(check(&second, true)?, "busy");
        assert_eq!(fs::read_dir(&runners)?.count(), 1);
        let dir = fs::read_dir(&runners)?.next().unwrap()?.path();
        assert_eq!(fs::read_to_string(dir.join("component"))?, "android-build");
        fs::rename(dir.join("launch"), dir.join("claimed"))?;
        assert_eq!(check(&id, false)?, "queued");
        fs::write(dir.join("exited"), [])?;
        assert_eq!(check(&id, true)?, "interrupted");
        assert!(dir.join("consumed").exists());
        assert_eq!(check(&second, true)?, "queued");
        db.execute(
            "UPDATE android_builds SET state='ready',version_code=5,sha256='ok' WHERE id=?",
            [&second],
        )?;
        let ready = submit(&db, root, &control, &second, true)?;
        assert_eq!(ready["status"], "ready");
        assert_eq!(ready["version_code"], 5);
        assert_eq!(ready["sha256"], "ok");
        assert_eq!(fs::read_dir(&runners)?.count(), 2);
        Ok(())
    }

    #[test]
    fn api_replacement_observes_the_same_job_and_lost_launch_is_not_retried() -> Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path();
        let runners = root.join("runtime/runners");
        let control = root.join("runtime/old-api");
        fs::create_dir_all(&runners)?;
        let file = root.join("node.sqlite");
        let id = "b".repeat(32);
        let queued = Connection::open(&file)?;
        queued.execute_batch(SCHEMA)?;
        submit(&queued, root, &control, &id, true)?;
        let dir = fs::read_dir(&runners)?.next().unwrap()?.path();
        fs::rename(dir.join("launch"), dir.join("claimed"))?;
        queued.execute("UPDATE android_builds SET state='building'", [])?;
        drop(queued);

        let control = root.join("runtime/new-api");
        let db = Connection::open(file)?;
        db.execute_batch(SCHEMA)?;
        assert_eq!(
            submit(&db, root, &control, &id, true)?["status"],
            "building"
        );
        assert_eq!(fs::read_dir(&runners)?.count(), 1);
        db.execute("UPDATE android_builds SET state='failed'", [])?;
        fs::write(dir.join("consumed"), [])?;
        assert_eq!(submit(&db, root, &control, &id, true)?["status"], "failed");

        let lost = "c".repeat(32);
        submit(&db, root, &control, &lost, true)?;
        let unclaimed = fs::read_dir(&runners)?
            .flatten()
            .find(|d| d.path().join("launch").exists())
            .unwrap()
            .path();
        fs::remove_file(unclaimed.join("launch"))?;
        assert_eq!(
            submit(&db, root, &control, &lost, true)?["status"],
            "interrupted"
        );
        assert!(unclaimed.join("consumed").exists());
        assert_eq!(fs::read_dir(&runners)?.count(), 2);
        Ok(())
    }

    #[test]
    fn manual_hosts_and_untrusted_arguments_cannot_start_a_build() -> Result<()> {
        let home = tempfile::tempdir()?;
        for full in [true, false] {
            let node = Node::open(Connection::open_in_memory()?, home.path().into(), full)?;
            assert!(!supported(&node));
            let request = json!({"op":"android_build","request_id":"a".repeat(32)});
            assert_eq!(handle(&node, &request)?["status"], "unavailable");
            let mut forged = request;
            forged["script"] = "upload.ps1".into();
            assert_eq!(handle(&node, &forged)?["status"], "unavailable");
            assert!(!valid("../"));
            assert!(!valid(&"A".repeat(32)));
        }
        Ok(())
    }
}
