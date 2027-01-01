use super::*;
use egui::cache::{ComputerMut, FrameCache};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use std::{borrow::Cow, sync::Arc};
const FEATURES: Options = Options::ENABLE_TABLES
    .union(Options::ENABLE_STRIKETHROUGH)
    .union(Options::ENABLE_TASKLISTS)
    .union(Options::ENABLE_MATH)
    .union(Options::ENABLE_GFM);

// Keep just the messages still being drawn. Scrolling and hover repaints can
// reuse the parse, while layout still follows the current font and width.
#[derive(Default)]
struct Parse;
type Events = Arc<[Event<'static>]>;
impl ComputerMut<&str, Events> for Parse {
    fn compute(&mut self, source: &str) -> Events {
        Parser::new_ext(&normalize(source), FEATURES)
            .map(Event::into_static)
            .collect()
    }
}

fn parsed(ctx: &Context, source: &str) -> Events {
    ctx.memory_mut(|memory| {
        memory
            .caches
            .cache::<FrameCache<Events, Parse>>()
            .get(source)
    })
}

// Translate bracket math outside literal regions before CommonMark unescapes it.
fn normalize(source: &str) -> Cow<'_, str> {
    if !source.contains(r"\[") && !source.contains(r"\(") && !source.contains("](") {
        return Cow::Borrowed(source);
    }
    let mut output = String::new();
    let mut from = 0;
    for (event, range) in Parser::new_ext(source, FEATURES).into_offset_iter() {
        if range.start >= from
            && matches!(
                event,
                Event::Start(Tag::CodeBlock(_))
                    | Event::Code(_)
                    | Event::InlineMath(_)
                    | Event::DisplayMath(_)
                    | Event::Html(_)
                    | Event::InlineHtml(_)
            )
        {
            normal_text(&source[from..range.start], &mut output);
            output.push_str(&source[range.clone()]);
            from = range.end;
        }
    }
    normal_text(&source[from..], &mut output);
    Cow::Owned(output)
}
// Providers sometimes send unescaped spaces or Windows separators. Normalize
// only drive paths and file URLs, outside of literal code and math.
fn normal_text(mut s: &str, out: &mut String) {
    while let Some((prefix, tail)) = s.split_once("](") {
        delimiters(prefix, out);
        out.push_str("](");
        s = tail;
        if !matches!(
            tail.as_bytes(),
            [b'a'..=b'z' | b'A'..=b'Z', b':', b'/' | b'\\', ..]
        ) && !tail.starts_with("file:///")
            && !tail.starts_with("./")
            && !tail.starts_with(".\\")
        {
            continue;
        }
        let mut depth = 0;
        let end = tail
            .char_indices()
            .take_while(|(_, c)| !matches!(c, '\r' | '\n'))
            .find_map(|(i, c)| {
                match c {
                    '(' => depth += 1,
                    ')' if depth == 0 => return Some(i),
                    ')' => depth -= 1,
                    _ => {}
                }
                None
            });
        if let Some(end) = end {
            let path = &tail[..end];
            if !path.contains(['"', '<', '>']) {
                out.push_str(&path.replace('\\', "/").replace(' ', "%20"));
                s = &tail[end..];
            }
        }
    }
    delimiters(s, out)
}
fn delimiters(mut s: &str, out: &mut String) {
    while let Some(i) = s.find('\\') {
        out.push_str(&s[..i]);
        s = &s[i..];
        let (close, mark) = if s.starts_with(r"\[") {
            (r"\]", "$$")
        } else if s.starts_with(r"\(") {
            (r"\)", "$")
        } else {
            let n = if s.starts_with(r"\\") { 2 } else { 1 };
            out.push_str(&s[..n]);
            s = &s[n..];
            continue;
        };
        if let Some((body, rest)) = s[2..].split_once(close) {
            out.push_str(mark);
            out.push_str(body.trim());
            out.push_str(mark);
            s = rest;
        } else {
            out.push_str(&s[..2]);
            s = &s[2..];
        }
    }
    out.push_str(s);
}

