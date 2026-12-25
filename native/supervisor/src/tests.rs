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
    let previous = dir.join("releases/old");
    for f in [".venv/Scripts/python.exe", "nightwire/__main__.py"] {
        let path = previous.join(f);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "").unwrap();
    }
    let mut state = json!({"current":"new","previous":"old","history":{}});
    let (name, notice) = app
        .prepare(&mut state, json!({"action":"rollback"}))
        .unwrap();
    assert_eq!(name, "old");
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
    assert!(read(&app.state_path()).unwrap()["pending"].is_null());
    assert!(!dir.join("runtime/state.json").exists());
}
