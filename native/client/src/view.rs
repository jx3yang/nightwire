use crate::{NEW, State, field, glass::Theme};
use egui::*;
use serde_json::Value;
mod composer;
mod timeline;
mod tree;
mod widgets;
use widgets::*;
pub const AGENT: usize = 13;
pub const MODEL: usize = 14;
pub const EFFORT: usize = 15;
const TEXT: Color32 = Color32::from_rgb(239, 237, 246);
const MUTED: Color32 = Color32::from_rgb(176, 170, 188);
const MINT: Color32 = Color32::from_rgb(118, 227, 188);

pub struct Desktop {
    theme: Theme,
    tree: tree::Tree,
    pub(crate) timeline: timeline::Timeline,
    hidden: bool,
    browsing: bool,
    last: crate::Target,
    sidebar_width: f32,
    logo: TextureHandle,
    shortcuts_open: bool,
    closing: bool,
    discard: bool,
    fonts: u8,
}

fn panel(parent: &mut Ui, rect: Rect, salt: &str) -> Ui {
    let mut ui = parent.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .id_salt(salt)
            .layout(Layout::top_down(Align::Min)),
    );
    ui.set_clip_rect(parent.clip_rect().intersect(rect));
    ui
}

impl Desktop {
    pub fn new(ctx: &Context) -> Self {
        Self::with_theme(ctx, Theme::current())
    }
    pub(crate) fn with_theme(ctx: &Context, theme: Theme) -> Self {
        theme.configure(ctx);
        let icon = crate::icon();
        let image = ColorImage::from_rgba_unmultiplied(
            [icon.width as usize, icon.height as usize],
            &icon.rgba,
        );
        let logo = ctx.load_texture("Nightwire", image, TextureOptions::LINEAR);
        let mut fonts = 0;
        crate::fonts::apply(ctx, &mut fonts);
        Self {
            theme,
            fonts,
            tree: Default::default(),
            timeline: Default::default(),
            hidden: false,
            browsing: false,
            last: (0, String::new()),
            sidebar_width: 279.,
            logo,
            shortcuts_open: false,
            closing: false,
            discard: false,
        }
    }
    fn narrow(ctx: &Context) -> bool {
        ctx.content_rect().width() < 686.
    }
    fn toggle_sessions(&mut self, ctx: &Context) {
        if Self::narrow(ctx) {
            self.browsing = !self.browsing;
        } else {
            self.hidden = !self.hidden;
        }
    }
    fn shortcuts(&mut self, ctx: &Context, s: &mut State) {
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F1)) {
            self.shortcuts_open = !self.shortcuts_open;
        }
        if self.shortcuts_open || Popup::is_any_open(ctx) {
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Tab)) {
            self.tree.cycle(s, true);
            self.browsing = false;
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Tab)) {
            self.tree.cycle(s, false);
            self.browsing = false;
        }
        if s.is_child() && ctx.input_mut(|i| i.consume_key(Modifiers::ALT, Key::ArrowLeft)) {
            s.return_to_lead();
            self.browsing = false;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::N))
            && s.sessions.iter().any(|v| v["id"] == NEW)
        {
            s.select(NEW);
            self.browsing = false;
            s.focus_editor = true;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::K)) {
            self.browsing = Self::narrow(ctx);
            if !self.browsing {
                self.hidden = false;
            }
            self.tree.focus();
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::B)) {
            self.toggle_sessions(ctx);
        }
        if self.browsing && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.browsing = false;
            s.focus_editor = true;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) && !s.is_new() {
            self.browsing = false;
            self.timeline.find = true;
            self.timeline.focus = true;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F5)) {
            s.refresh();
            s.read(false);
        }
    }
    fn sidebar(&mut self, ui: &mut Ui, s: &mut State, rect: Rect) {
        let t = &self.theme;
        t.paint(ui.painter(), rect, "sidebar", 20.);
        let mut inside = rect.shrink2(vec2(12., 14.));
        let footer =
            Rect::from_min_max(inside.left_bottom() - vec2(0., 53.), inside.right_bottom());
        inside.max.y = footer.top() - 10.;
        let mut side = panel(ui, inside, "sidebar");
        side.spacing_mut().item_spacing.y = 9.;
        let (brand, _) = side.allocate_exact_size(vec2(inside.width(), 40.), Sense::hover());
        let brand_button = side.interact(
            Rect::from_min_size(brand.min, vec2(156., 40.)),
            side.id().with("shortcuts"),
            Sense::click(),
        );
        if self.browsing {
            let close =
                Rect::from_center_size(brand.right_center() - vec2(17., 0.), Vec2::splat(32.));
            let mut region = panel(&mut side, close, "back");
            if tool(&mut region, Icon::Close, "Back to chat   Esc", TEXT).clicked() {
                self.browsing = false;
                s.focus_editor = true;
            }
        }
        brand_button
            .widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Keyboard shortcuts"));
        let fade = hover(&side, &brand_button);
        if brand_button
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("Keyboard shortcuts   F1")
            .clicked()
        {
            self.shortcuts_open = true;
        }
        let logo = Rect::from_center_size(brand.left_center() + vec2(21., 0.), Vec2::splat(34.));
        Image::new((self.logo.id(), logo.size()))
            .corner_radius(10)
            .paint_at(&side, logo);
        side.painter().text(
            logo.right_center() + vec2(10., 0.),
            Align2::LEFT_CENTER,
            "Nightwire",
            FontId::proportional(21.),
            TEXT.lerp_to_gamma(t.accent, fade),
        );
        let available = s.sessions.iter().any(|v| v["id"] == NEW);
        if available {
            let (rect, r) = side.allocate_exact_size(vec2(inside.width(), 39.), Sense::click());
            r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "New session"));
            let h = hover(&side, &r);
            side.painter()
                .rect_filled(rect, 11, t.accent.lerp_to_gamma(Color32::WHITE, h * 0.18));
            icon(
                side.painter(),
                rect.left_center() + vec2(20., 0.),
                Icon::New,
                t.bg,
            );
            side.painter().text(
                rect.left_center() + vec2(37., 0.),
                Align2::LEFT_CENTER,
                "New session",
                FontId::proportional(14.5),
                t.bg,
            );
            side.painter().text(
                rect.right_center() - vec2(12., 0.),
                Align2::RIGHT_CENTER,
                "Ctrl+N",
                FontId::proportional(12.),
                t.bg.gamma_multiply(0.72),
            );
            if r.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                s.select(NEW);
                self.browsing = false;
                s.focus_editor = true;
            }
        }
        if self.tree.show(&mut side, s, t) {
            self.browsing = false;
        }
        let p = ui.painter();
        p.hline(
            footer.x_range(),
            footer.top() - 2.,
            Stroke::new(1_f32, t.accent.gamma_multiply(0.21)),
        );
        let r = ui
            .interact(footer, ui.id().with("machine"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        p.rect_filled(
            footer,
            11,
            Color32::from_white_alpha((hover(ui, &r) * 16.) as u8),
        );
        let a = footer.left_center() + vec2(18., 0.);
        icon(p, a, Icon::Screen, MUTED);
        p.circle_filled(
            a + vec2(7., 5.),
            4.,
            if s.online { MINT } else { Color32::LIGHT_RED },
        );
        let title = s
            .machines
            .get(s.target.0)
            .map_or("No machine", String::as_str);
        label(
            p,
            Rect::from_min_max(a + vec2(22., -20.), footer.right_center() - vec2(19., 0.)),
            title,
            14.5,
            TEXT,
        );
        let status = if s.online {
            &s.health
        } else if s.list_job.is_some() {
            "Connecting…"
        } else {
            "Offline"
        };
        let line = Rect::from_min_max(a + vec2(22., 1.), footer.right_bottom() - vec2(16., 0.));
        label(p, line, &status.replace(" | ", "   ·   "), 11.5, MUTED);
        icon(p, footer.right_center() - vec2(10., 0.), Icon::Down, MUTED);
        let r = r.on_hover_text(format!("{title}\n{}", status.replace(" | ", "\n")));
        if let Some(i) = popup(ui, &r, &s.machines, s.target.0, t.accent) {
            s.switch(i);
            self.tree = tree::Tree::default();
        }
    }
    fn header(&mut self, ui: &mut Ui, s: &mut State, rect: Rect) {
        let mut title = panel(ui, rect, "heading");
        title.horizontal_centered(|ui| {
            if tool(ui, Icon::Sidebar, "Toggle sessions   Ctrl+B", MUTED).clicked() {
                self.toggle_sessions(ui.ctx());
            }
            if (self.hidden || Self::narrow(ui.ctx()))
                && rect.width() > 450.
                && s.sessions.iter().any(|v| v["id"] == NEW)
                && tool(ui, Icon::Compose, "New session   Ctrl+N", self.theme.accent).clicked()
            {
                s.select(NEW);
                s.focus_editor = true;
            }
            let p = ui.painter().clone();
            let right = if s.is_new() {
                0.
            } else if s.is_linked() {
                194.
            } else {
                80.
            };
            let (r, _) = ui.allocate_exact_size(
                vec2((ui.available_width() - right).max(60.), 53.),
                Sense::hover(),
            );
            let label_text = s
                .row()
                .map_or(if s.online { "Sessions" } else { "Nightwire" }, |v| {
                    field(v, "name")
                });
            if s.is_new() || s.target.1.is_empty() {
                label(&p, r, label_text, 21., TEXT);
                return;
            }
            let mut line = r;
            line.max.y -= 20.;
            label(&p, line, label_text, 20., TEXT);
            let state = tree::short_state(s.status());
            let text = format!("{}   ·   {}", s.settings.label(AGENT), state);
            p.circle_filled(
                r.left_bottom() + vec2(4., -11.),
                3.,
                match state {
                    "Working" => MINT,
                    "Failed" => Color32::LIGHT_RED,
                    _ => agent_color(&s.settings.label(AGENT)),
                },
            );
            label(
                &p,
                Rect::from_min_max(r.left_bottom() + vec2(14., -22.), r.right_bottom()),
                &text,
                12.5,
                MUTED,
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if tool(ui, Icon::Search, "Find in conversation   Ctrl+F", MUTED).clicked() {
                    self.timeline.find = !self.timeline.find;
                    self.timeline.focus = self.timeline.find;
                }
                if tool(
                    ui,
                    Icon::Code,
                    "Toggle original Markdown",
                    if self.timeline.raw {
                        self.theme.accent
                    } else {
                        MUTED
                    },
                )
                .clicked()
                {
                    self.timeline.raw = !self.timeline.raw;
                    s.history.invalidate();
                }
                if s.is_linked() {
                    let discord = s.discord || s.history.source == "discord";
                    let options = ["Transcript".to_string(), "Discord".to_string()];
                    let selected = usize::from(discord);
                    let (area, r) = ui.allocate_exact_size(vec2(102., 29.), Sense::click());
                    let r = r.on_hover_cursor(CursorIcon::PointingHand);
                    r.widget_info(|| {
                        WidgetInfo::labeled(WidgetType::ComboBox, true, "Conversation source")
                    });
                    let ink = self.theme.accent;
                    p.rect_filled(area, 9, ink.gamma_multiply(0.09 + hover(ui, &r) * 0.09));
                    label(
                        &p,
                        area.shrink2(vec2(12., 0.)),
                        &options[selected],
                        13.5,
                        ink,
                    );
                    icon(&p, area.right_center() - vec2(15., 0.), Icon::Down, ink);
                    let r = r.on_hover_text(if discord && !s.discord {
                        "No local transcript found. Showing Discord messages."
                    } else {
                        "Choose a conversation source"
                    });
                    if let Some(i) = popup(ui, &r, &options, selected, ink)
                        && (i != selected || s.discord != discord)
                    {
                        s.discord = i == 1;
                        s.reset_history();
                    }
                }
            });
        });
        ui.painter().hline(
            rect.x_range(),
            rect.bottom(),
            Stroke::new(1_f32, self.theme.accent.gamma_multiply(0.15)),
        );
    }
    fn welcome(&self, ui: &mut Ui, s: &State) {
        let r = ui.max_rect();
        let c = r.center();
        if s.is_new() {
            let a = c - vec2(0., 39.);
            paint_orb(ui, a, 39., &self.theme);
            ui.painter().text(
                c + vec2(0., 38.),
                Align2::CENTER_CENTER,
                "What are we building?",
                FontId::proportional(26.),
                TEXT,
            );
            let agent = s.settings.label(AGENT);
            let machine = s.machines.get(s.target.0).map_or("", String::as_str);
            ui.painter().text(
                c + vec2(0., 71.),
                Align2::CENTER_CENTER,
                format!("{agent}   ·   {machine}"),
                FontId::proportional(14.),
                MUTED,
            );
        } else {
            let msg = if s.machines.is_empty() {
                "Pair a machine to start. Run nightwire.exe mesh init on this PC."
            } else if s.list_job.is_some() {
                "Connecting to your machine…"
            } else if !s.online {
                "Host offline. Check your machine and pairing."
            } else {
                "Select a session to begin."
            };
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.43);
                ui.label(msg);
            });
        }
    }
    pub fn show(&mut self, ctx: &Context, s: &mut State) {
        if !self.discard
            && ctx.input(|i| i.viewport().close_requested())
            && s.drafts
                .values()
                .any(|d| d.writing || !d.text.trim().is_empty())
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.closing = true;
        }
        if !self.closing {
            self.shortcuts(ctx, s);
        }
        CentralPanel::default()
            .frame(Frame::NONE.fill(self.theme.bg).inner_margin(10))
            .show(ctx, |ui| {
                let mut area = ui.max_rect();
                let narrow = Self::narrow(ctx);
                if !narrow {
                    self.browsing = false;
                }
                if self.browsing {
                    self.sidebar(ui, s, area);
                    return;
                }
                if !narrow && !self.hidden {
                    let width = self.sidebar_width.min(area.width() - 451.).max(214.);
                    let bounds = Rect::from_min_size(area.min, vec2(width, area.height()));
                    self.sidebar(ui, s, bounds);
                    let edge = Rect::from_min_size(bounds.right_top(), vec2(11., bounds.height()));
                    let drag = ui
                        .interact(edge, ui.id().with("resize"), Sense::drag())
                        .on_hover_cursor(CursorIcon::ResizeHorizontal);
                    if drag.dragged() {
                        self.sidebar_width = (width + drag.drag_delta().x).clamp(214., 405.);
                    }
                    area.min.x += width + 13.;
                }
                area = area.shrink2(vec2(10., 0.));
                if self.last != s.target {
                    if self.last.0 != s.target.0 {
                        self.tree = Default::default();
                    }
                    if self.last.1.starts_with("child:") && !s.is_child() {
                        self.tree.show_lead();
                    }
                    self.last = s.target.clone();
                    self.timeline = Default::default();
                }
                let heading = Rect::from_min_size(area.min, vec2(area.width(), 66.));
                self.header(ui, s, heading);
                area.min.y = heading.bottom() + 5.;
                let h = composer::height(ui, s, area.size());
                let bottom = Rect::from_center_size(
                    area.center_bottom() - vec2(0., h / 2.),
                    vec2(area.width().min(908.), h),
                );
                area.max.y = bottom.top() - 9.;
                let mut messages = panel(ui, area, "messages");
                let starting =
                    s.is_new() && s.drafts.get(&s.target).is_some_and(crate::Draft::sending);
                if (s.is_new() && !starting) || s.target.1.is_empty() {
                    self.welcome(&mut messages, s);
                } else {
                    self.timeline.show(&mut messages, s, &self.theme);
                }
                let mut composer = panel(ui, bottom, "compose");
                composer::show(&mut composer, s, &self.theme);
            });
        if crate::fonts::apply(ctx, &mut self.fonts) {
            s.history.invalidate();
            ctx.request_repaint();
        }
        if self.shortcuts_open && !self.closing {
            let modal = Modal::new(Id::new("shortcuts")).show(ctx, |ui| {
                ui.set_width(352.);
                ui.horizontal(|ui| {
                    ui.heading("Keyboard shortcuts");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if tool(ui, Icon::Close, "Close", MUTED).clicked() {
                            self.shortcuts_open = false;
                        }
                    });
                });
                ui.separator();
                ScrollArea::vertical()
                    .max_height((ctx.content_rect().height() - 128.).clamp(100., 480.))
                    .show(ui, |ui| {
                        Grid::new("keys")
                            .min_col_width(136.)
                            .spacing(vec2(18., 8.))
                            .show(ui, |ui| {
                                for (keys, what) in [
                                    ("Ctrl+N", "New session"),
                                    ("Ctrl+K", "Find a session"),
                                    ("Ctrl+Tab", "Next visible session"),
                                    ("Ctrl+Shift+Tab", "Previous visible session"),
                                    ("Ctrl+B", "Toggle sidebar"),
                                    ("Alt+Left", "Return to the lead"),
                                    ("Ctrl+F", "Find in conversation"),
                                    ("PgUp / PgDn", "Scroll history"),
                                    ("Ctrl+End", "Jump to latest"),
                                    ("Enter", "Send message"),
                                    ("Shift+Enter", "Insert a new line"),
                                    ("Ctrl+Backspace", "Delete previous word"),
                                    ("F5", "Refresh"),
                                    ("F1", "Keyboard shortcuts"),
                                ] {
                                    ui.colored_label(self.theme.accent, keys);
                                    ui.label(what);
                                    ui.end_row();
                                }
                            });
                        ui.add_space(7.);
                        ui.separator();
                        ui.collapsing("KaTeX font license", |ui| {
                            ui.label(include_str!("licenses/katex/FONT_NOTICE.txt"));
                            ui.label(include_str!("licenses/katex/OFL.txt"));
                        });
                    });
            });
            if modal.should_close() {
                self.shortcuts_open = false;
            }
        }
        if self.closing {
            let modal = Modal::new(Id::new("unsent")).show(ctx, |ui| {
                ui.set_width(340.);
                ui.add_space(8.);
                ui.heading("Close with unsent messages?");
                ui.label(concat!(
                    "Drafts are kept in this window only. ",
                    "Agents already running will continue on their hosts."
                ));
                ui.add_space(8.);
                ui.horizontal(|ui| {
                    if ui.button("Keep editing").clicked() {
                        self.closing = false;
                    }
                    let label = RichText::new("Discard and close").color(Color32::LIGHT_RED);
                    if ui.button(label).clicked() {
                        self.discard = true;
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                });
            });
            if modal.should_close() {
                self.closing = false;
            }
        }
    }
}

