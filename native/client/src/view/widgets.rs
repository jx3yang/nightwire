use super::*;

#[derive(Clone, Copy)]
pub(super) enum Icon {
    Home,
    New,
    Search,
    Refresh,
    Compose,
    Copy,
    Check,
    Reply,
    Close,
    Arrow,
    Down,
    Screen,
    Sidebar,
    Code,
    Stop,
    Back,
    Gear,
    Folder,
    NewFolder,
    More,
    Terminal,
    Edit,
    Right,
}

pub(super) fn icon(p: &Painter, c: Pos2, symbol: Icon, color: Color32) {
    let stroke = Stroke::new(1.6_f32, color);
    let line = |pts: &[[f32; 2]]| {
        p.add(Shape::line(
            pts.iter().map(|&[x, y]| c + vec2(x, y)).collect(),
            stroke,
        ));
    };
    let outline = |a: f32, b: f32, w: f32, h: f32, r: u8| {
        p.rect_stroke(
            Rect::from_min_size(c + vec2(a, b), vec2(w, h)),
            r,
            stroke,
            StrokeKind::Middle,
        );
    };
    match symbol {
        Icon::Home => {
            line(&[[-8., -1.], [0., -8.], [8., -1.]]);
            line(&[
                [-6., -2.],
                [-6., 7.],
                [-1.8, 7.],
                [-1.8, 1.],
                [1.8, 1.],
                [1.8, 7.],
                [6., 7.],
                [6., -2.],
            ]);
        }
        Icon::Terminal => {
            outline(-8., -6., 16., 12., 2);
            line(&[[-4., -2.], [-2., 0.], [-4., 2.]]);
            line(&[[0., 2.], [4., 2.]]);
        }
        Icon::Right => line(&[[-2., -4.], [2., 0.], [-2., 4.]]),
        Icon::Edit => {
            line(&[
                [-7., 7.],
                [-6., 3.],
                [4., -7.],
                [7., -4.],
                [-3., 6.],
                [-7., 7.],
            ]);
            line(&[[2., -5.], [5., -2.]]);
        }
        Icon::More => {
            for x in [-5., 0., 5.] {
                p.circle_filled(c + vec2(x, 0.), 1.45, color);
            }
        }
        Icon::NewFolder | Icon::Folder => {
            line(&[
                [-8., 5.],
                [-8., -6.],
                [-2., -6.],
                [0., -4.],
                [8., -4.],
                [8., 6.],
                [-8., 6.],
                [-8., 5.],
            ]);
            if matches!(symbol, Icon::NewFolder) {
                line(&[[-2.5, 1.], [2.5, 1.]]);
                line(&[[0., -1.5], [0., 3.5]]);
            }
        }
        Icon::Gear => {
            let mut points = Vec::with_capacity(32);
            let step = std::f32::consts::TAU / 8.;
            for i in 0..8 {
                for (offset, radius) in [(-0.30, 6.9), (-0.17, 9.), (0.17, 9.), (0.30, 6.9)] {
                    points.push(c + Vec2::angled(step * (i as f32 + offset)) * radius);
                }
            }
            p.add(Shape::closed_line(points, Stroke::new(1.45_f32, color)));
            p.circle_stroke(c, 2.7, stroke);
        }
        Icon::Check => line(&[[-6., 0.], [-1., 5.], [7., -5.]]),
        Icon::Search => {
            p.circle_stroke(c - vec2(1.5, 1.5), 5.4, stroke);
            line(&[[2.5, 2.5], [7., 7.]]);
        }
        Icon::New => {
            line(&[[-6., 0.], [6., 0.]]);
            line(&[[0., -6.], [0., 6.]]);
        }
        Icon::Refresh => {
            let points = (0..=26)
                .map(|i| c + Vec2::angled(-0.1 + i as f32 * 0.21) * 6.4)
                .collect();
            p.add(Shape::line(points, stroke));
            line(&[[-1., -4.], [4.5, -4.], [4.5, -9.]]);
        }
        Icon::Copy => {
            outline(-3., -3., 10., 11., 2);
            line(&[[-5., 4.], [-7., 4.], [-7., -7.], [3., -7.], [3., -5.]]);
        }
        Icon::Reply => {
            line(&[[-2., -6.], [-7., -1.], [-2., 4.]]);
            line(&[[-7., -1.], [2., -1.], [5., 0.], [7., 3.], [7., 6.]]);
        }
        Icon::Close => {
            line(&[[-5., -5.], [5., 5.]]);
            line(&[[5., -5.], [-5., 5.]]);
        }
        Icon::Arrow => {
            line(&[[0., 8.], [0., -7.]]);
            line(&[[-7., 0.], [0., -7.], [7., 0.]]);
        }
        Icon::Down => {
            line(&[[-4., -2.], [0., 2.], [4., -2.]]);
        }
        Icon::Screen => {
            outline(-8., -6., 16., 11., 2);
            line(&[[0., 5.], [0., 8.]]);
            line(&[[-4., 8.], [4., 8.]]);
        }
        Icon::Sidebar => {
            outline(-8., -7., 16., 14., 3);
            line(&[[-2., -7.], [-2., 7.]]);
        }
        Icon::Code => {
            line(&[[-4., -5.], [-9., 0.], [-4., 5.]]);
            line(&[[4., -5.], [9., 0.], [4., 5.]]);
            line(&[[2., -7.], [-2., 7.]]);
        }
        Icon::Stop => {
            p.rect_filled(Rect::from_center_size(c, Vec2::splat(12.)), 3, color);
        }
        Icon::Back => {
            line(&[[-1., -6.], [-7., 0.], [-1., 6.]]);
            line(&[[-7., 0.], [7., 0.]]);
        }
        Icon::Compose => {
            line(&[[-3., -6.], [-7., -6.], [-7., 7.], [6., 7.], [6., 3.]]);
            line(&[
                [-3., 3.],
                [-2., -1.],
                [5., -8.],
                [8., -5.],
                [1., 2.],
                [-3., 3.],
            ]);
        }
    }
}

