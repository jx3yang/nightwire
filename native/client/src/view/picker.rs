//! A modeless in-window list keeps the chat responsive during selection.
use super::*;

impl View {
    pub fn machine_menu(&self) {
        self.menu(MACHINE, &self.machines.borrow(), self.machine.get());
    }
    pub fn machine_selected(&self, index: usize) {
        if let Some(name) = self.machines.borrow().get(index) {
            self.machine.set(index);
            self.text(MACHINE, name);
        }
    }
    pub fn menu(&self, id: usize, options: &[String], current: usize) {
        if options.is_empty() {
            return;
        }
        // SAFETY: both controls are owned by this window. No borrowed strings
        // are retained by the list box (LBS_HASSTRINGS copies each label).
        unsafe {
            let list = self.ctrl(PICKER);
            let button = self.ctrl(id);
            let mut anchor = RECT::default();
            let mut client = RECT::default();
            GetClientRect(self.hwnd, &mut client);
            GetWindowRect(button, &mut anchor);
            MapWindowPoints(null_mut(), self.hwnd, (&mut anchor as *mut RECT).cast(), 2);
            let width = px(match id {
                MODEL => 300,
                MACHINE => 216,
                _ => 180,
            })
            .min(client.right);
            let x = anchor.left.min(client.right - width - px(8)).max(0);
            let room = if id == MACHINE {
                client.bottom - anchor.bottom
            } else {
                anchor.top
            };
            let height =
                px(36) * (options.len() as i32).min(((room - px(16)) / px(36)).clamp(1, 10));
            let y = if id == MACHINE {
                anchor.bottom + px(6)
            } else {
                anchor.top - height - px(6)
            };
            SetWindowLongPtrW(list, GWLP_USERDATA, ((id << 16) | current) as isize);
            SendMessageW(
                list,
                WM_SETFONT,
                SendMessageW(button, WM_GETFONT, 0, 0) as usize,
                0,
            );
            self.options(PICKER, options, current);
            let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, px(22), px(22));
            if SetWindowRgn(list, region, 0) == 0 {
                DeleteObject(region);
            }
            SetWindowPos(list, HWND_TOP, x, y, width, height, SWP_SHOWWINDOW);
            SendMessageW(list, LB_SETCURSEL, current, 0);
            SetFocus(list);
            InvalidateRect(list, null(), 0);
        }
    }

    // None passes through to normal dispatch. Some(None) consumes a dismissal.
    pub(super) fn picker_event(&self, msg: &MSG) -> Option<Option<Event>> {
        unsafe {
            let list = self.ctrl(PICKER);
            if GetWindowLongW(list, GWL_STYLE) as u32 & WS_VISIBLE == 0 {
                return None;
            }
            let trigger = GetWindowLongPtrW(list, GWLP_USERDATA) as usize >> 16;
            let chosen = match msg.message {
                WM_KEYDOWN if msg.wParam == VK_ESCAPE as usize => None,
                WM_KEYDOWN if msg.wParam == VK_RETURN as usize => Some(self.selected(PICKER)),
                WM_LBUTTONDOWN if msg.hwnd == list => {
                    Some(SendMessageW(list, LB_ITEMFROMPOINT, 0, msg.lParam) as usize)
                }
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_NCLBUTTONDOWN | WM_KEYDOWN
                    if msg.message != WM_KEYDOWN
                        || msg.wParam == VK_TAB as usize
                        || (msg.wParam == b'N' as usize && GetKeyState(VK_CONTROL as i32) < 0) =>
                {
                    ShowWindow(list, SW_HIDE);
                    SetFocus(self.ctrl(trigger));
                    return (msg.hwnd == self.ctrl(trigger)).then_some(None);
                }
                _ => return None,
            };
            ShowWindow(list, SW_HIDE);
            SetFocus(self.ctrl(trigger));
            Some(
                chosen
                    .filter(|&i| i < SendMessageW(list, LB_GETCOUNT, 0, 0) as usize)
                    .map(|i| Event::Chosen(trigger, i)),
            )
        }
    }
}

#[test]
fn picker_is_borderless_and_uses_the_trigger_font() -> Result<()> {
    let view = View::new()?;
    view.menu(AGENT, &["Codex".into(), "Claude".into()], 1);
    unsafe {
        let list = view.ctrl(PICKER);
        assert_eq!(
            GetWindowLongW(list, GWL_STYLE) as u32 & (WS_BORDER | WS_DLGFRAME),
            0
        );
        assert_eq!(
            SendMessageW(list, WM_GETFONT, 0, 0),
            SendMessageW(view.ctrl(AGENT), WM_GETFONT, 0, 0)
        );
        assert_eq!(
            view.picker_event(&MSG {
                hwnd: list,
                message: WM_KEYDOWN,
                wParam: VK_RETURN as usize,
                ..Default::default()
            }),
            Some(Some(Event::Chosen(AGENT, 1)))
        );
    }
    Ok(())
}
