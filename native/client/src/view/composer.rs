use super::*;

fn selector(ui: &mut Ui, t: &Theme, s: &mut State, id: usize, width: f32) {
    let name = s.settings.label(id);
    let options = s.settings.options(id);
    let selected = s.settings.selected(id);
    let enabled = options.len() > 1;
    let (r, resp) = ui.allocate_exact_size(
        vec2(width, 31.),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::ComboBox, enabled, &name));
    let mut area = r.shrink2(vec2(10., 0.));
    let p = ui.painter();
    let shade = hover(ui, &resp);
    p.rect_filled(r, 9, t.panel.lerp_to_gamma(t.accent, 0.055 + shade * 0.105));
    p.rect_stroke(
        r,
        9,
        Stroke::new(1_f32, t.accent.gamma_multiply(0.16 + shade * 0.22)),
        StrokeKind::Inside,
    );
    let mark_only = id == AGENT && width < 70.;
    if mark_only {
        agent_mark(
            p,
            r.left_center() + vec2(17., 0.),
            &name.to_ascii_lowercase(),
        );
    } else if id == AGENT {
        p.circle_filled(area.left_center() + vec2(3.5, 0.), 3.5, agent_color(&name));
        area.min.x += 13.;
    }
    if enabled {
        icon(p, area.right_center() - vec2(3., 0.), Icon::Down, MUTED);
        area.max.x -= 15.;
    }
    let caption = if id == EFFORT {
        name.strip_suffix(" effort").unwrap_or(&name)
    } else {
        &name
    };
    if !mark_only {
        label(p, area, caption, 14., TEXT);
    }
    if enabled {
        let resp = resp
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(&name);
        if let Some(i) = popup(ui, &resp, &options, selected, t.accent) {
            s.settings.choose(id, i);
            s.focus_editor = true;
        }
    } else {
        resp.on_hover_text(&name);
    }
}

pub(super) fn submit_key(ui: &Ui, id: Id) -> bool {
    let ime = id.with("ime");
    if !ui.memory(|m| {
        m.has_focus(id)
            && m.top_modal_layer()
                .is_none_or(|layer| layer == ui.layer_id())
    }) {
        ui.data_mut(|d| d.remove::<bool>(ime));
        return false;
    }
    // Enter can commit a Windows IME candidate. Wait for a separate
    // keystroke after composition to submit the resulting message.
    let mut composing = ui.data(|d| d.get_temp::<bool>(ime)).unwrap_or(false);
    let mut suppress = composing;
    let enter = ui.input(|input| {
        let mut enter = false;
        for event in &input.events {
            match event {
                Event::Ime(action) => {
                    suppress = true;
                    composing = matches!(action, ImeEvent::Enabled | ImeEvent::Preedit(_));
                }
                Event::Key {
                    key: Key::Enter,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } if !modifiers.shift && !modifiers.alt => enter = true,
                _ => {}
            }
        }
        enter
    });
    if suppress {
        ui.data_mut(|d| d.insert_temp(ime, composing));
    }
    enter && !suppress && !Popup::is_any_open(ui.ctx())
}

// This row belongs to the composer so it follows a growing draft and stays
// below the activity line, even when the transcript is wider than the editor.
fn settings_bar(ui: &mut Ui, bounds: Rect, s: &mut State, t: &Theme) {
    let mut bar = ui.new_child(
        UiBuilder::new()
            .id_salt("chat settings")
            .max_rect(bounds)
            .layout(Layout::left_to_right(Align::Center)),
    );
    bar.spacing_mut().item_spacing.x = 6.;
    let compact = bounds.width() < 460.;
    if s.is_new() {
        selector(&mut bar, t, s, AGENT, if compact { 52. } else { 101. });
    } else {
        let (r, response) = bar.allocate_exact_size(vec2(31., 31.), Sense::hover());
        let name = s.settings.label(AGENT);
        agent_mark(bar.painter(), r.center(), &name);
        response.on_hover_text(name);
    }
    let measure = |name: &str| {
        ui.fonts_mut(|f| {
            f.layout_no_wrap(name.to_owned(), FontId::proportional(14.), TEXT)
                .size()
                .x
                .ceil()
                + 40.
        })
    };
    let name = s.settings.label(EFFORT);
    let available = bar.available_width() - 6.;
    let effort = measure(name.strip_suffix(" effort").unwrap_or(&name))
        .clamp(86., 172.)
        .min(available * 0.45);
    let model = measure(&s.settings.label(MODEL))
        .clamp(156., 310.)
        .min(available - effort);
    selector(&mut bar, t, s, MODEL, model);
    selector(&mut bar, t, s, EFFORT, effort);
}

