//! Read-only, host-scoped overview. No timeline or composer is drawn on Home.
use super::*;
use std::fmt::Write;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn age(at: &Value, now: u64) -> String {
    let Some(t) = at.as_u64().filter(|t| *t > 0 && *t <= now) else {
        return String::new();
    };
    let d = now - t;
    match d {
        0..60 => "Just now".into(),
        60..3600 => format!("{}m ago", d / 60),
        3600..86400 => format!("{}h ago", d / 3600),
        _ => format!("{}d ago", d / 86400),
    }
}
fn left(p: &Painter, at: Pos2, text: &str, size: f32, ink: Color32) {
    p.text(
        at,
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(size),
        ink,
    );
}
fn right(p: &Painter, at: Pos2, text: &str, size: f32, ink: Color32) {
    p.text(
        at,
        Align2::RIGHT_CENTER,
        text,
        FontId::proportional(size),
        ink,
    );
}
fn meter(p: &Painter, at: Pos2, width: f32, fraction: f64, ink: Color32) {
    let track = Rect::from_min_size(at, vec2(width, 7.));
    p.rect_filled(track, 4, Color32::from_white_alpha(24));
    if fraction > 0. {
        let mut fill = track;
        fill.set_width((width * fraction.clamp(0., 1.) as f32).max(3.));
        p.rect_filled(fill, 4, ink);
    }
}
fn current(data: &Value, now: u64) -> Vec<&Value> {
    data["windows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| {
            v["remaining"]
                .as_f64()
                .is_some_and(|x| (0.0..=100.).contains(&x))
                && v["reset"].as_u64().is_none_or(|t| t > now)
        })
        .take(2)
        .collect()
}

// Use the reset instant, independently of the age of the quota sample.
// Round up to minutes and switch to seconds in the final minute.
fn countdown(reset: u64, clock: Duration) -> Option<(String, Duration)> {
    let left = Duration::from_secs(reset).checked_sub(clock)?;
    if left.is_zero() {
        return None;
    }
    let seconds = left.as_secs() + u64::from(left.subsec_nanos() > 0);
    let minutes = seconds.div_ceil(60);
    let label = if seconds < 60 {
        format!("{seconds}s")
    } else {
        let mut label = String::with_capacity(12);
        for (n, unit) in [
            (minutes / 1440, 'd'),
            (minutes / 60 % 24, 'h'),
            (minutes % 60, 'm'),
        ] {
            if n == 0 {
                continue;
            }
            if !label.is_empty() {
                label.push(' ');
            }
            write!(label, "{n}{unit}").unwrap();
        }
        label
    };
    let next = if seconds <= 60 {
        seconds - 1
    } else {
        (minutes - 1) * 60
    };
    Some((label, left - Duration::from_secs(next)))
}

fn reset_line(p: &Painter, at: Pos2, width: f32, reset: u64, clock: Duration) {
    let Some((label, next)) = countdown(reset, clock) else {
        return;
    };
    if !p.ctx().input(|i| i.viewport().minimized == Some(true)) {
        p.ctx().request_repaint_after(next);
    }
    let relative = p.text(
        at,
        Align2::LEFT_CENTER,
        format!("Resets in {label}"),
        FontId::proportional(12.),
        TEXT,
    );
    let date = crate::local_time::stamp(&serde_json::json!({"unix":reset}));
    let date = p.layout_no_wrap(date, FontId::proportional(12.), MUTED);
    let size = date.size();
    let offset = if relative.width() + size.x + 10. <= width {
        vec2(width - size.x, 0.)
    } else {
        vec2(0., 16.)
    };
    p.galley(at + offset - vec2(0., size.y * 0.5), date, MUTED);
}

