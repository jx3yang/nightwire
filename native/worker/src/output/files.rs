use super::*;
use regex::Regex;
use rusqlite::params;
use std::{
    os::windows::{ffi::OsStrExt, fs::MetadataExt},
    path::{Component, Path, Prefix},
    sync::LazyLock,
};

const MEDIA: &str = "mp3 wav ogg opus m4a aac flac mp4 mov webm mkv png jpg jpeg gif webp avif";
const DOCS: &str = "pdf docx xlsx pptx csv";
fn among(ext: &str, set: &str) -> bool {
    set.split_whitespace().any(|v| v == ext)
}
pub fn extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}
fn local(path: &Path) -> bool {
    path.is_absolute()
        && matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)))
        && path.components().skip(1).all(|p| match p {
            Component::Normal(name) => {
                let s = name.to_string_lossy();
                !s.ends_with([' ', '.'])
                    && !s.contains([':', '*', '?', '"', '<', '>', '|'])
                    && !s.chars().any(char::is_control)
                    && !matches!(
                        s.split('.')
                            .next()
                            .unwrap_or("")
                            .to_ascii_uppercase()
                            .as_str(),
                        "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$"
                    )
            }
            Component::RootDir => true,
            _ => false,
        })
}
pub fn regular(path: &Path, dir: bool) -> bool {
    local(path)
        && path
            .ancestors()
            .skip(1)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .all(|p| history::regular(p, true))
        && history::regular(path, dir)
}
fn home() -> PathBuf {
    PathBuf::from(env::var_os("USERPROFILE").unwrap_or_default())
}
fn allowed(root: &Path, path: &Path, folder: bool) -> bool {
    allowed_in(root, path, folder, &home())
}
fn library_media(path: &Path, home: &Path) -> bool {
    (among(&extension(path), MEDIA) || among(&extension(path), "html htm"))
        && path.strip_prefix(home).is_ok_and(|relative| {
            let mut parts = relative.iter();
            parts.next().is_some_and(|dir| {
                ["Videos", "Pictures", "Music", "Downloads"]
                    .iter()
                    .any(|name| dir.eq_ignore_ascii_case(name))
            }) && parts.all(|s| !s.to_string_lossy().starts_with('.'))
        })
}
fn allowed_in(root: &Path, path: &Path, folder: bool, home: &Path) -> bool {
    if !local(path) {
        return false;
    }
    if path.starts_with(r"C:\Projects") {
        return true;
    }
    if folder {
        return path.starts_with(home);
    }
    if library_media(path, home) {
        return true;
    }
    let ext = extension(path);
    path.strip_prefix(root)
        .is_ok_and(|p| p.iter().all(|s| !s.to_string_lossy().starts_with('.')))
        && (among(&ext, MEDIA) || among(&ext, DOCS) || among(&ext, "html htm txt md zip"))
}
// Split URL syntax before decoding so %23 remains a literal filename character.
// Escape Markdown delimiters without changing query separators or existing escapes.
fn route(value: &str) -> String {
    let raw = value.trim().trim_end_matches('>');
    let Some(i) = raw.find(['?', '#']) else {
        return String::new();
    };
    const ESCAPE: &percent_encoding::AsciiSet = &percent_encoding::CONTROLS
        .add(b' ')
        .add(b'(')
        .add(b')')
        .add(b'<')
        .add(b'>')
        .add(b'"')
        .add(b'\\')
        .add(b'`');
    percent_encoding::utf8_percent_encode(&raw[i..], ESCAPE).to_string()
}

