//! Compact transcript rows. Expansion affects rendering only. The provider's
//! chronological page and its cursor never depend on which groups are open.
use super::*;
use crate::history::{Kind, Message, Outcome};

fn time(stamp: &str) -> &str {
    stamp.rsplit(' ').next().unwrap_or(stamp)
}

pub(super) fn marker(ui: &mut Ui, message: &Message, t: &Theme) {
    let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), 23.), Sense::hover());
    if !ui.is_rect_visible(r) {
        return;
    }
    let p = ui.painter();
    let when = time(&message.stamp);
    let mut text = String::from(if message.kind == Kind::Clear {
        "Context cleared"
    } else {
        "Older context was summarized"
    });
    if !when.is_empty() {
        text.push_str("   ·   ");
        text.push_str(when);
    }
    let galley = p.layout_no_wrap(text.clone(), FontId::proportional(13.), MUTED);
    let gap = (r.width() - galley.size().x) * 0.5 - 14.;
    if gap > 0. {
        for range in [r.left()..=r.left() + gap, r.right() - gap..=r.right()] {
            p.hline(
                range,
                r.center().y,
                Stroke::new(1_f32, t.accent.gamma_multiply(0.20)),
            );
        }
    }
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &text));
    response.on_hover_text(&message.stamp);
    label(
        p,
        r.shrink2(vec2((gap + 14.).max(0.) - 1., 0.)),
        &text,
        13.,
        MUTED,
    );
}

fn title(rows: &[&Message]) -> String {
    if rows.len() == 1 {
        return rows[0].text.clone();
    }
    let shell = rows
        .iter()
        .all(|m| matches!(m.kind, Kind::Tool { shell: true, .. }));
    let failed = rows
        .iter()
        .filter(|m| {
            matches!(
                m.kind,
                Kind::Tool {
                    status: Outcome::Failed,
                    ..
                }
            )
        })
        .count();
    let mut label = format!(
        "{} {}",
        rows.len(),
        if shell { "commands" } else { "tool calls" }
    );
    if failed > 0 {
        label.push_str(&format!("   ·   {failed} failed"));
    }
    label
}

fn outcome(status: Outcome, duration: Option<u64>, exit: Option<i64>) -> (String, Color32) {
    let (mut text, ink) = match status {
        Outcome::Failed => (
            exit.filter(|n| *n != 0)
                .map_or_else(|| "Failed".into(), |n| format!("Exit {n}")),
            Color32::from_rgb(241, 151, 152),
        ),
        Outcome::Done => ("Done".to_owned(), MUTED),
        Outcome::Running => ("Started".into(), LIVE),
        Outcome::Pending => ("Requested".into(), LIVE),
        Outcome::Recorded => ("Recorded".into(), MUTED),
    };
    if let Some(ms) = duration {
        if ms < 1000 {
            text.push_str(&format!("  ·  {ms} ms"));
        } else {
            text.push_str(&format!("  ·  {:.1} s", ms as f64 / 1000.));
        }
    }
    (text, ink)
}

