//! Invalidate native controls only during a transition. All state belongs to
//! the window thread. No Rust borrow spans a reentrant Win32 call.
use super::*;
use std::{cell::RefCell, collections::HashMap, time::Instant};
use windows_sys::Win32::UI::{
    Controls::WM_MOUSELEAVE,
    Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
};

const TIMER: usize = 0x4e57;
const BUTTON: usize = usize::MAX;
const FADE_MS: f32 = 140.;

#[derive(Default)]
struct Hover {
    target: Option<usize>,
    levels: Vec<(usize, f32)>,
    tick: Option<Instant>,
}

impl Hover {
    fn advance(&mut self, now: Instant) -> bool {
        let Some(last) = self.tick else { return false };
        let step = now.duration_since(last).as_secs_f32() * (1000. / FADE_MS);
        let mut moving = false;
        self.levels.retain_mut(|(row, level)| {
            let active = Some(*row) == self.target;
            *level = (*level + if active { step } else { -step }).clamp(0., 1.);
            moving |= if active { *level < 1. } else { *level > 0. };
            active || *level > 0.
        });
        self.tick = moving.then_some(now);
        moving
    }

    fn change(&mut self, target: Option<usize>, animate: bool, now: Instant) {
        self.advance(now);
        self.target = target;
        self.tick = animate.then_some(now);
        if !animate {
            self.levels.clear();
        }
        if let Some(row) = target
            && !self.levels.iter().any(|&(i, _)| i == row)
        {
            self.levels.push((row, if animate { 0. } else { 1. }));
        }
    }
}

thread_local! {
    static STATES: RefCell<HashMap<HWND, Hover>> = RefCell::new(HashMap::new());
}

pub(super) fn blend(hwnd: HWND, row: Option<usize>, base: u32, hot: u32) -> u32 {
    let t = STATES.with_borrow(|states| {
        states
            .get(&hwnd)
            .and_then(|state| {
                state
                    .levels
                    .iter()
                    .find(|(i, _)| *i == row.unwrap_or(BUTTON))
                    .map(|(_, x)| *x)
            })
            .unwrap_or_default()
    });
    let eased = t * t * (3. - 2. * t);
    let channel = |shift: u32| {
        let a = ((base >> shift) & 255) as f32;
        let b = ((hot >> shift) & 255) as f32;
        (((b - a) * eased + a).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

fn hit(hwnd: HWND, id: usize) -> Option<usize> {
    // SAFETY: all handles belong to this callback's UI thread. A list can
    // return its last item for empty space, so check the actual row bounds.
    unsafe {
        let mut pt = POINT::default();
        if IsWindowEnabled(hwnd) == 0
            || GetCursorPos(&mut pt) == 0
            || WindowFromPoint(pt) != hwnd
            || ScreenToClient(hwnd, &mut pt) == 0
        {
            return None;
        }
        if !matches!(id, SESSIONS | PICKER) {
            return Some(BUTTON);
        }
        let xy = ((pt.y as u16 as usize) << 16) | pt.x as u16 as usize;
        let index = SendMessageW(hwnd, LB_ITEMFROMPOINT, 0, xy as isize) as usize;
        let mut r = RECT::default();
        (index <= 0xffff
            && SendMessageW(hwnd, LB_GETITEMRECT, index, (&mut r as *mut RECT) as isize) >= 0
            && PtInRect(&r, pt) != 0)
            .then_some(index)
    }
}

fn target(hwnd: HWND, row: Option<usize>, immediate: bool) {
    if !immediate && STATES.with_borrow(|s| s.get(&hwnd).and_then(|h| h.target) == row) {
        return;
    }
    // SAFETY: animation preference uses a BOOL output. Timer posts messages
    // only to this control; do not arm it at all with reduced motion enabled.
    unsafe {
        if row.is_some() {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut track);
        }
        let mut enabled = 0i32;
        let animate = !immediate
            && SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                (&mut enabled as *mut i32).cast(),
                0,
            ) != 0
            && enabled != 0
            && SetTimer(hwnd, TIMER, 16, None) != 0;
        STATES.with_borrow_mut(|s| {
            s.entry(hwnd)
                .or_default()
                .change(row, animate, Instant::now())
        });
        if !animate {
            KillTimer(hwnd, TIMER);
            InvalidateRect(hwnd, null(), 0);
        }
    }
}

unsafe extern "system" fn events(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    // SAFETY: the common control owns this subclass through WM_NCDESTROY.
    unsafe {
        match msg {
            WM_NCDESTROY => {
                KillTimer(hwnd, TIMER);
                STATES.with_borrow_mut(|s| s.remove(&hwnd));
                RemoveWindowSubclass(hwnd, Some(events), id);
            }
            WM_TIMER if w == TIMER => {
                if !STATES.with_borrow_mut(|s| {
                    s.get_mut(&hwnd).is_some_and(|h| h.advance(Instant::now()))
                }) {
                    KillTimer(hwnd, TIMER);
                }
                InvalidateRect(hwnd, null(), 0);
                return 0;
            }
            WM_MOUSEMOVE => target(hwnd, hit(hwnd, id), false),
            WM_MOUSELEAVE => target(hwnd, None, false),
            WM_ENABLE | WM_SHOWWINDOW if w == 0 => target(hwnd, None, true),
            LB_RESETCONTENT if matches!(id, SESSIONS | PICKER) => target(hwnd, None, true),
            WM_MOUSEWHEEL | WM_VSCROLL | WM_KEYDOWN if matches!(id, SESSIONS | PICKER) => {
                let result = DefSubclassProc(hwnd, msg, w, l);
                target(hwnd, hit(hwnd, id), false);
                return result;
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, w, l)
    }
}

pub(super) fn install(ctrl: HWND, id: usize) {
    if matches!(
        id,
        MACHINE | SESSIONS | PICKER | REFRESH | SEND | STOP | AGENT | MODEL | EFFORT
    ) {
        // SAFETY: called by View::new on the creating thread.
        unsafe {
            SetWindowSubclass(ctrl, Some(events), id, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn row_crossfade_reverses_and_stops_ticking() {
        let mut h = Hover::default();
        let at = Instant::now();
        let later = |n| at + Duration::from_millis(n);
        h.change(Some(0), true, at);
        assert!(h.advance(later(70)));
        let half = h.levels[0].1;
        assert!((0.49..0.51).contains(&half));
        h.change(Some(1), true, later(70));
        assert!(h.advance(later(105)));
        assert_eq!(h.levels.len(), 2);
        assert!(h.levels[0].1 < half);
        h.change(Some(0), true, later(105));
        assert!(!h.advance(later(300)));
        assert_eq!(h.levels, [(0, 1.)]);
        h.change(None, true, later(310));
        assert!(!h.advance(later(500)));
        assert!(h.levels.is_empty() && h.tick.is_none());
    }

    #[test]
    fn reduced_motion_is_immediate() {
        let mut h = Hover::default();
        h.change(Some(BUTTON), false, Instant::now());
        assert_eq!(h.levels, [(BUTTON, 1.)]);
        assert!(h.tick.is_none());
        h.change(None, false, Instant::now());
        assert!(h.levels.is_empty());
    }
}
