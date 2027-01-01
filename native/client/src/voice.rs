use crate::{State, Target};
use egui::{Context, Key, Modifiers};
use speech::mic::{Event, Mic};
mod panel;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Default)]
pub struct Voice {
    mic: Option<Mic>,
    hints: Arc<Mutex<Vec<String>>>,
    turn: Option<Turn>,
    selected: Option<Option<String>>,
    pub panel: Option<panel::Panel>,
}

struct Turn {
    target: Target,
    held: bool,
    pressed_at: Option<f64>,
    send: bool,
    finishing: bool,
    preview: String,
    level: f32,
}

fn append(draft: &mut String, words: &str) {
    let words = words.trim();
    if words.is_empty() {
        return;
    }
    if !draft.is_empty() && !draft.ends_with(char::is_whitespace) {
        draft.push(' ');
    }
    draft.push_str(words);
}

impl Voice {
    fn start_mic(&mut self, home: std::path::PathBuf) -> &mut Mic {
        let selected = self.device().clone();
        let shared = self.hints.clone();
        self.mic.get_or_insert_with(|| {
            let client = Mutex::new(speech::Client::new(home));
            Mic::new_on(selected, move |wav| {
                let req = if wav.is_empty() {
                    serde_json::json!({"op":"load"})
                } else {
                    serde_json::json!({"op":"hear","hints":*shared.lock().unwrap()})
                };
                let response = client.lock().unwrap().ask(&req, &wav).map_err(|_| {
                    "Local speech engine unavailable. Check Speech setup.".to_owned()
                })?;
                if response["ok"] != true {
                    return Err("Local transcription failed. Try again.".into());
                }
                Ok(response["text"].as_str().unwrap_or_default().to_owned())
            })
        })
    }

    pub fn active(&self) -> bool {
        self.turn.is_some()
    }
    pub fn preview(&self, target: &Target, text: &str) -> Option<String> {
        let turn = self.turn.as_ref().filter(|t| &t.target == target)?;
        let mut temp = text.to_owned();
        append(&mut temp, &turn.preview);
        Some(temp)
    }
    pub fn level(&self) -> f32 {
        self.turn.as_ref().map_or(0., |t| t.level)
    }
    pub fn status(&self) -> Option<&'static str> {
        self.turn.as_ref().map(|t| {
            if t.send {
                "Transcribing before sending…   Esc to cancel"
            } else if t.finishing {
                "Transcribing…   Esc to cancel"
            } else if t.held {
                "Listening…   Release F8 to finish   ·   Esc to cancel"
            } else if t.pressed_at.is_some() {
                "Listening…   Release to finish   ·   Esc to cancel"
            } else {
                "Listening…   Click the mic to finish   ·   Esc to cancel"
            }
        })
    }
    fn pointer_released(&mut self, now: f64, dragged: bool) {
        if let Some(start) = self.turn.as_mut().and_then(|t| t.pressed_at.take())
            && (dragged || now - start >= 0.30)
        {
            self.finish();
        }
    }
    pub fn can_submit(&self) -> bool {
        self.turn
            .as_ref()
            .is_some_and(|t| !t.send && !t.held && t.pressed_at.is_none())
    }
    pub fn submit(&mut self) {
        if let Some(turn) = &mut self.turn {
            turn.send = true;
            self.finish();
        }
    }
    pub fn cancel(&mut self) {
        if let Some(m) = &mut self.mic {
            m.cancel();
        }
        self.turn = None;
    }
    fn finish(&mut self) {
        if let Some(t) = &mut self.turn
            && !t.finishing
        {
            t.finishing = true;
            if let Some(m) = &mut self.mic {
                m.stop();
            }
        }
    }
}

