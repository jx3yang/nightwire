//! Adapted from Reality Marble's conversation reader. Render locally without
//! fetching resources or executing links, HTML, or commands in the transcript.
mod links;
pub use links::set_local;
mod math;
mod rich;
use eframe::egui::{text::LayoutJob, *};
const WHITE: Color32 = Color32::from_rgb(223, 229, 243);
const GREEN: Color32 = Color32::from_rgb(130, 232, 188);
const RED: Color32 = Color32::from_rgb(255, 162, 170);
const GOLD: Color32 = Color32::from_rgb(250, 206, 135);
const BLUE: Color32 = Color32::from_rgb(149, 205, 255);

fn span(job: &mut LayoutJob, s: &str, color: Color32, mono: bool, size: f32) {
    let font = if mono {
        FontId::monospace(13.)
    } else {
        FontId::proportional(size)
    };
    job.append(s, 0., TextFormat::simple(font, color));
}

fn code(job: &mut LayoutJob, line: &str, diff: bool) {
    if diff {
        let color = match line.as_bytes().first() {
            Some(b'+') => GREEN,
            Some(b'-') => RED,
            Some(b'@') => BLUE,
            _ => WHITE,
        };
        span(job, line, color, true, 13.);
        return;
    }
    let mut remaining = line;
    while !remaining.is_empty() {
        if job.sections.len() > 1024 {
            span(job, remaining, WHITE, true, 13.);
            return;
        }
        let first = remaining.chars().next().unwrap();
        let (len, color) = if remaining.starts_with("//") || first == '#' {
            (remaining.len(), Color32::from_rgb(155, 172, 184))
        } else if first == '"' || first == '\'' {
            let rest = &remaining[1..];
            (rest.find(first).map_or(remaining.len(), |i| i + 2), GREEN)
        } else if first.is_alphanumeric() || first == '_' {
            let n = remaining
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(remaining.len());
            let token = &remaining[..n];
            let color = match token {
                "fn" | "async" | "await" | "let" | "const" | "mut" | "pub" | "if" | "else"
                | "match" | "true" | "false" | "return" | "function" | "def" | "class"
                | "import" | "from" | "for" | "in" | "struct" | "impl" | "use" | "type"
                | "self" => BLUE,
                _ if first.is_numeric() || remaining[n..].starts_with('(') => GOLD,
                _ => WHITE,
            };
            (n, color)
        } else {
            (first.len_utf8(), WHITE)
        };
        span(job, &remaining[..len], color, true, 13.);
        remaining = &remaining[len..];
    }
}
pub fn render(ui: &mut Ui, text: &str) {
    rich::show(ui, text, ui.visuals().hyperlink_color);
}
#[test]
fn renders_diff_and_keeps_unicode() {
    let mut job = LayoutJob::default();
    code(&mut job, "+after", true);
    code(&mut job, "-before", true);
    code(&mut job, "fn f(){ let α = 42; }", false);
    assert!(job.text.contains("α"));
    for color in [GREEN, RED, GOLD] {
        assert!(job.sections.iter().any(|s| s.format.color == color));
    }
}

#[test]
fn narrow_chat_renders_table_and_math_locally() {
    let ctx = Context::default();
    math::warm(&ctx, "E=mc^2", false);
    math::warm(&ctx, r"\frac{a}{b}", true);
    let sample = r"# Metrics

| Quantity | Result | Notes |
|---|---:|---|
| Latency | 16 ms | **Improved** |

Inline math $E=mc^2$ and display math
\[
\frac{a}{b}
\]";
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(230., 600.))),
        ..Default::default()
    };
    let output = ctx.run(input, |ctx| {
        CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
            let start = ui.next_widget_position();
            render(ui, sample);
            assert!(ui.min_rect().width() <= 232.);
            assert!(ui.next_widget_position().y - start.y > 100.);
        });
    });
    let meshes = ctx.tessellate(output.shapes, output.pixels_per_point);
    let textures = meshes
        .iter()
        .filter_map(|shape| match &shape.primitive {
            epaint::Primitive::Mesh(mesh) if mesh.texture_id != TextureId::default() => {
                Some(mesh.texture_id)
            }
            _ => None,
        })
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(textures.len(), 2);
}
