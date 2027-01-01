use crate::{State, Target};
use egui::{Context, Key, Modifiers};
use speech::mic::{Event, Mic};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Default)]
pub struct Voice {
    mic: Option<Mic>,
    hints: Arc<Mutex<Vec<String>>>,
    turn: Option<Turn>,
}

struct Turn {
    target: Target,
    held: bool,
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
            if t.finishing {
                "Transcribing…   Esc to cancel"
            } else if t.held {
                "Listening…   Release F8 to finish   ·   Esc to cancel"
            } else {
                "Listening…   Click the mic to finish   ·   Esc to cancel"
            }
        })
    }
    fn cancel(&mut self) {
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
        let mic = self.voice.mic.get_or_insert_with(|| {
            let client = Mutex::new(speech::Client::new(home));
            Mic::new(move |wav| {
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
        });
        mic.start();
        self.voice.turn = Some(Turn {
            target: self.target.clone(),
            held,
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
                self.voice.turn = None;
                append(&mut self.draft().text, &words);
                self.focus_editor = true;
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
            finishing: false,
            preview: String::new(),
            level: 0.,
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
