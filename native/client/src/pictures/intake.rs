//! The window checks clipboard formats only on a user's paste gesture.
//! Decode, PNG conversion and disk IO happen away from the UI thread.
use super::Upload;
use crate::{Draft, State, Target};
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use egui::Context;
use nightwire_mesh::pictures::{MAX_BYTES, key};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::PathBuf,
    sync::{LazyLock, mpsc},
};
use windows_sys::Win32::System::DataExchange::{
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, RegisterClipboardFormatW,
};
use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};

pub(crate) enum Input {
    Clipboard(u32),
    Files(Vec<PathBuf>),
    #[cfg(test)]
    Rgba(u32, u32, Vec<u8>),
}

impl Upload {
    pub fn bytes(name: String, bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= MAX_BYTES);
        Ok(Self {
            name,
            key: key(bytes)?,
            data: STANDARD.encode(bytes).into(),
        })
    }
    pub(crate) fn rgba(w: u32, h: u32, rgba: &[u8]) -> Result<Self> {
        use image::{
            ExtendedColorType::Rgba8,
            ImageEncoder,
            codecs::png::{CompressionType, FilterType, PngEncoder},
        };
        ensure!(
            w > 0
                && h > 0
                && (w as usize)
                    .checked_mul(h as usize)
                    .and_then(|p| p.checked_mul(4))
                    == Some(rgba.len())
        );
        let mut png = Vec::new();
        PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::Adaptive)
            .write_image(rgba, w, h, Rgba8)?;
        Self::bytes("Screenshot.png".into(), &png)
    }
    fn file(path: PathBuf) -> Result<Self> {
        let m = path.metadata()?;
        ensure!(m.is_file() && m.len() <= MAX_BYTES as u64);
        let bytes = fs::read(&path)?;
        if bytes.starts_with(b"BM") {
            let image = super::decode(&bytes)?.into_rgba8();
            return Self::rgba(image.width(), image.height(), image.as_raw());
        }
        let name = path
            .file_name()
            .and_then(|v| v.to_str())
            .unwrap_or("Image")
            .to_owned();
        Self::bytes(name, &bytes)
    }
}

fn files(paths: Vec<PathBuf>) -> Result<Vec<Upload>> {
    let mut group = vec![];
    ensure!(!paths.is_empty());
    let mut total = 0;
    for path in paths {
        let img = Upload::file(path)?;
        total += img.data.len();
        ensure!(total <= MAX_BYTES / 3 * 4, "images too large");
        group.push(img);
    }
    Ok(group)
}

fn read(input: Input) -> Result<Vec<Upload>> {
    match input {
        Input::Clipboard(seq) => {
            let mut clipboard = arboard::Clipboard::new()?;
            // If a new copy happened while this gesture was queued, do not
            // put the second clipboard in the first session.
            let read = clipboard.get();
            ensure!(seq == 0 || seq == unsafe { GetClipboardSequenceNumber() });
            if unsafe { IsClipboardFormatAvailable(15) } != 0 {
                return files(read.file_list()?);
            }
            let pixels = read.image()?;
            Ok(vec![Upload::rgba(
                pixels.width.try_into()?,
                pixels.height.try_into()?,
                &pixels.bytes,
            )?])
        }
        Input::Files(paths) => files(paths),
        #[cfg(test)]
        Input::Rgba(w, h, pixels) => Ok(vec![Upload::rgba(w, h, &pixels)?]),
    }
}

type Import = Result<Vec<Upload>, &'static str>;
type Task = (Input, Context, mpsc::Sender<Import>);
static CONVERT: LazyLock<mpsc::Sender<Task>> = LazyLock::new(|| {
    let (tx, rx) = mpsc::channel::<Task>();
    let _ = std::thread::Builder::new()
        .name("nightwire-paste".into())
        .spawn(move || {
            for (input, ctx, done) in rx {
                let result = match std::panic::catch_unwind(|| read(input)) {
                    Ok(Ok(files)) if !files.is_empty() => Ok(files),
                    Ok(Err(e)) if e.to_string() == "images too large" => {
                        Err("Images too large for one send. Split them into smaller groups.")
                    }
                    _ => {
                        Err("Can’t add this image. Try a screenshot, PNG, JPEG, GIF, WebP or BMP.")
                    }
                };
                let _ = done.send(result);
                ctx.request_repaint();
            }
        });
    tx
});

#[derive(Default)]
pub(crate) struct Intake(VecDeque<(Target, mpsc::Receiver<Import>)>);

