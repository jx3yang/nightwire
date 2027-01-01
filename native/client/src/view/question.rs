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
