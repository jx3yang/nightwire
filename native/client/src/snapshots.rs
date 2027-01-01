//! WGL needs a DC. A private, never-shown 1px window provides one. All
//! rendering and readback goes to our own FBO. Nothing is presented.
use super::*;
use eframe::{egui_glow, glow, glow::HasContext};
use std::ptr::null_mut;
use std::sync::Arc;
use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::{Gdi::*, OpenGL::*},
    System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
    UI::WindowsAndMessaging::*,
};

struct Hidden {
    window: HWND,
    dc: HDC,
    rc: HGLRC,
}

impl Drop for Hidden {
    fn drop(&mut self) {
        // SAFETY: The test worker owns these handles on this thread.
        unsafe {
            if !self.rc.is_null() {
                wglMakeCurrent(null_mut(), null_mut());
                wglDeleteContext(self.rc);
            }
            if !self.dc.is_null() {
                ReleaseDC(self.window, self.dc);
            }
            DestroyWindow(self.window);
        }
    }
}

fn snapshot(
    ctx: &Context,
    size: Vec2,
    scale: f32,
    path: &std::path::Path,
    click: Option<Pos2>,
    mut ui: impl FnMut(&Context),
) {
    let dimensions = [size.x, size.y].map(|v| (v * scale).round() as u32);
    assert!(dimensions.iter().all(|n| (1..=4096).contains(n)));
    render_into(dimensions, |gl| {
        let mut painter = egui_glow::Painter::new(gl, "", None, false).unwrap();
        for frame in 0..9 {
            let mut raw = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                time: Some(frame as f64 / 60.0),
                ..Default::default()
            };
            raw.viewports
                .entry(ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(scale);
            if let Some(at) = click {
                if matches!(frame, 2 | 3) {
                    raw.events.push(Event::PointerButton {
                        pos: at,
                        button: PointerButton::Primary,
                        pressed: frame == 2,
                        modifiers: Modifiers::default(),
                    });
                }
                raw.events.push(eframe::egui::Event::PointerMoved(at));
            }
            let output = ctx.run(raw, &mut ui);
            if frame == 3 {
                std::thread::sleep(Duration::from_millis(130));
            }
            let shapes = ctx.tessellate(output.shapes, output.pixels_per_point);
            painter.clear(dimensions, [0.; 4]);
            painter.paint_and_update_textures(
                dimensions,
                output.pixels_per_point,
                &shapes,
                &output.textures_delta,
            );
        }
        let image = painter.read_screen_rgba(dimensions);
        painter.destroy();
        assert!(image.pixels.iter().any(|p| p.a() > 0), "empty snapshot");
        let bytes: Vec<_> = image
            .pixels
            .iter()
            .flat_map(|p| p.to_srgba_unmultiplied())
            .collect();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        image::save_buffer(
            path,
            &bytes,
            dimensions[0],
            dimensions[1],
            image::ColorType::Rgba8,
        )
        .unwrap();
    });
}

fn render_into([width, height]: [u32; 2], run: impl FnOnce(Arc<glow::Context>)) {
    // SAFETY: Never use a display DC. Own the context exclusively, never
    // swap, and drop resources on this thread before deleting the context.
    unsafe {
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            windows_sys::w!("STATIC"),
            std::ptr::null(),
            WS_POPUP | WS_DISABLED,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            null_mut(),
            std::ptr::null(),
        );
        assert!(!window.is_null());
        let mut hidden = Hidden {
            window,
            dc: GetDC(window),
            rc: null_mut(),
        };
        assert!(!hidden.dc.is_null());
        let format = PIXELFORMATDESCRIPTOR {
            nSize: size_of::<PIXELFORMATDESCRIPTOR>() as u16,
            nVersion: 1,
            dwFlags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
            iPixelType: PFD_TYPE_RGBA,
            cColorBits: 32,
            cAlphaBits: 8,
            ..Default::default()
        };
        let index = ChoosePixelFormat(hidden.dc, &format);
        assert_ne!(index, 0);
        assert_ne!(SetPixelFormat(hidden.dc, index, &format), 0);
        hidden.rc = wglCreateContext(hidden.dc);
        assert!(!hidden.rc.is_null());
        assert_ne!(wglMakeCurrent(hidden.dc, hidden.rc), 0);
        let dll = GetModuleHandleW(windows_sys::w!("opengl32.dll"));
        assert!(!dll.is_null());
        let gl = glow::Context::from_loader_function_cstr(|name| {
            let name = name.as_ptr().cast();
            let address = wglGetProcAddress(name)
                .map(|f| f as usize)
                .unwrap_or_default();
            match address {
                0..=3 | usize::MAX => {
                    GetProcAddress(dll, name).map_or(std::ptr::null(), |f| f as *const _)
                }
                addr => addr as *const _,
            }
        });
        let gl = Arc::new(gl);
        let fb = gl.create_framebuffer().unwrap();
        let rb = gl.create_renderbuffer().unwrap();
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fb));
        gl.bind_renderbuffer(glow::RENDERBUFFER, Some(rb));
        gl.renderbuffer_storage(glow::RENDERBUFFER, glow::RGBA8, width as i32, height as i32);
        gl.framebuffer_renderbuffer(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::RENDERBUFFER,
            Some(rb),
        );
        assert_eq!(
            gl.check_framebuffer_status(glow::FRAMEBUFFER),
            glow::FRAMEBUFFER_COMPLETE
        );
        run(gl.clone());
        assert_eq!(IsWindowVisible(window), 0);
        gl.delete_renderbuffer(rb);
        gl.delete_framebuffer(fb);

        assert_eq!(gl.get_error(), glow::NO_ERROR);
    }
}

#[test]
fn render_synthetic_conversations() {
    let Some(path) = std::env::var_os("NIGHTWIRE_CLIENT_SNAPSHOTS") else {
        return;
    };
    let path = std::path::PathBuf::from(path);
    for (name, size, dpi) in [
        ("chat", vec2(1170., 800.), 1.),
        ("compact", vec2(690., 510.), 1.),
        ("scaled", vec2(930., 690.), 1.5),
        ("welcome", vec2(1110., 760.), 1.),
        ("picker", vec2(1030., 750.), 1.),
        ("long", vec2(1030., 740.), 1.),
        ("code", vec2(1040., 760.), 1.),
        ("child", vec2(1040., 760.), 1.),
        ("draft", vec2(730., 580.), 1.),
        ("offline", vec2(935., 630.), 1.),
        ("source", vec2(1060., 730.), 1.),
    ] {
        let (mut s, _rx) = fixture();
        let ctx = Context::default();
        let mut ui = view::Desktop::new(&ctx);
        if matches!(name, "welcome" | "picker") {
            s.select(NEW);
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
        let click = match name {
            "source" => Some(pos2(915., 44.)),
            "picker" => Some(pos2(380., 683.)),
            "chat" | "child" => Some(pos2(243., 226.)),
            _ => None,
        };
        snapshot(
            &ctx,
            size,
            dpi,
            &path.join(format!("{name}.png")),
            click,
            |ctx| ui.show(ctx, &mut s),
        );
    }
}