fn resolve(root: &Path, value: &str) -> Option<PathBuf> {
    let raw = value.trim().trim_matches(['<', '>']);
    let raw = raw
        .strip_prefix("sandbox:")
        .or_else(|| raw.strip_prefix("file:///"))
        .unwrap_or(raw);
    let decoded = percent_encoding::percent_decode_str(raw.split(['?', '#']).next()?)
        .decode_utf8()
        .ok()?;
    let raw = if decoded.starts_with('/') && decoded.as_bytes().get(2) == Some(&b':') {
        &decoded[1..]
    } else {
        &decoded
    };
    let p = if let Some(name) = raw.strip_prefix("~/") {
        home().join(name)
    } else {
        let p = Path::new(raw);
        if p.has_root() && !p.is_absolute() {
            return None;
        }
        root.join(p)
    };
    local(&p).then_some(p)
}
pub fn links(root: &Path, text: &str, paths: &mut Vec<(PathBuf, String)>) -> String {
    links_in(root, text, paths, &home())
}
fn links_in(root: &Path, text: &str, paths: &mut Vec<(PathBuf, String)>, profile: &Path) -> String {
    static LINK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"📄 `([^`\n]+)`|📁 `([^`\n]+)`|`[^`\n]*`|:codex-file-citation\{\s*path="([^"\n]+)"\s+purpose="output"\s*\}|!?\[([^\[\]\n]*)\][ \t]*(?:\r?\n[ \t]*)?\((<[^>\n]+>|(?:[^()\n]|\([^()\n]*\))+)\)"#).unwrap()
    });
    LINK.replace_all(text, |c: &regex::Captures| {
        let target = [1, 2, 3, 5].iter().find_map(|i| c.get(*i));
        if let Some(p) = target.and_then(|m| resolve(root, m.as_str())) {
            let dir = allowed_in(root, &p, true, profile) && regular(&p, true);
            if dir || (allowed_in(root, &p, false, profile) && regular(&p, false)) {
                let anchor = target
                    .filter(|_| among(&extension(&p), "html htm"))
                    .map(|m| route(m.as_str()))
                    .unwrap_or_default();
                let entry = (p.clone(), anchor);
                if !paths.contains(&entry) {
                    paths.push(entry);
                }
                let label = c
                    .get(4)
                    .map(|m| m.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("");
                return format!(
                    "{label} {} `{}`",
                    if dir { "📁" } else { "📄" },
                    p.display()
                )
                .trim()
                .to_owned();
            }
        }
        c[0].to_owned()
    })
    .into_owned()
}