pub(super) fn tools(ui: &mut Ui, rows: &[&Message], t: &Theme, searching: bool) {
    let width = (ui.available_width() * 0.92).max(100.);
    let id = ui.id().with(("tools", &rows[0].key));
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(searching);
    let top = ui.next_widget_position();
    let header = Rect::from_min_size(top, vec2(width, 29.));
    let r = ui
        .interact(header, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if r.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
    }
    let height = if open {
        35. + rows.len() as f32 * 27.
    } else {
        29.
    };
    let space = Rect::from_min_size(top, vec2(width, height));
    ui.advance_cursor_after_rect(space);
    if !ui.is_rect_visible(space) {
        return;
    }
    let text = title(rows);
    let last = rows.last().unwrap();
    let failed = rows.iter().any(|m| {
        matches!(
            m.kind,
            Kind::Tool {
                status: Outcome::Failed,
                ..
            }
        )
    });
    let ink = if failed {
        Color32::from_rgb(237, 168, 159)
    } else {
        t.accent
    };
    let p = ui.painter();
    let hover = hover(ui, &r);
    if open || hover > 0. {
        p.rect_filled(
            space,
            10,
            t.panel
                .lerp_to_gamma(t.accent, 0.025 + hover * 0.045)
                .gamma_multiply(if open { 0.8 } else { hover * 0.8 }),
        );
    }
    let at = header.left_center() + vec2(14., 0.);
    let k = ui.ctx().animate_bool_with_time(id.with("open"), open, 0.13);
    let rot = emath::Rot2::from_angle(k * std::f32::consts::FRAC_PI_2);
    p.add(Shape::line(
        [vec2(-2., -4.), vec2(2., 0.), vec2(-2., 4.)]
            .into_iter()
            .map(|d| at + rot * d)
            .collect(),
        Stroke::new(1.6_f32, ink),
    ));
    icon(p, at + vec2(22., 0.), Icon::Terminal, ink);
    let name = Rect::from_min_max(
        header.min + vec2(53., 0.),
        header.right_bottom() - vec2(60., 0.),
    );
    label(p, name, &text, 13.5, ink);
    p.text(
        header.right_center() - vec2(13., 0.),
        Align2::RIGHT_CENTER,
        time(&last.stamp),
        FontId::proportional(12.),
        MUTED,
    );
    r.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::Button,
            true,
            format!("{} {text}", if open { "Collapse" } else { "Expand" }),
        )
    });
    r.on_hover_text(format!("{text}\n{}", last.stamp));
    if !open {
        return;
    }
    p.vline(
        at.x,
        header.bottom() + 3. ..=space.bottom() - 17.,
        Stroke::new(1_f32, ink.gamma_multiply(0.24)),
    );
    for (i, m) in rows.iter().enumerate() {
        let Kind::Tool {
            status,
            duration,
            exit,
            ..
        } = m.kind
        else {
            continue;
        };
        let line = Rect::from_min_size(
            header.left_bottom() + vec2(0., 27. * i as f32),
            vec2(width, 27.),
        );
        if !ui.is_rect_visible(line) {
            continue;
        }
        let (result, color) = outcome(status, duration, exit);
        let stamp = if width > 425. { time(&m.stamp) } else { "" };
        p.circle_filled(line.left_center() + vec2(14., 0.), 2.1, color);
        if !stamp.is_empty() {
            p.text(
                line.left_center() + vec2(28., 0.),
                Align2::LEFT_CENTER,
                stamp,
                FontId::proportional(12.),
                MUTED,
            );
        }
        let bounds = p.text(
            line.right_center() - vec2(13., 0.),
            Align2::RIGHT_CENTER,
            &result,
            FontId::proportional(12.),
            color,
        );
        let body = Rect::from_min_max(
            line.min + vec2(if stamp.is_empty() { 28. } else { 82. }, 0.),
            pos2(bounds.left() - 10., line.bottom()),
        );
        label(p, body, &m.text, 13.5, TEXT);
        let detail = format!("{}  ·  {result}\n{}", m.text, m.stamp);
        let response = ui.interact(line, id.with(&m.key), Sense::hover());
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &detail));
        response.on_hover_text(detail);
    }
}

// Keep the current action in view while the reader scrolls through older calls.
pub(super) fn live(ui: &mut Ui, s: &State, bottom: Rect, t: &Theme) {
    let r = Rect::from_min_max(
        bottom.min + vec2(6., -38.),
        bottom.right_top() - vec2(6., 6.),
    );
    let p = ui.painter();
    let note = if !s.online || s.history.error {
        "Reconnecting to session…"
    } else {
        s.history.action.as_deref().unwrap_or(match s.status() {
            "Waiting" => "Waiting for input",
            "Queued" => "Queued",
            "Starting" => "Starting session…",
            _ => "Working…",
        })
    };
    let c = r.left_center() + vec2(11., 0.);
    p.circle_filled(c, 7., t.accent.gamma_multiply(0.12));
    p.circle_filled(c, 3., t.accent);
    let mut area = Rect::from_min_max(r.min + vec2(27., 0.), r.max - vec2(5., 0.));
    if !s.history.action_time.is_empty() && s.online && !s.history.error {
        let stamp = p.text(
            area.right_center(),
            Align2::RIGHT_CENTER,
            &s.history.action_time,
            FontId::proportional(12.),
            MUTED,
        );
        area.max.x = stamp.left() - 10.;
    }
    label(p, area, note, 13.5, t.accent);
    let response = ui.interact(r, ui.id().with("live"), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, note));
    response.on_hover_text(note);
}
