//! Small context meter in the existing second line of the conversation header.
use super::*;

fn short(n: u64) -> String {
    if n < 1_000 {
        return n.to_string();
    }
    let (scale, suffix) = if n >= 1_000_000 {
        (1_000_000, "M")
    } else {
        (1_000, "k")
    };
    let value = format!("{:.1}", n as f64 / scale as f64);
    format!("{}{suffix}", value.trim_end_matches(".0"))
}
fn exact(n: u64) -> String {
    let raw = n.to_string();
    let mut s = String::new();
    for (i, c) in raw.chars().enumerate() {
        if i > 0 && (raw.len() - i).is_multiple_of(3) {
            s.push(',');
        }
        s.push(c);
    }
    s
}
fn compact(v: &Value, full: bool) -> String {
    match field(v, "compact_source") {
        "disabled" => "Off".into(),
        "replay" => if full {
            "Tool-output trimming"
        } else {
            "By size"
        }
        .into(),
        source => v["compact_at"].as_u64().map_or_else(
            || "Unknown".into(),
            |n| {
                let marker = if source == "estimated" { "≈" } else { "" };
                format!("{marker}{}", if full { exact(n) } else { short(n) })
            },
        ),
    }
}
fn title(v: &Value) -> String {
    if v["cleared"] == true {
        return "Fresh context".into();
    }
    if v["compacted"] == true {
        return "Context summarized".into();
    }
    if let Some(p) = v["percent"].as_f64() {
        let prefix = if v["window_estimate"] == true {
            "≈"
        } else {
            ""
        };
        return format!("{prefix}{p:.1}%");
    }
    v["used"].as_u64().map_or_else(
        || "Awaiting usage".into(),
        |n| format!("{} tokens", short(n)),
    )
}

fn track(p: &Painter, rect: Rect, ratio: f32, threshold: Option<f32>, ink: Color32) {
    p.rect_filled(rect, 3, MUTED.gamma_multiply(0.24));
    if ratio > 0. {
        let mut fill = rect;
        fill.max.x = rect.left() + rect.width() * ratio;
        p.rect_filled(fill, 3, ink);
    }
    if let Some(at) = threshold.filter(|n| *n > 0. && *n <= 1.) {
        p.vline(
            rect.left() + at * rect.width(),
            rect.top() - 2. ..=rect.bottom() + 2.,
            Stroke::new(1.3_f32, TEXT),
        );
    }
}

fn metric(ui: &mut Ui, name: &str, value: String) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(name).color(MUTED).size(13.));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(value).color(TEXT).size(13.));
        });
    });
}

fn note(v: &Value) -> &'static str {
    if v["cleared"] == true {
        return "Your next message starts fresh.";
    }
    if v["compacted"] == true {
        return "Waiting for usage after compaction.";
    }
    match field(v, "compact_source") {
        "estimated" => "≈ Estimated from model settings. The provider may adjust when it compacts.",
        "replay" => {
            "Koji trims large tool outputs beyond 128 KiB, keeping the newest eight. Window estimates use the local model catalog."
        }
        _ if v["used"].is_null() => "Waiting for the agent to report token usage.",
        _ => "Based on the last reported usage.",
    }
}
fn detail(v: &Value) -> String {
    let mut text = if v["percent"].is_number() && v["cleared"] != true {
        format!("{} context used", title(v))
    } else {
        title(v)
    };
    if let Some(used) = v["used"].as_u64() {
        text += &format!("\n{} tokens used", exact(used));
    }
    if let Some(total) = v["total_window"].as_u64() {
        let estimated = if v["window_estimate"] == true {
            " (model estimate)"
        } else {
            ""
        };
        text += &format!("\n{} total context{estimated}", exact(total));
    }
    if let Some(w) = v["window"].as_u64() {
        if v["total_window"].as_u64() != Some(w) {
            text += &format!("\n{} usable tokens", exact(w));
        }
        if let Some(used) = v["used"].as_u64() {
            text += &format!("\n{} tokens free", exact(w.saturating_sub(used)));
        }
    } else {
        text += "\nContext window unavailable";
    }
    if v["compact_source"] == "replay" {
        text += "\nKoji trims large tool outputs beyond 128 KiB, keeping the newest eight.";
    } else {
        text += &format!("\nAuto-compact · {}", compact(v, true));
        if let Some(at) = v["compact_at"].as_u64() {
            if let Some(w) = v["window"].as_u64().filter(|&n| n > 0) {
                text += &format!(" ({:.1}%)", at as f64 * 100. / w as f64);
            }
            if let Some(n) = v["used"].as_u64() {
                if n < at {
                    text += &format!("\n{} tokens to threshold", exact(at - n));
                } else {
                    text += "\nAt or above the threshold";
                }
            }
        }
    }
    if let Some(w) = v["compact_window"].as_u64() {
        text += &format!("\n{} auto-compact window", exact(w));
    }
    if v["compact_source"] == "estimated" {
        text += "\n≈ Estimated from model settings. Timing can vary.";
    }
    if v["cleared"] != true && v["used"].is_number() {
        text += "\nBased on the last reported usage."
    }
    text
}

