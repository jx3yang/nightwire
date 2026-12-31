//! Keep native text selection, wrapping and scrolling. Only speaker labels
//! receive formatting. Chat content is always passed as plain Unicode text.
use super::*;
use windows_sys::Win32::UI::Controls::{EM_GETSEL, EM_SETSEL};

const EM_SETBKGNDCOLOR: u32 = WM_USER + 67;
const EM_SETCHARFORMAT: u32 = WM_USER + 68;
const EM_GETSCROLLPOS: u32 = WM_USER + 221;
const EM_SETSCROLLPOS: u32 = WM_USER + 222;

#[repr(C)]
#[derive(Default)]
struct CharFormat {
    size: u32,
    mask: u32,
    effects: u32,
    height: i32,
    offset: i32,
    color: u32,
    charset: u8,
    pitch: u8,
    face: [u16; 32],
}

pub(super) fn load() -> bool {
    static LOADED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LOADED.get_or_init(|| unsafe {
        use windows_sys::Win32::System::LibraryLoader::{
            LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
        };
        !LoadLibraryExW(w!("Msftedit.dll"), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32).is_null()
    })
}

fn style(hwnd: HWND, selection: usize, color: u32, bold: bool) {
    let format = CharFormat {
        size: size_of::<CharFormat>() as _,
        mask: 0x40000001,
        effects: bold as u32,
        color: paint::rgb(color),
        ..Default::default()
    };
    unsafe {
        SendMessageW(
            hwnd,
            EM_SETCHARFORMAT,
            selection,
            (&format as *const CharFormat) as isize,
        );
    }
}

pub(super) fn init(hwnd: HWND) {
    unsafe {
        SendMessageW(hwnd, EM_SETBKGNDCOLOR, 0, paint::rgb(paint::BG) as isize);
    }
    style(hwnd, 0, paint::WHITE, false);
}

#[derive(Default)]
pub(crate) struct Conversation {
    pub text: String,
    headers: Vec<(usize, usize, u32)>,
    offset: usize,
}
impl Conversation {
    pub fn push(&mut self, role: &str, body: &str) {
        if body.is_empty() {
            return;
        }
        if !self.text.is_empty() {
            self.text.push_str("\r\n\r\n");
            self.offset += 2;
        }
        let end = self.offset + role.encode_utf16().count();
        let color = match role {
            "You" => 0x79ead4,
            s if s.contains("Claude") => 0xffb181,
            s if s.contains("Koji") => 0xc6a5ff,
            _ => 0x8ec8ff,
        };
        self.headers.push((self.offset, end, color));
        let plain = body.replace("\r\n", "\n").replace('\r', "\n");
        self.offset = end + 1 + plain.encode_utf16().count();
        self.text.push_str(role);
        self.text.push_str("\r\n");
        self.text.push_str(&plain.replace('\n', "\r\n"));
    }
}

impl View {
    pub fn conversation(&self, chat: &Conversation, initial: bool) {
        let hwnd = self.ctrl(CHAT);
        if !load() {
            self.text(CHAT, &chat.text);
            return;
        }
        // SAFETY: RichEdit copies all text, ranges and format data synchronously.
        unsafe {
            let mut pt = POINT::default();
            let mut start = 0u32;
            let mut end = 0u32;
            SendMessageW(
                hwnd,
                EM_GETSEL,
                (&mut start as *mut u32) as usize,
                (&mut end as *mut u32) as isize,
            );
            SendMessageW(hwnd, EM_GETSCROLLPOS, 0, (&mut pt as *mut POINT) as isize);
            let mut info = SCROLLINFO {
                cbSize: size_of::<SCROLLINFO>() as _,
                fMask: SIF_ALL,
                ..Default::default()
            };
            let bottom = initial
                || GetScrollInfo(hwnd, SB_VERT, &mut info) == 0
                || info.nPos + info.nPage as i32 >= info.nMax - 2;
            SendMessageW(hwnd, WM_SETREDRAW, 0, 0);
            self.text(CHAT, &chat.text);
            style(hwnd, 4, paint::WHITE, false);
            for &(from, to, color) in &chat.headers {
                SendMessageW(hwnd, EM_SETSEL, from, to as isize);
                style(hwnd, 1, color, true);
            }
            SendMessageW(hwnd, EM_SETSEL, start as usize, end as isize);
            if bottom {
                SendMessageW(hwnd, WM_VSCROLL, SB_BOTTOM as usize, 0);
            } else {
                SendMessageW(hwnd, EM_SETSCROLLPOS, 0, (&pt as *const POINT) as isize);
            }
            SendMessageW(hwnd, WM_SETREDRAW, 1, 0);
            InvalidateRect(hwnd, null(), 0);
        }
    }
}
