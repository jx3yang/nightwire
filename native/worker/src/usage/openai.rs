//! Chrome / Edge launches a one-shot native messaging host. Only a whole
//! number of USD cents may cross the boundary. Time comes from this PC.
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub(crate) const ORIGIN: &str = "chrome-extension://jbjmpmglpmkoigaipijeghngnhnehigd/";
const MAX_CENTS: u64 = 100_000_000;
const MAX_AGE: i64 = 24 * 3600;

fn path() -> Result<PathBuf> {
    Ok(nightwire_mesh::config::root()?.join("openai-credits.json"))
}

fn capture(mut input: impl Read, mut output: impl Write, file: &Path, at: i64) -> Result<()> {
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    let length = u32::from_le_bytes(header) as usize;
    ensure!((1..=64).contains(&length));
    let mut frame = [0; 64];
    input.read_exact(&mut frame[..length])?;
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Balance {
        cents: u64,
    }
    let Balance { cents } = serde_json::from_slice(&frame[..length])?;
    ensure!(cents <= MAX_CENTS);
    let parent = file.parent().expect("known snapshot parent");
    fs::create_dir_all(parent)?;
    crate::runner::atomic(file, &serde_json::to_vec(&json!({"at":at,"cents":cents}))?)?;
    let ack = br#"{"ok":true}"#;
    output.write_all(&(ack.len() as u32).to_le_bytes())?;
    output.write_all(ack)?;
    output.flush()?;
    Ok(())
}

pub(crate) fn native_host() -> Result<()> {
    capture(
        std::io::stdin().lock(),
        std::io::stdout().lock(),
        &path()?,
        crate::epoch(),
    )
}

fn read(file: &Path, now: i64) -> Option<Value> {
    let mut raw = vec![];
    fs::File::open(file)
        .ok()?
        .take(129)
        .read_to_end(&mut raw)
        .ok()?;
    if raw.len() > 128 {
        return None;
    }
    let v: Value = serde_json::from_slice(&raw).ok()?;
    let cents = v["cents"].as_u64().filter(|n| *n <= MAX_CENTS)?;
    let at = v["at"]
        .as_i64()
        .filter(|&t| t > 0 && t <= now && now - t <= MAX_AGE)?;
    Some(json!({"cents":cents,"at":at}))
}

pub(crate) fn current(now: i64) -> Option<Value> {
    if cfg!(test) {
        return None;
    }
    read(&path().ok()?, now)
}

#[test]
fn native_balance_snapshot_is_numeric_fresh_and_atomic() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("balance");
    let save = |s: &str| {
        let mut frame = (s.len() as u32).to_le_bytes().to_vec();
        frame.extend(s.as_bytes());
        let mut ack = vec![];
        capture(frame.as_slice(), &mut ack, &file, 500)?;
        Ok::<_, anyhow::Error>(ack)
    };
    assert!(read(&file, 500).is_none());
    let ack = save(r#"{"cents":12345}"#)?;
    assert_eq!(&ack[4..], br#"{"ok":true}"#);
    for bad in [
        r#"{"cents":-1}"#,
        r#"{"cents":1.1}"#,
        r#"{"cents":100000001}"#,
        r#"{"cents":1,"other":"x"}"#,
    ] {
        assert!(save(bad).is_err());
    }
    assert_eq!(read(&file, 501), Some(json!({"cents":12345,"at":500})));
    assert!(read(&file, 499).is_none());
    assert!(read(&file, 501 + MAX_AGE).is_none());
    save(r#"{"cents":0}"#)?;
    assert_eq!(read(&file, 500).unwrap()["cents"], 0);
    Ok(())
}
