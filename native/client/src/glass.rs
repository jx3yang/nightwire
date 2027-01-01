//! Nightwire port of Reality Marble's glass.rs panel raster and world palette.
use egui::*;
use serde_json::Value;

pub struct Theme {
    pub bg: Color32,
    pub panel: Color32,
    pub accent: Color32,
    pub secondary: Color32,
    specular: f32,
    refraction: f32,
    dispersion: f32,
    tint: f32,
    opacity: u8,
}
fn rgb(n: u64) -> Color32 {
    Color32::from_rgb((n >> 16) as u8, (n >> 8) as u8, n as u8)
}
impl Theme {
    pub fn current() -> Self {
        let dir = std::env::var_os("LOCALAPPDATA")
            .map(std::path::PathBuf::from)
            .map(|p| p.join("RealityMarble"));
        let worlds: Value = dir
            .as_ref()
            .and_then(|d| std::fs::read(d.join("worlds-v2.json")).ok())
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        let w = &worlds
            .as_array()
            .and_then(|history| history.last())
            .unwrap_or(&Value::Null)["world"];
        let opacity = dir
            .and_then(|d| std::fs::read_to_string(d.join("studio-opacity.txt")).ok())
            .and_then(|s| s.trim().parse::<u8>().ok())
            .unwrap_or(72)
            .clamp(45, 100);
        Self::from_world(w, opacity)
    }
    pub(crate) fn from_world(w: &Value, opacity: u8) -> Self {
        let f = |name: &str, fallback: f64| {
            w["material"][name]
                .as_f64()
                .unwrap_or(fallback)
                .clamp(0., 2.) as f32
        };
        Self {
            bg: rgb(w["bg"].as_u64().unwrap_or(0x181727)),
            panel: rgb(w["panel"].as_u64().unwrap_or(0x272538)),
            accent: rgb(w["widgets"]["accent"].as_u64().unwrap_or(0xbab1ff)),
            secondary: rgb(w["secondary"].as_u64().unwrap_or(0x95deec)),
            specular: f("specular", 0.26),
            refraction: f("refraction", 0.32),
            dispersion: f("dispersion", 0.1),
            tint: f("tint", 0.68),
            opacity,
        }
    }
    pub fn configure(&self, ctx: &Context) {
        let mut style = (*ctx.style()).clone();
        style.visuals = Visuals::dark();
        let v = &mut style.visuals;
        v.panel_fill = self.bg;
        v.window_fill = self.panel;
        v.extreme_bg_color = self.bg;
        v.faint_bg_color = self.panel;
        v.hyperlink_color = self.accent;
        v.selection.bg_fill = self.accent.gamma_multiply(0.32);
        v.widgets.inactive.weak_bg_fill = self.panel;
        v.widgets.hovered.weak_bg_fill = self.panel.lerp_to_gamma(self.accent, 0.16);
        v.widgets.active.weak_bg_fill = self.panel.lerp_to_gamma(self.accent, 0.24);
        v.widgets.inactive.fg_stroke.color = Color32::from_rgb(223, 222, 233);
        v.widgets.noninteractive.fg_stroke.color = Color32::from_rgb(231, 230, 240);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1_f32, self.accent.gamma_multiply(0.18));
        v.window_corner_radius = 14.into();
        style.spacing.scroll = style::ScrollStyle::floating();
        style.spacing.scroll.bar_width = 7.;
        style.spacing.scroll.floating_width = 3.5;
        style.spacing.scroll.handle_min_length = 28.;
        style.spacing.scroll.dormant_handle_opacity = 0.23;
        style.spacing.scroll.active_handle_opacity = 0.43;
        style.spacing.scroll.interact_handle_opacity = 0.67;
        style.spacing.scroll.active_background_opacity = 0.;
        style.spacing.scroll.interact_background_opacity = 0.25;
        style.spacing.item_spacing = vec2(8., 7.);
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(15.));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::proportional(14.));
        ctx.set_style(style);
    }
    pub fn paint(&self, p: &Painter, r: Rect, key: &str, radius: f32) {
        if !r.is_positive() {
            return;
        }
        let scale = p.ctx().pixels_per_point().min(1.5);
        // Keep one lens per surface at this display density. On resize the
        // face stretches, while the corners and the thin rim stay pixel sharp.
        let id = Id::new(("lens", key));
        let cached = p.ctx().data(|d| d.get_temp::<(f32, TextureHandle)>(id));
        let texture = if let Some((_, t)) = cached.filter(|(s, _)| *s == scale) {
            t
        } else {
            let size = [r.width(), r.height()]
                .map(|n| (n.clamp(2. * radius + 6., 960.) * scale).ceil() as usize);
            let t = p.ctx().load_texture(
                "glass",
                raster(size, radius, scale, self),
                TextureOptions::LINEAR,
            );
            p.ctx().data_mut(|d| d.insert_temp(id, (scale, t.clone())));
            t
        };
        let tint = Color32::from_white_alpha((self.opacity as u16 * 255 / 100) as u8);
        let size = texture.size_vec2();
        if (r.size() * scale - size).abs().max_elem() < 1. {
            p.image(
                texture.id(),
                r,
                Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                tint,
            );
            return;
        }
        let edge = ((radius + 1.) * scale).ceil();
        let cut = |lo: f32, hi: f32, pixels: f32| {
            let dx = (edge / scale).min((hi - lo) / 2.);
            let uv = edge / pixels;
            ([lo, lo + dx, hi - dx, hi], [0., uv, 1. - uv, 1.])
        };
        let (x, u) = cut(r.min.x, r.max.x, size.x);
        let (y, v) = cut(r.min.y, r.max.y, size.y);
        let mut mesh = Mesh::with_texture(texture.id());
        for i in 0..3 {
            for j in 0..3 {
                let cell = |x: [f32; 4], y: [f32; 4]| {
                    Rect::from_min_max(pos2(x[i], y[j]), pos2(x[i + 1], y[j + 1]))
                };
                mesh.add_rect_with_uv(cell(x, y), cell(u, v), tint);
            }
        }
        p.add(mesh);
    }
}
fn raster(size: [usize; 2], radius: f32, scale: f32, w: &Theme) -> ColorImage {
    let half = vec2(size[0] as f32, size[1] as f32) * 0.5;
    let rad = (radius * scale).min(half.x.min(half.y));
    let m = w;
    let bg = w.bg;
    let accent = w.secondary;
    let mut pixels = Vec::with_capacity(size[0] * size[1]);
    for y in 0..size[1] {
        for x in 0..size[0] {
            let point = vec2(x as f32 + 0.5, y as f32 + 0.5) - half;
            let uv = point / (half * 2.) + Vec2::splat(0.5);
            let q = point.abs() - half + Vec2::splat(rad + 1.);
            let d = rad - q.max(Vec2::ZERO).length() - q.x.max(q.y).min(0.);
            let coverage = (d + 0.5).clamp(0., 1.);
            if coverage == 0. {
                pixels.push(Color32::TRANSPARENT);
                continue;
            }
            let depth = d.max(0.) / scale;
            let upper = (1. - uv.y).powi(5);
            let side = (uv.x * 2. - 1.).powi(4);
            let edge = 1. / (1. + ((depth - 0.52) * 1.65).powi(2));
            let bend = (1. - depth / 10.).max(0.).powi(2) * m.refraction;
            let band = 1. / (1. + ((uv.x + uv.y * 0.20 - 0.33 - 0.09 * bend) * 6.).powi(2));
            let light = 0.045
                + upper * (0.09 + 0.12 * band)
                + side * 0.04
                + band * 0.035
                + edge
                    * m.specular
                    * 1.65
                    * (0.08
                        + 0.31 * (1. - uv.x) * upper
                        + side * 0.18
                        + uv.y.powi(8) * uv.x * 0.22);
            let hue = m.tint * (0.09 + 0.20 * uv.y.powi(4) + 0.16 * side);
            let channel = |i: usize| {
                let source = bg[i] as f32;
                let base = source + (accent[i] as f32 - source) * hue;
                let split = (i as f32 - 1.) * m.dispersion;
                let caustic =
                    0.12 * m.specular / (1. + ((depth - 4.5 * bend + split) * 1.5).powi(2));
                (base + (255. - base) * (light + caustic)) as u8
            };
            pixels.push(Color32::from_rgba_unmultiplied(
                channel(0),
                channel(1),
                channel(2),
                (255. * coverage) as u8,
            ));
        }
    }
    ColorImage::new(size, pixels)
}
