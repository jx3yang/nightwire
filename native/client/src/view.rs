use anyhow::{Result, ensure};
use std::ptr::{null, null_mut};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::EM_SETLIMITTEXT, HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*,
        },
    },
    core::w,
};

pub const MACHINE: usize = 1;
pub const SESSIONS: usize = 2;
pub const REFRESH: usize = 3;
pub const SEND: usize = 4;
pub const TITLE: usize = 5;
pub const CHAT: usize = 6;
pub const INPUT: usize = 7;
pub const HEALTH: usize = 8;
pub const STATUS: usize = 9;
pub const AGENT: usize = 13;
pub const MODEL: usize = 14;
pub const EFFORT: usize = 15;
pub const NEW_SESSION: usize = 16;
pub const STOP: usize = 12;
const BRAND: usize = 10;
const LABEL: usize = 11;
const ACTION: u32 = WM_APP + 1;
const READY: u32 = WM_APP + 2;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn px(n: i32) -> i32 {
    // SAFETY: process-wide DPI query, no input pointers.
    unsafe { n * GetDpiForSystem() as i32 / 96 }
}

mod conversation;
mod hover;
mod paint;
mod picker;
pub(crate) use conversation::Conversation;
const PICKER: usize = 17;

fn column(w: i32) -> (i32, i32) {
    let width = (w - px(248 + 56)).min(px(840));
    ((w + px(248) - width) / 2, width)
}
fn layout(hwnd: HWND) {
    // SAFETY: called synchronously from the parent window, with live child handles.
    unsafe {
        let mut rect = RECT::default();
        GetClientRect(hwnd, &mut rect);
        let (w, h) = (rect.right, rect.bottom);
        let (x, right) = column(w);
        let p = px(16);
        let left = px(216);
        let place = |id: usize, x, y, width: i32, height: i32| {
            MoveWindow(
                GetDlgItem(hwnd, id as i32),
                x,
                y,
                width.max(1),
                height.max(1),
                1,
            );
        };
        place(BRAND, px(58), px(18), px(180), px(36));
        place(MACHINE, p, px(74), left, px(42));
        place(LABEL, px(24), px(150), px(190), px(24));
        place(SESSIONS, p, px(181), left, h - px(265));
        place(REFRESH, p, h - px(62), left, px(38));
        let mode = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
        let stop = mode == 0;
        ShowWindow(GetDlgItem(hwnd, PICKER as i32), SW_HIDE);
        place(STOP, x + right - px(154), px(21), px(154), px(38));
        place(
            TITLE,
            x,
            px(15),
            right - if stop { px(162) } else { 0 },
            px(30),
        );
        place(
            HEALTH,
            x,
            px(48),
            right - if stop { px(162) } else { 0 },
            px(24),
        );
        place(
            CHAT,
            x,
            px(108),
            right,
            h - px(if mode == 2 { 168 } else { 300 }),
        );
        place(INPUT, x + px(18), h - px(129), right - px(36), px(50));
        place(
            STATUS,
            x,
            h - px(if mode == 2 { 43 } else { 173 }),
            right,
            px(23),
        );
        let compact = right < px(560);
        let y = h - px(72);
        let a = if compact { px(84) } else { px(112) };
        let e = if compact { px(84) } else { px(120) };
        let b = if compact { px(68) } else { px(96) };
        let m = (right - a - e - b - px(52)).min(px(220));
        place(AGENT, x + px(12), y, a, px(36));
        place(MODEL, x + px(20) + a, y, m, px(36));
        place(EFFORT, x + px(28) + a + m, y, e, px(36));
        place(SEND, x + right - b - px(12), y, b, px(36));
        InvalidateRect(hwnd, null(), 0);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: Win32 supplies parameters for this window and message. No Rust
    // references cross this callback, which can be re-entered by child controls.
    unsafe {
        match msg {
            WM_SIZE if w != SIZE_MINIMIZED as usize => {
                if !GetDlgItem(hwnd, SEND as i32).is_null() {
                    layout(hwnd);
                }
                0
            }
            WM_GETMINMAXINFO => {
                (*(l as *mut MINMAXINFO)).ptMinTrackSize = POINT {
                    x: px(740),
                    y: px(500),
                };
                0
            }
            WM_COMMAND => {
                let id = w & 0xffff;
                let code = (w >> 16) as u32;
                if id == PICKER && code == LBN_KILLFOCUS {
                    ShowWindow(l as HWND, SW_HIDE);
                }
                if id == INPUT && (code == EN_SETFOCUS || code == EN_KILLFOCUS) {
                    InvalidateRect(hwnd, null(), 0);
                }
                if matches!(
                    (id, code),
                    (MACHINE | AGENT | MODEL | EFFORT, BN_CLICKED)
                        | (STOP, BN_CLICKED)
                        | (SESSIONS, LBN_SELCHANGE)
                        | (SEND, BN_CLICKED)
                        | (REFRESH, BN_CLICKED)
                ) {
                    PostMessageW(hwnd, ACTION, id, 0);
                }
                0
            }
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                paint::background(hwnd);
                0
            }
            WM_MEASUREITEM => {
                let item = &mut *(l as *mut windows_sys::Win32::UI::Controls::MEASUREITEMSTRUCT);
                if item.CtlID as usize == PICKER {
                    item.itemHeight = px(36) as u32;
                } else {
                    item.itemHeight = px(44) as u32;
                }
                1
            }
            WM_DRAWITEM => {
                paint::draw(&*(l as *const windows_sys::Win32::UI::Controls::DRAWITEMSTRUCT));
                1
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                let dc = w as HDC;
                let id = GetDlgCtrlID(l as HWND) as usize;
                let bg = paint::rgb(match id {
                    BRAND | LABEL | SESSIONS => paint::SIDE,
                    INPUT => paint::PANEL,
                    PICKER => paint::POPUP,
                    _ => paint::BG,
                });
                SetBkColor(dc, bg);
                SetDCBrushColor(dc, bg);
                SetTextColor(
                    dc,
                    paint::rgb(if matches!(id, LABEL | HEALTH | STATUS) {
                        paint::MUTED
                    } else {
                        paint::WHITE
                    }),
                );
                GetStockObject(DC_BRUSH) as isize
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, w, l),
        }
    }
}

