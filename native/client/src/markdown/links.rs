//! Transcript Markdown never contacts a remote URL or starts local files.
//! Follow web links on click. Reveal files only on the owning PC.
use super::*;
use std::path::PathBuf;
use url::Url;

pub fn set_local(ui: &Ui, local: bool) {
    ui.data_mut(|d| d.insert_temp(Id::new("is this pc"), local));
}

#[derive(Debug, PartialEq)]
enum Action {
    Browser(String),
    Reveal(PathBuf),
    Copy,
}

pub(super) fn picture(ui: &Ui, dest: &str) -> Option<crate::pictures::Source> {
    if dest.starts_with("data:image/") {
        return Some(crate::pictures::Source::Embedded(dest.into()));
    }
    let local = ui
        .data(|d| d.get_temp::<bool>(Id::new("is this pc")))
        .unwrap_or(false);
    let resolved = if local && !dest.starts_with(['/', '\\']) && !dest.contains(':') {
        crate::pictures::local_base(ui.ctx()).and_then(|base| base.join(dest).ok())
    } else {
        None
    };
    if let Action::Reveal(path) = action(resolved.as_ref().map_or(dest, Url::as_str), local)
        && let Some(ext) = path.extension().and_then(|s| s.to_str())
        && matches!(
            ext.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"
        )
    {
        Some(crate::pictures::Source::File(path))
    } else {
        None
    }
}

fn action(dest: &str, local: bool) -> Action {
    if dest.chars().any(char::is_control) {
        return Action::Copy;
    }
    let file;
    let raw = if matches!(
        dest.as_bytes(),
        [b'a'..=b'z' | b'A'..=b'Z', b':', b'/' | b'\\', ..]
    ) {
        file = format!("file:///{}", dest.replace('\\', "/"));
        &file
    } else {
        dest
    };
    let Ok(url) = Url::parse(raw) else {
        return Action::Copy;
    };
    if !url.username().is_empty() || url.password().is_some() {
        return Action::Copy;
    }
    if matches!(url.scheme(), "https" | "http") && url.has_host() {
        return Action::Browser(url.to_string());
    }
    if local
        && url.scheme() == "file"
        && !url.has_host()
        && let Ok(path) = url.to_file_path()
        && let Some(std::path::Component::Prefix(p)) = path.components().next()
        && matches!(p.kind(), std::path::Prefix::Disk(_))
        && path.is_absolute()
        && !path
            .as_os_str()
            .to_string_lossy()
            .chars()
            .any(char::is_control)
    {
        return Action::Reveal(path);
    }
    Action::Copy
}

fn reveal(path: &std::path::Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems},
    };
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: only a NUL-terminated absolute drive path reaches Explorer.
    // Zero child IDs selects the exact item without executing the file.
    unsafe {
        if CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) < 0 {
            return false;
        }
        let item = ILCreateFromPathW(wide.as_ptr());
        let ok = !item.is_null() && SHOpenFolderAndSelectItems(item, 0, std::ptr::null(), 0) >= 0;
        if !item.is_null() {
            ILFree(item);
        }
        CoUninitialize();
        ok
    }
}

pub(super) fn draw(ui: &mut Ui, label: &str, dest: &str) {
    let local = ui
        .data(|d| d.get_temp::<bool>(Id::new("is this pc")))
        .unwrap_or(false);
    let choice = action(dest, local);
    let tooltip = match &choice {
        Action::Browser(url) => url.clone(),
        Action::Reveal(path) => format!("Show in Explorer\n{}", path.display()),
        Action::Copy => format!("Copy link\n{dest}"),
    };
    let id = ui.next_auto_id().with("unavailable");
    let lost = ui.data_mut(|d| d.get_temp::<bool>(id)).unwrap_or_default();
    let r = ui
        .link(if label.is_empty() { dest } else { label })
        .on_hover_text(tooltip);
    if lost {
        ui.small("File unavailable");
    }
    if r.clicked() {
        match choice {
            Action::Browser(url) => ui.ctx().open_url(OpenUrl::new_tab(url)),
            Action::Reveal(path) => {
                let ctx = ui.ctx().clone();
                std::thread::spawn(move || {
                    if !reveal(&path) {
                        ctx.data_mut(|d| d.insert_temp(id, true));
                        ctx.request_repaint();
                    }
                });
            }
            Action::Copy => ui.ctx().copy_text(dest.into()),
        };
    }
    r.context_menu(|ui| {
        if ui.button("Copy link").clicked() {
            ui.ctx().copy_text(dest.into());
            ui.close();
        }
    });
}

#[test]
fn link_actions_distinguish_personal_files_from_remote_content() {
    let target = Action::Reveal(PathBuf::from(r"C:\Users\Example\Build 1.html"));
    for href in [
        "file:///C:/Users/Example/Build%201.html?view#section",
        "C:/Users/Example/Build%201.html",
        r"C:\Users\Example\Build 1.html",
    ] {
        assert_eq!(action(href, true), target);
        assert_eq!(action(href, false), Action::Copy);
    }
    assert!(matches!(
        action("https://example.com/demo", false),
        Action::Browser(_)
    ));
    for href in [
        "file://remote/share/sample.txt",
        "javascript:run()",
        "C:/abc%00.exe",
        "https://bad:secret@example.com",
        "shell:Startup",
        r"\\remote\share",
    ] {
        assert_eq!(action(href, true), Action::Copy);
    }
}