const MIN_HEIGHT: f32 = 90.;
const SETTINGS: f32 = 43.;
const TRAY: f32 = 75.;
const FOOTER: f32 = 30.;

fn action_space(s: &State) -> f32 {
    if s.history.owned && !s.service_session() && s.history.steer.is_some() {
        144.
    } else {
        100.
    }
}

pub(super) fn height(ui: &Ui, s: &State, size: Vec2) -> f32 {
    if s.is_child() {
        return 58.;
    }
    let settings = if s.archive() || s.row().is_none() {
        0.
    } else {
        SETTINGS
    };
    let Some(d) = s
        .drafts
        .get(&s.target)
        .filter(|d| !d.text.is_empty() || !d.images.is_empty() || s.voice.active())
    else {
        return settings + MIN_HEIGHT;
    };
    let width = size.x.min(908.) - 27. - action_space(s);
    let max_height = ((size.y - settings) * 0.42).clamp(MIN_HEIGHT, 280.);
    // Match the editor's wrap width. A short draft keeps the composer compact.
    let text_height = ui.fonts_mut(|f| {
        f.layout(
            s.voice
                .preview(&s.target, &d.text)
                .unwrap_or_else(|| d.text.clone()),
            FontId::proportional(15.5),
            TEXT,
            width,
        )
        .size()
        .y
    });
    let pictures = if d.images.is_empty() { 0. } else { TRAY };
    settings + (text_height + FOOTER + 28.).clamp(MIN_HEIGHT, max_height) + pictures
}

