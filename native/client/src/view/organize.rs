use super::*;
use crate::library::Edit;

fn name_field(
    ui: &mut Ui,
    t: &Theme,
    id: &str,
    value: &mut String,
    hint: &str,
) -> egui::text_edit::TextEditOutput {
    let width = ui.available_width();
    let frame = Frame::new()
        .inner_margin(Margin::symmetric(10, 8))
        .corner_radius(9)
        .fill(t.bg.lerp_to_gamma(t.panel, 0.18));
    let field = frame.show(ui, |ui| {
        TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(width - 20.)
            .id_salt(id)
            .frame(false)
            .show(ui)
    });
    let opacity = if field.inner.response.has_focus() {
        0.55
    } else {
        0.20
    };
    ui.painter().rect_stroke(
        field.response.rect,
        9,
        Stroke::new(1_f32, t.accent.gamma_multiply(opacity)),
        StrokeKind::Inside,
    );
    field.inner
}

#[derive(Default)]
pub(super) struct Editor {
    target: Option<Target>,
    moving: Option<String>,
    name: String,
    folder: String,
    create: bool,
    focus: bool,
    error: Option<&'static str>,
}
enum Target {
    Session {
        id: String,
        original: String,
        child: bool,
    },
    Folder(Option<String>),
}
impl Editor {
    pub fn open(&self) -> bool {
        self.target.is_some()
    }
    pub fn session(&mut self, s: &State, row: &Value) {
        let id = field(row, "id");
        if id.is_empty() || id.starts_with("new:") {
            return;
        }
        *self = Self {
            name: s.library.title(row).into(),
            folder: s.library.folder(id).into(),
            focus: true,
            target: Some(Target::Session {
                id: id.into(),
                original: field(row, "name").into(),
                child: !row["parent"].is_null(),
            }),
            ..Default::default()
        };
    }
    pub fn folder(&mut self, name: Option<&str>) {
        *self = Self {
            target: Some(Target::Folder(name.map(str::to_owned))),
            name: name.unwrap_or_default().into(),
            focus: true,
            ..Default::default()
        };
    }
    pub fn folder_for(&mut self, id: String) {
        self.folder(None);
        self.moving = Some(id);
    }
    fn action(&self, s: &State, remove: bool) -> Result<Edit<'_>, &'static str> {
        let name = self.name.trim();
        match self.target.as_ref().unwrap() {
            Target::Session {
                id,
                original,
                child,
            } => {
                if self.create && self.folder.trim().is_empty() {
                    return Err("Enter a folder name.");
                }
                if !self.create
                    && !self.folder.is_empty()
                    && !s.library.folders.contains_key(&self.folder)
                {
                    return Err("Choose a folder.");
                }
                Ok(Edit::Session {
                    id,
                    title: if name == original { "" } else { name },
                    folder: (!child).then_some(&self.folder),
                })
            }
            Target::Folder(None) if self.moving.is_some() => Ok(Edit::Place {
                id: self.moving.as_deref().unwrap(),
                folder: name,
                anchor: None,
                create: true,
            }),
            Target::Folder(Some(old)) if remove => Ok(Edit::Remove(old)),
            Target::Folder(old) => Ok(Edit::Folder {
                old: old.as_deref(),
                name,
            }),
        }
    }
    pub fn show(&mut self, ctx: &Context, s: &mut State, t: &Theme) -> bool {
        let Some(target) = &self.target else {
            return false;
        };
        let mut save = false;
        let mut cancel = false;
        let mut remove = false;
        let heading = match target {
            Target::Session { .. } => "Edit session",
            Target::Folder(None) => "New folder",
            Target::Folder(Some(_)) => "Edit folder",
        };
        let frame = Frame::window(&ctx.style())
            .fill(t.panel)
            .inner_margin(18)
            .corner_radius(17)
            .stroke(Stroke::new(1_f32, t.accent.gamma_multiply(0.23)));
        let modal = Modal::new(Id::new("organize"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width((ctx.content_rect().width() - 68.).clamp(260., 370.));
                ui.horizontal(|ui| {
                    ui.heading(heading);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        cancel = tool(ui, Icon::Close, "Close", MUTED).clicked();
                    });
                });
                let original = match target {
                    Target::Session { original, .. } => Some(original.as_str()),
                    _ => None,
                };
                ui.label(
                    RichText::new(if original.is_some() {
                        "Session name"
                    } else {
                        "Folder name"
                    })
                    .color(MUTED)
                    .size(13.),
                );
                let width = ui.available_width();
                let mut edit = name_field(
                    ui,
                    t,
                    "name",
                    &mut self.name,
                    original.unwrap_or("Folder name"),
                );
                if std::mem::take(&mut self.focus) {
                    edit.response.request_focus();
                    let end = text::CCursor::new(self.name.chars().count());
                    edit.state
                        .cursor
                        .set_char_range(Some(text::CCursorRange::two(text::CCursor::new(0), end)));
                    edit.state.store(ctx, edit.response.id);
                }
                let enter = ui.input(|i| {
                    i.key_pressed(Key::Enter)
                        && !i.events.iter().any(|e| matches!(e, Event::Ime(_)))
                });
                save |= edit.response.lost_focus() && enter;
                if let Target::Session {
                    id,
                    child,
                    original,
                } = target
                {
                    if s.sessions
                        .iter()
                        .find(|r| r["id"] == id.as_str())
                        .is_some_and(|row| s.library.title(row) != original)
                        && ui.small_button("Use original name").clicked()
                    {
                        self.name = original.clone();
                    }
                    if !child {
                        ui.add_space(4.);
                        ui.label(RichText::new("Folder").color(MUTED).size(13.));
                        let folders = s.library.ordered_folders();
                        let mut choices = folders
                            .iter()
                            .map(|s| crate::library::folder_label(s).to_owned())
                            .collect::<Vec<_>>();
                        choices.push("＋ New folder".into());
                        let index = if self.create {
                            choices.len() - 1
                        } else {
                            folders.iter().position(|&s| s == self.folder).unwrap_or(0)
                        };
                        let (r, choice) = ui.allocate_exact_size(vec2(width, 34.), Sense::click());
                        choice.widget_info(|| {
                            WidgetInfo::labeled(WidgetType::ComboBox, true, &choices[index])
                        });
                        let hot = hover(ui, &choice);
                        ui.painter()
                            .rect_filled(r, 8, t.bg.lerp_to_gamma(t.panel, 0.45 * hot));
                        label(
                            ui.painter(),
                            r.shrink2(vec2(12., 0.)),
                            &choices[index],
                            14.,
                            TEXT,
                        );
                        icon(
                            ui.painter(),
                            r.right_center() - vec2(16., 0.),
                            Icon::Down,
                            MUTED,
                        );
                        let choice = choice.on_hover_cursor(CursorIcon::PointingHand);
                        let mut focus_folder = false;
                        if let Some(pick) = popup(ui, &choice, &choices, index, t.accent) {
                            self.create = pick == choices.len() - 1;
                            self.folder = if self.create {
                                String::new()
                            } else {
                                folders[pick].into()
                            };
                            focus_folder = self.create;
                        }
                        if self.create {
                            let response = name_field(
                                ui,
                                t,
                                "new-folder",
                                &mut self.folder,
                                "New folder name",
                            )
                            .response;
                            if focus_folder {
                                response.request_focus();
                            }
                            save |= response.lost_focus() && enter;
                        }
                    } else {
                        ui.label(
                            RichText::new("Subagents stay with their lead session.")
                                .size(12.5)
                                .color(MUTED),
                        );
                    }
                    if !child {
                        let restore = s.library.folder(id).eq_ignore_ascii_case("Archived");
                        if ui
                            .button(if restore {
                                "Restore to Default"
                            } else {
                                "Archive session"
                            })
                            .clicked()
                        {
                            self.folder = if restore {
                                String::new()
                            } else {
                                "Archived".into()
                            };
                            self.create = !restore;
                            save = true;
                        }
                    }
                    ui.label(
                        RichText::new("The original thread keeps its name.")
                            .size(12.5)
                            .color(MUTED),
                    );
                } else if let Some(id) = &self.moving
                    && let Some(row) = s.sessions.iter().find(|r| r["id"] == *id)
                {
                    ui.add(
                        Label::new(
                            RichText::new(format!(
                                "Move “{}” into this folder",
                                s.library.title(row)
                            ))
                            .size(13.)
                            .color(MUTED),
                        )
                        .truncate(),
                    );
                } else if matches!(target, Target::Folder(Some(_))) {
                    ui.label(
                        RichText::new("Removing the folder moves its sessions to Default.")
                            .size(12.5)
                            .color(MUTED),
                    );
                }
                if let Some(error) = self.error {
                    ui.colored_label(Color32::LIGHT_RED, error);
                }
                ui.add_space(3.);
                ui.horizontal(|ui| {
                    if matches!(target, Target::Folder(Some(_))) {
                        remove = ui
                            .add(
                                Button::new(
                                    RichText::new("Remove folder").color(Color32::LIGHT_RED),
                                )
                                .frame(false),
                            )
                            .clicked();
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        save |= ui
                            .add_sized(
                                [86., 32.],
                                Button::new(
                                    RichText::new(if self.moving.is_some() {
                                        "Create and move"
                                    } else if matches!(target, Target::Folder(None)) {
                                        "Create"
                                    } else {
                                        "Save"
                                    })
                                    .color(t.bg),
                                )
                                .fill(t.accent)
                                .corner_radius(8),
                            )
                            .clicked();
                        cancel |= ui
                            .add_sized([70., 32.], Button::new("Cancel").frame(false))
                            .clicked();
                    });
                });
            });
        if cancel || modal.should_close() {
            *self = Self::default();
            s.focus_editor = !s.is_child();
        } else if save || remove {
            match self.action(s, remove).and_then(|change| s.organize(change)) {
                Ok(()) => {
                    *self = Self::default();
                    s.focus_editor = !s.is_child();
                    ctx.request_repaint();
                    return true;
                }
                Err(e) => self.error = Some(e),
            }
        }
        false
    }
}
