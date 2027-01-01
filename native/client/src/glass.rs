//! Nightwire's dark palettes with Reality Marble's glass material.
use egui::*;
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Palette {
    BlackGlass,
    MidnightBlue,
}
impl Palette {
    pub fn label(self) -> &'static str {
        match self {
            Self::BlackGlass => "Black glass",
            Self::MidnightBlue => "Midnight blue",
        }
    }
    pub fn colors(self) -> [Color32; 4] {
        let rgb = Color32::from_rgb;
        match self {
            Self::BlackGlass => [
                rgb(9, 10, 13),
                rgb(26, 28, 34),
                rgb(180, 194, 216),
                rgb(61, 72, 95),
            ],
            Self::MidnightBlue => [
                rgb(8, 15, 27),
                rgb(19, 32, 51),
                rgb(147, 179, 222),
                rgb(46, 89, 153),
            ],
        }
    }
    fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path).unwrap_or_default().trim() {
            "blue" => Self::MidnightBlue,
            _ => Self::BlackGlass,
        }
    }
    fn save(self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(
            path,
            match self {
                Self::BlackGlass => "black",
                Self::MidnightBlue => "blue",
            },
        )
    }
}

pub struct Theme {
    pub palette: Palette,
    pub bg: Color32,
    pub panel: Color32,
    pub accent: Color32,
    pub secondary: Color32,
    specular: f32,
    refraction: f32,
    dispersion: f32,
    tint: f32,
    opacity: u8,
    preference: Option<PathBuf>,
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
        let mut theme = Self::from_world(w, opacity);
        if !cfg!(test)
            && let Some(path) = std::env::var_os("LOCALAPPDATA")
        {
            let path = PathBuf::from(path).join("Nightwire/desktop-theme.txt");
            theme.apply_palette(Palette::load(&path));
            theme.preference = Some(path);
        }
        theme
    }
    pub(crate) fn from_world(w: &Value, opacity: u8) -> Self {
        let f = |name: &str, fallback: f64| {
            w["material"][name]
                .as_f64()
                .unwrap_or(fallback)
                .clamp(0., 2.) as f32
        };
        // A world can change the glass finish without recoloring the chat.
        let palette = Palette::BlackGlass;
        let [bg, panel, accent, secondary] = palette.colors();
        Self {
            palette,
            bg,
            panel,
            accent,
            secondary,
            specular: f("specular", 0.26),
            refraction: f("refraction", 0.32),
            dispersion: f("dispersion", 0.1),
            tint: f("tint", 0.68),
            opacity,
            preference: None,
        }
    }
    fn apply_palette(&mut self, palette: Palette) {
        self.palette = palette;
        [self.bg, self.panel, self.accent, self.secondary] = palette.colors();
    }
    pub fn choose(&mut self, ctx: &Context, palette: Palette) -> bool {
        self.apply_palette(palette);
        self.configure(ctx);
        ctx.request_repaint();
        self.preference
            .as_ref()
            .is_some_and(|path| palette.save(path).is_ok())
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
        v.widgets.inactive.fg_stroke.color = Color32::from_rgb(216, 230, 239);
        v.widgets.noninteractive.fg_stroke.color = Color32::from_rgb(226, 238, 245);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1_f32, self.accent.gamma_multiply(0.18));
        v.window_corner_radius = 14.into();
        style.spacing.scroll = style::ScrollStyle::floating();
        style.spacing.scroll.bar_width = 7.;
        style.spacing.scroll.floating_width = 3.5;
        style.spacing.scroll.handle_min_length = 28.;
        style.spacing.scroll.dormant_handle_opacity = 0.31;
        style.spacing.scroll.active_handle_opacity = 0.48;
        style.spacing.scroll.interact_handle_opacity = 0.68;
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
        let cached = p
            .ctx()
            .data(|d| d.get_temp::<(f32, Palette, TextureHandle)>(id));
        let texture = if let Some((_, _, t)) =
            cached.filter(|(s, color, _)| *s == scale && *color == self.palette)
        {
            t
        } else {
            let size = [r.width(), r.height()]
                .map(|n| (n.clamp(2. * radius + 6., 960.) * scale).ceil() as usize);
            let t = p.ctx().load_texture(
                "glass",
                raster(size, radius, scale, self),
                TextureOptions::LINEAR,
            );
            p.ctx()
                .data_mut(|d| d.insert_temp(id, (scale, self.palette, t.clone())));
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
            let light = 0.036
                + upper * (0.058 + 0.085 * band)
                + side * 0.025
                + band * 0.028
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

#[test]
fn saved_color_survives_reopen_and_updates_glass_at_the_same_size() {
    let path = std::env::temp_dir().join(format!(
        "nightwire-glass-{}-{}.txt",
        std::process::id(),
        nightwire_mesh::config::random().unwrap()
    ));
    let world = serde_json::json!({"palette":["#ff0080"],"material":{"specular":0.5}});
    let mut t = Theme::from_world(&world, 72);
    assert_eq!(t.palette, Palette::BlackGlass);
    assert_eq!(t.specular, 0.5);
    assert_eq!(Palette::load(&path), Palette::BlackGlass);
    t.preference = Some(path.clone());
    let ctx = Context::default();
    let draw = |t: &Theme| {
        let _ = ctx.run(Default::default(), |ctx| {
            t.paint(
                &ctx.debug_painter(),
                Rect::from_min_size(Pos2::ZERO, vec2(140., 64.)),
                "sample",
                12.,
            );
        });
        ctx.data(|d| d.get_temp::<(f32, Palette, TextureHandle)>(Id::new(("lens", "sample"))))
            .unwrap()
            .2
            .id()
    };
    let old = draw(&t);
    assert_eq!(old, draw(&t));
    assert!(t.choose(&ctx, Palette::MidnightBlue));
    assert_eq!(Palette::load(&path), Palette::MidnightBlue);
    assert_eq!(
        ctx.style().visuals.panel_fill,
        Palette::MidnightBlue.colors()[0]
    );
    assert_ne!(old, draw(&t));
    assert!(t.choose(&ctx, Palette::BlackGlass));
    assert_eq!(Palette::load(&path), Palette::BlackGlass);
    std::fs::remove_file(&path).unwrap();
}
