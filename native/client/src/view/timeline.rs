use super::*;
use crate::history::Message;
use crate::markdown;

// A message uses the same inset and colored header as Reality Marble's
// conversation reader. Right-align and tint the author's side independently.
fn card(
    ui: &mut Ui,
    message: &Message,
    t: &Theme,
    raw: bool,
    suggest: bool,
    reply: &mut Option<question::Reply>,
    chosen: Option<&crate::history::DraftReplies>,
) {
    crate::fonts::observe(ui.ctx(), &message.text);
    let user = message.role == "You";
    let width = ui.available_width();
    let ink = if user {
        t.accent
    } else {
        agent_color(&message.role)
    };
    let small = user
        && message.text.len() < 260
        && message.uploads.is_empty()
        && message.pictures.is_empty();
    let preferred = if small {
        ui.fonts_mut(|f| {
            message
                .text
                .lines()
                .map(|s| {
                    f.layout_no_wrap(s.to_owned(), FontId::proportional(15.), TEXT)
                        .size()
                        .x
                })
                .fold(0., f32::max)
        }) + 38.
    } else {
        width
    };
    let body = if user {
        preferred.max(244.).min(width * 0.83)
    } else {
        width * 0.92
    };
    let x = if user { width - body } else { 0. };
    let y = ui.next_widget_position().y;
    let p = ui.painter().clone();
    let frame = p.add(Shape::Noop);
    let left = ui.next_widget_position().x + x;
    let top = pos2(left, y);
    let header = Rect::from_min_size(top + vec2(14., 6.), vec2(body - 28., 28.));
    let content = Rect::from_min_max(
        top + vec2(15., 38.),
        pos2(left + body - 15., ui.max_rect().max.y.max(y + 41.)),
    );
    let mut inside = ui.new_child(
        UiBuilder::new()
            .max_rect(content)
            .layout(Layout::top_down(Align::Min)),
    );
    inside.set_width(content.width());
    inside.spacing_mut().item_spacing.y = 6.;
    if message.text.is_empty() {
        // An image-only message needs no empty text line.
    } else if raw {
        inside.add(
            Label::new(RichText::new(&message.text).monospace().size(13.5))
                .wrap()
                .selectable(true),
        );
    } else if user || message.role == "Lead" {
        inside.add(
            Label::new(RichText::new(&message.text).size(15.).color(TEXT))
                .wrap()
                .selectable(true),
        );
    } else if suggest && !message.questions.is_empty() {
        inside.visuals_mut().hyperlink_color = t.accent;
        question::suggestions(&mut inside, message, t, reply, chosen);
    } else {
        inside.visuals_mut().hyperlink_color = t.accent;
        markdown::render(&mut inside, &message.text);
    }
    for source in &message.pictures {
        crate::pictures::draw(&mut inside, source, "");
    }
    for image in &message.uploads {
        crate::pictures::draw(
            &mut inside,
            &crate::pictures::Source::Upload(image.clone()),
            "",
        );
    }
    let bottom = inside.min_rect().bottom() + 14.;
    let rect = Rect::from_min_max(top, pos2(left + body, bottom));
    let response = ui.interact(rect, ui.id().with("card"), Sense::hover());
    let hovered = response.contains_pointer();
    let fill = if user {
        t.panel.lerp_to_gamma(ink, 0.12)
    } else {
        t.panel.gamma_multiply(0.8)
    };
    let rim = if user {
        ink.gamma_multiply(0.21)
    } else {
        ink.gamma_multiply(0.15)
    };
    p.set(
        frame,
        epaint::RectShape::new(rect, 15, fill, Stroke::new(1_f32, rim), StrokeKind::Inside),
    );
    let at = header.left_center();
    if !user {
        let pos = at + vec2(7., 0.);
        p.add(Shape::convex_polygon(
            vec![
                pos - vec2(0., 5.5),
                pos + vec2(5.5, 0.),
                pos + vec2(0., 5.5),
                pos - vec2(5.5, 0.),
            ],
            ink,
            Stroke::NONE,
        ));
    }
    let name = p.text(
        at + vec2(if user { 0. } else { 20. }, 0.),
        Align2::LEFT_CENTER,
        &message.role,
        FontId::proportional(14.5),
        ink,
    );
    let sending = message.key.starts_with("sending:")
        && matches!(message.stamp.as_str(), "Sending…" | "Steering…");
    if sending {
        egui::Spinner::new().color(ink).paint_at(
            ui,
            Rect::from_center_size(name.right_center() + vec2(15., 0.), Vec2::splat(13.)),
        );
    }
    if header.right() - name.right() > 168. {
        p.text(
            name.right_center() + vec2(if sending { 27. } else { 9. }, 0.),
            Align2::LEFT_CENTER,
            &message.stamp,
            FontId::proportional(11.5),
            MUTED,
        );
    }
    let mut buttons = ui.new_child(
        UiBuilder::new()
            .max_rect(header)
            .layout(Layout::right_to_left(Align::Center)),
    );
    buttons.spacing_mut().item_spacing.x = 1.;
    let color = if hovered {
        TEXT
    } else {
        MUTED.gamma_multiply(0.66)
    };
    let copied_id = ui.id().with("copied");
    let now = ui.input(|i| i.time);
    let until = ui.data(|d| d.get_temp::<f64>(copied_id)).unwrap_or(0.);
    let copy = if until > now {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(until - now));
        tool(&mut buttons, Icon::Check, "Copied", LIVE)
    } else {
        tool(&mut buttons, Icon::Copy, "Copy original text", color)
    };
    if copy.clicked() {
        ui.ctx().copy_text(message.text.clone());
        ui.data_mut(|d| d.insert_temp(copied_id, now + 1.2));
        ui.ctx().request_repaint();
    }
    if tool(&mut buttons, Icon::Reply, "Quote in reply", color).clicked() {
        *reply = Some(question::Reply::Quote(format!(
            "> {}\n\n",
            message.text.trim_end().replace('\n', "\n> ")
        )));
    }
    ui.advance_cursor_after_rect(Rect::from_min_max(
        pos2(left - x, y),
        pos2(left - x + width, bottom),
    ));
}