pub(super) fn hover(ui: &Ui, r: &Response) -> f32 {
    ui.ctx()
        .animate_bool_with_time(r.id.with("highlight"), r.hovered() || r.has_focus(), 0.13)
}

pub(super) fn tool(ui: &mut Ui, kind: Icon, label: &str, ink: Color32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(29., 29.), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
    let h = hover(ui, &resp);
    ui.painter()
        .rect_filled(rect, 8, Color32::from_white_alpha((23. * h) as u8));
    icon(
        ui.painter(),
        rect.center(),
        kind,
        ink.lerp_to_gamma(Color32::WHITE, h),
    );
    resp.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(label)
}

pub(super) fn label(p: &Painter, r: Rect, text: &str, size: f32, ink: Color32) {
    crate::fonts::observe(p.ctx(), text);
    let mut job = text::LayoutJob::simple_singleline(text.into(), FontId::proportional(size), ink);
    job.wrap = text::TextWrapping::truncate_at_width(r.width().max(1.));
    let g = p.layout_job(job);
    p.galley(r.left_center() - vec2(0., g.size().y / 2.), g, ink);
}

pub(super) fn agent_color(agent: &str) -> Color32 {
    match agent.to_ascii_lowercase().as_str() {
        "claude" => Color32::from_rgb(255, 177, 140),
        "koji" => Color32::from_rgb(191, 169, 254),
        "lead" => Color32::from_rgb(241, 199, 115),
        "agent · incoming" => Color32::from_rgb(142, 207, 209),
        "agent · outgoing" => Color32::from_rgb(185, 176, 234),
        _ => Color32::from_rgb(150, 185, 229),
    }
}
pub(super) fn agent_name(agent: &str) -> &str {
    match agent {
        "codex" => "Codex",
        "claude" => "Claude",
        "koji" => "Koji",
        "qwen" => "Qwen Code",
        s => s,
    }
}