impl State {
    pub fn mic_button(&mut self, hit: &egui::Response) {
        let ctx = &hit.ctx;
        let (pressed, released, now) = ctx.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
                i.time,
            )
        });
        if pressed && hit.is_pointer_button_down_on() {
            let starting = !self.voice.active();
            self.dictate(ctx, false);
            if starting && let Some(turn) = &mut self.voice.turn {
                turn.pressed_at = Some(now);
            }
        } else if hit.clicked() && (pressed || !released) {
            // Same-frame tap or keyboard activation. A normal release was handled above.
            self.dictate(ctx, false);
        }
    }
    pub fn dictate(&mut self, ctx: &Context, held: bool) {
        if self.voice.active() {
            self.voice.finish();
            return;
        }
        let home = speech::home();
        if !speech::installed(&home) {
            self.draft().notice =
                "Install local speech first · github.com/jx3yang/speech → setup.ps1".into();
            return;
        }
        let mut hints = Vec::new();
        for name in std::iter::once(self.library.folder(&self.target.1))
            .chain(self.row().map(|r| self.library.title(r)))
            .chain(self.sessions.iter().map(|r| self.library.title(r)))
        {
            if !name.is_empty() && name.len() <= 80 && !hints.iter().any(|v| v == name) {
                hints.push(name.to_owned());
                if hints.len() == 30 {
                    break;
                }
            }
        }
        let shared = self.voice.hints.clone();
        *shared.lock().unwrap() = hints;
        self.voice.start_mic(home).start();
        self.voice.turn = Some(Turn {
            target: self.target.clone(),
            held,
            pressed_at: None,
            send: false,
            finishing: false,
            preview: String::new(),
            level: 0.,
        });
        self.draft().notice.clear();
        ctx.request_repaint();
    }

    fn speech_event(&mut self, event: Event) {
        let Some(turn) = &mut self.voice.turn else {
            return;
        };
        if turn.target != self.target {
            self.voice.cancel();
            return;
        }
        match event {
            Event::Listening => (),
            Event::Preview(words) => turn.preview = words,
            Event::Level(level) => turn.level = level,
            Event::Thinking => turn.finishing = true,
            Event::Final(words) => {
                let send = turn.send;
                self.voice.turn = None;
                append(&mut self.draft().text, &words);
                self.focus_editor = true;
                if send && !words.trim().is_empty() && self.draft().text.trim() != "/clear" {
                    self.write(false);
                }
            }
            Event::Cancelled => self.voice.turn = None,
            Event::Error(message) => {
                self.voice.turn = None;
                self.draft().notice = message;
            }
        }
    }

    pub fn poll_voice(&mut self, ctx: &Context, allowed: bool) {
        if !allowed
            || self.home.open
            || self.row().is_none()
            || self.is_child()
            || self.archive()
            || !ctx.input(|i| i.focused)
            || self
                .voice
                .turn
                .as_ref()
                .is_some_and(|t| t.target != self.target)
            || self.voice.active() && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            if self.voice.active() {
                self.voice.cancel();
            }
            return;
        }
        if !self.voice.active()
            && ctx.input(|i| {
                i.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::Key {
                            key: Key::F8,
                            pressed: true,
                            repeat: false,
                            ..
                        }
                    )
                })
            })
        {
            self.dictate(ctx, true);
        }
        if self.voice.turn.as_ref().is_some_and(|t| t.held) && !ctx.input(|i| i.key_down(Key::F8)) {
            self.voice.finish();
        }
        if let Some((time, dragged)) = ctx.input(|i| {
            (!i.pointer.primary_down()).then(|| (i.time, i.pointer.is_decidedly_dragging()))
        }) {
            self.voice.pointer_released(time, dragged);
        }
        while let Some(event) = self.voice.mic.as_mut().and_then(Mic::poll) {
            self.speech_event(event);
        }
        if self.voice.active() {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn turn(target: Target) -> Turn {
        Turn {
            target,
            held: false,
            pressed_at: Some(1.0),
            send: false,
            finishing: false,
            preview: String::new(),
            level: 0.,
        }
    }
    #[test]
    fn send_waits_for_final_and_never_submits_a_partial_or_empty_result() {
        for words in ["", "final words"] {
            let (mut state, mut jobs) = crate::tests::fixture();
            state.draft().text = "Draft".into();
            state.voice.turn = Some(turn(state.target.clone()));
            state.voice.pointer_released(1.1, false);
            assert!(state.voice.can_submit());
            state.speech_event(Event::Preview("partial".into()));
            state.voice.submit();
            assert!(!state.voice.can_submit());
            assert!(jobs.try_recv().is_err());
            state.speech_event(Event::Final(words.into()));
            state.speech_event(Event::Final("late".into()));
            if !words.is_empty() {
                assert_eq!(jobs.try_recv().unwrap().body["prompt"], "Draft final words");
            }
            assert!(jobs.try_recv().is_err());
        }
    }
    #[test]
    fn hold_finishes_but_tap_latches_until_next_press() {
        let (mut state, _) = crate::tests::fixture();
        for (duration, dragged, finished) in
            [(0.1, false, false), (0.6, false, true), (0.1, true, true)]
        {
            state.voice.turn = Some(turn(state.target.clone()));
            state.voice.pointer_released(1.0 + duration, dragged);
            state.voice.pointer_released(4., false);
            assert_eq!(state.voice.turn.as_ref().unwrap().finishing, finished);
        }
    }
    #[test]
    fn partial_text_is_ephemeral_and_final_never_sends() {
        let (mut state, mut jobs) = crate::tests::fixture();
        state.draft().text = "Please".into();
        state.voice.turn = Some(turn(state.target.clone()));
        state.speech_event(Event::Preview("run".into()));
        state.speech_event(Event::Preview("check".into()));
        assert_eq!(
            state.voice.preview(&state.target, "Please").unwrap(),
            "Please check"
        );
        assert_eq!(state.draft().text, "Please");
        state.speech_event(Event::Final("check this.".into()));
        assert_eq!(state.draft().text, "Please check this.");
        assert!(!state.voice.active());
        assert!(jobs.try_recv().is_err());
    }
    #[test]
    fn cancel_and_navigation_reject_late_text() {
        let (mut state, _) = crate::tests::fixture();
        state.voice.turn = Some(turn(state.target.clone()));
        state.voice.cancel();
        state.speech_event(Event::Final("late".into()));
        assert!(state.draft().text.is_empty());
        state.voice.turn = Some(turn((1, state.target.1.clone())));
        state.speech_event(Event::Final("wrong machine".into()));
        assert!(state.draft().text.is_empty());
    }
}
