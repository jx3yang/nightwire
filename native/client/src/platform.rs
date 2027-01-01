//! One Windows surface. Repaint on input, network completion and egui deadlines.
//! No continuous frame timer, webview or per-window GPU context.
use super::Client;
use egui::{Context, ViewportCommand, ViewportEvent, ViewportId};
use egui_software_backend::{BufferMutRef, ColorFieldOrder, EguiSoftwareRender};
use egui_winit::accesskit_winit as access;
use std::time::Instant;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, GetMonitorInfoW,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, ReleaseDC, SetDIBitsToDevice,
};
use winit::{
    application::ApplicationHandler,
    dpi::{PhysicalPosition, PhysicalSize},
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    platform::windows::{IconExtWindows, WindowExtWindows},
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::{Icon, Window, WindowId},
};

// Explorer can group a replacement HWND separately while its predecessor is
// still visible. Bind the window itself before showing it, with a stable pin target.
fn taskbar(window: &Window) -> anyhow::Result<()> {
    use windows::Win32::{
        Foundation::HWND,
        Storage::EnhancedStorage::{
            PKEY_AppUserModel_ID, PKEY_AppUserModel_RelaunchCommand,
            PKEY_AppUserModel_RelaunchDisplayNameResource, PKEY_AppUserModel_RelaunchIconResource,
        },
        System::{
            Com::StructuredStorage::{PROPVARIANT, PVCHF_DEFAULT, PropVariantChangeType},
            Variant::VT_LPWSTR,
        },
        UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow},
    };
    let RawWindowHandle::Win32(handle) = window.window_handle()?.as_raw() else {
        return Ok(());
    };
    // SAFETY: The HWND is owned on this thread. Each converted string is held
    // through SetValue and released by PROPVARIANT's destructor.
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(HWND(handle.hwnd.get() as *mut _))?;
        let set = |key: &_, text: &str| -> windows::core::Result<()> {
            let mut value = PROPVARIANT::default();
            PropVariantChangeType(
                &mut value,
                &PROPVARIANT::from(text),
                PVCHF_DEFAULT,
                VT_LPWSTR,
            )?;
            store.SetValue(key, &value)
        };
        if let Some(path) = super::update::launcher() {
            let exe = path.display();
            set(&PKEY_AppUserModel_RelaunchCommand, &format!(r#""{exe}""#))?;
            set(
                &PKEY_AppUserModel_RelaunchDisplayNameResource,
                &format!("@{exe},-101"),
            )?;
            set(
                &PKEY_AppUserModel_RelaunchIconResource,
                &format!("{exe},-1"),
            )?;
        }
        set(&PKEY_AppUserModel_ID, "Nightwire.Desktop.Client")?;
    }
    Ok(())
}

fn set_icons(window: &Window, scale: f64) {
    // Use the same native resource for the title bar, taskbar and Explorer.
    let load = |points: f64| {
        let px = (points * scale).round() as u32;
        Icon::from_resource(1, Some(PhysicalSize::new(px, px))).ok()
    };
    window.set_window_icon(load(16.));
    window.set_taskbar_icon(load(32.));
}

// Winit creates the hidden HWND on the chosen display. Fit the frame in
// that display's work area before showing it, including a docked taskbar.
fn fit_work_area(window: &Window) {
    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(win) = handle.as_raw() else {
        return;
    };
    let hwnd = win.hwnd.get() as *mut _;
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: hwnd is live and the writable output matches MONITORINFO.
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return;
        }
    }
    let r = info.rcWork;
    let frame = window.outer_size();
    let inner = window.inner_size();
    let max_width = (r.right - r.left - 20).max(1) as u32;
    let max_height = (r.bottom - r.top - 20).max(1) as u32;
    if frame.width > max_width || frame.height > max_height {
        let width = inner
            .width
            .saturating_sub(frame.width.saturating_sub(max_width));
        let height = inner
            .height
            .saturating_sub(frame.height.saturating_sub(max_height));
        let _ = window.request_inner_size(PhysicalSize::new(width.max(1), height.max(1)));
    }
    let frame = window.outer_size();
    let x = r.left + (r.right - r.left - frame.width as i32).max(0) / 2;
    let y = r.top + (r.bottom - r.top - frame.height as i32).max(0) / 2;
    window.set_outer_position(PhysicalPosition::new(x, y));
}