pub(super) fn show(ui: &mut Ui, s: &mut State, t: &Theme) {
    let mut full = ui.max_rect().shrink2(vec2(3., 0.));
    if s.is_child() {
        let rect = full.shrink2(vec2(0., 8.));
        t.paint(ui.painter(), rect, "lead", 14.);
        let link = ui
            .interact(rect, ui.id().with("lead"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let name = s.lead().map_or("lead", |v| s.library.title(v));
        icon(
            ui.painter(),
            rect.left_center() + vec2(20., 0.),
            Icon::Back,
            t.accent,
        );
        label(
            ui.painter(),
            rect.shrink2(vec2(42., 0.)),
            &format!("Reply through {name}"),
            14.,
            t.accent,
        );
        if link.on_hover_text("Return to lead   Alt+Left").clicked() {
            s.return_to_lead();
        }
        return;
    }
    if s.row().is_none() {
        return;
    }
    if !s.archive() {
        let row = Rect::from_min_size(full.min, vec2(full.width(), SETTINGS - 8.));
        settings_bar(ui, row, s, t);
        full.min.y += SETTINGS;
    }
    let edit_id = Id::new(("edit", &s.target));
    let writing = s.draft().writing;
    let mut rect = full;
    rect.max.y -= FOOTER;
    t.paint(ui.painter(), rect, "composer", 19.);
    let has_images = !s.draft().images.is_empty();
    if has_images {
        let bounds = Rect::from_min_size(rect.min + vec2(12., 7.), vec2(rect.width() - 24., 72.));
        let mut tray = panel(ui, bounds, "attachment tray");
        crate::pictures::tray(&mut tray, &mut s.draft().images, t);
    }
    let tray = if has_images { TRAY } else { 0. };
    let inset = if rect.height() - tray <= MIN_HEIGHT - FOOTER {
        19.
    } else {
        12.
    };
    let field_rect = Rect::from_min_max(
        rect.min + vec2(16., tray + inset),
        rect.right_bottom() - vec2(action_space(s), 12.),
    );
    let mut editor = ui.new_child(UiBuilder::new().max_rect(field_rect).id_salt("composer"));
    editor.set_clip_rect(ui.clip_rect().intersect(field_rect.expand(2.)));
    let mut send = false;
    let mut preview = s.voice.preview(&s.target, &s.drafts[&s.target].text);
    let dictating = preview.is_some();
    let focus = std::mem::take(&mut s.focus_editor);
    let hint = if s.history.steer.is_some() {
        "Steer this turn…"
    } else if s.is_new() {
        "What would you like to work on?"
    } else {
        "Write a message…"
    };
    let response = ScrollArea::vertical()
        .id_salt(edit_id)
        .stick_to_bottom(dictating)
        .auto_shrink([false, false])
        .show(&mut editor, |ui| {
            send = !dictating && submit_key(ui, edit_id) && !writing;
            let width = ui.available_width() - 5.;
            ui.add(
                TextEdit::multiline(preview.as_mut().unwrap_or_else(|| &mut s.draft().text))
                    .interactive(!dictating)
                    .id(edit_id)
                    .hint_text(hint)
                    .desired_width(width)
                    .desired_rows(1)
                    .font(FontId::proportional(15.5))
                    .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter))
                    .frame(false)
                    .margin(0.),
            )
        })
        .inner;
    if focus {
        response.request_focus();
    }
    crate::fonts::observe(ui.ctx(), &s.draft().text);
    let focused = response.has_focus();
    let prefix = s.draft().text.to_ascii_lowercase();
    if !writing && !dictating && !s.is_new() && prefix.starts_with('/') {
        let choices = [
            ("/clear", "Start fresh, keep history"),
            ("/resend", "Show the latest reply again"),
        ];
        if choices.iter().any(|(name, _)| name.starts_with(&prefix)) {
            Area::new(edit_id.with("commands"))
                .order(Order::Foreground)
                .pivot(Align2::LEFT_BOTTOM)
                .fixed_pos(rect.left_top() - vec2(0., 5.))
                .show(ui.ctx(), |ui| {
                    Frame::popup(ui.style()).show(ui, |ui| {
                        ui.vertical(|ui| {
                            for (name, hint) in choices {
                                if name.starts_with(&prefix)
                                    && ui
                                        .selectable_label(false, format!("{name}    {hint}"))
                                        .clicked()
                                {
                                    s.draft().text = name.into();
                                    send = true;
                                }
                            }
                        });
                    });
                });
        }
    }
    let focus_alpha = ui
        .ctx()
        .animate_bool_with_time(edit_id.with("border"), focused, 0.14);
    ui.painter().rect_stroke(
        rect.shrink(1.),
        18,
        Stroke::new(1_f32, t.accent.gamma_multiply(0.17 + 0.35 * focus_alpha)),
        StrokeKind::Inside,
    );
    let running = s.history.owned && !s.service_session();
    let steering = s.history.steer.is_some() || (s.service_session() && s.active());
    let replay = s.draft().text.trim().eq_ignore_ascii_case("/resend");
    let show_send = !running || steering || replay;
    let action = |stop: bool, enabled: bool, offset: f32, title: &str| {
        let rect = Rect::from_center_size(
            rect.right_bottom() - vec2(30. + offset, 30.),
            Vec2::splat(36.),
        );
        let r = ui.interact(
            rect,
            ui.id().with(if stop { "stop" } else { "submit" }),
            if enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let hot = hover(ui, &r);
        let accent = if stop {
            Color32::from_rgb(255, 158, 157)
        } else {
            t.accent
        };
        ui.painter().circle_filled(
            rect.center(),
            17. + hot,
            if enabled {
                accent.lerp_to_gamma(Color32::WHITE, hot * 0.28)
            } else {
                accent.gamma_multiply(0.32)
            },
        );
        icon(
            ui.painter(),
            rect.center(),
            if stop { Icon::Stop } else { Icon::Arrow },
            if enabled {
                t.bg
            } else {
                TEXT.gamma_multiply(0.72)
            },
        );
        r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, title));
        enabled
            && r.on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(title)
                .clicked()
    };
    let stop = running
        && action(
            true,
            !writing,
            if show_send { 44. } else { 0. },
            "Stop desktop turn",
        );
    let enabled = !writing
        && (replay || s.can_send())
        && s.draft().loading == 0
        && if dictating {
            s.voice.can_submit()
        } else {
            s.draft().has_content()
        };
    if show_send {
        send |= action(
            false,
            enabled,
            0.,
            if dictating {
                "Finish dictation and send"
            } else if steering {
                "Steer current turn   Enter"
            } else {
                "Send   Enter"
            },
        );
    }
    if !s.archive() {
        let center = rect.right_bottom() - vec2(action_space(s) - 12., 30.);
        let hit = ui.interact(
            Rect::from_center_size(center, Vec2::splat(34.)),
            ui.id().with("dictate"),
            Sense::click(),
        );
        let ink = if dictating { LIVE } else { t.accent };
        let p = ui.painter();
        p.circle_filled(
            center,
            16. + s.voice.level() * 2.,
            ink.gamma_multiply(if dictating {
                0.22
            } else {
                0.06 + hover(ui, &hit) * 0.1
            }),
        );
        let stroke = Stroke::new(1.6_f32, ink);
        p.rect_stroke(
            Rect::from_center_size(center - vec2(0., 3.), vec2(7., 12.)),
            4,
            stroke,
            StrokeKind::Inside,
        );
        p.add(Shape::line(
            (0..=16)
                .map(|i| {
                    let a = i as f32 * std::f32::consts::PI / 16.;
                    center + vec2(6.4 * a.cos(), 6.4 * a.sin() - 1.)
                })
                .collect(),
            stroke,
        ));
        p.line_segment([center + vec2(0., 5.), center + vec2(0., 9.)], stroke);
        let title = if dictating {
            "Finish dictation"
        } else {
            "Click to toggle · Hold mic or F8 to dictate"
        };
        hit.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, title));
        s.mic_button(&hit);
        hit.on_hover_text(title)
            .on_hover_cursor(CursorIcon::PointingHand);
    }
    if stop {
        s.voice.cancel();
        s.write(true);
    } else if send && enabled && dictating {
        s.voice.submit();
    } else if send && enabled {
        s.write(stop);
        // The timeline has already painted this frame. Show the local echo
        // immediately, even when the host hasn't replied yet.
        ui.ctx().request_repaint();
    }
    let note = Rect::from_min_max(
        rect.left_bottom() + vec2(8., 1.),
        full.right_bottom() - vec2(8., 0.),
    );
    let active = s.active();
    let elsewhere = s.status() == "External";
    let online = s.online;
    let loading = s.draft().loading > 0;
    let receipt = s.history.followup;
    let question = s.history.question.is_some();
    let archive = s.archive();
    let koji = s.row().is_some_and(|r| r["agent"] == "koji");
    let status = s.voice.status();
    let notice = &s.draft().notice;
    let msg = if let Some(status) = status {
        status
    } else if loading {
        "Preparing images…"
    } else if !notice.is_empty() {
        notice.as_str()
    } else if !online {
        "Host offline   ·   Drafts stay here while reconnecting"
    } else if archive {
        "Update this PC’s desktop host to continue this session"
    } else if elsewhere {
        "Open in another client   ·   Close it there to continue here"
    } else if question {
        "Follow-ups wait for your answer to Codex"
    } else if let Some(receipt) = receipt {
        receipt
    } else if steering {
        "Enter to steer this turn   ·   Shift + Enter for a new line"
    } else if running && koji {
        "Koji accepts follow-ups after this turn"
    } else if running {
        "Working   ·   This host hasn’t enabled steering for this turn"
    } else if active {
        "Active in another client   ·   Keep your draft here until it finishes"
    } else {
        if note.width() > 405. {
            "Enter to send     Shift + Enter for a new line     Ctrl + V to paste an image"
        } else {
            "Enter to send     Shift + Enter for a new line"
        }
    };
    label(
        ui.painter(),
        note,
        msg,
        12.,
        if notice.is_empty() && online {
            MUTED
        } else {
            t.accent
        },
    );
    if !notice.is_empty() {
        ui.interact(note, ui.id().with("notice"), Sense::hover())
            .on_hover_text(msg);
    }
}
