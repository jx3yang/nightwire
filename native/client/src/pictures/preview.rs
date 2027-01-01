use super::{Scope, Source, Upload, decode};
use crate::{State, glass::Theme};
use egui::*;
use std::{
    collections::VecDeque,
    sync::{Arc, LazyLock, OnceLock, mpsc},
};

struct Loaded {
    texture: TextureHandle,
    original: Vec2,
}
type Slot = Arc<OnceLock<Option<Loaded>>>;
type Cache = VecDeque<(Id, Slot, u64)>;
struct Request {
    ctx: Context,
    slot: Slot,
    scope: Scope,
    source: Source,
    width: u32,
}
const SCOPE: &str = "picture source";
const CACHE: &str = "picture cache";
const VIEWER: &str = "picture preview";
const INK: Color32 = Color32::from_rgb(163, 178, 197);
static DECODER: LazyLock<mpsc::SyncSender<Request>> = LazyLock::new(|| {
    let (tx, rx) = mpsc::sync_channel::<Request>(48);
    let _ = std::thread::Builder::new()
        .name("nightwire-pictures".into())
        .spawn(move || {
            for task in rx {
                if Arc::strong_count(&task.slot) == 1 {
                    continue;
                }
                let image = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let bytes = task.scope.fetch(&task.source).ok()?;
                    let image = decode(&bytes).ok()?;
                    drop(bytes);
                    let original = vec2(image.width() as f32, image.height() as f32);
                    let w = task.width;
                    let thumb = if image.width().max(image.height()) > w {
                        image.thumbnail(w, w)
                    } else {
                        image
                    };
                    let data = thumb.into_rgba8();
                    let pixels = ColorImage::from_rgba_unmultiplied(
                        [data.width() as usize, data.height() as usize],
                        &data,
                    );
                    let texture =
                        task.ctx
                            .load_texture("attachment", pixels, TextureOptions::LINEAR);
                    Some(Loaded { texture, original })
                }))
                .ok()
                .flatten();
                let _ = task.slot.set(image);
                task.ctx.request_repaint();
            }
        });
    tx
});

pub fn local_base(ctx: &Context) -> Option<url::Url> {
    let active = ctx.data(|d| d.get_temp::<Scope>(Id::new(SCOPE)))?;
    if !active.local() {
        return None;
    }
    url::Url::from_directory_path(active.workspace?).ok()
}

pub fn scope(ctx: &Context, s: &State) {
    let active = Scope::active(s);
    ctx.data_mut(|d| {
        if d.get_temp::<Scope>(Id::new(SCOPE)).as_ref() != Some(&active) {
            d.insert_temp(Id::new(SCOPE), active);
            d.remove::<Cache>(Id::new(CACHE));
            d.remove::<Zoom>(Id::new(VIEWER));
        }
    });
}

fn cached(ctx: &Context, source: &Source, width: u32, visible: bool) -> Slot {
    let id = source.id().with(width);
    let now = ctx.cumulative_pass_nr();
    let (slot, load) = ctx.data_mut(|d| {
        let cache = d.get_temp_mut_or_default::<Cache>(Id::new(CACHE));
        if let Some(i) = cache.iter().position(|(k, _, _)| *k == id) {
            let (_, s, last) = cache.remove(i).unwrap();
            let retry = visible && matches!(s.get(), Some(None)) && now > last + 150;
            if !retry {
                cache.push_back((id, s.clone(), if visible { now } else { last }));
                return (s, false);
            }
        }
        let slot = Slot::default();
        if !visible {
            return (slot, false);
        }
        // Evict by texture size as well as count. Never churn visible images.
        let mut pixels = 0usize;
        cache.retain(|(_, s, last)| {
            if now.saturating_sub(*last) >= 250 {
                return false;
            }
            pixels += s
                .get()
                .and_then(|r| r.as_ref())
                .map_or(0, |m| m.texture.size().iter().product());
            true
        });
        while (cache.len() >= 24 || pixels > 4_000_000) && cache.iter().any(|e| e.2 != now) {
            let i = cache
                .iter()
                .enumerate()
                .filter(|(_, e)| e.2 != now)
                .min_by_key(|(_, e)| e.2)
                .unwrap()
                .0;
            let (_, s, _) = cache.remove(i).unwrap();
            if let Some(Some(pic)) = s.get() {
                pixels = pixels.saturating_sub(pic.texture.size().iter().product());
            }
        }
        cache.push_back((id, slot.clone(), now));
        (slot, true)
    });
    if load {
        let scope = ctx
            .data(|d| d.get_temp::<Scope>(Id::new(SCOPE)))
            .unwrap_or_default();
        if DECODER
            .try_send(Request {
                ctx: ctx.clone(),
                slot: slot.clone(),
                scope,
                source: source.clone(),
                width,
            })
            .is_err()
        {
            let _ = slot.set(None);
        }
    }
    slot
}

