use super::*;
use windows_sys::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED};
pub(super) const BG: u32 = 0x0d141e;
pub(super) const SIDE: u32 = 0x141f2c;
pub(super) const PANEL: u32 = 0x1c2d3c;
pub(super) const POPUP: u32 = 0x203344;
pub(super) const WHITE: u32 = 0xeff3fa;
pub(super) const MUTED: u32 = 0x9aa9bd;
const GREEN: u32 = 0x74e5c2;
const LINE: u32 = 0x2b3441;
pub(super) fn rgb(c: u32) -> u32 {
    c.swap_bytes() >> 8
}

fn fill(dc: HDC, r: RECT, c: u32) {
    unsafe {
        SetDCBrushColor(dc, rgb(c));
        FillRect(dc, &r, GetStockObject(DC_BRUSH) as HBRUSH);
    }
}
fn card(dc: HDC, r: RECT, c: u32, radius: i32) {
    unsafe {
        let pen = SelectObject(dc, GetStockObject(NULL_PEN));
        let brush = SelectObject(dc, GetStockObject(DC_BRUSH));
        SetDCBrushColor(dc, rgb(c));
        RoundRect(
            dc,
            r.left,
            r.top,
            r.right + 1,
            r.bottom + 1,
            px(radius * 2),
            px(radius * 2),
        );
        SelectObject(dc, pen);
        SelectObject(dc, brush);
    }
}
// Cool rim light and a translucent-looking tint, drawn only on invalidation.
fn glass(dc: HDC, mut r: RECT, c: u32, radius: i32) {
    let tint = |amount: u32| {
        let mix =
            |shift: u32| ((((c >> shift) & 255) * (256 - amount) + 255 * amount) >> 8) << shift;
        mix(16) | mix(8) | mix(0)
    };
    card(dc, r, tint(40), radius);
    unsafe {
        InflateRect(&mut r, -1, -1);
        let old = SaveDC(dc);
        let d = px(radius * 2) - 2;
        let clip = CreateRoundRectRgn(r.left, r.top, r.right + 1, r.bottom + 1, d, d);
        ExtSelectClipRgn(dc, clip, RGN_AND);
        DeleteObject(clip);
        let vertex = |x, y, color: u32| TRIVERTEX {
            x,
            y,
            Red: (color >> 8) as u16 & 0xff00,
            Green: color as u16 & 0xff00,
            Blue: (color << 8) as u16,
            Alpha: 0xffff,
        };
        let vertices = [
            vertex(r.left, r.top, tint(16)),
            vertex(r.right, r.bottom, c),
        ];
        let mesh = GRADIENT_RECT {
            UpperLeft: 0,
            LowerRight: 1,
        };
        GdiGradientFill(
            dc,
            vertices.as_ptr(),
            2,
            (&mesh as *const GRADIENT_RECT).cast(),
            1,
            GRADIENT_FILL_RECT_V,
        );
        RestoreDC(dc, old);
    }
}
fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}
fn text(dc: HDC, mut r: RECT, s: &str, c: u32, center: bool) {
    unsafe {
        SetTextColor(dc, rgb(c));
        SetBkMode(dc, TRANSPARENT as i32);
        DrawTextW(
            dc,
            wide(s).as_ptr(),
            -1,
            &mut r,
            DT_SINGLELINE
                | DT_VCENTER
                | DT_END_ELLIPSIS
                | DT_NOPREFIX
                | if center { DT_CENTER } else { DT_LEFT },
        );
    }
}
fn label(window: HWND) -> String {
    unsafe {
        let mut buf = [0; 256];
        let len = GetWindowTextW(window, buf.as_mut_ptr(), 256);
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

// Pixel landscape drawn only when the empty view needs repainting.
fn landscape(dc: HDC, cx: i32, cy: i32) {
    let dot = |x: i32, y: i32, w: i32, h: i32, color: u32| {
        let at = |n: i32| px(n * 2);
        fill(
            dc,
            rect(cx + at(x), cy + at(y), at(x + w) - at(x), at(y + h) - at(y)),
            color,
        );
    };
    for n in 0..58 {
        let x = (n * 47) % 144 - 72;
        let y = (n * n * 7 + 13 * n) % 35 - 28;
        dot(x, y, 1, 1, if n % 5 == 0 { 0xa5decf } else { 0x435364 });
    }
    for (x, y) in [(-42, -21), (37, -14), (55, -25), (-21, -8)] {
        dot(x - 1, y, 3, 1, GREEN);
        dot(x, y - 1, 1, 3, GREEN);
    }
    for y in -11i32..=11 {
        let half = ((131 - y * y) as f64).sqrt() as i32;
        dot(5 - half, y - 10, half * 2 + 1, 1, 0x91edd2);
        let cut = 112 - (y + 4) * (y + 4);
        if cut > 0 {
            let a = (cut as f64).sqrt() as i32;
            dot(10 - a, y - 10, 2 * a + 1, 1, BG);
        }
    }
    for x in -73i32..=73 {
        let peak = |mid: i32, high: i32| high - (x - mid).abs() * 3 / 4;
        let back = peak(-24, 22)
            .max(peak(26, 19))
            .max(peak(-5, 12))
            .max(peak(43, 14));
        if back > 0 {
            dot(
                x,
                14 - back,
                1,
                back,
                if x < -24 || (0..26).contains(&x) {
                    0x365a71
                } else {
                    0x283d53
                },
            );
        }
        let ridge = peak(-44, 18)
            .max(peak(46, 16))
            .max(peak(-15, 9))
            .max(peak(15, 7));
        if ridge > 0 {
            dot(x, 15 - ridge, 1, ridge, 0x22746e);
        }
        let shore = peak(-54, 13)
            .max(peak(55, 12))
            .max(peak(35, 6))
            .max(peak(-34, 7));
        if shore > 0 {
            dot(x, 16 - shore, 1, shore, 0x194449);
        }
    }
    for i in 0..7 {
        dot(-61 + i * 7, 16 + i * 2, 122 - i * 14, 1, 0x213944);
        dot(
            1 + i % 3,
            16 + i * 2,
            10 - i,
            1,
            if i < 3 { GREEN } else { 0x418880 },
        );
    }
}
pub(super) fn background(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        let mut r = RECT::default();
        GetClientRect(hwnd, &mut r);
        let (w, h) = (r.right, r.bottom);
        let side = px(248);
        fill(dc, r, BG);
        fill(dc, rect(0, 0, side, h), SIDE);
        fill(dc, rect(side, 0, 1, h), LINE);
        fill(dc, rect(side, px(83), w - side, 1), LINE);
        let (x, width) = column(w);
        let box_y = h - px(146);
        let mode = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
        if mode != 2 {
            let focused = GetFocus() == GetDlgItem(hwnd, INPUT as i32);
            card(
                dc,
                rect(x, box_y, width, px(122)),
                if focused { 0x5fbcaf } else { 0x42596c },
                17,
            );
            card(
                dc,
                rect(x + 1, box_y + 1, width - 2, px(122) - 2),
                PANEL,
                16,
            );
        }
        // Geometric Nightwire mark.
        let mark = |x, y, w, h| fill(dc, rect(px(x), px(y), px(w), px(h)), GREEN);
        mark(22, 24, 5, 23);
        mark(40, 31, 5, 16);
        for i in 0..18 {
            mark(23 + i, 24 + i, 5, 5);
        }
        mark(42, 20, 2, 8);
        mark(39, 23, 8, 2);
        let old = SelectObject(
            dc,
            SendMessageW(GetDlgItem(hwnd, LABEL as i32), WM_GETFONT, 0, 0) as HGDIOBJ,
        );
        if mode != 2 && width >= px(700) {
            text(
                dc,
                rect(x + width - px(236), h - px(72), px(120), px(36)),
                "Shift + ↵  newline",
                MUTED,
                true,
            );
        }
        if mode == 1 {
            let mid = (px(84) + box_y) / 2;
            let cx = x + width / 2;
            if box_y > px(284) {
                landscape(dc, cx, mid - px(36));
            }
            let y = if box_y > px(284) {
                mid + px(41)
            } else {
                mid - px(35)
            };
            let hero = CreateFontW(
                -px(27),
                0,
                0,
                0,
                600,
                0,
                0,
                0,
                1,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                w!("Segoe UI"),
            );
            SelectObject(dc, hero);
            text(
                dc,
                rect(x, y, width, px(40)),
                "What are we building?",
                WHITE,
                true,
            );
            SelectObject(
                dc,
                SendMessageW(GetDlgItem(hwnd, INPUT as i32), WM_GETFONT, 0, 0) as HGDIOBJ,
            );
            DeleteObject(hero);
            text(
                dc,
                rect(x, y + px(43), width, px(24)),
                "Send a message to start this session.",
                MUTED,
                true,
            );
        }
        SelectObject(dc, old);
        EndPaint(hwnd, &ps);
    }
}
pub(super) fn draw(item: &DRAWITEMSTRUCT) {
    unsafe {
        let id = item.CtlID as usize;
        let dc = item.hDC;
        let mut r = item.rcItem;
        let old = SaveDC(dc);
        SelectObject(dc, SendMessageW(item.hwndItem, WM_GETFONT, 0, 0) as HGDIOBJ);
        let selected = item.itemState & ODS_SELECTED != 0;
        let focus = item.itemState & ODS_FOCUS != 0;
        fill(
            dc,
            r,
            if matches!(id, SEND | AGENT | MODEL | EFFORT) {
                PANEL
            } else if id == PICKER {
                POPUP
            } else if id == STOP {
                BG
            } else {
                SIDE
            },
        );
        if matches!(id, SESSIONS | PICKER) && item.itemID != u32::MAX {
            let index = item.itemID as usize;
            let n = SendMessageW(item.hwndItem, LB_GETTEXTLEN, index, 0);
            if n >= 0 {
                let mut buf = vec![0; n as usize + 1];
                SendMessageW(item.hwndItem, LB_GETTEXT, index, buf.as_mut_ptr() as isize);
                let line = String::from_utf16_lossy(&buf[..n as usize]);
                if id == PICKER {
                    let checked = (GetWindowLongPtrW(item.hwndItem, GWLP_USERDATA) as usize
                        & 0xffff)
                        == index;
                    InflateRect(&mut r, -px(4), -px(2));
                    let base = if selected { 0x304b5b } else { POPUP };
                    let color = hover::blend(item.hwndItem, Some(index), base, 0x415d70);
                    if color != POPUP {
                        glass(dc, r, color, 8);
                    }
                    if checked {
                        text(
                            dc,
                            rect(r.left + px(4), r.top, px(24), r.bottom - r.top),
                            "✓",
                            GREEN,
                            true,
                        );
                    }
                    r.left += px(32);
                    r.right -= px(8);
                    text(dc, r, &line, if checked { GREEN } else { WHITE }, false);
                    RestoreDC(dc, old);
                    return;
                }
                let (agent, name) = line.split_once("   ·   ").unwrap_or(("", &line));
                let color = match agent {
                    "codex" => 0x83baff,
                    "claude" => 0xffab72,
                    "koji" => 0xc29bff,
                    _ => GREEN,
                };
                r.top += px(2);
                r.bottom -= px(2);
                let base = if selected {
                    if focus { 0x304352 } else { 0x283440 }
                } else {
                    SIDE
                };
                card(
                    dc,
                    r,
                    hover::blend(item.hwndItem, Some(index), base, 0x384859),
                    8,
                );
                if agent == "new" {
                    text(
                        dc,
                        rect(r.right - px(64), r.top, px(56), r.bottom - r.top),
                        "Ctrl+N",
                        MUTED,
                        true,
                    );
                    text(
                        dc,
                        rect(px(6), r.top, px(32), r.bottom - r.top),
                        "+",
                        GREEN,
                        true,
                    );
                    r.left += px(42);
                    text(dc, r, name, WHITE, false);
                    RestoreDC(dc, old);
                    return;
                }
                let cy = (r.top + r.bottom) / 2;
                for i in -6i32..=6 {
                    let half = 6 - i.abs();
                    fill(
                        dc,
                        rect(
                            px(21 - half),
                            cy + px(i),
                            px(2 * half + 1),
                            px(i + 1) - px(i),
                        ),
                        color,
                    );
                }
                r.left += px(42);
                r.right -= px(12);
                text(dc, r, name, if selected { WHITE } else { 0xc3cdda }, false);
            }
        } else if !matches!(id, SESSIONS | PICKER) {
            let c = if id == SEND {
                if selected || item.itemState & ODS_DISABLED != 0 {
                    0x55b69e
                } else if focus {
                    0xb8ffed
                } else {
                    GREEN
                }
            } else if selected || focus {
                0x36566b
            } else {
                PANEL
            };
            let setting = matches!(id, AGENT | MODEL | EFFORT);
            let c = if setting && !selected && !focus {
                0x253a4b
            } else {
                c
            };
            let hot = match id {
                SEND => 0xa0f6dc,
                STOP => 0x54313c,
                _ => 0x3d4a5c,
            };
            let enabled = item.itemState & ODS_DISABLED == 0;
            glass(
                dc,
                r,
                if selected || !enabled {
                    c
                } else {
                    hover::blend(item.hwndItem, None, c, hot)
                },
                8,
            );
            let caption = label(item.hwndItem);
            if setting {
                if id == AGENT {
                    let color = match caption.to_ascii_lowercase().as_str() {
                        "claude" => 0xffab72,
                        "koji" => 0xc29bff,
                        _ => 0x83baff,
                    };
                    card(dc, rect(px(10), px(14), px(8), px(8)), color, 4);
                    r.left += px(12);
                }
                if enabled {
                    text(
                        dc,
                        rect(r.right - px(24), r.top, px(20), r.bottom - px(4)),
                        "⌄",
                        MUTED,
                        true,
                    );
                    r.right -= px(16);
                }
                InflateRect(&mut r, -px(4), 0);
            }
            if id == MACHINE {
                let m = (r.top + r.bottom) / 2;
                card(dc, rect(px(15), m - px(5), px(10), px(10)), 0x7d92ad, 3);
                text(
                    dc,
                    rect(r.right - px(30), r.top, px(20), r.bottom),
                    "⌄",
                    MUTED,
                    true,
                );
                r.left += px(37);
                r.right -= px(32);
            }
            text(
                dc,
                r,
                &caption,
                match id {
                    SEND => 0x0c2c26,
                    STOP => 0xffaaa6,
                    _ => WHITE,
                },
                id != MACHINE,
            );
        }
        RestoreDC(dc, old);
    }
}
