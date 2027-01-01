use super::*;
use crate::pictures::{self, Input, Upload};
use base64::{Engine, engine::general_purpose::STANDARD};

fn sample(seed: usize) -> Upload {
    // A synthetic, asymmetric color chart catches channel and orientation errors.
    let (w, h) = (490, 191);
    let mut pixels = vec![];
    let inks = [[102, 171, 242], [107, 207, 171], [227, 163, 93]];
    for i in 0..w * h {
        let (x, y) = ((i % w) as f32, (i / w) as f32);
        let line = 140. - x * 0.18 + (x / 29. + seed as f32).sin() * 15. + (x / 10.).sin() * 3.;
        let color = if (line - y).abs() < 1.4 {
            inks[seed]
        } else if (x as i32) % 49 == 0 || (y as i32) % 38 == 0 {
            [47, 58, 78]
        } else if line < y {
            [24 + seed as u8 * 8, 43, 63]
        } else {
            [13, 19, 31]
        };
        pixels.extend(color);
        pixels.push(255);
    }
    Upload::rgba(w, h, &pixels).unwrap()
}

pub(super) fn image_fixture(state: &mut State) {
    activity_fixture(state);
    let a = sample(0);
    let b = sample(1);
    state.history = Default::default();
    state.history.update(&json!({"source":"provider","state":"Done","messages":[
        {"mid":"a","role":"You","text":"Can you make this chart easier to read?","timestamp":"2026-12-31T17:22:11Z"},
        {"mid":"b","role":"Codex","text":format!("I increased the contrast against the grid. Here’s the preview.\n\n![Chart preview](data:image/png;base64,{})",b.data),"timestamp":"2026-12-31T17:22:29Z"}
    ]}),"Codex",false);
    state.history.messages[0].uploads = vec![a.clone()];
    state.draft().images = vec![a, b, sample(2)];
    state.draft().text = "Compare all three palettes.".into();
}

fn wait_for_files(s: &mut State) {
    let start = Instant::now();
    while s.drafts.values().any(|d| d.loading > 0) {
        s.intake.collect(&mut s.drafts);
        assert!(start.elapsed().as_secs() < 10);
        std::thread::yield_now();
    }
}

#[test]
fn text_only_host_markers_yield_to_images_and_preserve_caption() {
    use nightwire_mesh::pictures::{NO_CAPTION, OLD_HOST};
    let original = format!("{NO_CAPTION}  {OLD_HOST}");
    assert_eq!(pictures::legacy_title(&original[..60]), Some("Image"));
    assert_eq!(pictures::legacy_title("Please view the table"), None);
    for (caption, expected) in [(NO_CAPTION, ""), ("Reference A", "Reference A")] {
        let row = json!({"role":"You","text":format!("{caption}\n\n{OLD_HOST}\n📎 cat.png\n📎 Dog.JPG"),
            "pictures":[{"stored":"x"},{"stored":"y"}]});
        let (text, files) = pictures::from_row(&row);
        assert_eq!(text, expected);
        assert_eq!(files.len(), 2);
    }
    let mixed =
        json!({"role":"You","text":"Hello\n📎 readme.md\n📎 photo.jpg","pictures":[{"index":0}]});
    assert_eq!(pictures::from_row(&mixed).0, "Hello\n📎 readme.md");
}

#[test]
fn file_drop_targets_the_open_composer_and_does_not_send_or_cross_a_modal() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("sample image.png");
    let bytes = STANDARD.decode(sample(0).data.as_bytes())?;
    std::fs::write(&path, &bytes)?;
    let (mut s, mut rx) = fixture();
    let ctx = Context::default();
    let mut desktop = view::Desktop::new(&ctx);
    let dropped = || RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(940., 690.))),
        dropped_files: vec![DroppedFile {
            path: Some(path.clone()),
            ..Default::default()
        }],
        ..Default::default()
    };
    s.draft().text = "Check this".into();
    let _ = ctx.run(dropped(), |ctx| desktop.show(ctx, &mut s));
    wait_for_files(&mut s);
    assert_eq!(s.draft().images.len(), 1);
    assert_eq!(s.draft().images[0].name, "sample image.png");
    assert_eq!(STANDARD.decode(s.draft().images[0].data.as_bytes())?, bytes);
    desktop.settings_open = true;
    let _ = ctx.run(dropped(), |ctx| desktop.show(ctx, &mut s));
    wait_for_files(&mut s);
    assert_eq!(s.draft().images.len(), 1);
    assert_eq!(s.draft().text, "Check this");
    assert!(rx.try_recv().is_err());
    Ok(())
}

