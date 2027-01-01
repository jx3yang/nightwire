//! Only explicit clicks open files. Remote machines' paths stay on their own hosts.
use super::*;
use nightwire_mesh::documents;
use std::path::PathBuf;
use url::Url;

pub fn set_local(ui: &Ui, local: bool) {
    ui.data_mut(|d| d.insert_temp(Id::new("is this pc"), local));
}

#[derive(Debug, PartialEq)]
enum Action {
    Browser(String),
    File(PathBuf),
    Copy,
}

pub(super) fn picture(ui: &Ui, dest: &str) -> Option<crate::pictures::Source> {
    if dest.starts_with("data:image/") {
        return Some(crate::pictures::Source::Embedded(dest.into()));
    }
    if let Action::File(path) = destination(ui, dest)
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
        && documents::local(&path)
    {
        return Action::File(path);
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

#[derive(Clone, Copy, Debug, PartialEq)]
enum FileAction {
    Open,
    Explorer,
}

fn choose_app(path: &std::path::Path) -> bool {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "exe"
            | "com"
            | "cmd"
            | "bat"
            | "msi"
            | "msp"
            | "msix"
            | "appref-ms"
            | "lnk"
            | "url"
            | "hta"
            | "reg"
            | "scr"
            | "cpl"
            | "pif"
            | "scf"
            | "vbs"
            | "vbe"
            | "js"
            | "jse"
            | "wsf"
            | "wsh"
            | "ps1"
            | "py"
            | "pyw"
            | "jar"
    )
}

fn open(path: &std::path::Path, route: &str) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        UI::Shell::{OAIF_EXEC, OPENASINFO, SHOpenWithDialog, ShellExecuteW},
    };
    let Ok(meta) = path.metadata() else {
        return false;
    };
    let file: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    // A document shell association receives only a path. Pass deep links to
    // the registered browser using exactly the same target as Open original.
    let browser = if meta.is_file() && !route.is_empty() && documents::html(path) {
        let Ok(target) = documents::browser_target(path, route) else {
            return false;
        };
        Some(target)
    } else {
        None
    };
    // SAFETY: the selected absolute drive path stays alive until the call
    // returns. Pass a file argument directly, never a shell command string.
    unsafe {
        if CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) < 0 {
            return false;
        }
        let code = if meta.is_file() && choose_app(path) {
            // Show the picker instead of executing a script from a chat.
            31
        } else {
            ShellExecuteW(
                null_mut(),
                windows_sys::w!("open"),
                browser
                    .as_ref()
                    .map_or(file.as_ptr(), |(app, _)| app.as_ptr()),
                browser.as_ref().map_or(null(), |(_, args)| args.as_ptr()),
                null(),
                1,
            ) as isize
        };
        let ok = if code == 31 && meta.is_file() && browser.is_none() {
            // SE_ERR_NOASSOC also reaches the ordinary Windows app picker.
            let info = OPENASINFO {
                pcszFile: file.as_ptr(),
                pcszClass: null(),
                oaifInFlags: OAIF_EXEC,
            };
            SHOpenWithDialog(null_mut(), &info) >= 0
        } else {
            code > 32
        };
        CoUninitialize();
        ok
    }
}

fn destination(ui: &Ui, dest: &str) -> Action {
    let local = ui
        .data(|d| d.get_temp::<bool>(Id::new("is this pc")))
        .unwrap_or(false);
    let resolved = if local
        && !dest.starts_with(['/', '\\', '#', '?'])
        && !dest.contains(':')
        && !dest.chars().any(char::is_control)
    {
        crate::pictures::local_base(ui.ctx()).and_then(|base| base.join(dest).ok())
    } else {
        None
    };
    action(resolved.as_ref().map_or(dest, Url::as_str), local)
}

fn file_menu(ui: &mut Ui, path: &std::path::Path, selected: &mut Option<FileAction>) {
    for (label, op) in [
        ("Open", FileAction::Open),
        ("Open in Explorer", FileAction::Explorer),
    ] {
        if ui.button(label).clicked() {
            *selected = Some(op);
            ui.close();
        }
    }
    ui.separator();
    if ui.button("Copy path").clicked() {
        ui.ctx().copy_text(path.display().to_string());
        ui.close();
    }
}

pub(super) fn draw(ui: &mut Ui, label: &str, dest: &str) {
    if let Some((path, op, id)) = interact(ui, label, dest) {
        let ctx = ui.ctx().clone();
        let suffix = documents::route(dest);
        std::thread::spawn(move || {
            let ok = match op {
                FileAction::Open => open(&path, &suffix),
                FileAction::Explorer => reveal(&path),
            };
            ctx.data_mut(|d| d.insert_temp(id, !ok));
            ctx.request_repaint();
        });
    }
}

