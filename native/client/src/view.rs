use crate::{NEW, State, field, glass::Theme};
use egui::*;
use serde_json::Value;
mod activity;
mod composer;
mod context;
mod home;
mod organize;
mod preferences;
mod question;
mod timeline;
mod tree;
mod widgets;
use widgets::*;
pub const AGENT: usize = 13;
fn failed_label(row: &Value, policy: &Value) -> String {
    let due = policy["due"].as_u64().filter(|_| policy["enabled"] == true);
    let Some(at) = due.or_else(|| row["limit_reset"].as_u64()) else {
        if let Some(label) = row["failure_reason"].as_str() {
            return format!("Failed — {label}");
        }
        if row["agent"] == "koji" {
            return "Failed — Koji reported no detail. Check API credits and connection".into();
        }
        return "Failed — reason unavailable".into();
    };
    let time = crate::local_time::stamp(&serde_json::json!({"unix":at}));
    let action = if due.is_some() {
        "Auto-resume"
    } else {
        "reset"
    };
    format!("5h limit — {action} {time}")
}

#[test]
fn only_confirmed_limits_show_a_reset_and_only_armed_ones_promise_resume() {
    use serde_json::json;
    assert_eq!(
        failed_label(
            &json!({"agent":"koji","failure_reason":"OpenAI API credits exhausted"}),
            &Value::Null
        ),
        "Failed — OpenAI API credits exhausted"
    );
    assert_eq!(
        failed_label(&json!({}), &json!({"enabled":true})),
        "Failed — reason unavailable"
    );
    assert!(
        failed_label(&json!({"limit_reset":1800000000}), &Value::Null).contains("5h limit — reset")
    );
    assert!(
        failed_label(&Value::Null, &json!({"enabled":true,"due":1800000000}))
            .contains("Auto-resume")
    );
}
pub const MODEL: usize = 14;
pub const EFFORT: usize = 15;
const TEXT: Color32 = Color32::from_rgb(228, 232, 239);
const MUTED: Color32 = Color32::from_rgb(158, 168, 183);
const LIVE: Color32 = Color32::from_rgb(141, 174, 218);

