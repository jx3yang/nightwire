//! Private Android releases. The build publishes a content-addressed APK first
//! and atomically replaces current.json last. Downloads only read that build.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use nightwire_transcript::history;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
};

pub(super) mod build;

const CHUNK: usize = 512 * 1024;
const MAX_APK: u64 = 256 * 1024 * 1024;

#[derive(Deserialize)]
struct Release {
    version_code: i32,
    version_name: String,
    sha256: String,
    size: u64,
    #[serde(default)]
    notes: String,
    job: Option<String>,
}

fn open(path: &Path) -> Result<File> {
    let file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0);
    Ok(file)
}

fn published(dir: &Path) -> Result<(Release, File)> {
    ensure!(dir.is_absolute() && dir.ancestors().all(|p| history::regular(p, true)));
    let mut raw = Vec::new();
    open(&dir.join("current.json"))?
        .take(16_385)
        .read_to_end(&mut raw)?;
    ensure!(raw.len() <= 16_384);
    let r: Release = serde_json::from_slice(raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw))?;
    ensure!(
        r.version_code > 0
            && !r.version_name.trim().is_empty()
            && !r.version_name.chars().any(char::is_control)
            && r.version_name.len() <= 128
            && r.notes.len() <= 4096
            && (1..=MAX_APK).contains(&r.size)
            && r.sha256.len() == 64
            && r.sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    let apk = open(&dir.join(format!("{}.apk", r.sha256)))?;
    ensure!(apk.metadata()?.len() == r.size);
    Ok((r, apk))
}

fn verify(r: &Release, apk: &mut File) -> Result<()> {
    let mut hash = Sha256::new();
    std::io::copy(&mut Read::by_ref(apk).take(r.size), &mut hash)?;
    ensure!(format!("{:x}", hash.finalize()) == r.sha256);
    Ok(())
}

fn serve(dir: &Path, v: &Value) -> Result<Value> {
    let (r, mut apk) = published(dir)?;
    if v["op"] == "android_update" {
        // Only return public fields. A future build may record other local details.
        return Ok(json!({"status":"available","version_code":r.version_code,
            "version_name":r.version_name,"sha256":r.sha256,"size":r.size,"notes":r.notes}));
    }
    ensure!(v["op"] == "android_apk" && v["sha256"] == r.sha256);
    let offset = v["offset"].as_u64().context("Offset required")?;
    ensure!(offset < r.size);
    if offset == 0 {
        // Verify once per download, never on idle checks or every chunk.
        // The phone independently verifies the entire file before installing.
        verify(&r, &mut apk)?;
    }
    apk.seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![0; CHUNK.min((r.size - offset) as usize)];
    apk.read_exact(&mut bytes)?;
    Ok(
        json!({"status":"available","offset":offset,"sha256":r.sha256,"data":STANDARD.encode(bytes)}),
    )
}

pub(super) async fn handle(v: Value) -> Result<Value> {
    let dir = nightwire_mesh::config::root()?.join("android");
    Ok(tokio::task::spawn_blocking(move || {
        serve(&dir, &v).unwrap_or_else(|_| json!({"status":"unavailable"}))
    })
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn publish(dir: &Path, bytes: &[u8]) -> Result<Value> {
        let hash = format!("{:x}", Sha256::digest(bytes));
        std::fs::write(dir.join(format!("{hash}.apk")), bytes)?;
        let manifest = json!({"version_name":"Preview 3","version_code":3,
            "notes":"New reply controls","size":bytes.len(),"sha256":hash,"private":"never return"});
        std::fs::write(dir.join("current.json"), format!("\u{feff}{manifest}"))?;
        Ok(manifest)
    }

    #[test]
    fn bounded_download_stays_on_one_release() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let dir = dir.path();
        let data = vec![71; CHUNK + 13];
        let r = publish(dir, &data)?;
        let available = serve(dir, &json!({"op":"android_update"}))?;
        assert_eq!(available["version_code"], 3);
        assert_eq!(available["status"], "available");
        assert!(available.get("private").is_none());
        let read = |offset: usize| {
            serve(
                dir,
                &json!({
                    "op":"android_apk","offset":offset,"sha256":r["sha256"]
                }),
            )
        };
        let first = read(0)?;
        let last = read(CHUNK)?;
        assert_eq!(last["offset"], CHUNK);
        assert_eq!(last["sha256"], r["sha256"]);
        assert_eq!(
            STANDARD.decode(first["data"].as_str().unwrap())?,
            data[..CHUNK]
        );
        assert_eq!(
            STANDARD.decode(last["data"].as_str().unwrap())?,
            data[CHUNK..]
        );
        assert!(read(data.len()).is_err());
        publish(dir, b"another APK")?;
        assert!(read(CHUNK).is_err());
        Ok(())
    }

    #[test]
    fn invalid_metadata_and_corrupt_or_unpublished_files_are_unavailable() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let dir = dir.path();
        let probe = json!({"op":"android_update"});
        assert!(serve(dir, &probe).is_err());
        let r = publish(dir, b"test")?;
        let mut req = json!({"op":"android_apk","sha256":r["sha256"],"offset":0});
        for invalid in [
            json!(-1),
            json!(4),
            json!(u64::MAX),
            json!("0"),
            Value::Null,
        ] {
            req["offset"] = invalid;
            assert!(serve(dir, &req).is_err());
        }
        req["offset"] = json!(0);
        req["sha256"] = json!("../current.json");
        assert!(serve(dir, &req).is_err());
        req["sha256"] = r["sha256"].clone();
        let apk = dir.join(format!("{}.apk", r["sha256"].as_str().unwrap()));
        std::fs::write(&apk, b"fake")?;
        assert!(serve(dir, &req).is_err());
        std::fs::write(&apk, b"shorter or longer")?;
        assert!(serve(dir, &probe).is_err());
        std::fs::write(&apk, b"test")?;
        for (key, bad) in [
            ("sha256", json!("..\\outside")),
            ("sha256", json!("A".repeat(64))),
            ("size", json!(0)),
            ("size", json!(MAX_APK + 1)),
            ("version_code", json!(-1)),
            ("version_name", json!(" ")),
            ("notes", json!("a".repeat(4097))),
        ] {
            let mut invalid = r.clone();
            invalid[key] = bad;
            std::fs::write(dir.join("current.json"), invalid.to_string())?;
            assert!(serve(dir, &probe).is_err(), "accepted {key}");
        }
        Ok(())
    }
}