enum Inline {
    Equation(String),
    Link(String, String),
}
#[derive(Default)]
struct Run {
    job: LayoutJob,
    parts: Vec<(LayoutJob, Inline)>,
}
impl Run {
    fn draw(self, ui: &mut Ui, align: Align) {
        if self.parts.is_empty() {
            ui.add(Label::new(self.job).halign(align).wrap().selectable(true));
        } else {
            let width = ui.available_width();
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 0.;
                for (before, item) in self.parts {
                    if !before.text.is_empty() {
                        ui.add(Label::new(before).wrap().selectable(true));
                    }
                    match item {
                        Inline::Equation(tex) => {
                            math::draw(ui, &tex, false, &format!("${tex}$"), width)
                        }
                        Inline::Link(label, dest) => links::draw(ui, &label, &dest),
                    }
                }
                if !self.job.text.is_empty() {
                    ui.add(Label::new(self.job).wrap().selectable(true));
                }
            });
        }
    }
}
#[derive(Default)]
struct Style {
    has_bold: bool,
    strong: usize,
    italic: usize,
    strike: usize,
    link: usize,
    heading: usize,
    quote: usize,
}
impl Style {
    fn append(&self, job: &mut LayoutJob, text: &str, mono: bool, accent: Color32) {
        let size = match self.heading {
            1 => 19.,
            2 => 17.,
            3.. => 16.,
            _ if self.strong > 0 => 15.,
            _ => 14.,
        };
        let color = if self.link > 0 {
            BLUE
        } else if self.heading > 0 {
            accent
        } else if self.strong > 0 {
            Color32::from_rgb(249, 250, 254)
        } else if mono {
            GOLD
        } else {
            WHITE
        };
        let mut format = TextFormat::simple(
            if mono {
                FontId::monospace(13.)
            } else {
                FontId::proportional(size)
            },
            color,
        );
        if self.has_bold && self.strong > 0 && self.link == 0 && !mono {
            format.font_id.family = crate::fonts::strong();
        }
        format.italics = self.italic > 0;
        if self.strike > 0 {
            format.strikethrough = Stroke::new(1_f32, color);
        }
        if mono {
            format.background = Color32::from_black_alpha(60);
        }
        job.append(text, 0., format);
    }
}

#[derive(Default)]
struct Table {
    align: Vec<Alignment>,
    rows: Vec<Vec<Run>>,
}
impl Table {
    fn draw(self, ui: &mut Ui) {
        let n = self.align.len();
        if n == 0 {
            return;
        }
        let mut align: Vec<_> = self
            .align
            .iter()
            .map(|a| match a {
                Alignment::Right => Align::Max,
                Alignment::Center => Align::Center,
                _ => Align::Min,
            })
            .collect();
        let mut measured = vec![45f32; n];
        let mut numbers = vec![0; n];
        for (i, row) in self.rows.iter().enumerate() {
            for (j, cell) in row.iter().take(n).enumerate() {
                let text = &cell.job.text;
                if i > 0 && text.bytes().any(|b| b.is_ascii_digit()) {
                    numbers[j] += 1;
                }
                let width = ui.fonts_mut(|f| {
                    f.layout_no_wrap(text.clone(), FontId::proportional(14.), WHITE)
                        .size()
                        .x
                });
                measured[j] = measured[j].max(width.min(300.));
            }
        }
        for j in 1..n {
            if self.align[j] == Alignment::None
                && numbers[j] > 0
                && numbers[j] * 2 >= self.rows.len() - 1
            {
                align[j] = Align::Max;
            }
        }
        let width = ui.available_width().max(n as f32 * 86.);
        let sum = measured.iter().sum::<f32>();
        let widths: Vec<_> = measured
            .iter()
            .map(|w| (width - 16. * n as f32) * (0.23 / n as f32 + 0.77 * w / sum))
            .collect();
        ui.add_space(2.);
        let id = ui.next_auto_id();
        ScrollArea::horizontal()
            .id_salt(id)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let count = self.rows.len();
                for (i, row) in self.rows.into_iter().enumerate() {
                    let rect = ui
                        .horizontal_top(|ui| {
                            for (j, mut cell) in row.into_iter().take(n).enumerate() {
                                let w = widths[j];
                                if i == 0 {
                                    for section in &mut cell.job.sections {
                                        section.format.color = Color32::from_rgb(174, 199, 217);
                                        section.format.font_id.size = 13.;
                                    }
                                }
                                ui.allocate_ui_with_layout(
                                    vec2(w + 16., 0.),
                                    Layout::top_down(Align::Min),
                                    |ui| {
                                        Frame::new().inner_margin(Margin::symmetric(8, 8)).show(
                                            ui,
                                            |ui| {
                                                ui.set_width(w);
                                                ui.with_layout(Layout::top_down(align[j]), |ui| {
                                                    cell.draw(ui, align[j])
                                                });
                                            },
                                        );
                                    },
                                );
                            }
                        })
                        .response
                        .rect;
                    if i + 1 < count {
                        ui.painter().hline(
                            rect.x_range(),
                            rect.bottom(),
                            Stroke::new(
                                1_f32,
                                Color32::from_white_alpha(if i == 0 { 38 } else { 9 }),
                            ),
                        );
                    }
                }
            });
        ui.add_space(3.);
    }
}