pub struct Desktop {
    theme: Theme,
    welcome_icon: Option<TextureHandle>,
    updates: crate::update::Updates,
    tree: tree::Tree,
    editor: organize::Editor,
    pub(crate) timeline: timeline::Timeline,
    hidden: bool,
    browsing: bool,
    last: crate::Target,
    sidebar_width: f32,
    preference_error: bool,
    pub(crate) settings_open: bool,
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
        let mut fonts = 0;
        crate::fonts::apply(ctx, &mut fonts);
        Self {
            theme,
            welcome_icon: None,
            fonts,
            tree: Default::default(),
            updates: Default::default(),
            editor: Default::default(),
            timeline: Default::default(),
            hidden: false,
            browsing: false,
            last: (0, String::new()),
            sidebar_width: 279.,
            preference_error: false,
            settings_open: false,
            closing: false,
            discard: false,
        }
    }
    pub(crate) fn restore(&mut self, layout: &crate::update::Layout) {
        self.sidebar_width = layout.sidebar_width.clamp(218., 480.);
        self.hidden = layout.hidden;
        self.tree.expanded.extend(layout.expanded.iter().cloned());
        self.tree.reveal = true;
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
        if self.editor.open()
            || crate::pictures::viewing(ctx)
            || s.history.question.as_ref().is_some_and(|q| q.open)
        {
            return;
        }
        if ctx.input_mut(|i| {
            i.consume_key(Modifiers::NONE, Key::F1) || i.consume_key(Modifiers::COMMAND, Key::Comma)
        }) {
            self.settings_open = !self.settings_open;
            if !self.settings_open {
                self.updates.error = None;
            }
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::R)) {
            self.updates.request(ctx, false);
            return;
        }
        if self.settings_open || Popup::is_any_open(ctx) {
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Num1)) {
            s.home.open = true;
            self.browsing = false;
            ctx.request_repaint();
        }
        if s.home.open
            && !self.browsing
            && !ctx.wants_keyboard_input()
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            s.home.open = false;
            s.focus_editor = true;
            ctx.request_repaint();
        }
        if !s.home.open
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F2))
            && let Some(row) = s.row()
        {
            self.editor.session(s, row);
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Tab)) {
            self.tree.cycle(s, true);
            self.browsing = false;
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Tab)) {
            self.tree.cycle(s, false);
            self.browsing = false;
        }
        if !s.home.open
            && s.is_child()
            && ctx.input_mut(|i| i.consume_key(Modifiers::ALT, Key::ArrowLeft))
        {
            s.return_to_lead();
            self.browsing = false;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::N))
            && s.sessions.iter().any(|v| v["id"] == NEW)
        {
            s.home.open = false;
            s.start_in("");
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
        if !s.home.open
            && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F))
            && !s.is_new()
        {
            self.browsing = false;
            self.timeline.find = true;
            self.timeline.focus = true;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F5)) {
            s.home.next = None;
            ctx.request_repaint();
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
        let available = s.sessions.iter().any(|v| v["id"] == NEW);
        let button_width = if self.browsing {
            let close = Rect::from_min_size(inside.right_top() + vec2(-31., 5.), Vec2::splat(30.));
            let mut region = panel(&mut side, close, "back");
            if tool(&mut region, Icon::Close, "Back to chat   Esc", TEXT).clicked() {
                self.browsing = false;
                s.focus_editor = true;
            }
            inside.width() - 42.
        } else {
            inside.width()
        };
        let (mut rect, _) = side.allocate_exact_size(vec2(button_width, 39.), Sense::hover());
        let full = !available || button_width >= 218.;
        let home = Rect::from_min_size(rect.min, vec2(if full { 86. } else { 39. }, 39.));
        let nav = side.interact(home, side.id().with("home"), Sense::click());
        nav.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Home"));
        let tint = if s.home.open { t.accent } else { MUTED };
        side.painter().rect_filled(
            home,
            11,
            t.accent.gamma_multiply(if s.home.open {
                0.16
            } else {
                0.04 + hover(&side, &nav) * 0.08
            }),
        );
        icon(
            side.painter(),
            home.left_center() + vec2(20., 0.),
            Icon::Home,
            tint,
        );
        if full {
            side.painter().text(
                home.left_center() + vec2(36., 0.),
                Align2::LEFT_CENTER,
                "Home",
                FontId::proportional(14.5),
                tint,
            );
        }
        if nav
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("Home   Ctrl+1")
            .clicked()
        {
            s.home.open = true;
            self.browsing = false;
            ui.ctx().request_repaint();
        }
        if available {
            rect.min.x = home.right() + 7.;
            let r = side.interact(rect, side.id().with("new"), Sense::click());
            r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "New session"));
            let h = hover(&side, &r);
            side.painter().rect(
                rect,
                11,
                t.accent.gamma_multiply(0.09 + h * 0.08),
                Stroke::new(1_f32, t.accent.gamma_multiply(0.24 + h * 0.18)),
                StrokeKind::Inside,
            );
            icon(
                side.painter(),
                rect.left_center() + vec2(20., 0.),
                Icon::New,
                TEXT,
            );
            side.painter().text(
                rect.left_center() + vec2(37., 0.),
                Align2::LEFT_CENTER,
                "New session",
                FontId::proportional(14.5),
                TEXT,
            );
            if rect.width() >= 178. {
                side.painter().text(
                    rect.right_center() - vec2(12., 0.),
                    Align2::RIGHT_CENTER,
                    "Ctrl+N",
                    FontId::proportional(12.),
                    t.accent,
                );
            }
            if r.on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("New session   Ctrl+N")
                .clicked()
            {
                s.home.open = false;
                s.start_in("");
                self.browsing = false;
                s.focus_editor = true;
            }
        }
        if self.tree.show(&mut side, s, t, &mut self.editor) {
            self.browsing = false;
        }
        ui.painter().hline(
            footer.x_range(),
            footer.top() - 2.,
            Stroke::new(1_f32, t.accent.gamma_multiply(0.21)),
        );
        let controls =
            Rect::from_center_size(footer.right_center() - vec2(17., 0.), Vec2::splat(29.));
        let mut slot = panel(ui, controls, "preferences");
        let info = if self.updates.busy() || self.updates.available {
            self.updates.label()
        } else {
            "Settings and shortcuts   F1"
        };
        if tool(&mut slot, Icon::Gear, info, MUTED).clicked() {
            self.settings_open = true;
        }
        if self.updates.busy() || self.updates.available || self.updates.error.is_some() {
            let mark = controls.right_top() + vec2(-3., 3.);
            let p = ui.painter();
            p.circle_filled(mark, 5., t.panel);
            p.circle_filled(
                mark,
                3.5,
                if self.updates.error.is_some() {
                    Color32::LIGHT_RED
                } else {
                    t.accent
                },
            );
        }
        let mut footer = footer;
        footer.max.x -= 38.;
        let p = ui.painter();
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
            if s.online { LIVE } else { Color32::LIGHT_RED },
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
        let compact = status
            .replace(" | ", "   ·   ")
            .replace(" GiB RAM available", " GiB free");
        let summary = if line.width() < 116. {
            compact.split('·').next().unwrap_or(&compact).trim()
        } else {
            &compact
        };
        label(p, line, summary, 11.5, MUTED);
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
                s.home.open = false;
                s.start_in("");
                s.focus_editor = true;
            }
            if s.home.open {
                let (r, _) = ui.allocate_exact_size(
                    vec2((ui.available_width() - 40.).max(60.), 53.),
                    Sense::hover(),
                );
                label(ui.painter(), r, "Home", 21., TEXT);
                if tool(ui, Icon::Refresh, "Refresh   F5", MUTED).clicked() {
                    s.home.next = None;
                    s.refresh();
                    ui.ctx().request_repaint();
                }
                return;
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
                    s.library.title(v)
                });
            if s.is_new() || s.target.1.is_empty() {
                if let Some(folder) = s
                    .drafts
                    .get(&s.target)
                    .map(|d| d.folder.as_str())
                    .filter(|f| !f.is_empty())
                {
                    let mut upper = r;
                    upper.max.y -= 20.;
                    label(&p, upper, label_text, 21., TEXT);
                    let mut lower = r;
                    lower.min.y = upper.bottom();
                    icon(
                        &p,
                        lower.left_center() + vec2(9., 0.),
                        Icon::Folder,
                        self.theme.accent,
                    );
                    lower.min.x += 24.;
                    label(&p, lower, folder, 13., self.theme.accent);
                    ui.interact(lower, ui.id().with("destination"), Sense::hover())
                        .on_hover_text(format!("Start in {folder}"));
                } else {
                    label(&p, r, label_text, 21., TEXT);
                }
                return;
            }
            let mut line = r;
            line.max.y -= 20.;
            let rename = ui
                .interact(line, ui.id().with("title-edit"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            rename.widget_info(|| {
                WidgetInfo::labeled(WidgetType::Button, true, "Edit session name and folder")
            });
            if rename.hovered() {
                icon(
                    &p,
                    line.right_center() - vec2(13., 0.),
                    Icon::Edit,
                    self.theme.accent,
                );
                line.max.x -= 30.;
            }
            if rename.on_hover_text("Edit session   F2").clicked()
                && let Some(row) = s.row()
            {
                self.editor.session(s, row);
            }
            label(&p, line, label_text, 20., TEXT);
            let state = tree::short_state(s.status());
            let policy = &s.history.autoresume;
            let mut detail = if state == "Failed" {
                failed_label(s.row().unwrap_or(&Value::Null), policy)
            } else {
                state.to_owned()
            };
            if policy["enabled"] == true && !(state == "Failed" && policy["due"].is_u64()) {
                detail.push_str("   •   Auto-resume on");
            }
            let text = format!("{}   ·   {detail}", s.settings.label(AGENT));
            p.circle_filled(
                r.left_bottom() + vec2(4., -11.),
                3.,
                match state {
                    "Working" => LIVE,
                    "Failed" => Color32::LIGHT_RED,
                    _ => agent_color(&s.settings.label(AGENT)),
                },
            );
            context::status(
                ui,
                s,
                &self.theme,
                Rect::from_min_max(r.left_bottom() + vec2(14., -22.), r.right_bottom()),
                &text,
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
    }
    fn welcome(&mut self, ui: &mut Ui, s: &State) {
        let r = ui.max_rect();
        let c = r.center();
        if s.is_new() {
            let a = c - vec2(0., 39.);
            // Use the same robot as the taskbar, title bar and Explorer.
            let logo = self.welcome_icon.get_or_insert_with(|| {
                let bytes = include_bytes!("nightwire.ico");
                let rgba = image::load_from_memory_with_format(bytes, image::ImageFormat::Ico)
                    .expect("bundled Nightwire icon")
                    .into_rgba8();
                let pixels = ColorImage::from_rgba_unmultiplied(
                    [rgba.width() as usize, rgba.height() as usize],
                    &rgba,
                );
                ui.ctx()
                    .load_texture("nightwire", pixels, TextureOptions::LINEAR)
            });
            let icon = Rect::from_center_size(a, Vec2::splat(78.));
            Image::new((logo.id(), icon.size())).paint_at(ui, icon);
            ui.painter().text(
                c + vec2(0., 38.),
                Align2::CENTER_CENTER,
                "What are we building?",
                FontId::proportional(26.),
                TEXT,
            );
            let agent = s.settings.label(AGENT);
            let machine = s.machines.get(s.target.0).map_or("", String::as_str);
            let mut detail = format!("{agent}   ·   {machine}");
            if let Some(access) = s.desktop_access {
                detail.push_str("   ·   ");
                detail.push_str(access);
            }
            ui.painter().text(
                c + vec2(0., 71.),
                Align2::CENTER_CENTER,
                detail,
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
    pub fn accepts_images(&self, ctx: &Context) -> bool {
        !self.closing
            && !self.updates.replacing()
            && !self.browsing
            && !self.settings_open
            && !self.editor.open()
            && !crate::pictures::viewing(ctx)
    }
    pub fn show(&mut self, ctx: &Context, s: &mut State) {
        if let Some(path) = ctx.data_mut(|d| d.remove_temp::<String>(Id::new("remote-link")))
            && s.local != Some(s.target.0)
        {
            s.request(serde_json::json!({"op":"open_link","id":s.target.1,"path":path}));
            s.draft().notice = "Opening remote link…".into();
        }
        if let Some((target, body)) = &s.replay {
            let mut open = target == &s.target;
            if open {
                Window::new("Latest reply")
                    .open(&mut open)
                    .default_width(500.)
                    .vscroll(true)
                    .show(ctx, |ui| {
                        crate::markdown::set_local(ui, s.local == Some(s.target.0));
                        crate::markdown::render(ui, body);
                    });
            }
            if !open {
                s.replay = None;
            }
        }
        s.intake.collect(&mut s.drafts);
        s.poll_voice(
            ctx,
            self.accepts_images(ctx)
                && !Popup::is_any_open(ctx)
                && !self.timeline.find
                && !s.history.question.as_ref().is_some_and(|q| q.open),
        );
        crate::pictures::scope(ctx, s);
        let done = self.updates.tick(
            ctx,
            s,
            || {
                ctx.input(|i| {
                    let win = i.viewport();
                    crate::update::Layout {
                        size: win.inner_rect.map(|r| r.size().into()),
                        position: win.outer_rect.map(|r| r.min.into()),
                        maximized: win.maximized.unwrap_or(false),
                        sidebar_width: self.sidebar_width,
                        hidden: self.hidden,
                        expanded: self.tree.expanded.iter().cloned().collect(),
                    }
                })
            },
            self.closing
                || self.editor.open()
                || s.drafts.values().any(|d| d.loading > 0)
                || ctx.input(|i| i.viewport().close_requested()),
        );
        if done {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        if self.updates.error.is_some() {
            self.settings_open = true;
        }
        if self.updates.replacing() {
            if ctx.input(|i| i.viewport().close_requested()) {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
            ctx.input_mut(|i| i.events.clear());
            self.settings_open = false;
        }
        if !self.discard
            && !self.updates.replacing()
            && ctx.input(|i| i.viewport().close_requested())
            && s.drafts
                .values()
                .any(|d| d.writing || d.has_content() || d.loading > 0)
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.closing = true;
        }
        if !self.closing && !self.updates.replacing() {
            self.shortcuts(ctx, s);
            if !s.home.open && self.accepts_images(ctx) {
                let files = ctx.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
                if !files.is_empty() {
                    let paths = files.into_iter().filter_map(|f| f.path).collect();
                    s.attach(ctx, crate::pictures::Input::Files(paths));
                }
            }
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
                    if !s.is_child()
                        && (self.last.1.starts_with("child:")
                            || s.sessions
                                .iter()
                                .any(|row| row["id"] == self.last.1 && row["parent"].is_string()))
                    {
                        self.tree.show_lead();
                    }
                    self.last = s.target.clone();
                    self.timeline = Default::default();
                }
                let heading = Rect::from_min_size(area.min, vec2(area.width(), 66.));
                self.header(ui, s, heading);
                ui.painter().hline(
                    area.x_range(),
                    heading.bottom(),
                    Stroke::new(1_f32, self.theme.accent.gamma_multiply(0.15)),
                );
                area.min.y = heading.bottom() + 5.;
                if s.home.open {
                    home::show(&mut panel(ui, area, "home"), s, &self.theme);
                    return;
                }
                let h = composer::height(ui, s, area.size());
                let bottom = Rect::from_center_size(
                    area.center_bottom() - vec2(0., h / 2.),
                    vec2(area.width().min(908.), h),
                );
                area.max.y = bottom.top() - 9.;
                if s.active() && !s.is_child() && !s.is_new() {
                    if let Some(q) = &mut s.history.question {
                        question::row(ui, q, bottom, &self.theme);
                    } else {
                        activity::live(ui, s, bottom, &self.theme);
                    }
                    area.max.y -= 32.;
                }
                let mut messages = panel(ui, area, "messages");
                let starting =
                    s.is_new() && s.drafts.get(&s.target).is_some_and(crate::Draft::sending);
                if (s.is_new() && !starting) || s.target.1.is_empty() {
                    self.welcome(&mut messages, s);
                } else {
                    self.timeline.show(&mut messages, s, &self.theme);
                    if !self.settings_open
                        && !self.editor.open()
                        && !self.closing
                        && !self.updates.replacing()
                        && !Popup::is_any_open(ctx)
                        && area.is_positive()
                        && !ctx.will_discard()
                    {
                        s.mark_visible(
                            ctx.input(|i| i.focused && i.viewport().minimized != Some(true)),
                        );
                    }
                }
                let mut composer = panel(ui, bottom, "compose");
                composer::show(&mut composer, s, &self.theme);
            });
        if crate::fonts::apply(ctx, &mut self.fonts) {
            s.history.invalidate();
            ctx.request_repaint();
        }
        if self.updates.replacing() {
            Modal::new("restarting".into()).show(ctx, |ui| {
                ui.label(self.updates.label());
            });
            return;
        }
        if !s.home.open && !self.closing && !self.settings_open && !self.editor.open() {
            question::dialog(ctx, s, &self.theme);
        }
        if self.settings_open && !self.closing {
            self.preferences(ctx, s);
            if !self.settings_open {
                self.updates.error = None;
            }
        }
        if !self.settings_open || self.closing {
            s.voice.close_panel();
        }
        if !self.settings_open || self.closing || s.local != Some(s.target.0) {
            s.close_phone();
        }
        if !self.closing && self.editor.show(ctx, s, &self.theme) {
            self.tree.show_lead();
        }
        if !self.closing {
            crate::pictures::viewer(ctx, &self.theme);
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