// Locate the actual attachment tray, which moves with the editor and controls.
pub(super) fn first_thumbnail(output: &FullOutput) -> Pos2 {
    output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            epaint::Shape::Rect(r)
                if (r.rect.size() - vec2(79., 59.)).length() < 1.
                    && s.clip_rect.contains(r.rect.center()) =>
            {
                Some(r.rect.center())
            }
            _ => None,
        })
        .expect("no visible draft thumbnail")
}

#[test]
fn preview_fits_the_whole_picture_then_zooms_on_click() {
    let (mut s, _) = fixture();
    image_fixture(&mut s);
    let ctx = Context::default();
    let mut desktop = view::Desktop::new(&ctx);
    let mut frame = |events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1050., 760.))),
                events,
                ..Default::default()
            },
            |ctx| desktop.show(ctx, &mut s),
        )
    };
    frame(vec![]);
    let at = first_thumbnail(&frame(vec![]));
    frame(pointer(at, true));
    frame(pointer(at, false));
    let start = Instant::now();
    let mut settled = 0;
    loop {
        let output = frame(vec![]);
        let mut ready = false;
        for s in &output.shapes {
            if let epaint::Shape::Text(label) = &s.shape
                && label.galley.text().contains("Click to zoom")
            {
                ready = true;
            }
        }
        if ready {
            settled += 1;
            if settled >= 4 {
                let (bounds, clip) = output
                    .shapes
                    .iter()
                    .rev()
                    .find_map(|s| match &s.shape {
                        epaint::Shape::Rect(r)
                            if (r.rect.size() - vec2(490., 191.)).length() < 1. =>
                        {
                            Some((r.rect, s.clip_rect))
                        }
                        _ => None,
                    })
                    .expect("missing full image");
                assert!(
                    clip.expand(1.).contains_rect(bounds),
                    "image clipped: {bounds:?} in {clip:?}"
                );
                frame(pointer(bounds.center(), true));
                frame(pointer(bounds.center(), false));
                frame(vec![]);
                let output = frame(vec![]);
                assert!(output.shapes.iter().any(|s|matches!(&s.shape,epaint::Shape::Rect(r) if (r.rect.size()-vec2(980.,382.)).length()<1.)));
                break;
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "viewer never opened"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn clipboard_rgba_preserves_pixels_and_target_even_when_switching_chats() {
    let (mut s, _) = fixture();
    let ctx = Context::default();
    let old = s.target.clone();
    let pixels = vec![
        10, 20, 30, 255, 90, 80, 30, 120, 42, 37, 15, 39, 25, 35, 78, 255,
    ];
    s.attach(&ctx, Input::Rgba(2, 2, pixels.clone()));
    s.select("linked:1");
    wait_for_files(&mut s);
    assert!(s.draft().images.is_empty());
    let file = &s.drafts[&old].images[0];
    let raw = STANDARD.decode(&*file.data).unwrap();
    assert_eq!(
        image::load_from_memory(&raw)
            .unwrap()
            .into_rgba8()
            .into_raw(),
        pixels
    );
    s.select("child:0:1");
    s.attach(&ctx, Input::Rgba(1, 1, vec![0; 4]));
    assert_eq!(s.draft().loading, 0);
}

#[test]
fn image_only_submit_restores_images_and_uses_matching_receipts() {
    let (mut s, mut rx) = fixture();
    s.native_images = true;
    let ctx = Context::default();
    let mut desktop = view::Desktop::new(&ctx);
    frame(&ctx, &mut desktop, &mut s, vec![]);
    s.draft().images = vec![sample(0), sample(1)];
    frame(
        &ctx,
        &mut desktop,
        &mut s,
        stroke(Key::Enter, Modifiers::NONE),
    );
    let first = rx.try_recv().unwrap();
    assert!(first.native_images);
    assert_eq!(first.images.len(), 2);
    assert!(s.draft().images.is_empty());
    let key = first.body["request_id"].clone();
    s.write_reply(first, None);
    assert_eq!(rx.try_recv().unwrap().body["op"], "list");
    assert_eq!(s.draft().images.len(), 2);
    s.write(false);
    let second = rx.try_recv().unwrap();
    assert_eq!(second.body["request_id"], key);
    s.draft().images.push(sample(2));
    s.write_reply(second, None);
    assert_eq!(rx.try_recv().unwrap().body["op"], "list");
    assert_eq!(s.draft().images.len(), 3);
    let expected = s.draft().images.clone();
    s.write(false);
    let third = rx.try_recv().unwrap();
    assert_ne!(third.body["request_id"], key);
    assert!(third.images == expected);
    s.write_reply(third, Some(json!({"status":"accepted"})));
    assert!(s.history.messages.last().unwrap().uploads == expected);
    assert!(s.draft().images.is_empty());
}

#[test]
fn a_late_drop_during_session_creation_moves_to_the_new_chat() {
    let (mut s, mut rx) = fixture();
    s.select(NEW);
    s.draft().text = "Begin".into();
    s.write(false);
    let send = rx.try_recv().unwrap();
    s.attach(&Context::default(), Input::Rgba(1, 1, vec![255; 4]));
    s.write_reply(send, Some(json!({"id":"started","status":"accepted"})));
    wait_for_files(&mut s);
    assert_eq!(s.target.1, "started");
    assert_eq!(s.draft().images.len(), 1);
    assert!(!s.drafts[&(0, NEW.to_owned())].has_content());
}

#[test]
fn thumbnail_opens_a_viewer_and_removes_without_dispatch() {
    let (mut s, mut rx) = fixture();
    image_fixture(&mut s);
    let ctx = Context::default();
    let mut desktop = view::Desktop::new(&ctx);
    let mut paint =
        |s: &mut State, events| painted(&ctx, &mut desktop, s, vec2(1140., 866.), events);
    paint(&mut s, vec![]);
    let labels = paint(&mut s, vec![]);
    let at = point(&labels, "Compare all three palettes.");
    let thumb = pos2(371., at.y - 52.);
    paint(&mut s, pointer(thumb, true));
    paint(&mut s, pointer(thumb, false));
    assert!(pictures::viewing(&ctx));
    paint(&mut s, vec![]);
    paint(&mut s, stroke(Key::Escape, Modifiers::NONE));
    paint(&mut s, vec![]);
    assert!(!pictures::viewing(&ctx));
    let close = pos2(403., at.y - 76.);
    paint(&mut s, vec![Event::PointerMoved(close)]);
    paint(&mut s, pointer(close, true));
    paint(&mut s, pointer(close, false));
    assert_eq!(s.draft().images.len(), 2);
    assert_eq!(s.draft().text, "Compare all three palettes.");
    assert!(rx.try_recv().is_err());
}

#[test]
fn a_local_markdown_image_loads_and_remote_paths_stay_on_their_machine() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("sample image (1).png");
    let picture = sample(0);
    std::fs::write(&path, STANDARD.decode(picture.data.as_bytes())?)?;
    let (mut s, _) = fixture();
    s.local = Some(0);
    s.endpoints = vec![config::LOCAL.to_owned()];
    let ctx = Context::default();
    let mut desktop = view::Desktop::new(&ctx);
    for (src, cwd) in [
        (path.display().to_string(), None),
        ("./sample image (1).png".to_owned(), Some(dir.path())),
    ] {
        s.history = Default::default();
        s.history.update(&json!({"source":"provider","cwd":cwd,"messages":[{"role":"Codex","text":format!("![Local chart]({src})")}]}),"Codex",false);
        let start = Instant::now();
        loop {
            let result = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900., 720.))),
                    ..Default::default()
                },
                |ctx| desktop.show(ctx, &mut s),
            );
            if result
                .textures_delta
                .set
                .iter()
                .any(|(_, delta)| delta.image.size() == [490, 191])
            {
                break;
            }
            if start.elapsed() > Duration::from_secs(4) {
                panic!("missing rendered picture")
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    }
    s.local = None;
    s.endpoints[0] = "https://studio.example.ts.net".into();
    let labels = painted(&ctx, &mut desktop, &mut s, vec2(900., 720.), vec![]);
    assert!(labels.iter().any(|(t, _, _)| t == "Local chart"));
    Ok(())
}
