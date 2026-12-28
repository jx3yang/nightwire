use std::{
    env, fs,
    path::PathBuf,
    process::exit,
    thread::sleep,
    time::{Duration, Instant},
};

fn main() {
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
    if notice.contains("recovery") {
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
        fs::write(dir.join("prepare.tmp"),r#"{"action":"local","guild_id":1,"owner_id":2,"channel_id":3}"#).unwrap();
        fs::rename(dir.join("prepare.tmp"),dir.join("prepare.json")).unwrap();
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
