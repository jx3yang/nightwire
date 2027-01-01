//! Only answering this card supplies a Codex field. The composer can keep
//! its ordinary draft, including attachments, while the question is open.
use super::*;
use crate::history::Question;

pub(super) fn row(ui: &mut Ui, q: &mut Question, bottom: Rect, t: &Theme) {
    let r = Rect::from_min_max(
        bottom.min + vec2(6., -39.),
        bottom.right_top() - vec2(6., 6.),
    );
    let response = ui
        .interact(r, ui.id().with("question"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let p = ui.painter();
    p.rect_filled(
        r,
        10,
        t.accent.gamma_multiply(0.085 + 0.06 * hover(ui, &response)),
    );
    let button = Rect::from_min_max(r.right_top() - vec2(80., 0.), r.max);
    let text = Rect::from_min_max(r.min + vec2(13., 0.), button.left_bottom() - vec2(9., 0.));
    label(
        p,
        text,
        q.text.lines().next().unwrap_or("Codex has a question"),
        13.5,
        TEXT,
    );
    p.rect_filled(
        button.shrink2(vec2(5., 4.)),
        8,
        t.accent.gamma_multiply(0.12 + 0.09 * hover(ui, &response)),
    );
    p.text(
        button.center(),
        Align2::CENTER_CENTER,
        if q.sending { "Sending…" } else { "Answer" },
        FontId::proportional(13.5),
        t.accent,
    );
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Answer Codex"));
    if response.on_hover_text(&q.text).clicked() {
        q.open = true;
    }
}

pub(super) fn dialog(ctx: &Context, s: &mut State, t: &Theme) {
    let Some(q) = s.history.question.as_mut().filter(|q| q.open) else {
        return;
    };
    let mut answer = None;
    let mut close = false;
    let frame = Frame::window(&ctx.style())
        .fill(t.panel)
        .inner_margin(18)
        .corner_radius(18)
        .stroke(Stroke::new(1_f32, t.accent.gamma_multiply(0.24)));
    let id = Id::new(("user-input", &q.key));
    let modal = Modal::new(id).frame(frame).show(ctx, |ui| {
        ui.set_width((ctx.content_rect().width() - 70.).clamp(245., 475.));
        ui.horizontal(|ui| {
            ui.heading("Codex has a question");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close = tool(ui, Icon::Close, "Close", MUTED).clicked();
            });
        });
        ui.add_space(8.);
        ScrollArea::vertical()
            .max_height((ctx.content_rect().height() - 205.).clamp(90., 350.))
            .show(ui, |ui| {
                ui.label(RichText::new(&q.text).size(14.5).color(TEXT));
                if !q.options.is_empty() {
                    ui.add_space(12.);
                    ui.horizontal_wrapped(|ui| {
                        for option in &q.options {
                            if ui
                                .add_enabled(
                                    !q.sending,
                                    Button::new(RichText::new(option).color(t.accent))
                                        .min_size(vec2(68., 30.))
                                        .corner_radius(9)
                                        .stroke(Stroke::new(1_f32, t.accent.gamma_multiply(0.23)))
                                        .fill(t.accent.gamma_multiply(0.10))
                                        .wrap(),
                                )
                                .clicked()
                            {
                                answer = Some(option.clone());
                            }
                        }
                    });
                }
            });
        ui.add_space(13.);
        ui.horizontal(|ui| {
            let edit = id.with("reply");
            let enter = composer::submit_key(ui, edit);
            let width = ui.available_width() - 97.;
            ui.add_enabled(
                !q.sending,
                TextEdit::singleline(&mut q.answer)
                    .id(edit)
                    .margin(vec2(8., 6.))
                    .hint_text("Type your own answer…")
                    .desired_width(width),
            );
            let enabled = !q.sending && !q.answer.trim().is_empty();
            if (ui
                .add_enabled(
                    enabled,
                    Button::new(if q.sending { "Sending…" } else { "Answer" })
                        .min_size(vec2(70., 30.))
                        .corner_radius(9)
                        .fill(t.accent.gamma_multiply(0.16)),
                )
                .clicked()
                || enter)
                && enabled
            {
                answer = Some(q.answer.clone());
            }
        });
        if q.uncertain {
            ui.small("Delivery unconfirmed. Checking the question again…");
        }
    });
    if close || modal.should_close() {
        q.open = false;
        s.focus_editor = true;
    } else if let Some(text) = answer {
        s.answer(text);
    }
}

// Async questions are public chat messages. They remain in scrollback and
// have no RPC key. Submit selected text through ordinary send/steer.
pub(super) enum Reply {
    Quote(String),
    Suggestion {
        key: String,
        field: usize,
        total: usize,
        text: String,
    },
}

