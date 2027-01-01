use super::{Duration, Event, Mic, Voice};
use egui::{Button, ComboBox, ProgressBar, Ui};
use std::thread::JoinHandle;

type Devices = Vec<(String, String)>;
#[derive(Default)]
pub struct Panel {
    inputs: Devices,
    scan: Option<JoinHandle<Result<Devices, &'static str>>>,
    listening: bool,
    finishing: bool,
    level: f32,
    text: String,
}

impl Panel {
    fn event(&mut self, e: Event) {
        match e {
            Event::Listening => (),
            Event::Level(n) => self.level = n,
            Event::Thinking => self.finishing = true,
            Event::Preview(words) => self.text = words,
            Event::Final(words) | Event::Error(words) => {
                self.text = words;
                self.listening = false;
            }
            Event::Cancelled => self.listening = false,
        }
    }
}

fn path() -> std::io::Result<std::path::PathBuf> {
    Ok(nightwire_mesh::config::root()
        .map_err(std::io::Error::other)?
        .join("microphone.json"))
}
impl Voice {
    pub(super) fn device(&mut self) -> &Option<String> {
        self.selected.get_or_insert_with(|| {
            let bytes = std::fs::read(path().ok()?).ok()?;
            serde_json::from_slice(&bytes).ok()?
        })
    }
    pub fn open_panel(&mut self) {
        self.cancel();
        self.panel = Some(Panel {
            scan: Some(std::thread::spawn(speech::mic::inputs)),
            ..Default::default()
        });
    }
    pub fn close_panel(&mut self) {
        if self.panel.take().is_some() {
            self.cancel();
        }
    }
    pub fn show_panel(&mut self, ui: &mut Ui) {
        let Some(mut panel) = self.panel.take() else {
            return;
        };
        if panel.scan.as_ref().is_some_and(|h| h.is_finished()) {
            match panel.scan.take().unwrap().join() {
                Ok(Ok(inputs)) => panel.inputs = inputs,
                _ => panel.text = "Could not list inputs. Try Refresh.".into(),
            }
        }
        if panel.listening && !ui.input(|i| i.focused) {
            self.cancel();
            panel.listening = false;
            panel.text = "Test cancelled.".into();
        }
        while let Some(e) = self.mic.as_mut().and_then(Mic::poll) {
            panel.event(e);
        }
        ui.add_space(10.);
        ui.label("Input on this PC");
        let mut choice = self.device().clone();
        let default = "Windows default (communications)";
        let label = match &choice {
            None => default,
            Some(id) => panel
                .inputs
                .iter()
                .find(|(key, _)| key == id)
                .map_or("Selected microphone unavailable", |(_, name)| name.as_str()),
        };
        ui.add_enabled_ui(!panel.listening && panel.scan.is_none(), |ui| {
            ComboBox::from_id_salt("microphone-input")
                .width(ui.available_width())
                .truncate()
                .selected_text(label)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut choice, None, default);
                    for (id, name) in &panel.inputs {
                        ui.selectable_value(&mut choice, Some(id.clone()), name);
                    }
                });
        });
        if choice != *self.device() {
            self.mic = None;
            panel.text.clear();
            if path()
                .and_then(|p| std::fs::write(p, serde_json::to_vec(&choice)?))
                .is_err()
            {
                panel.text = "Could not save selection. Applies to this window only.".into();
            }
            self.selected = Some(choice);
        }
        ui.add_space(10.);
        ui.horizontal(|ui| {
            let button = if !panel.listening {
                "Test microphone"
            } else if panel.finishing {
                "Transcribing…"
            } else {
                "Finish test"
            };
            if ui
                .add_enabled(!panel.listening || !panel.finishing, Button::new(button))
                .clicked()
            {
                if panel.listening {
                    if let Some(mic) = self.mic.as_mut() {
                        mic.stop();
                    }
                    panel.finishing = true;
                } else if speech::installed(&speech::home()) {
                    self.hints.lock().unwrap().clear();
                    self.start_mic(speech::home()).start();
                    panel.listening = true;
                    panel.finishing = false;
                    panel.text.clear();
                } else {
                    panel.text = "Install Speech with setup.ps1 to test dictation.".into();
                }
            }
            if ui
                .add_enabled(
                    !panel.listening && panel.scan.is_none(),
                    Button::new("Refresh"),
                )
                .clicked()
            {
                panel.scan = Some(std::thread::spawn(speech::mic::inputs));
            }
        });
        if !panel.listening {
            panel.level = 0.;
        }
        ui.add(ProgressBar::new(panel.level).desired_height(7.));
        ui.small(
            "Speak a few words, then finish the test. Nothing is sent or added to your draft.",
        );
        egui::ScrollArea::vertical()
            .max_height(130.)
            .show(ui, |ui| {
                ui.label(&panel.text);
            });
        if panel.listening || panel.scan.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(40));
        }
        self.panel = Some(panel);
    }
}

#[test]
fn settings_sample_never_edits_or_sends_a_draft() {
    let (mut state, mut jobs) = crate::tests::fixture();
    state.draft().text = "original".into();
    let mut panel = Panel {
        listening: true,
        ..Default::default()
    };
    panel.event(Event::Level(0.7));
    assert_eq!(panel.level, 0.7);
    panel.event(Event::Preview("one".into()));
    panel.event(Event::Final("one two".into()));
    assert_eq!(panel.text, "one two");
    assert!(!panel.listening);
    state.voice.panel = Some(panel);
    state.voice.close_panel();
    assert_eq!(state.draft().text, "original");
    assert!(jobs.try_recv().is_err());
}
