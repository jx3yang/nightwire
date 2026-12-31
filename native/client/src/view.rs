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

fn layout(hwnd: HWND) {
    // SAFETY: called synchronously from the parent window, with live child handles.
    unsafe {
        let mut rect = RECT::default();
        GetClientRect(hwnd, &mut rect);
        let (w, h) = (rect.right, rect.bottom);
        let (p, left, row) = (px(20), px(244), px(32));
        let x = left + 3 * p;
        let right = w - x - p;
        let input = h - p - px(134);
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
        place(BRAND, p, p, left, row);
        place(MACHINE, p, p + px(48), left, px(320));
        place(LABEL, p, p + px(98), left, row);
        place(STOP, p, h - p - row - px(44), left, row);
        place(SESSIONS, p, p + px(125), left, h - 2 * p - px(217));
        place(REFRESH, p, h - p - row, left, row);
        place(TITLE, x, p, right, row);
        place(HEALTH, x, p + px(36), right, px(44));
        place(CHAT, x, p + px(88), right, input - p - px(104));
        place(INPUT, x, input, right, px(86));
        place(STATUS, x, h - p - row, right - px(158), row + px(12));
        place(SEND, w - p - px(150), h - p - row, px(150), row);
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
                if matches!(
                    (id, code),
                    (MACHINE, CBN_SELCHANGE)
                        | (SESSIONS, LBN_SELCHANGE)
                        | (SEND, BN_CLICKED)
                        | (REFRESH, BN_CLICKED)
                ) {
                    PostMessageW(hwnd, ACTION, id, 0);
                }
                0
            }
            WM_CTLCOLORSTATIC if GetDlgCtrlID(l as HWND) != CHAT as i32 => {
                let dc = w as HDC;
                SetBkColor(dc, GetSysColor(COLOR_BTNFACE));
                if !matches!(GetDlgCtrlID(l as HWND) as usize, BRAND | TITLE) {
                    SetTextColor(dc, GetSysColor(COLOR_WINDOWTEXT));
                } else {
                    SetTextColor(dc, GetSysColor(COLOR_HIGHLIGHT));
                }
                GetSysColorBrush(COLOR_BTNFACE) as isize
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
    fonts: [HFONT; 2],
}
#[derive(Debug, PartialEq)]
pub enum Event {
    Click(usize),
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
                hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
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
            let fonts = [font(15, 400), font(21, 600)];
            let view = Self { hwnd, fonts };
            let edit = WS_VSCROLL | WS_BORDER | WS_TABSTOP | (ES_MULTILINE | ES_AUTOVSCROLL) as u32;
            for (id, kind, label, style) in [
                (BRAND, "STATIC", "Nightwire", 0),
                (
                    MACHINE,
                    "COMBOBOX",
                    "",
                    WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
                ),
                (LABEL, "STATIC", "SESSIONS", 0),
                (
                    SESSIONS,
                    "LISTBOX",
                    "",
                    WS_TABSTOP
                        | WS_VSCROLL
                        | WS_BORDER
                        | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32,
                ),
                (STOP, "BUTTON", "Stop + clear queue", WS_TABSTOP),
                (REFRESH, "BUTTON", "Refresh", WS_TABSTOP),
                (TITLE, "STATIC", "Connecting…", 0),
                (HEALTH, "STATIC", "", 0),
                (CHAT, "EDIT", "", edit | ES_READONLY as u32),
                (INPUT, "EDIT", "", edit | ES_WANTRETURN as u32),
                (STATUS, "STATIC", "", 0),
                (SEND, "BUTTON", "Send   Ctrl+Enter", WS_TABSTOP),
            ] {
                let ctrl = CreateWindowExW(
                    0,
                    wide(kind).as_ptr(),
                    wide(label).as_ptr(),
                    style | WS_CHILD | WS_VISIBLE,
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
                SendMessageW(
                    ctrl,
                    WM_SETFONT,
                    fonts[usize::from(matches!(id, BRAND | TITLE))] as usize,
                    0,
                );
            }
            SendMessageW(view.ctrl(INPUT), EM_SETLIMITTEXT, 1_000_000, 0);
            layout(hwnd);
            Ok(view)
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
        let (reset, add, select) = if id == MACHINE {
            (CB_RESETCONTENT, CB_ADDSTRING, CB_SETCURSEL)
        } else {
            (LB_RESETCONTENT, LB_ADDSTRING, LB_SETCURSEL)
        };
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
        unsafe {
            SendMessageW(
                self.ctrl(id),
                if id == MACHINE {
                    CB_GETCURSEL
                } else {
                    LB_GETCURSEL
                },
                0,
                0,
            ) as usize
        }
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
                match m.message {
                    ACTION => return Event::Click(m.wParam),
                    READY => return Event::Ready,
                    WM_TIMER if m.hwnd == self.hwnd && IsIconic(self.hwnd) == 0 => {
                        return Event::Tick;
                    }
                    WM_KEYDOWN
                        if m.wParam == VK_RETURN as usize
                            && m.hwnd == self.ctrl(INPUT)
                            && GetKeyState(VK_CONTROL as i32) < 0 =>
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