pub fn token() -> Result<String> {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let mut data = [0; 24];
    getrandom::fill(&mut data).map_err(|_| anyhow::anyhow!("random source unavailable"))?;
    Ok(URL_SAFE_NO_PAD.encode(data))
}
fn version(path: &Path, folder: bool) -> Result<(String, u64, u64)> {
    ensure!(regular(path, folder));
    let m = path.metadata()?;
    Ok((
        format!("{}-{}-{}", m.len(), m.creation_time(), m.last_write_time()),
        m.len(),
        m.modified()?
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs(),
    ))
}
async fn upload(app: &App, tid: &str, p: &Path, expected: &str) -> Result<()> {
    let bytes = tokio::fs::read(p).await?;
    ensure!(version(p, false)?.0 == expected);
    super::upload(
        app,
        tid,
        &p.file_name().context("filename")?.to_string_lossy(),
        bytes,
    )
    .await
}
pub(super) fn button(
    app: &App,
    tid: &str,
    root: &Path,
    path: &Path,
    action: &str,
    label: &str,
    ver: &str,
) -> Result<Value> {
    let db = app.store.db()?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS native_buttons(id TEXT PRIMARY KEY,tid TEXT,action TEXT,root TEXT,path TEXT,version TEXT,expires INTEGER);
 DELETE FROM native_buttons WHERE expires<=unixepoch();")?;
    let key = format!("nwfile:{}", token()?);
    db.execute(
        "INSERT INTO native_buttons VALUES (?,?,?,?,?,?,unixepoch()+3600)",
        params![
            key,
            tid,
            action,
            root.to_string_lossy(),
            path.to_string_lossy(),
            ver
        ],
    )?;
    Ok(json!({"type":2,"custom_id":key,"style":1,"label":label}))
}
pub async fn offer(
    app: &App,
    tid: &str,
    root: &Path,
    path: &Path,
    anchor: &str,
    since: Option<u64>,
    generated: bool,
) -> Result<()> {
    let folder = regular(path, true);
    ensure!(generated || allowed(root, path, folder));
    let (v, size, modified) = version(path, folder)?;
    let ext = extension(path);
    let mut controls = vec![];
    let mut title = format!("`{}`", path.strip_prefix(root).unwrap_or(path).display());
    let add = |action: &str, label: &str| button(app, tid, root, path, action, label, &v);
    if folder {
        title = format!("📁 {title}");
        controls.push(add("explore", "Open in Explorer")?);
    } else {
        let html = among(&ext, "html htm");
        // Media from personal libraries outside the workspace needs an owner click.
        let personal = !path.starts_with(root) && library_media(path, &home());
        let auto = generated
            || since.is_some_and(|start| {
                (!personal && among(&ext, MEDIA)) || (among(&ext, DOCS) && modified >= start)
            });
        let fits = size > 0 && size < 25 * 1024 * 1024 - 65536;
        if auto && fits && upload(app, tid, path, &v).await.is_ok() {
            return Ok(());
        }
        if generated {
            anyhow::bail!("Generated image unavailable");
        }
        if html && let Ok(link) = preview::link(app, tid, root, path, anchor).await {
            title = format!("{link} · {title}");
            if link.contains("Open on phone") {
                for port in proxy::pages(path).await.into_iter().take(2) {
                    controls.push(add(
                        &format!("proxy:{port}{anchor}"),
                        &format!("Phone + API :{port}"),
                    )?);
                }
            }
        }
        if html || among(&ext, DOCS) || among(&ext, MEDIA) || among(&ext, "txt md markdown") {
            controls.push(add(&format!("original{anchor}"), "Open original")?);
        }
        controls.push(add("reveal", "Show in Explorer")?);
        if !html {
            title.push_str(" · available for 1 hour");
        }
        if fits {
            controls.push(add("attach", "Attach file")?);
        } else {
            title.push_str(" · File too large or empty");
        }
    }
    app.api.check(&app.store, tid).await?;
    app.api.api(Method::POST,&format!("channels/{tid}/messages"),json!({"content":title,"flags":4100,"allowed_mentions":{"parse":[]},"components":[{"type":1,"components":controls}]})).await?;
    Ok(())
}

fn shell_path(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .map(|c| if c == b'/' as u16 { b'\\' as u16 } else { c })
        .chain([0])
        .collect()
}

fn with_shell_item(
    wide: &[u16],
    select: impl FnOnce(*const windows_sys::Win32::UI::Shell::Common::ITEMIDLIST) -> i32,
) -> Result<()> {
    use windows_sys::Win32::{
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        UI::Shell::{ILCreateFromPathW, ILFree},
    };
    ensure!(wide.last() == Some(&0));
    // SAFETY: The path is NUL-terminated and stays alive through parsing.
    // Balance even a repeated successful COM initialization on this thread.
    let result = unsafe {
        let init = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        ensure!(init >= 0, "Explorer initialization failed ({init:#x})");
        let item = ILCreateFromPathW(wide.as_ptr());
        let result = if item.is_null() {
            None
        } else {
            let status = select(item);
            ILFree(item);
            Some(status)
        };
        CoUninitialize();
        result.context("Cannot locate Explorer item")?
    };
    ensure!(result >= 0, "Explorer selection failed ({result:#x})");
    Ok(())
}

fn browser_target(path: &Path, suffix: &str) -> Result<(Vec<u16>, Vec<u16>)> {
    use windows_sys::Win32::UI::Shell::{
        ASSOCF_IS_PROTOCOL, ASSOCSTR_EXECUTABLE, AssocQueryStringW,
    };
    ensure!(
        among(&extension(path), "html htm")
            && suffix.starts_with(['?', '#'])
            && route(suffix) == suffix
    );
    let file =
        reqwest::Url::from_file_path(path).map_err(|_| anyhow::anyhow!("Invalid HTML path"))?;
    let args = format!("\"{file}{suffix}\"")
        .encode_utf16()
        .chain([0])
        .collect();
    let mut exe = vec![0u16; 32768];
    let mut size = exe.len() as u32;
    // Windows drops query strings when opening a document by path. Give the
    // browser the complete file URI as one quoted argument instead.
    let hr = unsafe {
        AssocQueryStringW(
            ASSOCF_IS_PROTOCOL,
            ASSOCSTR_EXECUTABLE,
            windows_sys::w!("https"),
            std::ptr::null(),
            exe.as_mut_ptr(),
            &mut size,
        )
    };
    ensure!(hr == 0 && size > 1);
    Ok((exe, args))
}

