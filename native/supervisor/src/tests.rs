use super::*;

#[test]
fn worker_request_has_no_command_or_path_fields() {
    let mut v = json!({"guild_id":1,"owner_id":2,"channel_id":3,"action":"local","path":"wrong"});
    assert!(request(&v).unwrap().get("path").is_none());
    v["action"] = json!("other");
    assert!(request(&v).is_none());
    v["action"] = json!("restart");
    for id in [json!(0), json!(-1), json!(true), json!("3")] {
        v["owner_id"] = id;
        assert!(request(&v).is_none());
    }
}

#[test]
fn only_one_resident_supervisor() {
    let tmp = tempfile::tempdir().unwrap();
    let first = lock(tmp.path()).unwrap();
    assert!(lock(tmp.path()).is_err());
    drop(first);
    lock(tmp.path()).unwrap();
}

#[test]
fn release_validation_and_atomic_pending_state() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let app = App {
        runtime: dir.into(),
        worker: None,
        source: dir.into(),
        config: dir.join("config.toml"),
    };
    package(dir);
    let previous = app.publish("old", dir).unwrap();
    let mut state = json!({"current":"new","previous":previous,"history":{}});
    let (name, notice) = app
        .prepare(&mut state, json!({"action":"rollback"}))
        .unwrap();
    assert_eq!(name, previous);
    assert_eq!(notice["outcome"], "success");
    let on_disk = read(&app.state_path()).unwrap();
    assert_eq!(on_disk["current"], "new");
    assert_eq!(on_disk["pending"]["outcome"], "failed");
    assert!(app.release(&json!("../old")).is_err());
    state["previous"] = json!("missing");
    let (name, notice) = app
        .prepare(&mut state, json!({"action":"rollback"}))
        .unwrap();
    assert_eq!(name, "new");
    assert_eq!(notice["outcome"], "failed");
}

#[test]
fn native_lifecycle() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let worker = dir.join("fake worker.exe");
    assert!(
        Command::new("rustc")
            .args(["--edition=2024", "tests/fixtures/worker.rs", "-o"])
            .arg(&worker)
            .status()
            .unwrap()
            .success()
    );
    let app = App {
        runtime: dir.join("runtime"),
        worker: Some(worker),
        source: dir.into(),
        config: dir.join("config.toml"),
    };
    app.run().unwrap();
    assert!(app.runtime.join("finished").exists());
    assert!(app.runtime.join("listener-stopped").exists());
    assert!(read(&app.state_path()).unwrap()["pending"].is_null());
    assert!(!dir.join("runtime/state.json").exists());
}
fn package(dir: &Path) {
    for f in ["nightwire.exe", "nightwire-supervisor.exe"] {
        fs::write(dir.join(f), f).unwrap();
    }
}

#[test]
fn install_legacy_and_reject_changed_binary() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let app = App {
        source: dir.into(),
        config: dir.join("config.toml"),
        runtime: dir.join("runtime"),
        worker: None,
    };
    package(dir);
    fs::create_dir(&app.runtime)?;
    let old = json!({"current":"legacy","previous":null});
    app.save(&old)?;
    app.install(dir)?;
    let state = read(&app.state_path())?;
    assert_eq!(read(&app.runtime.join("state.before-native.json"))?, old);
    assert_eq!(state["migrated_from"], "legacy");
    assert_ne!(state["current"], state["previous"]);
    let root = app.release(&state["current"])?;
    fs::write(root.join("nightwire.exe"), "damaged")?;
    assert!(app.release(&state["current"]).is_err());
    app.release(&state["previous"])?;
    Ok(())
}

#[test]
fn build_uses_a_locked_snapshot_and_keeps_failed_tests_out_of_releases() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let app = App {
        source: dir.into(),
        config: dir.join("config.toml"),
        runtime: dir.join("runtime"),
        worker: None,
    };
    fs::create_dir(&app.runtime)?;

    let native = dir.join("native");
    fs::create_dir_all(native.join("worker/src"))?;
    fs::write(
        native.join("Cargo.toml"),
        "[workspace]\nmembers=['worker']\nresolver='3'\n",
    )?;
    fs::write(
        native.join("Cargo.lock"),
        "version = 4\n[[package]]\nname='fixture'\nversion='1.0.0'\n",
    )?;
    fs::write(
        native.join("worker/Cargo.toml"),
        "[package]\nname='fixture'\nversion='1.0.0'\nedition='2024'\n[[bin]]\nname='nightwire'\npath='src/a.rs'\n[[bin]]\nname='nightwire-supervisor'\npath='src/b.rs'\n",
    )?;
    fs::write(native.join("worker/src/a.rs"), "fn main(){}")?;
    fs::write(native.join("worker/src/b.rs"), "fn main(){}")?;
    let name = app.build("local")?;
    app.release(&name)?;
    let cache = native.join("target/nightwire-ready");
    let status = cache.join("status.json");
    let ready = read(&status)?;
    assert_eq!(ready["state"], "ready");
    let reused = app.build("local")?;
    app.release(&reused)?;
    assert!(
        fs::read_to_string(app.runtime.join("supervisor-native.log"))?.contains("Skipping Cargo")
    );
    fs::write(cache.join("nightwire.exe"), "damaged")?;
    let private = tempfile::tempdir()?;
    assert!(!releases::reuse(
        &cache,
        ready["source"].as_str().unwrap(),
        private.path()
    )?);
    fs::copy(
        app.release(&name)?.join("nightwire.exe"),
        cache.join("nightwire.exe"),
    )?;
    fs::write(
        native.join("worker/src/a.rs"),
        "fn main(){} #[test] fn regression(){panic!()}",
    )?;
    assert!(app.build("local").is_err());
    let failed = read(&status)?;
    assert_eq!(failed["state"], "failed");
    assert_eq!(failed["tests"]["failed"], json!(["regression"]));
    assert_eq!(fs::read_dir(app.runtime.join("releases"))?.count(), 2);
    app.release(&name)?;
    Ok(())
}
