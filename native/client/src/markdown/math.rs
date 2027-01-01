use super::*;
use ratex_types::{color::Color, math_style::MathStyle};
use std::{
    collections::VecDeque,
    sync::{Arc, OnceLock, mpsc},
};

fn raster(tex: &str, display: bool) -> Option<ColorImage> {
    if tex.len() > 2048 || tex.matches('\\').count() > 128 || tex.matches('{').count() > 128 {
        return None;
    }
    let ast = ratex_parser::parse(tex).ok()?;
    let options = ratex_layout::LayoutOptions {
        color: Color::WHITE,
        style: if display {
            MathStyle::Display
        } else {
            MathStyle::Text
        },
        ..Default::default()
    };
    let boxes = ratex_layout::layout(&ast, &options);
    ratex_layout::validate_layout(&boxes).ok()?;
    let list = ratex_layout::to_display_list(&boxes);
    let size = if display { 19. } else { 16. };
    let w = list.width * size * 2. + 8.;
    let h = (list.height + list.depth) * size * 2. + 8.;
    if !(0.0..=4096.).contains(&w) || !(0.0..=1024.).contains(&h) || w * h > 500_000. {
        return None;
    }
    let bytes = ratex_render::render_to_png(
        &list,
        &ratex_render::RenderOptions {
            font_size: size as f32,
            padding: 2.,
            device_pixel_ratio: 2.,
            background_color: Color::new(0., 0., 0., 0.),
            ..Default::default()
        },
    )
    .ok()?;
    let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    Some(ColorImage::from_rgba_unmultiplied(
        [image.width() as usize, image.height() as usize],
        image.as_raw(),
    ))
}

type Slot = Arc<OnceLock<Option<TextureHandle>>>;
type Cache = VecDeque<(Id, Slot, u64)>;
struct Task {
    ctx: Context,
    slot: Slot,
    tex: String,
    display: bool,
}

fn queue() -> &'static mpsc::SyncSender<Task> {
    static QUEUE: OnceLock<mpsc::SyncSender<Task>> = OnceLock::new();
    QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<Task>(64);
        let _ = std::thread::Builder::new()
            .name("math".into())
            .stack_size(16 << 20)
            .spawn(move || {
                for job in rx {
                    if Arc::strong_count(&job.slot) == 1 {
                        continue;
                    }
                    let image = std::panic::catch_unwind(|| raster(&job.tex, job.display))
                        .ok()
                        .flatten();
                    let _ = job.slot.set(
                        image.map(|i| job.ctx.load_texture("math", i, TextureOptions::LINEAR)),
                    );
                    job.ctx.request_repaint_of(ViewportId::ROOT);
                }
            });
        tx
    })
}

fn cached(ctx: &Context, tex: &str, display: bool, visible: bool) -> Slot {
    let key = Id::new((tex, display));
    let pass = ctx.cumulative_pass_nr();
    let (slot, new) = ctx.data_mut(|data| {
        let cache = data.get_temp_mut_or_default::<Cache>(Id::new("math cache"));
        if !visible {
            // Reuse intrinsic sizes above the viewport without keeping
            // off-screen textures hot or submitting any new rendering jobs.
            return (
                cache
                    .iter()
                    .find(|(k, _, _)| *k == key)
                    .map(|(_, slot, _)| slot.clone())
                    .unwrap_or_default(),
                false,
            );
        }
        if let Some(i) = cache.iter().position(|(k, _, _)| *k == key) {
            let (_, item, _) = cache.remove(i).unwrap();
            cache.push_back((key, item.clone(), pass));
            return (item, false);
        }
        // Never evict a texture used earlier in this pass. Otherwise long
        // threads continually requeue the same formulas and repaint forever.
        let slot = Slot::default();
        if cache.len() >= 64 {
            if cache.front().is_some_and(|entry| entry.2 == pass) {
                return (slot, false);
            }
            cache.pop_front();
        }
        cache.push_back((key, slot.clone(), pass));
        (slot, true)
    });
    if new
        && queue()
            .try_send(Task {
                ctx: ctx.clone(),
                slot: slot.clone(),
                tex: tex.into(),
                display,
            })
            .is_err()
    {
        let _ = slot.set(None);
    }
    slot
}

pub(super) fn draw(ui: &mut Ui, tex: &str, display: bool, raw: &str, width: f32) {
    let visible = ui
        .clip_rect()
        .expand(300.)
        .y_range()
        .contains(ui.cursor().top());
    let slot = cached(ui.ctx(), tex, display, visible);
    if let Some(Some(t)) = slot.get() {
        let size = t.size_vec2() / 2.;
        let scale = (width.max(1.) / size.x).min(1.);
        ui.add(Image::new((t.id(), size * scale)).tint(WHITE))
            .on_hover_text(raw);
    } else {
        ui.add(Label::new(raw).wrap().selectable(true));
    }
}

#[cfg(test)]
pub(super) fn warm(ctx: &Context, tex: &str, display: bool) {
    let slot = cached(ctx, tex, display, true);
    for _ in 0..500 {
        if slot.get().is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(matches!(slot.get(), Some(Some(_))), "{tex}");
}

#[test]
fn renders_math() {
    let img = raster(r"\frac{-b\pm\sqrt{b^2-4ac}}{2a}", true).unwrap();
    assert!(img.height() > 45 && img.pixels.iter().any(|p| p.a() > 150));
    assert!(raster(r"\rule{1000em}{1000em}", true).is_none());
}