fn launch(path: &Path, action: &str) -> Result<()> {
    let wide = shell_path(path);
    if action == "reveal" {
        // With zero child IDs the Shell opens the parent and selects this exact item.
        return with_shell_item(&wide, |item| unsafe {
            windows_sys::Win32::UI::Shell::SHOpenFolderAndSelectItems(item, 0, std::ptr::null(), 0)
        });
    }
    let ext = extension(path);
    let suffix = action.strip_prefix("original").unwrap_or("");
    let browser = if suffix.is_empty() {
        None
    } else {
        Some(browser_target(path, suffix)?)
    };
    ensure!(
        browser.is_some()
            || action == "explore"
            || (action == "original"
                && (among(&ext, MEDIA)
                    || among(&ext, DOCS)
                    || among(&ext, "txt md markdown html htm")))
    );
    // SAFETY: path is a checked local document or directory, UTF-16 terminated.
    let code = unsafe {
        windows_sys::Win32::UI::Shell::ShellExecuteW(
            std::ptr::null_mut(),
            std::ptr::null(),
            browser
                .as_ref()
                .map_or(wide.as_ptr(), |(exe, _)| exe.as_ptr()),
            browser
                .as_ref()
                .map_or(std::ptr::null(), |(_, args)| args.as_ptr()),
            std::ptr::null(),
            1,
        )
    };
    if code as isize == 31 && among(&ext, "md markdown txt") {
        let mut child = std::process::Command::new(
            PathBuf::from(env::var_os("SystemRoot").context("windows")?)
                .join("System32/notepad.exe"),
        )
        .arg(path)
        .spawn()?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        return Ok(());
    }
    ensure!(code as isize > 32);
    Ok(())
}
pub async fn click(app: &App, tid: &str, key: &str) -> Result<String> {
    app.api.check(&app.store, tid).await?;
    let (action,path,root,expected):(String,String,String,String)=app.store.db()?.query_row("SELECT b.action,b.path,b.root,b.version FROM native_buttons b JOIN threads t ON b.tid=t.id WHERE b.id=? AND b.tid=? AND t.owner=? AND b.root=t.cwd AND b.expires>unixepoch()",params![key,tid,app.store.owner],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    if action == "server" {
        return proxy::open(app, tid, root, &path, None).await;
    }
    let path = PathBuf::from(path);
    let folder = action == "explore";
    ensure!(allowed(Path::new(&root), &path, folder) && version(&path, folder)?.0 == expected);
    if let Some(target) = action.strip_prefix("proxy:") {
        let (port, anchor) = target.split_at(target.find(['?', '#']).unwrap_or(target.len()));
        let port = port.parse::<u16>()?;
        ensure!(proxy::pages(&path).await.contains(&port));
        return proxy::open(
            app,
            tid,
            root,
            &format!("http://localhost:{port}/{anchor}"),
            Some(&path),
        )
        .await;
    }
    if action == "attach" {
        if upload(app, tid, &path, &expected).await.is_err() {
            ensure!(version(&path, false)?.0 == expected);
            return Ok(
                "Upload failed. Check Discord’s file size limit and Attach Files permission."
                    .into(),
            );
        }
        return Ok("Attached.".into());
    }
    tokio::task::spawn_blocking(move || launch(&path, &action)).await??;
    Ok("Opened on your desktop.".into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explorer_resolves_exact_item_from_mixed_slashes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join("Studio, cut (2)");
        fs::create_dir(&folder)?;
        let file = folder.join("試作 & 100%.html");
        fs::write(&file, "demo")?;
        for target in [&file, &folder] {
            let raw = target.to_string_lossy().replace('\\', "/");
            let mut actual = vec![0u16; 32768];
            with_shell_item(&shell_path(Path::new(&raw)), |item| {
                // Read back the same absolute Shell ID without opening a desktop window.
                let ok = unsafe {
                    windows_sys::Win32::UI::Shell::SHGetPathFromIDListEx(
                        item,
                        actual.as_mut_ptr(),
                        actual.len() as u32,
                        0,
                    )
                };
                if ok != 0 { 0 } else { -1 }
            })?;
            let end = actual.iter().position(|&c| c == 0).unwrap();
            assert_eq!(
                PathBuf::from(String::from_utf16(&actual[..end])?).canonicalize()?,
                target.canonicalize()?
            );
        }
        assert_eq!(
            shell_path(Path::new(r"C:\Projects/output/a.txt")),
            shell_path(Path::new(r"C:\Projects\output\a.txt"))
        );
        Ok(())
    }
    #[test]
    fn encoded_download_dashboard_gets_file_controls() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let profile = tmp.path();
        let dir = profile.join("Downloads").join("Example Dashboard");
        fs::create_dir_all(&dir)?;
        let page = dir.join("Dashboard.html");
        fs::write(&page, "dashboard")?;
        let url = page
            .to_string_lossy()
            .replace('\\', "/")
            .replace(' ', "%20");
        let mut paths = vec![];
        let root = profile.join("Projects");
        let rendered = links_in(
            &root,
            &format!("[Open your updated dashboard]({url}) — no key required."),
            &mut paths,
            profile,
        );
        assert_eq!(paths, vec![(page, String::new())]);
        assert!(rendered.contains("Open your updated dashboard 📄"));
        assert!(!rendered.contains("%20"));
        let mut paths = vec![];
        let rendered = links_in(
            &root,
            &format!("**[Open your new Content index](file:///{url}?content#discoveries)**"),
            &mut paths,
            profile,
        );
        assert!(!rendered.contains("]("));
        assert_eq!(
            paths,
            vec![(dir.join("Dashboard.html"), "?content#discoveries".into())]
        );
        assert_eq!(
            route("<demo.html?q=a%20b&v=(1)#tab>"),
            "?q=a%20b&v=%281%29#tab"
        );
        assert!(route("test%23name.html").is_empty());
        Ok(())
    }
    #[test]
    fn personal_media_outside_workspace() {
        let root = Path::new(r"C:\Projects");
        let home = Path::new(r"C:\Users\example");
        for name in [
            "Videos/Build-19-Three-Bouts.mp4",
            "Videos/Build-19-Defense.mp4",
            "Videos/NightSignal/Build-25-Compare.html",
            "Pictures/gallery.htm",
            "Pictures/Preview.png",
            "Music/sample.wav",
            "Downloads/demo.png",
            "Downloads/demo.htm",
        ] {
            let path = resolve(root, &format!("C:/Users/example/{name}")).unwrap();
            assert!(allowed_in(root, &path, false, home));
        }
        for name in [
            "Videos/secrets.txt",
            "Downloads/secrets.txt",
            "Downloads/.private/report.html",
            "Videos/.private/video.mp4",
            "AppData/secret.png",
            "Videos/../secret.png",
            "Videos/.private/report.html",
            "AppData/report.html",
        ] {
            assert!(!allowed_in(root, &home.join(name), false, home));
        }
    }
    #[test]
    fn links_and_citations() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let file = dir.join("test (1).wav");
        fs::write(&file, b"data").unwrap();
        let mut paths = vec![];
        let text = links(
            dir,
            &format!(
                r#"[audio](<{}>) :codex-file-citation{{path="{}" purpose="output"}} `[skip](secret)`"#,
                file.display(),
                file.display()
            ),
            &mut paths,
        );
        assert!(text.contains("📄"));
        assert_eq!(paths, vec![(file, String::new())]);
        for invalid in [
            r"..\secret",
            r"\\localhost\secret",
            r"C:\x:stream",
            r"https://example.com",
        ] {
            assert!(resolve(dir, invalid).is_none());
        }
    }
}