fn interact(ui: &mut Ui, label: &str, dest: &str) -> Option<(PathBuf, FileAction, Id)> {
    let choice = destination(ui, dest);
    let remote = !ui
        .data(|d| d.get_temp::<bool>(Id::new("is this pc")))
        .unwrap_or(false)
        && (matches!(action(dest, true), Action::File(_))
            || dest.starts_with("http://localhost:")
            || dest.starts_with("http://127.0.0.1:")
            || (!dest.contains(':') && !dest.starts_with(['#', '/', '\\'])));
    let tooltip = if remote {
        format!("Open on remote host\n{dest}")
    } else {
        match &choice {
            Action::Browser(url) => url.clone(),
            Action::File(path) => format!("Open   ·   Right-click for options\n{}", path.display()),
            Action::Copy => format!("Copy link\n{dest}"),
        }
    };
    let id = ui.next_auto_id().with(("open failed", dest));
    let text = if label.is_empty() { dest } else { label };
    let r = if matches!(choice, Action::File(_)) {
        ui.add(
            Label::new(RichText::new(text).size(14.).color(BLUE).underline())
                .selectable(false)
                .sense(Sense::click())
                .wrap(),
        )
        .on_hover_cursor(CursorIcon::PointingHand)
    } else {
        ui.link(text)
    }
    .on_hover_text(tooltip);
    if ui.data(|d| d.get_temp::<bool>(id)).unwrap_or_default() {
        ui.small("Couldn’t open file");
    }
    let mut selected = None;
    if r.clicked() && remote {
        ui.data_mut(|d| d.insert_temp(Id::new("remote-link"), dest.to_owned()));
        ui.ctx().request_repaint();
    } else if r.clicked() {
        match &choice {
            Action::Browser(url) => ui.ctx().open_url(OpenUrl::new_tab(url.clone())),
            Action::File(_) => selected = Some(FileAction::Open),
            Action::Copy => ui.ctx().copy_text(dest.into()),
        };
    }
    r.context_menu(|ui| {
        if let Action::File(path) = &choice {
            file_menu(ui, path, &mut selected);
        }
        if ui.button("Copy link").clicked() {
            ui.ctx().copy_text(dest.into());
            ui.close();
        }
    });
    if let (Action::File(path), Some(op)) = (choice, selected) {
        return Some((path, op, id));
    }
    None
}

#[test]
fn primary_click_opens_and_the_context_menu_can_select_either_action() {
    use egui::{Context, Event, PointerButton, RawInput};
    let ctx = Context::default();
    let frame = |events| {
        let mut chosen = None;
        let output = ctx.run(
            RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    set_local(ui, true);
                    chosen = interact(ui, "Saved report", "C:/Example/Chart%201.html#section");
                });
            },
        );
        let mut positions = std::collections::HashMap::new();
        for item in output.shapes {
            if let egui::Shape::Text(text) = item.shape {
                positions.insert(
                    text.galley.text().to_string(),
                    text.visual_bounding_rect().center(),
                );
            }
        }
        (positions, chosen.map(|(p, action, _)| (p, action)))
    };
    let (positions, _) = frame(vec![]);
    let file = positions["Saved report"];
    let click = |pos: Pos2, button: PointerButton| {
        let event = |pressed| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]
        };
        let (_, action) = frame(event(true));
        assert!(action.is_none());
        frame(event(false)).1
    };
    let expected = PathBuf::from(r"C:\Example\Chart 1.html");
    assert_eq!(
        click(file, PointerButton::Primary),
        Some((expected.clone(), FileAction::Open))
    );
    for (name, action) in [
        ("Open in Explorer", FileAction::Explorer),
        ("Open", FileAction::Open),
    ] {
        assert!(click(file, PointerButton::Secondary).is_none());
        frame(vec![]);
        let (items, _) = frame(vec![]);
        assert!(items.contains_key("Open") && items.contains_key("Open in Explorer"));
        assert_eq!(
            click(items[name], PointerButton::Primary),
            Some((expected.clone(), action))
        );
        frame(vec![]);
    }
}

#[test]
fn document_links_open_normally_and_executables_use_the_application_picker() {
    for p in [
        "report.pdf",
        "test.docx",
        "plot.png",
        "index.html",
        "readme.md",
        "just a folder",
    ] {
        assert!(!choose_app(std::path::Path::new(p)));
    }
    for p in [
        "tool.exe",
        "run.Cmd",
        "installer.LNK",
        "setup.ps1",
        "code.py",
    ] {
        assert!(choose_app(std::path::Path::new(p)));
    }
    for p in [
        "C:/foo/file.txt:ads",
        "C:/foo/tool.exe.%20",
        "C:/foo/NUL.txt",
        "C:/foo%22report.pdf",
        "C:/foo/%00document.txt",
    ] {
        assert_eq!(action(p, true), Action::Copy);
    }
}

#[test]
fn link_actions_distinguish_personal_files_from_remote_content() {
    let target = Action::File(PathBuf::from(r"C:\Users\Example\Build 1.html"));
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
