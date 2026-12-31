//! Refresh CLI discovery for long-lived Windows supervisors without changing
//! process-wide environment variables or passing other registry values to children.
use std::{env, ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};
use windows_sys::Win32::System::Registry::*;

fn registered(hive: HKEY, key: *const u16) -> Option<OsString> {
    let mut buffer = vec![0u16; 32768];
    let mut bytes = (buffer.len() * 2) as u32;
    // SAFETY: callers supply predefined hives and static NUL-terminated keys.
    // RegGetValue expands REG_EXPAND_SZ and includes the trailing NUL in bytes.
    let status = unsafe {
        RegGetValueW(
            hive,
            key,
            windows_sys::w!("Path"),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 || bytes < 2 {
        return None;
    }
    Some(OsString::from_wide(&buffer[..bytes as usize / 2 - 1]))
}

fn merge(sources: [Option<OsString>; 3], home: Option<OsString>) -> Vec<PathBuf> {
    let mut result = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let fallback = home
        .map(|dir| PathBuf::from(dir).join(".local").join("bin"))
        .filter(|dir| dir.join("claude.exe").is_file());
    for dir in sources
        .iter()
        .flatten()
        .flat_map(env::split_paths)
        .chain(fallback)
    {
        if dir.is_absolute() && seen.insert(dir.as_os_str().to_ascii_lowercase()) {
            result.push(dir);
        }
    }
    result
}

pub fn paths() -> Vec<PathBuf> {
    merge(
        [
            env::var_os("PATH"),
            registered(
                HKEY_LOCAL_MACHINE,
                windows_sys::w!(r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment"),
            ),
            registered(HKEY_CURRENT_USER, windows_sys::w!("Environment")),
        ],
        env::var_os("USERPROFILE"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inherited_first_then_new_absolute_machine_and_user_entries() {
        let dirs = merge(
            [
                Some(r"C:\Tools;;.".into()),
                Some(r"c:\tools;C:\SDK;relative".into()),
                Some(r#"C:\SDK;"C:\New CLI""#.into()),
            ],
            None,
        );
        assert_eq!(
            dirs,
            vec![
                PathBuf::from(r"C:\Tools"),
                PathBuf::from(r"C:\SDK"),
                PathBuf::from(r"C:\New CLI")
            ]
        );
    }
    #[test]
    fn stale_supervisor_detects_new_native_install() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(r".local\bin");
        std::fs::create_dir_all(&dir).unwrap();
        let home = Some(tmp.path().as_os_str().to_owned());
        let inherited = Some(r"C:\Old".into());
        let discover = |user| merge([inherited.clone(), None, user], home.clone());
        assert_eq!(discover(None).len(), 1);
        assert_eq!(discover(Some(dir.clone().into_os_string()))[1], dir);
        std::fs::write(dir.join("claude.exe"), b"fixture").unwrap();
        assert_eq!(discover(None)[1], dir);
        assert_eq!(discover(Some(dir.into_os_string())).len(), 2);
    }
}