pub(super) fn status(ui: &Ui, s: &mut State, t: &Theme, rect: Rect, status: &str) {
    let v = &s.history.context;
    let p = ui.painter();
    let measure = |s: &str| {
        p.layout_no_wrap(s.into(), FontId::proportional(12.5), MUTED)
            .size()
            .x
            .ceil()
    };
    if (!v.is_object() && !s.history.autoresume.is_object()) || s.is_new() {
        label(p, rect, status, 12.5, MUTED);
        return;
    }
    let pct = title(v);
    let used = v["used"].as_u64();
    let total = v["window"].as_u64().filter(|&n| n > 0);
    let ratio = v["percent"]
        .as_f64()
        .map(|n| (n / 100.).clamp(0., 1.) as f32);
    let threshold = v["compact_at"]
        .as_u64()
        .zip(total)
        .map(|(a, w)| a as f32 / w as f32);
    let caption = if let Some((n, w)) = used.zip(total) {
        format!(
            "{} / {}  ·  Auto-compact {}",
            short(n),
            short(w),
            compact(v, false)
        )
    } else {
        String::new()
    };
    let ink = if used
        .zip(v["compact_at"].as_u64())
        .is_some_and(|(n, at)| n >= at)
    {
        Color32::from_rgb(244, 184, 124)
    } else {
        t.accent
    };
    let width = measure(&pct);
    let status = if rect.width() < measure(status) + width + 28. {
        status.rsplit('·').next().unwrap_or(status).trim()
    } else {
        status
    };
    let status_width = measure(status);
    let left = rect.left() + (status_width + 17.).min((rect.width() - width - 6.).max(0.));
    let available = rect.right() - left;
    let gap = if left > rect.left() { 10. } else { 0. };
    let mut summary = rect;
    summary.max.x = left - gap;
    if summary.width() >= 36. {
        label(p, summary, status, 12.5, MUTED);
    }
    let bar = if ratio.is_some() && available >= width + 36. {
        (available - width - 12.).min(54.)
    } else {
        0.
    };
    let x = if summary.width() < 36. {
        rect.left()
    } else {
        left
    };
    let mut text = format!("Context {pct}");
    if v["used"].is_null() || v["cleared"] == true || measure(&text) + bar + 12. > available {
        text = pct;
    }
    let more = !caption.is_empty() && available > measure(&text) + bar + measure(&caption) + 24.;
    let full = measure(&text)
        + bar
        + if bar > 0. { 9. } else { 0. }
        + if more { measure(&caption) + 12. } else { 0. };
    let area = Rect::from_min_max(
        pos2(x, rect.top()),
        pos2((x + full + 3.).min(rect.right()), rect.bottom()),
    );
    let r = ui
        .interact(area, ui.id().with(("context", &s.target)), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let hot = hover(ui, &r);
    p.rect_filled(
        area.expand2(vec2(5., 0.)),
        6,
        t.accent.gamma_multiply(hot * 0.09),
    );
    let mut start = x;
    if bar > 0. {
        let y = area.center().y;
        let rect = Rect::from_center_size(pos2(start + bar / 2., y), vec2(bar, 5.));
        track(p, rect, ratio.unwrap_or_default(), threshold, ink);
        start += bar + 9.;
    }
    let line = |x: f32| Rect::from_min_max(pos2(x, area.top()), area.max);
    label(p, line(start), &text, 12.5, ink);
    if more {
        label(p, line(start + measure(&text) + 12.), &caption, 12.5, MUTED);
    }
    let details = detail(v);
    let enabled = !s.is_child() && !s.archive();
    let popup_id = r.id.with("usage");
    let open = Popup::is_id_open(ui.ctx(), popup_id);
    let mut clear = false;
    let mut resume = None;
    r.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::Button,
            true,
            format!("Context usage. {details}"),
        )
    });
    let popup = Popup::from_toggle_button_response(&r)
        .id(popup_id)
        .align(RectAlign::BOTTOM_START)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside);
    popup.show(|ui| {
        ui.set_width(278.);
        ui.spacing_mut().item_spacing.y = 6.;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Session context").strong().color(TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(title(v)).color(ink).strong());
            });
        });
        if let Some(value) = ratio {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.), Sense::hover());
            track(ui.painter(), rect, value, threshold, ink);
        }
        ui.add_space(2.);
        if let Some(n) = used {
            metric(ui, "Tokens used", exact(n));
        }
        if let Some(n) = v["total_window"].as_u64() {
            let prefix = if v["window_estimate"] == true {
                "≈"
            } else {
                ""
            };
            metric(ui, "Total window", format!("{prefix}{}", exact(n)));
        }
        if let Some(w) = total.filter(|&w| Some(w) != v["total_window"].as_u64()) {
            metric(ui, "Usable window", exact(w));
        }
        if let Some((n, w)) = used.zip(total) {
            metric(ui, "Tokens free", exact(w.saturating_sub(n)));
        }
        ui.separator();
        metric(ui, "Auto-compact", compact(v, true));
        if let Some(n) = v["compact_window"].as_u64() {
            metric(ui, "Compact window", exact(n));
        }
        if let Some((n, at)) = used.zip(v["compact_at"].as_u64()) {
            metric(ui, "Until threshold", exact(at.saturating_sub(n)));
        }
        ui.label(RichText::new(note(v)).size(12.).color(MUTED));
        if enabled && let Some(mut on) = s.history.autoresume["enabled"].as_bool() {
            ui.separator();
            if ui
                .add_enabled(s.online, Checkbox::new(&mut on, "Five-hour auto-resume"))
                .changed()
            {
                resume = Some(on);
            }
            let caption = if let Some(reset) = s.history.autoresume["due"].as_u64().filter(|_| on) {
                format!(
                    "Resumes {} · uses quota",
                    crate::local_time::stamp(&serde_json::json!({"unix":reset}))
                )
            } else {
                "Continue unfinished work after a five-hour limit resets. Uses quota.".to_owned()
            };
            ui.label(RichText::new(caption).size(12.).color(MUTED));
        }
        if enabled {
            ui.add_space(3.);
            let can = s.online
                && !s.active()
                && s.status() != "External"
                && !s.history.owned
                && v["cleared"] != true
                && !s.drafts.get(&s.target).is_some_and(|d| d.writing);
            let button = Button::new(RichText::new("Clear context     /clear").color(t.accent))
                .fill(t.accent.gamma_multiply(0.1))
                .corner_radius(7)
                .min_size(vec2(278., 30.));
            if ui
                .add_enabled(can, button)
                .on_hover_text("Start fresh on your next message. Keep chat history and settings.")
                .on_disabled_hover_text("Available for an idle conversation.")
                .clicked()
            {
                clear = true;
                ui.close();
            }
        }
    });
    if clear {
        s.clear_context();
    }
    if let Some(on) = resume {
        s.request(serde_json::json!({"op":"autoresume","id":s.target.1,"enabled":on}));
    }
    if !open {
        r.on_hover_text(details);
    }
}
