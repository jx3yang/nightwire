//! Render into a private memory buffer using the production renderer.
//! This never captures a window or reads personal sessions.
use super::*;
use egui_software_backend::{BufferMutRef, ColorFieldOrder, EguiSoftwareRender};

fn snapshot(
    ctx: &Context,
    size: Vec2,
    scale: f32,
    path: &std::path::Path,
    mut click: Option<Pos2>,
    mut ui: impl FnMut(&Context),
) {
    let dimensions = [size.x, size.y].map(|v| (v * scale).round() as u32);
    assert!(dimensions.iter().all(|n| (1..=4096).contains(n)));

    let [w, h] = dimensions.map(|n| n as usize);
    let mut pixels = vec![[0; 4]; w * h];
    let mut painter = EguiSoftwareRender::new(ColorFieldOrder::Rgba);
    let bench = std::env::var_os("NIGHTWIRE_CLIENT_BENCH").is_some();
    let mut times = vec![];
    for frame in 0..if bench { 112 } else { 18 } {
        let start = Instant::now();
        let mut raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            time: Some(frame as f64 / 60.0),
            ..Default::default()
        };
        raw.viewports
            .entry(ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(scale);
        if frame == 2 && path.ends_with("organize.png") {
            raw.events.extend(stroke(Key::F2, Modifiers::NONE));
        }
        if let Some(at) = click {
            if matches!(frame, 2 | 3) {
                raw.events.push(Event::PointerButton {
                    pos: at,
                    button: PointerButton::Primary,
                    pressed: frame == 2,
                    modifiers: Modifiers::default(),
                });
            }
            raw.events.push(egui::Event::PointerMoved(at));
        }
        if bench {
            sample_frame(&mut raw, frame);
        }
        let output = ctx.run(raw, &mut ui);
        if frame == 1 && path.ends_with("images-zoom.png") {
            click = Some(pictures::first_thumbnail(&output));
        }
        if frame == 3 {
            std::thread::sleep(Duration::from_millis(130));
        }
        let shapes = ctx.tessellate(output.shapes, output.pixels_per_point);

        painter.render(
            &mut BufferMutRef::new(&mut pixels, w, h),
            &shapes,
            &output.textures_delta,
            output.pixels_per_point,
        );
        if bench && frame >= 16 {
            times.push(start.elapsed().as_micros());
        }
    }
    if bench {
        report(&mut times);
    }
    assert!(pixels.iter().any(|p| p[3] > 0));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image::save_buffer(
        path,
        pixels.as_flattened(),
        dimensions[0],
        dimensions[1],
        image::ColorType::Rgba8,
    )
    .unwrap();
}