fn open(ui: &Ui, source: &Source, label: &str) {
    let key = Id::new(VIEWER);
    ui.data_mut(|d| {
        d.insert_temp(
            key,
            Zoom {
                source: source.clone(),
                label: label.into(),
                zoom: false,
            },
        )
    });
    ui.ctx().request_repaint();
}

fn fit(size: Vec2, bounds: Vec2) -> Vec2 {
    size * (bounds.x / size.x).min(bounds.y / size.y).min(1.)
}

fn paint(p: &Painter, rect: Rect, pic: &Loaded, radius: u8) {
    p.add(
        epaint::RectShape::filled(rect, radius, Color32::WHITE).with_texture(
            pic.texture.id(),
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
        ),
    );
}

fn alt(text: &str, source: &Source) -> String {
    let name = if text.trim().is_empty() {
        source.label()
    } else {
        text
    };
    name.chars().take(150).collect()
}

pub fn draw(ui: &mut Ui, source: &Source, label: &str) {
    let label = alt(label, source);
    let max = vec2(ui.available_width().clamp(64., 660.), 330.);
    let visible = ui
        .clip_rect()
        .expand(420.)
        .y_range()
        .contains(ui.cursor().top());
    let slot = cached(ui.ctx(), source, 960, visible);
    let photo = slot.get().and_then(Option::as_ref);
    let size = match photo {
        Some(m) => fit(m.original, max),
        None => vec2(
            max.x.min(310.),
            if slot.get().is_some() { 38. } else { 96. },
        ),
    };
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    if !ui.is_rect_visible(r) {
        return;
    }
    let p = ui.painter();
    if let Some(image) = photo {
        paint(p, r, image, 10);
        p.rect_stroke(
            r,
            10,
            Stroke::new(
                1_f32,
                INK.gamma_multiply(if resp.hovered() { 0.65 } else { 0.17 }),
            ),
            StrokeKind::Inside,
        );
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, format!("View {label}")));
        if resp
            .on_hover_cursor(CursorIcon::ZoomIn)
            .on_hover_text(&label)
            .clicked()
        {
            open(ui, source, &label);
        }
    } else {
        p.rect_filled(r, 10, INK.gamma_multiply(0.07));
        let loading = slot.get().is_none();
        let text = if loading {
            "Loading image…"
        } else {
            "Image unavailable   ·   Retry"
        };
        p.text(
            r.center(),
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(13.),
            INK,
        );
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, !loading, text));
        if !loading
            && resp
                .on_hover_text(label)
                .on_hover_cursor(CursorIcon::PointingHand)
                .clicked()
        {
            let key = source.id().with(960_u32);
            ui.data_mut(|d| {
                d.get_temp_mut_or_default::<Cache>(Id::new(CACHE))
                    .retain(|(id, _, _)| *id != key)
            });
            ui.ctx().request_repaint();
        }
    }
}

pub fn tray(ui: &mut Ui, images: &mut Vec<Upload>, theme: &Theme) {
    let mut remove = None;
    ScrollArea::horizontal()
        .id_salt("pictures")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.;
                for (i, upload) in images.iter().enumerate() {
                    let source = Source::Upload(upload.clone());
                    let (frame, resp) = ui.allocate_exact_size(vec2(85., 67.), Sense::click());
                    let rect = frame.shrink2(vec2(3., 4.));
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    let slot = cached(ui.ctx(), &source, 180, true);
                    let p = ui.painter();
                    p.rect_filled(rect, 9, theme.bg);
                    if let Some(Some(pic)) = slot.get() {
                        let bounds =
                            Rect::from_center_size(rect.center(), fit(pic.original, rect.size()));
                        paint(p, bounds, pic, 6);
                    } else {
                        p.text(
                            rect.center(),
                            Align2::CENTER_CENTER,
                            if slot.get().is_some() {
                                "Preview failed"
                            } else {
                                "…"
                            },
                            FontId::proportional(11.),
                            INK,
                        );
                    }
                    p.rect_stroke(
                        rect,
                        9,
                        Stroke::new(1_f32, theme.accent.gamma_multiply(0.26)),
                        StrokeKind::Inside,
                    );
                    let c = frame.right_top() + vec2(-10., 11.);
                    let close = ui.interact(
                        Rect::from_center_size(c, Vec2::splat(22.)),
                        ui.id().with(("remove", i)),
                        Sense::click(),
                    );
                    p.circle_filled(
                        c,
                        9.,
                        if close.hovered() {
                            Color32::from_rgb(169, 71, 78)
                        } else {
                            theme.panel
                        },
                    );
                    for sign in [-1., 1.] {
                        let d = vec2(3., 3. * sign);
                        p.line_segment([c - d, c + d], Stroke::new(1.5_f32, Color32::WHITE));
                    }
                    close.widget_info(|| {
                        WidgetInfo::labeled(
                            WidgetType::Button,
                            true,
                            format!("Remove image {}", i + 1),
                        )
                    });
                    resp.widget_info(|| {
                        WidgetInfo::labeled(
                            WidgetType::Button,
                            true,
                            format!("Preview image {}", i + 1),
                        )
                    });
                    if close
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text("Remove image")
                        .clicked()
                    {
                        remove = Some(i);
                    } else if resp
                        .on_hover_cursor(CursorIcon::ZoomIn)
                        .on_hover_text(&upload.name)
                        .clicked()
                    {
                        open(ui, &source, &upload.name);
                    }
                }
            });
        });
    if let Some(i) = remove {
        images.remove(i);
        ui.ctx().request_repaint();
    }
}