// Small custom provider marks stay crisp on a scaled Windows display.
pub(super) fn agent_mark(p: &Painter, c: Pos2, agent: &str) {
    let ink = agent_color(agent);
    p.rect_filled(
        Rect::from_center_size(c, Vec2::splat(27.)),
        9,
        ink.gamma_multiply(0.13),
    );
    let stroke = Stroke::new(1.8_f32, ink);
    match agent {
        "codex" | "Codex" => codex_mark(p, c, ink),
        "claude" | "Claude" => {
            for i in 0..12 {
                let ray = Vec2::angled(i as f32 * std::f32::consts::TAU / 12. + 0.1);
                p.line_segment(
                    [c + ray * 0.5, c + ray * (7.5 + (i % 3) as f32 * 0.5)],
                    stroke,
                );
            }
        }
        "koji" | "Koji" => {
            p.line_segment([c + vec2(-5., -7.), c + vec2(-5., 7.)], stroke);
            p.add(Shape::line(
                vec![c + vec2(5., -7.), c + vec2(-4., 0.), c + vec2(5., 7.)],
                stroke,
            ));
        }
        _ => {
            p.add(Shape::line(
                vec![c + vec2(-6., -5.), c + vec2(-1., 0.), c + vec2(-6., 5.)],
                stroke,
            ));
            p.line_segment([c + vec2(0., 5.), c + vec2(7., 5.)], stroke);
        }
    }
}

// The Codex desktop mark is a sixfold knot. A single curved arm, repeated
// around a hexagonal opening, keeps the strokes smooth at fractional DPI.
fn codex_mark(p: &Painter, center: Pos2, ink: Color32) {
    use std::f32::consts::{FRAC_PI_3, PI};
    use std::sync::LazyLock;
    static ARMS: LazyLock<[[Vec2; 13]; 6]> = LazyLock::new(|| {
        let a = 2.9;
        let h = a * 3_f32.sqrt();
        let shoulder = vec2(-a / 2., -h);
        let mut arm = [Vec2::ZERO; 13];
        arm[0] = vec2(0., h * 2. / 3.);
        arm[1] = vec2(-2. * a, 0.);
        for (step, point) in arm[2..].iter_mut().enumerate() {
            let angle = PI + step as f32 * 141_f32.to_radians() / 10.;
            *point = shoulder + Vec2::angled(angle) * (1.5 * a);
        }
        std::array::from_fn(|turn| {
            let rotation = emath::Rot2::from_angle(turn as f32 * FRAC_PI_3);
            arm.map(|v| rotation * v)
        })
    });
    for arm in ARMS.iter() {
        p.add(Shape::line(
            arm.iter().map(|v| center + *v).collect(),
            Stroke::new(1.35_f32, ink),
        ));
    }
}

pub(super) fn popup(
    ui: &Ui,
    trigger: &Response,
    options: &[String],
    selected: usize,
    ink: Color32,
) -> Option<usize> {
    let id = trigger.id.with("choices");
    let mut pick = None;
    let direction = if trigger.rect.bottom() > ui.ctx().content_rect().center().y {
        RectAlign::TOP_START
    } else {
        RectAlign::BOTTOM_START
    };
    Popup::from_toggle_button_response(trigger)
        .id(id)
        .align(direction)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let width = options
                .iter()
                .map(|s| {
                    ui.fonts_mut(|f| {
                        f.layout_no_wrap(s.clone(), FontId::proportional(14.), ink)
                            .size()
                            .x
                            + 44.
                    })
                })
                .fold(161., f32::max);
            ui.set_width(width.min(345.).max(trigger.rect.width() - 16.));
            ui.spacing_mut().item_spacing.y = 3.;
            ScrollArea::vertical().max_height(232.).show(ui, |ui| {
                for (i, option) in options.iter().enumerate() {
                    let (rect, r) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 32.), Sense::click());
                    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, option));
                    let fade = hover(ui, &r);
                    ui.painter().rect_filled(
                        rect,
                        7,
                        ink.gamma_multiply(0.12 * fade + if selected == i { 0.08 } else { 0. }),
                    );
                    if i == selected {
                        let a = rect.left_center() + vec2(15., 0.);
                        ui.painter().add(Shape::line(
                            vec![a + vec2(-4., 0.), a + vec2(-1., 3.), a + vec2(5., -4.)],
                            Stroke::new(1.6_f32, ink),
                        ));
                    }
                    let mut area = rect.shrink2(vec2(8., 0.));
                    area.min.x += 20.;
                    label(
                        ui.painter(),
                        area,
                        option,
                        14.,
                        if i == selected { ink } else { TEXT },
                    );
                    if r.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        pick = Some(i);
                        Popup::close_id(ui.ctx(), id);
                    }
                }
            });
        });
    pick
}