#[test]
fn local_countdown_schedules_only_the_next_visible_change() {
    let at = Duration::from_millis(500_250);
    for (seconds, label, millis) in [
        (1, "1s", 750),
        (59, "59s", 750),
        (60, "1m", 750),
        (61, "2m", 750),
        (120, "2m", 59_750),
        (3600, "1h", 59_750),
        (3900, "1h 5m", 59_750),
        (86400, "1d", 59_750),
        (86460, "1d 1m", 59_750),
        (6 * 86400 + 16 * 3600 + 32 * 60, "6d 16h 32m", 59_750),
    ] {
        let (text, delay) = countdown(500 + seconds, at).unwrap();
        assert_eq!(text, label);
        assert_eq!(delay, Duration::from_millis(millis));
        assert_ne!(
            countdown(500 + seconds, at + delay).map(|(s, _)| s),
            Some(text)
        );
    }
    assert_eq!(countdown(500, Duration::from_secs(500)), None);
    assert_eq!(countdown(495, at), None);
}
#[test]
fn stale_reset_and_invalid_percentages_are_not_shown() {
    let data = serde_json::json!({"windows":[
        {"remaining":120}, {"remaining":90,"reset":500}, {"remaining":0,"reset":501}
    ]});
    assert_eq!(current(&data, 500), [&data["windows"][2]]);
    assert!(current(&data, 501).is_empty());
}
fn quota(p: &Painter, r: Rect, t: &Theme, agent: &str, data: &Value, clock: Duration) {
    let now = clock.as_secs();
    let ink = agent_color(agent);
    t.paint(p, r, agent, 18.);
    let inner = r.shrink(20.);
    let a = inner.left_top();
    let b = inner.right_top();
    let title = if agent == "codex" {
        "Codex"
    } else {
        "Claude Code"
    };
    agent_mark(p, a + vec2(13., 13.), agent);
    left(p, a + vec2(36., 13.), title, 17., TEXT);
    let age = age(&data["at"], now);
    right(
        p,
        b + vec2(0., 13.),
        if data["loading"] == true {
            "Updating…"
        } else {
            &age
        },
        12.,
        MUTED,
    );
    let windows = current(data, now);
    if windows.is_empty() {
        let message = if data["loading"] == true {
            "Reading limits…"
        } else if agent == "claude" {
            "No current status line snapshot"
        } else {
            "No current account limits"
        };
        left(p, a + vec2(0., 103.), message, 14., MUTED);
        return;
    }
    let mut y = if windows.len() == 1 { 86. } else { 56. };
    let mut pace = None;
    for v in windows {
        let left_pct = v["remaining"].as_f64().unwrap();
        let at = a + vec2(0., y);
        let label = match field(v, "label") {
            "5h" => "5 hours",
            other => other,
        };
        left(p, at, label, 14., TEXT);
        let pct = if left_pct.fract() == 0. {
            format!("{left_pct:.0}")
        } else {
            format!("{left_pct:.1}")
        };
        right(p, b + vec2(0., y), &format!("{pct}% left"), 16., ink);
        meter(p, at + vec2(0., 17.), inner.width(), left_pct / 100., ink);
        if let Some(reset) = v["reset"].as_u64() {
            reset_line(p, at + vec2(0., 42.), inner.width(), reset, clock);
            let sampled = data["at"].as_u64().unwrap_or(now).min(now);
            if v["minutes"] == 10080 && reset - sampled <= 604800 {
                let target = (reset - sampled) as f64 / 604800.;
                let x = at.x + inner.width() * target as f32;
                p.vline(
                    x,
                    at.y + 14. ..=at.y + 27.,
                    Stroke::new(2_f32, Color32::WHITE),
                );
                let diff = target * 100. - left_pct;
                pace = Some(if diff.abs() <= 1. {
                    "On pace".into()
                } else if diff > 0. {
                    format!("{diff:.1} pts over pace")
                } else {
                    format!("{:.1} pts under pace", -diff)
                });
            }
        }
        y += 79.;
    }
    if data["restricted"] == true {
        left(
            p,
            inner.left_bottom() - vec2(0., 7.),
            "Usage currently unavailable",
            13.,
            Color32::LIGHT_RED,
        );
    } else if let Some(pace) = pace {
        let base = inner.left_bottom() - vec2(0., 7.);
        left(p, base, &pace, 13., ink);
        if inner.width() >= 236. {
            p.vline(
                b.x - 90.,
                base.y - 5. ..=base.y + 5.,
                Stroke::new(2_f32, TEXT),
            );
            right(p, pos2(b.x, base.y), "Weekly target", 12., MUTED);
        }
    }
}