#[derive(Clone)]
struct Zoom {
    source: Source,
    label: String,
    zoom: bool,
}
pub fn viewing(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp::<Zoom>(Id::new(VIEWER)).is_some())
}
pub fn viewer(ctx: &Context, theme: &Theme) {
    let id = Id::new(VIEWER);
    let Some(mut image) = ctx.data(|d| d.get_temp::<Zoom>(id)) else {
        return;
    };
    let slot = cached(ctx, &image.source, 2560, true);
    let available = (ctx.content_rect().size() - vec2(78., 120.)).max(vec2(225., 135.));
    let mut close = false;
    let mut toggle = false;
    let modal = Modal::new(id)
        .frame(
            Frame::new()
                .fill(theme.panel)
                .inner_margin(14)
                .corner_radius(14),
        )
        .show(ctx, |ui| {
            let pic = slot.get().and_then(Option::as_ref);
            let fitted = pic
                .map(|p| fit(p.original, available))
                .unwrap_or(vec2(296., 128.));
            let display = match pic {
                // Make zoom useful even when the original already fits.
                Some(pic) if image.zoom => pic.texture.size_vec2().max(fitted * 2.),
                _ => fitted,
            };
            let size = display.min(available);
            ui.set_width(size.x.max(285.).min(available.x));
            ui.horizontal(|ui| {
                ui.add_sized(
                    vec2((ui.available_width() - 84.).max(80.), 25.),
                    Label::new(&image.label).truncate(),
                );
                if ui.button("Close").on_hover_text("Esc").clicked() {
                    close = true;
                }
            });
            if let Some(pic) = pic {
                ui.label(
                    RichText::new(format!(
                        "{} × {}   ·   {}",
                        pic.original.x,
                        pic.original.y,
                        if image.zoom {
                            "Click to fit"
                        } else {
                            "Click to zoom"
                        }
                    ))
                    .color(INK)
                    .size(12.),
                );
                ScrollArea::both()
                    .id_salt((image.source.id(), image.zoom))
                    // A modal initially measures its contents at minimum size.
                    // Give it the actual viewport instead of the scroll default.
                    .min_scrolled_width(size.x)
                    .min_scrolled_height(size.y)
                    .max_width(size.x)
                    .max_height(size.y)
                    .show(ui, |ui| {
                        let (r, resp) = ui.allocate_exact_size(display, Sense::click());
                        paint(ui.painter(), r, pic, 7);
                        toggle = resp
                            .on_hover_cursor(if image.zoom {
                                CursorIcon::ZoomOut
                            } else {
                                CursorIcon::ZoomIn
                            })
                            .clicked();
                    });
            } else {
                ui.label(if slot.get().is_some() {
                    "Image unavailable"
                } else {
                    "Opening image…"
                });
            }
        });
    if close || modal.should_close() {
        ctx.data_mut(|d| {
            d.remove::<Zoom>(id);
            d.get_temp_mut_or_default::<Cache>(Id::new(CACHE))
                .retain(|(k, _, _)| *k != image.source.id().with(2560_u32));
        });
        ctx.request_repaint();
    } else if toggle {
        image.zoom = !image.zoom;
        ctx.data_mut(|d| d.insert_temp(id, image));
    }
}
