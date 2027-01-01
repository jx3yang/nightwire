//! The sidebar gear and F1 open the same lightweight panel.
use super::*;
use crate::glass::Palette;

const SHORTCUTS: &[(&str, &str)] = &[
    ("Ctrl+1", "Home"),
    ("Ctrl+N", "New session"),
    ("Ctrl+K", "Find a session"),
    ("Ctrl+Tab", "Next visible session"),
    ("Ctrl+Shift+Tab", "Previous visible session"),
    ("Ctrl+B", "Toggle sidebar"),
    ("Alt+Left", "Return to the lead"),
    ("Ctrl+F", "Find in conversation"),
    ("PgUp / PgDn", "Scroll history"),
    ("Ctrl+End", "Jump to latest"),
    ("Enter", "Send or steer the current turn"),
    ("Right-click file", "Open or show in Explorer"),
    ("Shift+Enter", "Insert a new line"),
    ("Ctrl+V", "Paste text or images"),
    ("Ctrl+Backspace", "Delete previous word"),
    ("Drag a session", "Reorder or move to a folder"),
    ("F2", "Edit name and folder"),
    ("F5", "Refresh"),
    ("Ctrl+Shift+R", "Restart client"),
    ("F1 or Ctrl+,", "Settings and shortcuts"),
];

impl Desktop {
    fn update_controls(&mut self, ctx: &Context, ui: &mut Ui, local: bool) {
        let idle = !self.updates.busy();
        let can_build = self.updates.can_build();
        let accent = self.theme.accent;
        ui.horizontal(|ui| {
            let width = if can_build {
                (ui.available_width() - ui.spacing().item_spacing.x) / 2.
            } else {
                ui.available_width()
            };
            let title = if self.updates.available { "Restart to update" } else { "Restart client" };
            let restart = Button::new(RichText::new(title).color(self.theme.bg))
                .fill(accent)
                .min_size(vec2(width, 32.))
                .corner_radius(9);
            if ui.add_enabled(idle, restart)
                .on_hover_text("Reopen this session with the latest verified client. Keep unsent drafts.")
                .clicked() {
                self.updates.request(ctx, false);
            }
            if can_build {
                let build = Button::new("Build and restart")
                    .fill(self.theme.panel.lerp_to_gamma(accent, 0.10))
                    .stroke(Stroke::new(1_f32, accent.gamma_multiply(0.28)))
                    .min_size(vec2(width, 32.))
                    .corner_radius(9);
                if ui.add_enabled(idle, build)
                    .on_hover_text("Test the local checkout with build.cmd. Restart only this window on success.")
                    .clicked() {
                    self.updates.request(ctx, true);
                }
            }
        });
        if can_build && local {
            ui.add_space(4.);
            ui.horizontal(|ui|{
                let width=(ui.available_width()-ui.spacing().item_spacing.x)/2.;
                let button=Button::new("Update all").fill(accent.gamma_multiply(0.25)).min_size(vec2(width,32.)).corner_radius(9);
                if ui.add_enabled(idle,button).on_hover_text("Use the local checkout. Build only when needed. Keep active turns running and reopen the window if it changed.").clicked(){
                    self.updates.update_host(ctx,"All");
                }
                ui.add_enabled_ui(idle,|ui|{
                    ui.menu_button("Update component",|ui|{
                        for (name,part) in [("Session API","API"),("Discord gateway","Discord"),("Scheduler","Scheduler"),("Future agent runners","Runners")]{
                            if ui.button(name).clicked(){
                                self.updates.update_host(ctx,part);
                                ui.close();
                            }
                        }
                    });
                });
            });
        }
        if let Some(error) = self.updates.error {
            ui.colored_label(Color32::LIGHT_RED, error);
        } else {
            ui.label(
                RichText::new(self.updates.label())
                    .size(13.)
                    .color(if idle { MUTED } else { accent }),
            );
        }
    }