enum Wake {
    Paint(Instant),
    Access(access::Event),
}
impl From<access::Event> for Wake {
    fn from(event: access::Event) -> Self {
        Self::Access(event)
    }
}
struct Surface {
    input: egui_winit::State,
    window: Window,
    painter: EguiSoftwareRender,
    pixels: Vec<[u8; 4]>,
    close: bool,
}
struct App {
    client: Client,
    ctx: Context,
    events: EventLoopProxy<Wake>,
    surface: Option<Surface>,
    next: Option<Instant>,
    failed: bool,
}
pub(super) fn run(ctx: Context, client: Client) -> anyhow::Result<()> {
    let event_loop = EventLoop::with_user_event().build()?;
    let proxy = event_loop.create_proxy();
    ctx.set_request_repaint_callback(move |r| {
        if let Some(when) = Instant::now().checked_add(r.delay) {
            let _ = proxy.send_event(Wake::Paint(when));
        }
    });
    let mut app = App {
        client,
        ctx,
        events: event_loop.create_proxy(),
        surface: None,
        next: None,
        failed: false,
    };
    event_loop.run_app(&mut app)?;
    anyhow::ensure!(!app.failed, "Window unavailable");
    Ok(())
}

impl ApplicationHandler<Wake> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.surface.is_some() {
            return;
        }
        let layout = self.client.incoming.as_ref().map(|p| p.layout());
        let mut viewport = egui::ViewportBuilder::default()
            .with_title("Nightwire")
            .with_inner_size(layout.and_then(|l| l.size).unwrap_or([1170., 800.]))
            .with_min_inner_size([420., 460.])
            .with_visible(false);
        if let Some(pos) = layout.and_then(|l| l.position) {
            viewport = viewport.with_position(pos);
        }
        let Ok(window) = egui_winit::create_window(&self.ctx, event_loop, &viewport) else {
            self.failed = true;
            event_loop.exit();
            return;
        };
        window.set_theme(Some(winit::window::Theme::Dark));
        set_icons(&window, window.scale_factor());
        if layout.is_none_or(|l| l.position.is_none()) {
            fit_work_area(&window);
        }
        if layout.is_some_and(|l| l.maximized) {
            window.set_maximized(true);
        }
        let mut input = egui_winit::State::new(
            self.ctx.clone(),
            ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            None,
        );
        input.init_accesskit(event_loop, &window, self.events.clone());
        if taskbar(&window).is_err() {
            eprintln!("Could not register the Nightwire taskbar window");
        }
        window.set_visible(true);
        window.request_redraw();
        self.surface = Some(Surface {
            input,
            window,
            painter: EguiSoftwareRender::new(ColorFieldOrder::Bgra),
            pixels: vec![],
            close: false,
        });
    }
    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(view) = &mut self.surface else {
            return;
        };
        if id != view.window.id() {
            return;
        }
        if let WindowEvent::KeyboardInput { event: key, .. } = &event
            && !self.client.state.home.open
            && self.client.desktop.accepts_images(&self.ctx)
            && crate::pictures::paste(
                &self.ctx,
                &mut self.client.state,
                key,
                view.input.egui_input().modifiers,
            )
        {
            view.window.request_redraw();
            return;
        }
        let response = view.input.on_window_event(&view.window, &event);
        match event {
            WindowEvent::RedrawRequested => {
                self.next = None;
                if view.draw(&self.ctx, &mut self.client) {
                    event_loop.exit();
                }
            }
            WindowEvent::CloseRequested => {
                view.close = true;
                view.window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                set_icons(&view.window, scale_factor);
                view.window.request_redraw();
            }
            WindowEvent::Destroyed => event_loop.exit(),
            _ if response.repaint => view.window.request_redraw(),
            _ => {}
        }
    }
    fn user_event(&mut self, _: &ActiveEventLoop, event: Wake) {
        match event {
            Wake::Paint(when) => self.next = Some(self.next.map_or(when, |t| t.min(when))),
            Wake::Access(event) => {
                let Some(view) = &mut self.surface else {
                    return;
                };
                match event.window_event {
                    access::WindowEvent::InitialTreeRequested => self.ctx.enable_accesskit(),
                    access::WindowEvent::ActionRequested(r) => {
                        view.input.on_accesskit_action_request(r)
                    }
                    access::WindowEvent::AccessibilityDeactivated => self.ctx.disable_accesskit(),
                }
                view.window.request_redraw();
            }
        }
    }
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let mut flow = ControlFlow::Wait;
        if let Some(when) = self.next {
            if when > Instant::now() {
                flow = ControlFlow::WaitUntil(when);
            } else if let Some(view) = &self.surface {
                self.next = None;
                view.window.request_redraw();
            }
        }
        event_loop.set_control_flow(flow);
    }
}
impl Surface {
    fn draw(&mut self, ctx: &Context, client: &mut Client) -> bool {
        let size = self.window.inner_size();
        if (size.width == 0 || size.height == 0 || self.window.is_minimized() == Some(true))
            && !self.close
        {
            return false;
        }
        let mut raw = self.input.take_egui_input(&self.window);
        let info = raw.viewports.entry(ViewportId::ROOT).or_default();
        egui_winit::update_viewport_info(info, ctx, &self.window, self.pixels.is_empty());
        if self.close {
            info.events.push(ViewportEvent::Close);
        }
        let out = ctx.run(raw, |ctx| {
            client.state.tick(ctx);
            client.desktop.show(ctx, &mut client.state);
        });
        self.input
            .handle_platform_output(&self.window, out.platform_output);
        let mut closing = std::mem::take(&mut self.close);
        if let Some(view) = out.viewport_output.get(&ViewportId::ROOT) {
            for command in &view.commands {
                match command {
                    ViewportCommand::Close => closing = true,
                    ViewportCommand::CancelClose => closing = false,
                    _ => {}
                }
            }
        }
        if closing {
            return true;
        }
        let w = size.width as usize;
        let h = size.height as usize;
        if w == 0 || h == 0 {
            return false;
        }
        // Release a maximized monitor’s back buffer when the chat is snapped
        // down to a small column. Leave headroom during ordinary resize drags.
        if self.pixels.capacity() > (w * h * 3).max(1_500_000) {
            self.pixels = Vec::with_capacity(w * h);
        }
        self.pixels.resize(w * h, [0; 4]);
        let shapes = ctx.tessellate(out.shapes, out.pixels_per_point);
        self.painter.render(
            &mut BufferMutRef::new(&mut self.pixels, w, h),
            &shapes,
            &out.textures_delta,
            out.pixels_per_point,
        );
        self.present(size.width, size.height);
        client.incoming.take().is_some_and(|p| {
            let hwnd = match self.window.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => h.hwnd.get() as u64,
                _ => 0,
            };
            !p.confirm(hwnd)
        })
    }
    fn present(&self, w: u32, h: u32) {
        let Ok(handle) = self.window.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(win) = handle.as_raw() else {
            return;
        };
        let hwnd = win.hwnd.get() as *mut _;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: the HWND belongs to this window on this thread. The buffer
        // holds w*h BGRA pixels and remains valid for the synchronous blit.
        unsafe {
            let dc = GetDC(hwnd);
            if !dc.is_null() {
                SetDIBitsToDevice(
                    dc,
                    0,
                    0,
                    w,
                    h,
                    0,
                    0,
                    0,
                    h,
                    self.pixels.as_ptr().cast(),
                    &info,
                    DIB_RGB_COLORS,
                );
                ReleaseDC(hwnd, dc);
            }
        }
    }
}