#[test]
fn render_synthetic_conversations() {
    let Some(path) = std::env::var_os("NIGHTWIRE_CLIENT_SNAPSHOTS") else {
        return;
    };
    let path = std::path::PathBuf::from(path);
    for (name, size, dpi) in [
        ("chat", vec2(1170., 800.), 1.),
        ("context", vec2(1170., 800.), 1.),
        ("context-popup", vec2(1170., 800.), 1.),
        ("context-narrow", vec2(420., 555.), 1.5),
        ("home", vec2(1140., 800.), 1.),
        ("home-compact", vec2(390., 630.), 1.5),
        ("images", vec2(1140., 866.), 1.),
        ("images-narrow", vec2(420., 555.), 1.5),
        ("images-zoom", vec2(1050., 760.), 1.),
        ("folders", vec2(1140., 800.), 1.),
        ("latest", vec2(1140., 800.), 1.),
        ("activity", vec2(1140., 800.), 1.),
        ("activity-open", vec2(1140., 800.), 1.),
        ("organize", vec2(950., 740.), 1.),
        ("persistent", vec2(420., 555.), 1.5),
        ("blue", vec2(1170., 800.), 1.),
        ("steering", vec2(1000., 650.), 1.),
        ("live", vec2(1060., 720.), 1.),
        ("live-compact", vec2(420., 555.), 1.5),
        ("live-question", vec2(990., 680.), 1.),
        ("suggestions", vec2(1060., 720.), 1.),
        ("suggestions-narrow", vec2(420., 555.), 1.5),
        ("live-answer", vec2(420., 555.), 1.5),
        ("compact", vec2(690., 510.), 1.),
        ("scaled", vec2(930., 690.), 1.5),
        ("welcome", vec2(1110., 760.), 1.),
        ("new-in-folder", vec2(1110., 760.), 1.),
        ("picker", vec2(1030., 750.), 1.),
        ("long", vec2(1170., 800.), 1.),
        ("code", vec2(1040., 760.), 1.),
        ("child", vec2(1040., 760.), 1.),
        ("draft", vec2(730., 580.), 1.),
        ("offline", vec2(935., 630.), 1.),
        ("source", vec2(1060., 730.), 1.),
        ("shortcuts", vec2(835., 610.), 1.),
        ("pair-phone", vec2(910., 690.), 1.),
        ("pair-compact", vec2(385., 550.), 1.5),
        ("local-settings", vec2(860., 670.), 1.),
        ("small-local-settings", vec2(420., 460.), 1.),
        ("narrow-settings", vec2(420., 460.), 1.),
        ("snap", vec2(420., 555.), 1.),
        ("browse", vec2(420., 555.), 1.),
        ("sending", vec2(900., 640.), 1.),
    ] {
        if std::env::var_os("NIGHTWIRE_CLIENT_BENCH").is_some() && name != "long" {
            continue;
        }
        let (mut s, _rx) = fixture();
        let ctx = Context::default();
        let mut theme = glass::Theme::from_world(&Value::Null, 72);
        if name == "blue" {
            theme.choose(&ctx, glass::Palette::MidnightBlue);
        }
        let mut ui = view::Desktop::with_theme(&ctx, theme);
        if name.starts_with("home") {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            s.home.open = true;
            s.home.supported = true;
            s.home.data = json!({
                "codex":{"at":now-82,"windows":[
                    {"label":"5h","remaining":76,"reset":now+7200,"minutes":300},
                    {"label":"Weekly","remaining":64,"reset":now+322000,"minutes":10080}
                ]},
                "claude":{"at":now-350,"windows":[
                    {"label":"5h","remaining":38,"reset":now+3400,"minutes":300},
                    {"label":"Weekly","remaining":81,"reset":now+518400,"minutes":10080}
                ]},
                "system":{"at":now,"client_rss":36.2,"client_cpu":0.12,"rust_rss":19.5,"rust_cpu":0.04,"child_rss":735.8,"child_cpu":2.14,"host_total":15704,"host_used":9830,"gpu":1.2,"vram":18.4,"discord":{"rss":25.6,"cpu":0.02}}
            });
        }
        if name.starts_with("images") {
            pictures::image_fixture(&mut s);
        }
        if matches!(
            name,
            "activity" | "activity-open" | "organize" | "persistent"
        ) {
            activity_fixture(&mut s);
        }
        if matches!(name, "folders" | "latest") {
            activity_fixture(&mut s);
            for item in &mut s.sessions {
                if matches!(
                    item["id"].as_str(),
                    Some("linked:3" | "linked:5" | "child:0:0" | "child:0:2")
                ) {
                    if item["parent"].is_null() {
                        item["unread"] = true.into();
                    }
                    item["activity_ms"] = 1000.into();
                }
            }
        }
        if name.starts_with("live") {
            s.local = Some(0);
            s.history.update(&json!({"state":"Running","owned":true,"steer":"fixture","source":"provider",
                "messages":[
                    {"role":"You","text":"Compare the three builds and save the findings."},
                    {"role":"Codex","text":"**The warm start is faster.** Read the [comparison report](C:/Projects/Bench/Comparison.html) for the measurements.\n\nI’ll check the remaining tests and update the [results](C:/Projects/Bench/Results.csv)."},
                    {"role":"You","text":"Include the memory measurements too."}
                ],"followups":[{"state":"recorded","key":"fixture"}],"progress":{"age":2,"text":"Running the tests"}}),"Codex",false);
            s.draft().text = "Break it down by provider.".into();
            if matches!(name, "live-question" | "live-answer") {
                let mut q: history::Question = serde_json::from_value(json!({"key":"q",
                    "text":"Which format should I use?\n1. HTML — Interactive charts\n2. CSV — Raw results",
                    "options":["HTML","CSV"]})).unwrap();
                q.open = name == "live-answer";
                s.history.question = Some(q);
            }
        }
        if name == "steering" {
            s.select("linked:1");
            let page = json!({
                "state":"Running","source":"provider","pending_inputs":["2026-12-31T17:22:13Z"],
                "messages":[
                    {"role":"You","text":"Plot the orbit and label the two focal points.","timestamp":"2026-12-31T17:20:35Z"},
                    {"role":"Claude","text":"I’ll start with an elliptical orbit and mark both foci.","timestamp":"2026-12-31T17:20:44Z"},
                    {"role":"You","text":"Use kilometers for the axes.","timestamp":"2026-12-31T17:21:21Z"},
                ]
            });
            s.history.update(&page, "Claude", false);
            s.history.track_inputs(&page);
            s.history.preview_inputs(&json!({"source":"discord","messages":[
                {"role":"You","from_owner":true,"text":"And show the velocity vector in green.","timestamp":"2026-12-31T17:22:11Z"}
            ]}));
            s.read_job = None;
        }
        if matches!(name, "welcome" | "picker") {
            s.select(NEW);
        }
        if name.starts_with("suggestions") {
            s.history.update(&json!({"state":"Running","owned":true,"steer":"fixture","source":"provider",
                "messages":[
                    {"role":"You","text":"Compare the startup times for these builds and prepare a report."},
                    {"role":"Codex","text":"I’ve collected 80 samples. The warm start is faster in every run so far."},
                    {"role":"Codex","text":"How should I share the comparison?\n- Save an interactive report locally\n- Export the measurements as a spreadsheet with a separate tab for each build",
                     "questions":[{"title":"How should I share the comparison?","options":["Save an interactive report locally","Export the measurements as a spreadsheet with a separate tab for each build"]}]}
                ],"progress":{"age":2,"text":"Checking the remaining samples"}}),"Codex",false);
        }
        if name == "new-in-folder" {
            s.desktop_access = Some("Full host");
            s.organize(library::Edit::Folder {
                old: None,
                name: "Experiments",
            })
            .unwrap();
            s.start_in("Experiments");
        }
        if name == "sending" {
            s.select(NEW);
            s.draft().text = "Can you explain how this works?".into();
            s.write(false);
        }
        if name == "child" {
            s.select("child:0:1");
            s.history.update(&json!({"messages":[{"role":"Lead","text":"Measure the change in first reply latency."},{"role":"Codex","text":"The first reply showed the largest improvement.\n\n- [x] Measured initial latency\n- [x] Repeated the test with a warm session\n- [ ] Check memory after idle"}],"state":"Subagent"}),"Codex",false);
        }
        if name == "offline" {
            s.sessions.clear();
            s.target.1.clear();
            s.online = false;
        }
        if name == "draft" {
            s.draft().text="Can you walk through the layout with me?\n\n1. Check how the side panel scales when it’s narrow.\n2. Test a multiline message.\n3. Confirm the editor doesn’t overlap the controls.\n4. Keep this unsent for now.".into();
        }
        if name == "code" {
            s.history.update(&json!({"messages":[{"role":"You","text":"Send me a short example with the notes."},{"role":"Codex","text":"### Measuring latency\nTime from dispatch to the first model response. See the [implementation notes](https://example.com/demo) for details.\n\n"}],"state":"Done"}),"Codex",false);
            s.history.messages.last_mut().unwrap().text.push_str("\u{60}\u{60}\u{60}rust\nlet start = Instant::now();\nlet first = chat.next().await;\nprintln!(\"{:?}\", start.elapsed());\n\u{60}\u{60}\u{60}\n\nThe summary is in [the report](C:/Projects/Bench/Summary.html).\n\n> The test used a synthetic conversation.");
            s.local = Some(0);
        }
        if name == "long" {
            let turns=(0..75).map(|i|json!({"role":if i%2==0{"You"}else{"Codex"},"text":format!("Iteration {i} — Remember this value."),"mid":i.to_string()})).collect::<Vec<_>>();
            s.history.update(
                &json!({"messages":turns,"before":"4","state":"Working"}),
                "Codex",
                false,
            );
            s.history.owned = true;
        }
        if name.starts_with("context") {
            s.history.context = json!({"agent":"codex","used":144640,"window":258400,"total_window":272000,
                "percent":55.975,"compact_at":244800,"compact_source":"estimated"});
        }
        if name.ends_with("local-settings") {
            s.local = Some(0);
            s.desktop_access = Some("Full host");
            ui.settings_open = true;
        }
        if name.starts_with("pair-") {
            ui.settings_open = true;
            s.local = Some(0);
        }
        let click = match name {
            "context-popup" => Some(pos2(546., 58.)),
            "latest" => Some(pos2(120., 136.)),
            "source" => Some(pos2(915., 44.)),
            "activity-open" => Some(pos2(450., 268.)),
            "shortcuts" => Some(pos2(260., 559.)),
            "browse" => Some(pos2(35., 43.)),
            "picker" => Some(pos2(380., size.y - 125.)),
            "chat" | "blue" | "child" => Some(pos2(243., 232.)),
            _ => None,
        };
        snapshot(
            &ctx,
            size,
            dpi,
            &path.join(format!("{name}.png")),
            click,
            |ctx| {
                if name == "narrow-settings" {
                    ui.settings_open = true;
                }
                if name.starts_with("pair-") {
                    pairing_transition(&mut s, ctx.cumulative_frame_nr());
                }
                ui.show(ctx, &mut s)
            },
        );
    }
}