impl Intake {
    pub fn retarget(&mut self, old: &Target, new: &Target) {
        for (target, _) in &mut self.0 {
            if target == old {
                *target = new.clone()
            }
        }
    }
    pub fn collect(&mut self, drafts: &mut HashMap<Target, Draft>) {
        while let Some((_, rx)) = self.0.front() {
            let files = match rx.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(_) => Err("Can’t read the image. Try pasting it again."),
            };
            let (target, _) = self.0.pop_front().unwrap();
            let draft = drafts.entry(target).or_default();
            draft.loading = draft.loading.saturating_sub(1);
            match files {
                Ok(uploads) => draft.images.extend(uploads),
                Err(note) => draft.notice = note.into(),
            }
        }
    }
}

impl State {
    pub(crate) fn attach(&mut self, ctx: &Context, input: Input) {
        if self.row().is_none() || self.is_child() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        if CONVERT.send((input, ctx.clone(), tx)).is_ok() {
            self.intake.0.push_back((self.target.clone(), rx));
            self.draft().loading += 1;
            self.draft().notice.clear();
            self.focus_editor = true;
        } else {
            self.draft().notice = "Couldn’t start the image reader.".into();
        }
        ctx.request_repaint();
    }
}

// Called before egui-winit translates Ctrl+V into a text-only event.
pub(crate) fn paste(
    ctx: &Context,
    s: &mut State,
    event: &winit::event::KeyEvent,
    modifiers: egui::Modifiers,
) -> bool {
    event.state.is_pressed()
        && shortcut(&event.logical_key, event.physical_key, modifiers)
        && paste_if_image(ctx, s, event.repeat, clipboard_image)
}

fn shortcut(key: &Key, physical: PhysicalKey, modifiers: egui::Modifiers) -> bool {
    if modifiers.alt {
        return false;
    }
    match key {
        Key::Named(NamedKey::Paste) => true,
        Key::Named(NamedKey::Insert) => modifiers.shift && !modifiers.ctrl,
        Key::Character(key) => {
            modifiers.ctrl
                && !modifiers.shift
                && (key.eq_ignore_ascii_case("v") || key == "\u{16}" || physical == KeyCode::KeyV)
        }
        _ => false,
    }
}

fn clipboard_image() -> Option<Input> {
    // CF_DIB, CF_DIBV5, CF_BITMAP, CF_HDROP and the registered PNG format.
    let png = unsafe { RegisterClipboardFormatW(windows_sys::w!("PNG")) };
    [8, 17, 2, 15, png]
        .iter()
        .any(|&f| f != 0 && unsafe { IsClipboardFormatAvailable(f) } != 0)
        .then(|| Input::Clipboard(unsafe { GetClipboardSequenceNumber() }))
}

fn paste_if_image(
    ctx: &Context,
    s: &mut State,
    repeat: bool,
    read: impl FnOnce() -> Option<Input>,
) -> bool {
    if s.is_child()
        || s.row().is_none()
        || !ctx.memory(|m| {
            m.top_modal_layer().is_none()
                && m.focused()
                    .is_none_or(|id| id == egui::Id::new(("edit", &s.target)))
        })
    {
        return false;
    }
    let Some(input) = read() else {
        return false;
    };
    if !repeat {
        s.attach(ctx, input);
    }
    true
}

#[test]
fn paste_only_claims_images_in_the_active_composer() {
    use egui::Modifiers;
    let v = KeyCode::KeyV.into();
    for ch in ["v", "V", "\u{16}"] {
        assert!(shortcut(&Key::Character(ch.into()), v, Modifiers::CTRL));
    }
    assert!(shortcut(
        &Key::Named(NamedKey::Insert),
        KeyCode::Insert.into(),
        Modifiers::SHIFT
    ));
    assert!(!shortcut(&Key::Character("v".into()), v, Modifiers::NONE));
    assert!(!shortcut(
        &Key::Character("v".into()),
        v,
        Modifiers::CTRL | Modifiers::SHIFT
    ));
    let (mut s, mut rx) = crate::tests::fixture();
    let ctx = Context::default();
    ctx.memory_mut(|m| m.request_focus(egui::Id::new("other editor")));
    assert!(!paste_if_image(&ctx, &mut s, false, || panic!(
        "unexpected clipboard access"
    )));
    ctx.memory_mut(|m| m.request_focus(egui::Id::new(("edit", &s.target))));
    assert!(!paste_if_image(&ctx, &mut s, false, || None));
    let image = || Some(Input::Rgba(1, 1, vec![20, 30, 40, 255]));
    assert!(paste_if_image(&ctx, &mut s, false, image));
    assert!(paste_if_image(&ctx, &mut s, true, image));
    assert_eq!(s.draft().loading, 1);
    assert!(rx.try_recv().is_err());
}
