//! Keep endpoint and capability together in the current user's DPAPI vault.
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
};

pub const LOCAL: &str = "http://127.0.0.1:8420";
pub struct Machine {
    pub name: String,
    pub url: String,
    pub secret: String,
}
pub fn root() -> Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA unavailable")?)
            .join("Nightwire")
            .join("mesh"),
    )
}
fn protect(mut data: Vec<u8>, seal: bool) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len().try_into()?,
        pbData: data.as_mut_ptr(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // DPAPI reads the live input slice and returns a LocalAlloc buffer.
    unsafe {
        let ok = if seal {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        ensure!(ok != 0, "Windows could not access this pairing");
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(bytes)
    }
}
/// Windows user-bound protection for private local desktop preferences.
pub fn seal(data: Vec<u8>) -> Result<Vec<u8>> {
    protect(data, true)
}
pub fn unseal(data: Vec<u8>) -> Result<Vec<u8>> {
    protect(data, false)
}
fn save(path: &Path, value: &str) -> Result<()> {
    let bytes = protect(value.as_bytes().to_vec(), true)?;
    fs::File::create_new(path)?.write_all(&bytes)?;
    Ok(())
}
fn load(path: &Path) -> Result<String> {
    ensure!(path.metadata()?.len() < 16384);
    Ok(String::from_utf8(protect(fs::read(path)?, false)?)?)
}
pub fn random() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|_| anyhow::anyhow!("Windows random source unavailable"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
pub fn initialize() -> Result<()> {
    let dir = root()?;
    fs::create_dir_all(&dir)?;
    save(&dir.join("host.key"), &random()?)
}
pub fn host() -> Result<String> {
    load(&root()?.join("host.key")).context("Run nightwire mesh init on this machine first")
}
fn peer(name: &str) -> Result<PathBuf> {
    ensure!(
        (1..=48).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "Use letters, numbers, dash or underscore"
    );
    Ok(root()?.join(format!("peer-{name}.key")))
}
pub fn pair(name: &str, url: &str, key: &str) -> Result<()> {
    let path = peer(name)?;
    super::validate_url(url)?;
    super::validate_secret(key)?;
    fs::create_dir_all(root()?)?;
    save(&path, &format!("{url}\n{key}"))
}
pub fn forget(name: &str) -> Result<()> {
    fs::remove_file(peer(name)?)?;
    Ok(())
}
pub fn machines() -> Result<Vec<Machine>> {
    let dir = root()?;
    let mut out = Vec::new();
    if !dir.exists() {
        return Ok(out);
    }
    if dir.join("host.key").exists() {
        out.push(Machine {
            name: "This PC".into(),
            url: LOCAL.into(),
            secret: host()?,
        });
    }
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let Some(name) = path
            .file_name()
            .and_then(|v| v.to_str())
            .and_then(|v| v.strip_prefix("peer-"))
            .and_then(|v| v.strip_suffix(".key"))
        else {
            continue;
        };
        let raw = load(&path)?;
        let (url, key) = raw.split_once('\n').context("Invalid pairing")?;
        super::validate_url(url)?;
        out.push(Machine {
            name: name.into(),
            url: url.into(),
            secret: key.into(),
        });
    }
    Ok(out)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn user_bound_pairing() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("test");
        let key = random()?;
        save(&path, &key)?;
        assert!(
            !fs::read(&path)?
                .windows(key.len())
                .any(|w| w == key.as_bytes())
        );
        assert_eq!(load(&path)?, key);
        assert!(save(&path, &key).is_err());
        assert!(peer("../path").is_err());
        Ok(())
    }
}