// Keep the same modal alive across settings, the asynchronous Tailscale
// lookup and the scan. A fresh modal with an already prepared QR hides
// regressions where the spinner's tiny viewport is reused for the code.
fn pairing_transition(s: &mut crate::State, frame: u64) {
    match frame {
        3 if s.phone.is_none() => s.open_phone(),
        7 => s.phone = Some(crate::pairing::fixture()),
        _ => {}
    }
}

#[test]
fn pairing_code_is_fully_visible_after_loading() {
    for (size, scale) in [
        (vec2(910., 690.), 1.),
        (vec2(420., 460.), 1.),
        (vec2(420., 460.), 1.25),
        (vec2(385., 550.), 1.5),
    ] {
        let (mut state, _rx) = fixture();
        state.local = Some(0);
        let ctx = Context::default();
        let mut desktop =
            view::Desktop::with_theme(&ctx, glass::Theme::from_world(&Value::Null, 72));
        desktop.settings_open = true;
        let screen = Rect::from_min_size(Pos2::ZERO, size);
        for frame in 0..14 {
            pairing_transition(&mut state, frame);
            let mut raw = RawInput {
                screen_rect: Some(screen),
                time: Some(frame as f64 / 30.),
                ..Default::default()
            };
            raw.viewports
                .entry(ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(scale);
            let out = ctx.run(raw, |ctx| desktop.show(ctx, &mut state));
            if frame >= 10 {
                let code = out.shapes.iter().find(|s| {
                    matches!(&s.shape, Shape::Mesh(m) if m.vertices.len() > 300 && m.vertices.iter().all(|v| v.color == Color32::BLACK))
                }).expect("missing QR after the address lookup");
                let bounds = code.shape.visual_bounding_rect();
                let visible = code.clip_rect.intersect(screen);
                assert!(
                    bounds.width() >= 130. && visible.contains_rect(bounds.expand(12.)),
                    "QR {bounds:?} clipped by {visible:?} on {size:?} at {scale}x"
                );
            }
        }
    }
}

fn sample_frame(raw: &mut RawInput, frame: usize) {
    let pointer = if frame < 64 {
        pos2(110., 220. + (frame % 48) as f32 * 9.)
    } else {
        pos2(620., 360.)
    };
    raw.events.push(Event::PointerMoved(pointer));
    if frame >= 64 {
        raw.events.push(Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: vec2(0., 43.),
            modifiers: Modifiers::NONE,
        });
    }
}
fn report(times: &mut [u128]) {
    for (name, times) in ["hover", "scroll"]
        .into_iter()
        .zip(times.as_chunks_mut::<48>().0)
    {
        times.sort_unstable();
        println!("{name} median={}us p95={}us", times[24], times[45]);
    }
}