#[derive(Default)]
pub(crate) struct Timeline {
    pub raw: bool,
    pub query: String,
    pub find: bool,
    pub focus: bool,
    scroll_to_bottom: bool,
    scroll_target: Option<f32>,
    previous_top: f32,
    pub at_end: bool,
    offset: f32,
    #[cfg(test)]
    pub first_visible: Option<(String, f32)>,
}

impl Timeline {
    pub fn show(&mut self, ui: &mut Ui, s: &mut State, t: &Theme) {
        markdown::set_local(ui, s.local == Some(s.target.0));
        if self.find {
            ui.horizontal(|ui| {
                let r = ui.add(
                    TextEdit::singleline(&mut self.query)
                        .hint_text("Search loaded messages")
                        .desired_width(ui.available_width() - 52.),
                );
                if std::mem::take(&mut self.focus) {
                    r.request_focus();
                }
                if tool(ui, Icon::Close, "Close search", MUTED).clicked()
                    || ui.input(|i| i.key_pressed(Key::Escape))
                {
                    self.find = false;
                    self.query.clear();
                    s.focus_editor = true;
                }
            });
        }
        let searching = self.find && !self.query.trim().is_empty();
        let query = if searching {
            self.query.trim().to_lowercase()
        } else {
            String::new()
        };
        let before = s.history.before.is_some();
        let mut older = false;
        let mut retry = false;
        let mut reply = None;
        let suggestions =
            !s.is_child() && !s.archive() && !s.discord && s.history.source != "discord";
        if s.history.error {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(t.accent, "Couldn’t load messages.");
                retry = ui.small_button("Try again").clicked();
            });
        }
        if !self.find
            && s.drafts.get(&s.target).is_none_or(|d| !d.has_content())
            && !Popup::is_any_open(ui.ctx())
        {
            let step = (ui.available_height() - 48.).max(60.);
            let delta = ui.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::PageUp) {
                    -step
                } else if i.consume_key(Modifiers::NONE, Key::PageDown) {
                    step
                } else {
                    0.
                }
            });
            if delta != 0. {
                self.scroll_target = Some((self.offset + delta).max(0.));
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::End)) {
                self.scroll_to_bottom = true;
            }
        }
        // The pending bubble borrows the retry copy. A failed request returns
        // it to the draft without ever appending it to accepted history.
        let (pending, chosen) = match s.drafts.get_mut(&s.target) {
            Some(d) if d.sending() => (d.retry.as_mut().map(|(m, _)| m), None),
            Some(d) => (None, d.replies.as_deref()),
            None => (None, None),
        };
        let history = &mut s.history;
        let jump = std::mem::take(&mut history.jump) | std::mem::take(&mut self.scroll_to_bottom);
        #[cfg(test)]
        {
            self.first_visible = None;
        }
        let prepended = std::mem::take(&mut history.prepended);
        let mut list = ScrollArea::vertical()
            .id_salt(("reader", &s.target, s.discord, searching))
            .auto_shrink([false, false])
            .stick_to_bottom(!searching)
            .animated(false);
        if jump && !searching {
            self.scroll_target = None;
            let scroll_id =
                ui.make_persistent_id(Id::new(("reader", &s.target, s.discord, searching)));
            scroll_area::State::default().store(ui.ctx(), scroll_id);
        } else if let Some(pos) = self.scroll_target.take() {
            list = list.vertical_scroll_offset(pos).stick_to_bottom(false);
        }
        let was_loading = s.read_job.is_some();
        let mut inserted = 0.;
        let mut first = 0.;
        let mut above = 0.;
        let response = list.show(ui, |ui| {
            let width = (ui.available_width() - 14.).min(890.);
            let center = ui.available_width() / 2.;
            let inset = (center - width / 2.).max(0.);
            let origin = ui.next_widget_position();
            let mut column = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(
                origin + vec2(inset, 0.),
                vec2(width, ui.available_height()),
            )));
            column.set_width(width);
            column.spacing_mut().item_spacing.y = 14.;
            column.add_space(7.);
            if before {
                column.vertical_centered(|ui| {
                    older = ui
                        .add_enabled(
                            !was_loading,
                            Button::new(if was_loading {
                                "Loading…"
                            } else {
                                "Earlier messages"
                            })
                            .frame(false),
                        )
                        .clicked();
                });
            }
            first = column.next_widget_position().y - origin.y;
            let mut count = 0;
            let mut stream = history
                .messages
                .iter_mut()
                .chain(&mut history.previews)
                .chain(pending)
                .enumerate()
                .peekable();
            while let Some((i, m)) = stream.next() {
                if prepended > 0 && i == prepended {
                    inserted = column.next_widget_position().y - origin.y;
                }
                if m.kind.tool() {
                    let mut tools = vec![&*m];
                    while stream.peek().is_some_and(|(_, row)| row.kind.tool()) {
                        let (index, call) = stream.next().unwrap();
                        if prepended > 0 && index == prepended {
                            inserted = column.next_widget_position().y - origin.y;
                        }
                        tools.push(&*call);
                    }
                    if searching {
                        tools.retain(|m| m.text.to_lowercase().contains(&query));
                    }
                    if !tools.is_empty() {
                        count += 1;
                        activity::tools(&mut column, &tools, t, searching);
                    }
                    continue;
                }
                if searching && !m.text.to_lowercase().contains(&query) {
                    continue;
                }
                count += 1;
                if matches!(
                    m.kind,
                    crate::history::Kind::Compaction | crate::history::Kind::Clear
                ) {
                    activity::marker(&mut column, m, t);
                    continue;
                }
                let top = column.next_widget_position().y;
                // An old height is a good placeholder while dragging the
                // splitter. Lay out only the viewport and its overscan again.
                if let Some(h) = m.height
                    && !column
                        .clip_rect()
                        .expand(250.)
                        .y_range()
                        .intersects(emath::Rangef::new(top, top + h))
                {
                    column.allocate_space(vec2(width, h));
                    continue;
                }
                let result = column.push_id(&m.key, |ui| {
                    card(ui, m, t, self.raw, suggestions, &mut reply, chosen)
                });
                let height = result.response.rect.height();
                if let Some(old) = m.height.replace(height)
                    && top - above + old <= column.clip_rect().top()
                {
                    above += height - old;
                }
                #[cfg(test)]
                if self.first_visible.is_none()
                    && result.response.rect.intersects(column.clip_rect())
                {
                    self.first_visible = Some((m.key.clone(), top - column.clip_rect().top()));
                }
            }
            if count == 0 {
                column.vertical_centered(|ui| {
                    ui.add_space(24.);
                    ui.weak(if searching {
                        "No matches on these pages"
                    } else if was_loading {
                        "Loading conversation…"
                    } else if history.error {
                        "History unavailable"
                    } else {
                        "No messages yet"
                    });
                });
            }
            column.add_space(9.);
            ui.advance_cursor_after_rect(column.min_rect());
        });
        if prepended > 0 && inserted > 0. && !searching {
            self.scroll_target =
                Some((response.state.offset.y + inserted - self.previous_top).max(0.));
            ui.ctx().request_discard("preserve first visible message");
        } else if !jump && !searching && !self.at_end && above.abs() > 0.5 {
            self.scroll_target = Some((response.state.offset.y + above).max(0.));
            ui.ctx()
                .request_discard("anchor visible messages after reflow");
        }
        self.previous_top = first;
        let max = (response.content_size.y - response.inner_rect.height()).max(0.);
        self.offset = response.state.offset.y;
        self.at_end = self.offset >= max - 20.;
        history.reading_back = !self.at_end || searching;
        if !history.reading_back && std::mem::take(&mut history.deferred_tail) {
            s.next_read = std::time::Instant::now();
            ui.ctx().request_repaint();
        }
        if response.state.offset.y < 58.
            && max > 90.
            && !was_loading
            && before
            && !jump
            && prepended == 0
            && !searching
            && !history.error
        {
            older = true;
        }
        if !self.at_end && !searching {
            let rect = Rect::from_center_size(
                response.inner_rect.right_bottom() - vec2(39., 30.),
                vec2(36., 36.),
            );
            let r = ui
                .interact(rect, ui.id().with("latest"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            ui.painter().circle_filled(
                rect.center(),
                17.,
                t.panel.lerp_to_gamma(t.accent, 0.24 + 0.12 * hover(ui, &r)),
            );
            ui.painter().circle_stroke(
                rect.center(),
                17.,
                Stroke::new(1_f32, t.accent.gamma_multiply(0.5)),
            );
            icon(ui.painter(), rect.center(), Icon::Down, TEXT);
            if r.on_hover_text("Jump to latest").clicked() {
                self.scroll_to_bottom = true;
                ui.ctx().request_repaint();
            }
        }
        if let Some(reply) = reply
            && s.return_to_lead()
        {
            if matches!(reply, question::Reply::Suggestion { .. })
                && (!s.can_send() || s.draft().writing || s.draft().loading > 0)
            {
                s.draft().notice = "Wait for this chat to be ready, then choose again.".into();
            } else if let Some(answer) = reply.apply(s.draft()) {
                let saved = std::mem::replace(&mut s.draft().text, answer);
                let photos = std::mem::take(&mut s.draft().images);
                s.write(false);
                let draft = s.draft();
                if !draft.text.is_empty() && !saved.is_empty() {
                    draft.text.push('\n');
                }
                draft.text.push_str(&saved);
                draft.images = photos;
                ui.ctx().request_repaint();
            }
            s.focus_editor = true;
        }
        if older || retry {
            s.read(older);
        }
    }
}