fn flush(ui: &mut Ui, run: &mut Run) {
    if !run.job.text.is_empty() || !run.parts.is_empty() {
        std::mem::take(run).draw(ui, Align::Min);
    }
}
fn diagram(lang: &str, body: &str) -> bool {
    let tag = lang
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    tag == "mermaid"
        || matches!(tag.as_str(), "" | "text" | "plaintext")
            && ["graph ", "flowchart ", "sequenceDiagram"]
                .iter()
                .any(|s| body.trim_start().starts_with(s))
}

#[test]
fn diagram_fences() {
    assert!(diagram("Mermaid", "pie"));
    assert!(diagram("", "flowchart LR\nA --> B"));
    assert!(!diagram("rust", "graph x"));
}

fn equation(ui: &mut Ui, tex: &str) {
    let width = ui.available_width();
    ui.vertical_centered(|ui| math::draw(ui, tex.trim(), true, tex, width));
}

pub(super) fn show(ui: &mut Ui, source: &str, accent: Color32) {
    use Event::*;
    let events = parsed(ui.ctx(), source);
    let mut run = Run::default();
    let mut style = Style {
        has_bold: source.contains(['*', '_'])
            && ui.fonts(|f| f.families().contains(&crate::fonts::strong())),
        ..Default::default()
    };
    let mut lists = Vec::new();
    let mut target = None;
    let mut table = Table::default();
    let mut fence = None;
    let mut literal = String::new();
    let mut events = events.iter();
    while let Some(event) = events.next() {
        match event {
            Start(Tag::Strong) => style.strong += 1,
            End(TagEnd::Strong) => style.strong -= 1,
            Start(Tag::Emphasis) => style.italic += 1,
            End(TagEnd::Emphasis) => style.italic -= 1,
            Start(Tag::Strikethrough) => style.strike += 1,
            End(TagEnd::Strikethrough) => style.strike -= 1,
            Start(Tag::Image { dest_url, .. }) if style.link == 0 && table.align.is_empty() => {
                let mut alt = String::new();
                let mut depth = 1;
                for next in events.by_ref() {
                    match next {
                        Start(Tag::Image { .. }) => depth += 1,
                        End(TagEnd::Image) => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        Text(chunk) | Code(chunk) => alt.push_str(chunk),
                        _ => {}
                    }
                }
                flush(ui, &mut run);
                if let Some(source) = links::picture(ui, dest_url) {
                    crate::pictures::draw(ui, &source, &alt);
                } else {
                    links::draw(
                        ui,
                        if alt.is_empty() { "Open image" } else { &alt },
                        dest_url,
                    );
                }
            }
            Start(Tag::Link { dest_url, .. }) | Start(Tag::Image { dest_url, .. }) => {
                if style.link == 0 {
                    target = Some((std::mem::take(&mut run.job), dest_url.to_string()));
                }
                style.link += 1;
                if matches!(event, Start(Tag::Image { .. })) {
                    span(&mut run.job, "Image · ", accent, false, 13.);
                }
            }
            End(TagEnd::Link | TagEnd::Image) => {
                style.link = style.link.saturating_sub(1);
                if style.link == 0
                    && let Some((before, dest)) = target.take()
                {
                    let photo = if table.align.is_empty() {
                        links::picture(ui, &dest)
                    } else {
                        None
                    };
                    let caption = std::mem::take(&mut run.job).text;
                    run.parts
                        .push((before, Inline::Link(caption.clone(), dest)));
                    if let Some(source) = photo {
                        flush(ui, &mut run);
                        crate::pictures::draw(ui, &source, &caption);
                    }
                }
            }
            Start(Tag::Heading { level, .. }) => {
                flush(ui, &mut run);
                style.heading = *level as usize;
            }
            End(TagEnd::Heading(_)) => {
                flush(ui, &mut run);
                style.heading = 0;
            }
            Start(Tag::BlockQuote(_)) => {
                flush(ui, &mut run);
                style.quote += 1;
            }
            End(TagEnd::BlockQuote(_)) => {
                flush(ui, &mut run);
                style.quote -= 1;
            }
            Start(Tag::Paragraph) if style.quote > 0 => {
                span(&mut run.job, "│  ", accent, false, 15.)
            }
            End(TagEnd::Paragraph | TagEnd::Item | TagEnd::HtmlBlock) => flush(ui, &mut run),
            Start(Tag::List(start)) => {
                flush(ui, &mut run);
                lists.push(*start);
            }
            End(TagEnd::List(_)) => {
                lists.pop();
            }
            Start(Tag::Item) => {
                flush(ui, &mut run);
                let indent = "    ".repeat(lists.len().saturating_sub(1).min(10));
                let mark = if let Some(Some(n)) = lists.last_mut() {
                    let label = format!("{n}.");
                    *n += 1;
                    label
                } else {
                    "•".into()
                };
                span(
                    &mut run.job,
                    &format!("{indent}{mark}  "),
                    accent,
                    false,
                    14.,
                );
            }
            TaskListMarker(done) => {
                if run.job.text.trim() == "•" {
                    let indent = run
                        .job
                        .text
                        .split('•')
                        .next()
                        .unwrap_or_default()
                        .to_owned();
                    run.job = LayoutJob::default();
                    span(&mut run.job, &indent, WHITE, false, 14.);
                }
                span(
                    &mut run.job,
                    if *done { "☑  " } else { "☐  " },
                    if *done { GREEN } else { WHITE },
                    false,
                    14.,
                );
            }
            Start(Tag::Table(a)) => {
                flush(ui, &mut run);
                table.align.clone_from(a);
            }
            Start(Tag::TableHead | Tag::TableRow) => table.rows.push(vec![]),
            End(TagEnd::TableCell) => {
                if let Some(row) = table.rows.last_mut() {
                    row.push(std::mem::take(&mut run));
                }
            }
            End(TagEnd::Table) => std::mem::take(&mut table).draw(ui),
            Start(Tag::CodeBlock(kind)) => {
                flush(ui, &mut run);
                fence = Some(match kind {
                    CodeBlockKind::Fenced(lang) => lang.to_string(),
                    _ => String::new(),
                });
            }
            End(TagEnd::CodeBlock) => {
                let lang = fence.take().unwrap_or_default();
                if matches!(lang.as_str(), "math" | "latex" | "tex") {
                    equation(ui, &literal);
                } else {
                    Frame::new()
                        .fill(Color32::from_black_alpha(55))
                        .inner_margin(8)
                        .corner_radius(6)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.small(if lang.is_empty() { "Code" } else { &lang });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.small_button("Copy code").clicked() {
                                        ui.ctx().copy_text(literal.clone());
                                    }
                                });
                            });
                            if diagram(&lang, &literal) {
                                crate::pictures::draw(
                                    ui,
                                    &crate::pictures::Source::Mermaid(literal.trim().into()),
                                    "Mermaid diagram",
                                );
                                ui.collapsing("Diagram source", |ui| {
                                    ui.monospace(&literal);
                                });
                                return;
                            }
                            let mut job = LayoutJob::default();
                            for (i, line) in literal.lines().enumerate() {
                                if i > 0 {
                                    span(&mut job, "\n", WHITE, true, 13.);
                                }
                                code(&mut job, line, matches!(lang.as_str(), "diff" | "patch"));
                            }
                            ui.add(Label::new(job).wrap().selectable(true));
                        });
                }
                literal.clear();
            }
            Text(s) if fence.is_some() => literal.push_str(s),
            Text(s) | Html(s) | InlineHtml(s) => style.append(&mut run.job, s, false, accent),
            Code(s) => style.append(&mut run.job, s, true, accent),
            DisplayMath(tex) if table.align.is_empty() => {
                flush(ui, &mut run);
                equation(ui, tex);
            }
            InlineMath(tex) | DisplayMath(tex) => run.parts.push((
                std::mem::take(&mut run.job),
                Inline::Equation(tex.to_string()),
            )),
            SoftBreak | HardBreak => span(&mut run.job, "\n", WHITE, false, 14.),
            Rule => {
                flush(ui, &mut run);
                ui.separator();
            }
            _ => {}
        }
    }
    flush(ui, &mut run);
}

#[test]
fn parsed_messages_follow_content_not_position() {
    let ctx = Context::default();
    let original = parsed(&ctx, r"a and \(b\)");
    let repeated = parsed(&ctx, r"a and \(b\)");
    assert!(Arc::ptr_eq(&original, &repeated));
    assert!(
        repeated
            .iter()
            .any(|e| matches!(e,Event::InlineMath(t) if &**t=="b"))
    );
    let changed = parsed(&ctx, "a and b");
    assert!(!Arc::ptr_eq(&original, &changed));
    assert!(!changed.iter().any(|e| matches!(e, Event::InlineMath(_))));
}

#[test]
fn math_preserves_code() {
    let input = r"`\(code\)` and \(x^2\)";
    assert_eq!(normalize(input), r"`\(code\)` and $x^2$");
    assert_eq!(
        normalize("```rust\n\\[text\\]\n```"),
        "```rust\n\\[text\\]\n```"
    );
    assert!(!Parser::new_ext("$5 to $10", FEATURES).any(|e| matches!(e, Event::InlineMath(_))));
}