#[test]
fn render_dpi_transitions_without_a_window_or_gpu() {
    let (mut state, _rx) = fixture();
    // Force overflow even in the tallest viewport.
    for i in 0..25 {
        state
            .sessions
            .push(json!({"id":format!("extra-{i}"),"name":"Earlier chat","agent":"claude"}));
    }
    state.list_version += 1;
    let ctx = Context::default();
    let mut desktop = view::Desktop::with_theme(&ctx, glass::Theme::from_world(&Value::Null, 72));
    let mut painter = EguiSoftwareRender::new(ColorFieldOrder::Bgra);
    let mut pixels = vec![];
    for (width, height, scale) in [
        (690, 510, 1.),
        (1200, 900, 1.5),
        (890, 670, 1.25),
        (950, 610, 1.),
    ] {
        pixels.resize(width * height, [0; 4]);
        for _ in 0..4 {
            let mut raw = RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    vec2(width as f32, height as f32) / scale,
                )),
                ..Default::default()
            };
            raw.viewports
                .entry(ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(scale);
            let out = ctx.run(raw, |ctx| desktop.show(ctx, &mut state));
            let shapes = ctx.tessellate(out.shapes, out.pixels_per_point);
            painter.render(
                &mut BufferMutRef::new(&mut pixels, width, height),
                &shapes,
                &out.textures_delta,
                out.pixels_per_point,
            );
        }
        let sample = |x: f32, y: f32| pixels[(y * scale) as usize * width + (x * scale) as usize];
        let bg = sample(4., 4.);
        let sidebar = sample(16., 120.);
        // Sample the blank strip above the text and plus icon at either sidebar width.
        let new_session = sample(145., 31.);
        let composer = sample(width as f32 / scale - 48., height as f32 / scale - 70.);
        assert_eq!(bg[3], 255);
        assert_ne!(sidebar, bg);
        assert_ne!(composer, bg);
        // The action should read as tinted glass, even at fractional scale.
        assert!(new_session[..3].iter().all(|v| *v < 95));
        assert!(new_session[0] > bg[0] + 10);
        // The sidebar scrollbar should never regress to an opaque white track.
        let right = (width as f32 / scale - 20. - 451.).clamp(214., 279.) + 10. - 12.;
        let mut thumb = false;
        for x in ((right - 20.) * scale) as usize..((right + 10.) * scale) as usize {
            let mut white_run = 0;
            let mut bright_run = 0;
            for y in (150. * scale) as usize..height - (91. * scale) as usize {
                let rgb = pixels[y * width + x];
                white_run = if rgb[..3].iter().all(|v| *v >= 215) {
                    white_run + 1
                } else {
                    0
                };
                assert!(white_run < 30, "white track at {x}, {y} at scale {scale}");
                if x >= ((right - 6.) * scale) as usize && x < (right * scale) as usize {
                    bright_run = if rgb[..3].iter().all(|v| *v >= 80) {
                        bright_run + 1
                    } else {
                        0
                    };
                    thumb |= bright_run >= (20. * scale) as usize;
                }
            }
        }
        assert!(thumb, "no contrasting scroll thumb at scale {scale}");
    }
}