impl Reply {
    pub(super) fn apply(self, draft: &mut crate::Draft) -> Option<String> {
        match self {
            Self::Quote(quote) => {
                if !draft.text.is_empty() && !draft.text.ends_with('\n') {
                    draft.text.push('\n');
                }
                draft.text.push_str(&quote);
                None
            }
            Self::Suggestion {
                key,
                field,
                total,
                text,
            } => {
                let mut block = draft
                    .replies
                    .take()
                    .filter(|old| old.key == key)
                    .unwrap_or_else(|| {
                        Box::new(crate::history::DraftReplies {
                            key,
                            selected: Default::default(),
                        })
                    });
                block.selected.insert(field, text);
                if block.selected.len() == total {
                    return Some(block.text());
                }
                draft.replies = Some(block);
                None
            }
        }
    }
}

fn button(ui: &mut Ui, label: &str, t: &Theme, selected: bool) -> Response {
    let width = ui.available_width();
    let galley = ui.painter().layout(
        label.to_owned(),
        FontId::proportional(14.),
        TEXT,
        (width - 48.).max(1.),
    );
    let (r, response) = ui.allocate_exact_size(
        vec2(width, (galley.size().y + 16.).max(36.)),
        Sense::click(),
    );
    let active = if selected || response.has_focus() {
        1.
    } else {
        hover(ui, &response)
    };
    let p = ui.painter();
    p.rect(
        r,
        9,
        t.accent.gamma_multiply(0.08 + active * 0.10),
        Stroke::new(1_f32, t.accent.gamma_multiply(0.24 + active * 0.33)),
        StrokeKind::Inside,
    );
    p.galley(
        r.left_center() + vec2(12., -galley.size().y / 2.),
        galley,
        TEXT,
    );
    icon(
        p,
        r.right_center() - vec2(18., 0.),
        if selected { Icon::Check } else { Icon::Reply },
        t.accent,
    );
    response.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, selected, label));
    response.on_hover_cursor(CursorIcon::PointingHand)
}

pub(super) fn suggestions(
    ui: &mut Ui,
    message: &crate::history::Message,
    t: &Theme,
    reply: &mut Option<Reply>,
    chosen: Option<&crate::history::DraftReplies>,
) {
    // Codex also formats each question as Markdown in the text. Only
    // replace that exact generated block. Preserve any surrounding prose.
    let mut rest = message.text.as_str();
    let many = message.questions.len() > 1;
    for (n, q) in message.questions.iter().enumerate() {
        let mut block = q.title.clone();
        for option in &q.options {
            block.push_str("\n- ");
            block.push_str(option);
        }
        if let Some((prefix, suffix)) = rest
            .split_once(&block)
            .or_else(|| rest.split_once(&q.title))
        {
            if !prefix.trim().is_empty() {
                crate::markdown::render(ui, prefix.trim());
            }
            rest = suffix;
        } else if !rest.is_empty() {
            crate::markdown::render(ui, rest);
            rest = "";
        }
        if many {
            ui.label(
                RichText::new(format!("Question {}", n + 1))
                    .small()
                    .color(MUTED),
            );
        }
        crate::markdown::render(ui, &q.title);
        for option in &q.options {
            let text = if many {
                format!("{}. {option}", n + 1)
            } else if option.trim() == "/clear" {
                format!("My reply is {option}")
            } else {
                option.clone()
            };
            let selected =
                chosen.is_some_and(|c| c.key == message.key && c.selected.get(&n) == Some(&text));
            if button(ui, option, t, selected).clicked() {
                *reply = Some(Reply::Suggestion {
                    key: message.key.clone(),
                    field: n,
                    total: message.questions.len(),
                    text,
                });
            }
        }
    }
    if !rest.trim().is_empty() {
        crate::markdown::render(ui, rest.trim());
    }
    ui.label(
        RichText::new(if many {
            "Select one per question. The last choice sends all answers."
        } else {
            "Click an option to send it."
        })
        .size(12.)
        .color(MUTED),
    );
}

#[test]
fn choices_submit_together_without_including_the_draft() {
    let mut d = crate::Draft {
        text: "private draft".into(),
        ..Default::default()
    };
    let pick = |field, total, text: &str| Reply::Suggestion {
        key: "m".into(),
        field,
        total,
        text: text.into(),
    };
    assert_eq!(pick(0, 1, "Go").apply(&mut d).as_deref(), Some("Go"));
    assert!(pick(1, 2, "B").apply(&mut d).is_none());
    assert!(pick(1, 2, "C").apply(&mut d).is_none());
    assert_eq!(pick(0, 2, "A").apply(&mut d).as_deref(), Some("A\nC"));
    assert_eq!(d.text, "private draft");
}