fn blend(a: Color32, b: Color32, k: f32) -> Color32 {
    let f = |i: usize| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * k.clamp(0., 1.)) as u8;
    Color32::from_rgb(f(0), f(1), f(2))
}
fn crystal(x: f32, y: f32, a: Color32, b: Color32) -> Color32 {
    let r = x * x + y * y;
    let edge = (1. - r).max(0.).sqrt();
    let light = ((x + 0.38).powi(2) + (y + 0.55).powi(2)).sqrt();
    let band = (y + 0.45 * x + 0.16 * (x * 5.).sin()).abs();
    let base = blend(Color32::from_rgb(16, 16, 38), b, 0.35 + 0.55 * y);
    let base = blend(
        base,
        a,
        (-band * 6.).exp() + 0.44 * (-y) + 0.28 * (1. - edge),
    );
    blend(
        base,
        Color32::WHITE,
        (-light * 8.).exp() + 0.52 * (-edge * 6.).exp() + 0.55 * (-band * 35.).exp(),
    )
}

fn paint_orb(ui: &Ui, c: Pos2, r: f32, w: &Theme) {
    let mut m = Mesh::default();
    let n = 48;
    for j in 0..=n {
        for i in 0..=n {
            let angle = std::f32::consts::TAU * i as f32 / n as f32;
            let v = Vec2::angled(angle) * (j as f32 / n as f32);
            m.colored_vertex(c + v * r, crystal(v.x, v.y, w.accent, w.secondary));
            if j * i != 0 {
                let k = j * (n + 1) + i;
                m.add_triangle(k - n - 2, k - n - 1, k);
                m.add_triangle(k - n - 2, k, k - 1);
            }
        }
    }
    ui.painter().add(m);
}