#[test]
fn measure_history_resize() {
    if std::env::var_os("NIGHTWIRE_CLIENT_BENCH").is_none() {
        return;
    }
    let (mut s, _rx) = fixture();
    let ctx = Context::default();
    let mut ui = view::Desktop::new(&ctx);
    let mut painter = EguiSoftwareRender::new(ColorFieldOrder::Bgra);
    let rows=(0..200).map(|i|{
        let text=if i%2==1 {format!("### Pass {i}\nRead **the sample** from a long conversation.\n\n- First task\n- Second task\n\n~~~rust\nfn main() {{ println!(\"Hello from {i}!\"); }}\n~~~\n\n| A | B |\n|---|---:|\n| Test | {i} |")} else{format!("Can you check step {i}?")};
        json!({"role":if i%2==0{"You"}else{"Codex"},"text":text,"mid":format!("item:{i}")})
    }).collect::<Vec<_>>();
    s.history.update(
        &json!({"messages":rows,"before":"item:0","state":"Done"}),
        "Codex",
        false,
    );
    let mut pixels = vec![];
    let mut times = Vec::new();
    for i in 0..40 {
        let (w, h) = (1230 - i * 7, 872 - i * 5);
        let start = Instant::now();
        pixels.resize(w * h, [0; 4]);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w as f32, h as f32))),
            time: Some(i as f64 / 60.),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| ui.show(ctx, &mut s));
        let layout = start.elapsed().as_micros();
        let shapes = ctx.tessellate(out.shapes, out.pixels_per_point);
        painter.render(
            &mut BufferMutRef::new(&mut pixels, w, h),
            &shapes,
            &out.textures_delta,
            out.pixels_per_point,
        );
        if i >= 4 {
            times.push((layout, start.elapsed().as_micros()));
        }
    }
    times.sort_unstable();
    println!(
        "resize layout median={}us p95={}us",
        times[18].0, times[34].0
    );
    times.sort_by_key(|t| t.1);
    println!(
        "resize frame median={}us p95={}us",
        times[18].1, times[34].1
    );
}
