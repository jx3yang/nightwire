//! Watch the directory because the exporter replaces its snapshot atomically.
use super::Snapshot;
use std::{
    fs::File,
    io::Read,
    os::windows::ffi::OsStrExt,
    path::Path,
    sync::Mutex,
    time::{Duration, UNIX_EPOCH},
};
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Storage::FileSystem::{
        FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
        FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
    },
    System::Threading::WaitForSingleObject,
};

static CACHE: Mutex<Option<Snapshot>> = Mutex::new(None);
const NAME: &str = "claude-limits.json";
fn read(dir: &Path) -> Option<Snapshot> {
    let path = dir.join(NAME);
    if !crate::history::regular(&path, false) {
        return None;
    }
    let file = File::open(path).ok()?;
    let at = file
        .metadata()
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs();
    let mut bytes = vec![];
    file.take(2049).read_to_end(&mut bytes).ok()?;
    Snapshot::parse(&bytes, at)
}

struct Changes(HANDLE);
impl Changes {
    fn open(dir: &Path) -> Option<Self> {
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: terminated path lives through the call. Drop owns the returned notification.
        let h = unsafe {
            FindFirstChangeNotificationW(
                wide.as_ptr(),
                0,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_SIZE,
            )
        };
        (h != INVALID_HANDLE_VALUE && !h.is_null()).then(|| Self(h))
    }
    fn wait(&self, ms: u32) -> Option<bool> {
        // SAFETY: borrowed live handle, rearmed before reading so another rename is observed.
        unsafe {
            match WaitForSingleObject(self.0, ms) {
                WAIT_OBJECT_0 => (FindNextChangeNotification(self.0) != 0).then_some(true),
                WAIT_TIMEOUT => Some(false),
                _ => None,
            }
        }
    }
}
impl Drop for Changes {
    fn drop(&mut self) {
        unsafe {
            FindCloseChangeNotification(self.0);
        }
    }
}

fn directory() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("RealityMarble"))
}
pub(super) fn start() {
    let Some(dir) = directory() else { return };
    // One thread in the Discord process only. It exits with the application.
    if std::thread::Builder::new()
        .name("claude-limits".into())
        .spawn(move || {
            let mut watch = None;
            loop {
                if watch.is_none() {
                    watch = Changes::open(&dir);
                }
                *CACHE.lock().unwrap() = read(&dir);
                match &watch {
                    Some(handle) if handle.wait(30000).is_some() => continue,
                    _ => {
                        watch = None;
                        std::thread::sleep(Duration::from_secs(30));
                    }
                }
            }
        })
        .is_err()
    {
        crate::log_event("Claude usage watcher unavailable");
    }
}
#[cfg(not(test))]
pub(super) fn latest() -> Option<Snapshot> {
    read(&directory()?)
}
#[cfg(test)]
pub(super) fn latest() -> Option<Snapshot> {
    // Synthetic runs must never pick up a real account's quota or transcript.
    None
}
#[cfg(not(test))]
pub(super) fn current() -> Option<Snapshot> {
    let cached = *CACHE.lock().unwrap();
    cached.or_else(latest)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn observes_atomic_snapshot_and_partial_windows() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        assert!(read(dir).is_none());
        let watch = Changes::open(dir).unwrap();
        let file = dir.join(NAME);
        let now = crate::epoch();
        let data = serde_json::json!({"rate_limits":{"five_hour":{"used_percentage":71,"resets_at":now+1800}}});
        std::fs::write(dir.join("tmp"), data.to_string())?;
        std::fs::rename(dir.join("tmp"), &file)?;
        assert_eq!(watch.wait(1500), Some(true));
        let s = read(dir).unwrap();
        assert!(s.render(s.at).unwrap().contains("29% left"));
        assert_eq!(s.windows[1], None);
        std::fs::write(file, b"{")?;
        assert!(read(dir).is_none());
        Ok(())
    }
}