pub struct View {
    hwnd: HWND,
    fonts: [HFONT; 3],
    machines: std::cell::RefCell<Vec<String>>,
    machine: std::cell::Cell<usize>,
}
#[derive(Debug, PartialEq)]
pub enum Event {
    Click(usize),
    Chosen(usize, usize),
    Ready,
    Tick,
    Quit,
}

pub fn alert() {
    // SAFETY: constant UTF-16 strings.
    unsafe {
        MessageBoxW(
            null_mut(),
            w!(
                "No usable machines found. Pair a machine first with nightwire.exe pair NAME URL and reopen Nightwire."
            ),
            w!("Nightwire"),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}
pub fn wake(handle: usize) {
    // SAFETY: asynchronous notification carries no pointers or message data.
    unsafe {
        PostMessageW(handle as HWND, READY, 0, 0);
    }
}

impl View {
    pub fn new() -> Result<Self> {
        // SAFETY: all strings are NUL terminated and copied synchronously. Fonts
        // live as long as the parent and all child windows.
        unsafe {
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
            let module = GetModuleHandleW(null());
            let class = WNDCLASSW {
                hInstance: module,
                lpszClassName: w!("Nightwire.Client"),
                lpfnWndProc: Some(proc),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                style: CS_HREDRAW | CS_VREDRAW,
                ..Default::default()
            };
            RegisterClassW(&class);
            let hwnd = CreateWindowExW(
                0,
                class.lpszClassName,
                w!("Nightwire"),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                px(1040),
                px(710),
                null_mut(),
                null_mut(),
                module,
                null(),
            );
            ensure!(!hwnd.is_null());
            let font = |size, bold| {
                CreateFontW(
                    -px(size),
                    0,
                    0,
                    0,
                    bold,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET as u32,
                    0,
                    0,
                    CLEARTYPE_QUALITY as u32,
                    0,
                    w!("Segoe UI"),
                )
            };
            let fonts = [font(16, 400), font(21, 600), font(14, 500)];
            let view = Self {
                hwnd,
                fonts,
                machines: Default::default(),
                machine: Default::default(),
            };
            let dark = 1i32;
            windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                hwnd,
                20,
                (&dark as *const i32).cast(),
                4,
            );
            let rich = conversation::load();
            let button = WS_TABSTOP | BS_OWNERDRAW as u32;
            let edit = WS_TABSTOP | (ES_MULTILINE | ES_AUTOVSCROLL) as u32;
            for (id, kind, label, style) in [
                (BRAND, "STATIC", "Nightwire", 0),
                (MACHINE, "BUTTON", "", button),
                (LABEL, "STATIC", "SESSIONS", 0),
                (
                    SESSIONS,
                    "LISTBOX",
                    "",
                    WS_TABSTOP
                        | WS_VSCROLL
                        | (LBS_OWNERDRAWFIXED | LBS_HASSTRINGS) as u32
                        | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32,
                ),
                (STOP, "BUTTON", "Stop + clear queue", button),
                (REFRESH, "BUTTON", "Refresh sessions", button),
                (TITLE, "STATIC", "Connecting…", 0),
                (HEALTH, "STATIC", "", 0),
                (
                    CHAT,
                    if rich { "RICHEDIT50W" } else { "EDIT" },
                    "",
                    edit | ES_READONLY as u32,
                ),
                (
                    PICKER,
                    "LISTBOX",
                    "",
                    (LBS_NOTIFY | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS | LBS_NOINTEGRALHEIGHT)
                        as u32,
                ),
                (INPUT, "EDIT", "", edit | ES_WANTRETURN as u32),
                (STATUS, "STATIC", "", 0),
                (AGENT, "BUTTON", "Agent", button),
                (MODEL, "BUTTON", "Model", button),
                (EFFORT, "BUTTON", "Effort", button),
                (SEND, "BUTTON", "Send   ↑", button),
            ] {
                let ctrl = CreateWindowExW(
                    0,
                    wide(kind).as_ptr(),
                    wide(label).as_ptr(),
                    style
                        | WS_CHILD
                        | WS_CLIPSIBLINGS
                        | if id == PICKER { 0 } else { WS_VISIBLE }
                        | if matches!(id, TITLE | HEALTH | STATUS) {
                            0x4080
                        } else {
                            0
                        },
                    0,
                    0,
                    1,
                    1,
                    hwnd,
                    id as HMENU,
                    module,
                    null(),
                );
                ensure!(!ctrl.is_null());
                hover::install(ctrl, id);
                SendMessageW(
                    ctrl,
                    WM_SETFONT,
                    fonts[match id {
                        BRAND | TITLE => 1,
                        HEALTH | LABEL | STATUS | STOP | REFRESH | AGENT | MODEL | EFFORT => 2,
                        _ => 0,
                    }] as usize,
                    0,
                );
            }
            if rich {
                conversation::init(view.ctrl(CHAT));
            }
            SendMessageW(view.ctrl(INPUT), EM_SETLIMITTEXT, 1_000_000, 0);
            view.mode(true, false);
            layout(hwnd);
            Ok(view)
        }
    }
    pub fn mode(&self, empty: bool, linked: bool) {
        unsafe {
            SetWindowLongPtrW(
                self.hwnd,
                GWLP_USERDATA,
                if linked { 2 } else { empty as isize },
            );
            for id in [CHAT, STOP, INPUT, AGENT, MODEL, EFFORT, SEND] {
                let show = match id {
                    CHAT => !empty,
                    STOP => !empty && !linked,
                    _ => !linked,
                };
                ShowWindow(self.ctrl(id), if show { SW_SHOWNA } else { SW_HIDE });
            }
            layout(self.hwnd);
        }
    }
    pub fn focus_input(&self) {
        unsafe {
            SetFocus(self.ctrl(INPUT));
        }
    }
    pub fn first_session(&self) {
        unsafe {
            SendMessageW(self.ctrl(SESSIONS), LB_SETCURSEL, 0, 0);
        }
    }
    pub fn show(&self) {
        unsafe {
            ShowWindow(self.hwnd, SW_SHOW);
            SetFocus(self.ctrl(INPUT));
        }
    }
    pub fn handle(&self) -> usize {
        self.hwnd as usize
    }
    fn ctrl(&self, id: usize) -> HWND {
        unsafe { GetDlgItem(self.hwnd, id as i32) }
    }
    pub fn enable(&self, id: usize, on: bool) {
        unsafe {
            EnableWindow(self.ctrl(id), on.into());
        }
    }
    pub fn text(&self, id: usize, value: &str) {
        unsafe {
            SetWindowTextW(self.ctrl(id), wide(value).as_ptr());
        }
    }
    pub fn prompt(&self) -> String {
        unsafe {
            let c = self.ctrl(INPUT);
            let n = GetWindowTextLengthW(c) + 1;
            let mut data = vec![0; n as usize];
            let len = GetWindowTextW(c, data.as_mut_ptr(), n);
            String::from_utf16_lossy(&data[..len as usize])
        }
    }
    pub fn options(&self, id: usize, labels: &[String], selected: usize) {
        if id == MACHINE {
            self.machines.replace(labels.to_vec());
            self.machine.set(selected);
            self.text(MACHINE, labels.get(selected).map_or("", String::as_str));
            return;
        }
        let (reset, add, select) = (LB_RESETCONTENT, LB_ADDSTRING, LB_SETCURSEL);
        unsafe {
            let c = self.ctrl(id);
            SendMessageW(c, reset, 0, 0);
            for label in labels {
                SendMessageW(c, add, 0, wide(label).as_ptr() as isize);
            }
            SendMessageW(c, select, selected, 0);
        }
    }
    pub fn selected(&self, id: usize) -> usize {
        if id == MACHINE {
            return self.machine.get();
        }
        unsafe { SendMessageW(self.ctrl(id), LB_GETCURSEL, 0, 0) as usize }
    }
    pub fn timer(&self, ms: u32) {
        unsafe {
            SetTimer(self.hwnd, 1, ms, None);
        }
    }
    pub fn next(&self) -> Event {
        unsafe {
            let mut m = MSG::default();
            while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
                if let Some(event) = self.picker_event(&m) {
                    if let Some(e) = event {
                        return e;
                    }
                    continue;
                }
                match m.message {
                    ACTION => return Event::Click(m.wParam),
                    WM_KEYDOWN
                        if m.wParam == b'N' as usize && GetKeyState(VK_CONTROL as i32) < 0 =>
                    {
                        return Event::Click(NEW_SESSION);
                    }
                    READY => return Event::Ready,
                    WM_TIMER
                        if m.hwnd == self.hwnd && m.wParam == 1 && IsIconic(self.hwnd) == 0 =>
                    {
                        return Event::Tick;
                    }
                    WM_KEYDOWN
                        if m.wParam == VK_RETURN as usize
                            && m.hwnd == self.ctrl(INPUT)
                            && GetKeyState(VK_SHIFT as i32) >= 0 =>
                    {
                        if m.lParam & (1 << 30) == 0 {
                            return Event::Click(SEND);
                        }
                        continue;
                    }
                    WM_KEYDOWN if m.wParam == VK_TAB as usize => {
                        let prev = GetKeyState(VK_SHIFT as i32) < 0;
                        SetFocus(GetNextDlgTabItem(self.hwnd, m.hwnd, prev.into()));
                        continue;
                    }
                    _ => {}
                }
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            Event::Quit
        }
    }
}
impl Drop for View {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(self.hwnd) != 0 {
                DestroyWindow(self.hwnd);
            }
            for font in self.fonts {
                DeleteObject(font);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn composer_sends_on_enter_and_ignores_key_repeat() -> Result<()> {
        let ui = View::new()?;
        unsafe {
            PostMessageW(ui.ctrl(INPUT), WM_KEYDOWN, VK_RETURN as usize, 1 << 30);
            PostMessageW(ui.ctrl(INPUT), WM_KEYDOWN, VK_RETURN as usize, 0);
            wake(ui.handle());
            assert_eq!(ui.next(), Event::Click(SEND));
            assert_eq!(ui.next(), Event::Ready);
        }
        Ok(())
    }
    #[test]
    fn stop_is_hidden_on_start_and_posts_a_real_action() -> Result<()> {
        let ui = View::new()?;
        // SAFETY: hidden controls are owned by this test on its GUI thread.
        unsafe {
            let stop = ui.ctrl(STOP);
            assert_eq!(GetWindowLongW(stop, GWL_STYLE) as u32 & WS_VISIBLE, 0);
            ui.mode(false, false);
            assert_ne!(GetWindowLongW(stop, GWL_STYLE) as u32 & WS_VISIBLE, 0);
            SendMessageW(stop, BM_CLICK, 0, 0);
            let mut msg = MSG::default();
            assert_ne!(
                PeekMessageW(&mut msg, ui.hwnd, ACTION, ACTION, PM_REMOVE),
                0
            );
            assert_eq!(msg.wParam, STOP);
        }
        Ok(())
    }
}
