use std::{
    env, fs,
    path::PathBuf,
    process::exit,
    thread::sleep,
    time::{Duration, Instant},
};

fn main() {
    std::hint::black_box("nightwire-runner-protocol-v1");
    if env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("runner")) {
        let session = PathBuf::from(env::args_os().nth(2).unwrap());
        assert!(env::var_os("NIGHTWIRE_CONTROL").is_none());
        fs::write(session.join("online"), []).unwrap();
        let start = Instant::now();
        while !session.join("steer").exists() {
            assert!(start.elapsed().as_secs() < 30);
            sleep(Duration::from_millis(30));
        }
        fs::write(session.join("response"), []).unwrap();
        return;
    }
    let dir = PathBuf::from(env::var_os("NIGHTWIRE_CONTROL").unwrap());
    let rt = dir.parent().unwrap();
    assert_eq!(env::args_os().nth(1).unwrap(), "--config");
    assert_eq!(
        env::args_os().nth(2).unwrap(),
        rt.parent().unwrap().join("config.toml")
    );
    assert!(env::var_os("NIGHTWIRE_SECRET_TEST").is_none());
    assert_eq!(env::var("NIGHTWIRE_RELEASE").unwrap(), "native");
    if !rt.join("first").exists() {
        fs::write(rt.join("first"), "").unwrap();
        exit(76);
    }
    if !rt.join("second").exists() {
        fs::write(rt.join("second"), "").unwrap();
        exit(3);
    }
    fs::write(dir.join("ready"), "").unwrap();
    let start = Instant::now();
    while !dir.join("accepted").exists() {
        assert!(start.elapsed().as_secs() < 15);
        sleep(Duration::from_millis(50));
    }
    let notice = fs::read_to_string(dir.join("notice.json")).unwrap();
    let session = PathBuf::from(env::var_os("NIGHTWIRE_RUNNERS").unwrap())
        .join("0123456789abcdef0123456789abcdef");
    if notice.contains("recovery") {
        fs::create_dir(&session).unwrap();
        fs::write(session.join("request.json"), "{}").unwrap();
        fs::write(
            session.join("temp"),
            dir.file_name().unwrap().to_str().unwrap(),
        )
        .unwrap();
        fs::rename(session.join("temp"), session.join("launch")).unwrap();
        while !session.join("online").exists() {
            assert!(start.elapsed().as_secs() < 15);
            sleep(Duration::from_millis(30));
        }
        fs::write(
            dir.join("request.json"),
            r#"{"action":"restart","guild_id":1,"owner_id":2,"channel_id":3}"#,
        )
        .unwrap();
        exit(75);
    }
    if !rt.join("listener-stopped").exists() {
        assert!(notice.contains("restart"));
        assert!(dir.join("listen-supported").is_file());
        assert!(session.join("started").exists());
        assert!(session.join("claimed").exists());
        fs::write(session.join("steer"), []).unwrap();
        while !session.join("exited").exists() {
            assert!(start.elapsed().as_secs() < 15);
            sleep(Duration::from_millis(30));
        }
        assert!(session.join("response").exists());
        fs::write(session.join("consumed"), []).unwrap();
        while session.exists() {
            assert!(start.elapsed().as_secs() < 15);
            sleep(Duration::from_millis(30));
        }
        fs::write(
            dir.join("prepare.tmp"),
            r#"{"action":"local","guild_id":1,"owner_id":2,"channel_id":3}"#,
        )
        .unwrap();
        fs::rename(dir.join("prepare.tmp"), dir.join("prepare.json")).unwrap();
        while !dir.join("stop").exists() {
            assert!(start.elapsed().as_secs() < 15);
            sleep(Duration::from_millis(50));
        }
        fs::write(rt.join("listener-stopped"), "").unwrap();
        return;
    }
    assert!(notice.contains("local") && notice.contains("failed"));
    fs::remove_file(dir.join("notice.json")).unwrap();
    fs::write(rt.join("stop"), "").unwrap();
    while !dir.join("stop").exists() {
        assert!(start.elapsed().as_secs() < 20);
        sleep(Duration::from_millis(50));
    }
    fs::write(rt.join("finished"), "").unwrap();
}