fn number(v: &Value, unit: &str) -> String {
    v.as_f64().map_or_else(
        || "—".into(),
        |n| {
            if unit == "%" {
                format!("{n:.2}%")
            } else {
                format!("{n:.1} {unit}")
            }
        },
    )
}
fn sum(v: &Value, a: &str, b: &str) -> Value {
    v[a].as_f64()
        .map(|x| x + v[b].as_f64().unwrap_or_default())
        .into()
}
fn system(p: &Painter, r: Rect, t: &Theme, v: &Value, now: u64) {
    t.paint(p, r, "home-system", 18.);
    let rect = r.shrink(20.);
    let a = rect.left_top();
    let b = rect.right_top();
    let cpu = pos2(b.x - (rect.width() * 0.24).clamp(92., 160.), b.y);
    left(p, a + vec2(0., 10.), "Nightwire", 18., TEXT);
    right(p, b + vec2(0., 10.), &age(&v["at"], now), 12., MUTED);
    let offset = vec2(0., 47.);
    left(p, a + offset, "Process", 13., MUTED);
    right(p, cpu + offset, "CPU", 13., MUTED);
    right(p, b + offset, "Memory", 13., MUTED);
    p.hline(
        rect.x_range(),
        a.y + 64.,
        Stroke::new(1_f32, Color32::from_white_alpha(25)),
    );
    let mut y = 84.;
    for (name, mem, load) in [
        ("Desktop client", &v["client_rss"], &v["client_cpu"]),
        (
            "Host + runners",
            &sum(v, "rust_rss", "launcher_rss"),
            &sum(v, "rust_cpu", "launcher_cpu"),
        ),
        (
            "Discord service",
            &v["discord"]["rss"],
            &v["discord"]["cpu"],
        ),
        ("Agents + tools", &v["child_rss"], &v["child_cpu"]),
    ] {
        if name == "Discord service" && mem.is_null() {
            continue;
        }
        let offset = vec2(0., y);
        left(p, a + offset, name, 14., TEXT);
        right(p, cpu + offset, &number(load, "%"), 14., TEXT);
        right(p, b + offset, &number(mem, "MiB"), 14., TEXT);
        y += 29.;
    }
    y += 9.;
    if let (Some(used), Some(total)) = (v["host_used"].as_f64(), v["host_total"].as_f64())
        && total > 0.
    {
        left(p, a + vec2(0., y), "System RAM", 14., TEXT);
        right(
            p,
            b + vec2(0., y),
            &format!("{:.1} / {:.1} GiB", used / 1024., total / 1024.),
            14.,
            LIVE,
        );
        meter(p, a + vec2(0., y + 15.), rect.width(), used / total, LIVE);
    }
    let offset = vec2(0., y + 48.);
    left(p, a + offset, "Desktop GPU", 14., TEXT);
    right(
        p,
        b + offset,
        &format!(
            "{}   ·   {}",
            number(&v["gpu"], "%"),
            number(&v["vram"], "MiB")
        ),
        14.,
        MUTED,
    );
}
pub(super) fn show(ui: &mut Ui, s: &State, t: &Theme) {
    let data = &s.home.data;
    let clock = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let now = clock.as_secs();
    let host = s
        .machines
        .get(s.target.0)
        .map_or("No machine", String::as_str);
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let w = (ui.available_width() - 10.).min(890.);
            let wide = w >= 615.;
            let split = if wide { (w - 14.) / 2. } else { w };
            let top = ui.cursor().min + vec2((ui.available_width() - w) / 2., 0.);
            let p = ui.painter();
            let state = if !s.online && s.list_job.is_none() {
                "Offline"
            } else if s.home.failed {
                "Refresh failed"
            } else if !s.home.supported && s.online {
                "Host update needed"
            } else if data.is_null() {
                "Connecting…"
            } else {
                "Connected"
            };
            label(
                p,
                Rect::from_min_size(top + vec2(4., 10.), vec2(w - 172., 28.)),
                host,
                15.,
                TEXT,
            );
            let status = p.layout_no_wrap(state.into(), FontId::proportional(13.), MUTED);
            let badge = Rect::from_min_size(
                top + vec2(w - status.size().x - 39., 11.),
                vec2(status.size().x + 35., 26.),
            );
            p.rect_filled(badge, 13, t.accent.gamma_multiply(0.08));
            p.circle_filled(
                badge.left_center() + vec2(12., 0.),
                3.5,
                if state == "Connected" { LIVE } else { MUTED },
            );
            p.galley(
                badge.left_center() + vec2(22., -status.size().y / 2.),
                status,
                MUTED,
            );
            p.rect_stroke(
                badge,
                13,
                Stroke::new(1_f32, t.accent.gamma_multiply(0.15)),
                StrokeKind::Inside,
            );
            if data.is_null() || !s.home.supported {
                let reason = if !s.online && s.list_job.is_none() {
                    "Check your connection and pairing."
                } else if !s.home.supported && s.online {
                    "Update the desktop host to load Home."
                } else if s.home.failed {
                    "Press F5 to retry."
                } else {
                    "Loading usage…"
                };
                left(p, top + vec2(0., 80.), reason, 14., MUTED);
                return;
            }
            let start = top + vec2(0., 50.);
            let size = vec2(split, 260.);
            quota(
                p,
                Rect::from_min_size(start, size),
                t,
                "codex",
                &data["codex"],
                clock,
            );
            let next = if wide {
                vec2(split + 14., 0.)
            } else {
                vec2(0., 274.)
            };
            quota(
                p,
                Rect::from_min_size(start + next, size),
                t,
                "claude",
                &data["claude"],
                clock,
            );
            let mut bottom = start + vec2(0., 274. + next.y);
            let credits = &data["openai_credits"];
            if let (Some(cents), Some(at)) = (credits["cents"].as_u64(), credits["at"].as_u64())
                && cents <= 100_000_000
                && at > 0
                && at <= now
                && now - at <= 86400
            {
                let wide = w >= 392.;
                let height = if wide { 52. } else { 76. };
                let card = Rect::from_min_size(bottom, vec2(w, height));
                t.paint(p, card, "home-openai-credits", 18.);
                let timestamp = age(&credits["at"], now);
                let when = if now - at > 7200 {
                    format!("Stale · {timestamp}")
                } else {
                    timestamp
                };
                let amount = format!("${}.{:02} left", cents / 100, cents % 100);
                let a = card.left_top() + vec2(18., 25.);
                left(p, a, "OpenAI API credits", 15., TEXT);
                right(
                    p,
                    card.right_top() + vec2(-18., 25.),
                    &amount,
                    15.,
                    t.accent,
                );
                left(
                    p,
                    if wide {
                        a + vec2(150., 0.)
                    } else {
                        a + vec2(0., 24.)
                    },
                    &when,
                    12.,
                    MUTED,
                );
                bottom.y += height + 14.;
            }
            let h = if data["system"]["discord"].is_object() {
                310.
            } else {
                281.
            };
            system(
                p,
                Rect::from_min_size(bottom, vec2(w, h)),
                t,
                &data["system"],
                now,
            );
            ui.allocate_space(vec2(w, bottom.y + h - top.y + 14.));
        });
}