    pub(super) fn preferences(&mut self, ctx: &Context, local: bool, access: Option<&str>) {
        let style = Frame::window(&ctx.style())
            .fill(self.theme.panel)
            .inner_margin(17)
            .corner_radius(18)
            .stroke(Stroke::new(1_f32, self.theme.accent.gamma_multiply(0.24)));
        let id = Id::new("preferences");
        let modal = Modal::new(id)
            .area(Modal::default_area(id).default_height(ctx.content_rect().height().min(680.)))
            .frame(style)
            .show(ctx, |ui| {
                ui.set_width((ctx.content_rect().width() - 62.).clamp(264., 376.));
                ui.horizontal(|ui| {
                    ui.heading("Settings and shortcuts");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if tool(ui, Icon::Close, "Close", MUTED).clicked() {
                            self.settings_open = false;
                        }
                    });
                });
                ui.add_space(4.);
                ui.label(RichText::new("Theme").color(MUTED).size(13.));
                ui.horizontal(|ui| {
                    let width = (ui.available_width() - ui.spacing().item_spacing.x) / 2.;
                    for palette in [Palette::BlackGlass, Palette::MidnightBlue] {
                        let [bg, panel, accent, _] = palette.colors();
                        let selected = self.theme.palette == palette;
                        let (rect, r) = ui.allocate_exact_size(vec2(width, 42.), Sense::click());
                        r.widget_info(|| {
                            WidgetInfo::selected(
                                WidgetType::RadioButton,
                                true,
                                selected,
                                palette.label(),
                            )
                        });
                        let p = ui.painter();
                        let hot = hover(ui, &r);
                        let base = if selected {
                            panel.lerp_to_gamma(accent, 0.10)
                        } else {
                            bg
                        };
                        p.rect_filled(rect, 10, base.lerp_to_gamma(accent, 0.09 * hot));
                        p.rect_stroke(
                            rect,
                            10,
                            Stroke::new(
                                1_f32,
                                accent.gamma_multiply(if selected { 0.8 } else { 0.25 }),
                            ),
                            StrokeKind::Inside,
                        );
                        p.circle_filled(rect.left_center() + vec2(17., 0.), 6., accent);
                        label(
                            p,
                            Rect::from_min_max(rect.min + vec2(31., 0.), rect.max - vec2(24., 0.)),
                            palette.label(),
                            14.,
                            TEXT,
                        );
                        if selected {
                            icon(p, rect.right_center() - vec2(17., 0.), Icon::Check, accent);
                        }
                        if r.on_hover_cursor(CursorIcon::PointingHand).clicked()
                            && (!selected || self.preference_error)
                        {
                            self.preference_error = !self.theme.choose(ctx, palette);
                        }
                    }
                });
                if self.preference_error {
                    ui.small("Couldn’t save this color. It applies to this window only.");
                }
                ui.add_space(5.);
                ui.separator();
                self.update_controls(ctx, ui, local);
                if let Some(access)=access {
                    ui.label(RichText::new(format!("Desktop default   ·   {access}")).size(13.).color(self.theme.accent))
                        .on_hover_text("Applies to the next turn in desktop and imported chats on this host. Discord threads keep their own permissions. Full host runs commands as the Windows user.");
                }
                ui.separator();
                ui.label(RichText::new("Keyboard shortcuts").color(MUTED).size(13.));
                ScrollArea::vertical()
                    .max_height(
                        (ctx.content_rect().height() - if access.is_some() { 22. } else { 0. }
                            - if self.updates.error.is_some() {
                                415.
                            } else {
                                365.
                            })
                        .clamp(66., 455.),
                    )
                    .show(ui, |ui| {
                        Grid::new("keys")
                            .min_col_width(128.)
                            .spacing(vec2(16., 7.))
                            .show(ui, |ui| {
                                for &(keys, what) in SHORTCUTS {
                                    ui.colored_label(self.theme.accent, keys);
                                    ui.label(what);
                                    ui.end_row();
                                }
                            });
                        ui.add_space(6.);
                        ui.separator();
                        ui.collapsing("KaTeX font license", |ui| {
                            ui.label(include_str!("../licenses/katex/FONT_NOTICE.txt"));
                            ui.label(include_str!("../licenses/katex/OFL.txt"));
                        });
                    });
            });
        if modal.should_close() {
            self.settings_open = false;
        }
    }
}
