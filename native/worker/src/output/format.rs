//! Transform prose without rewriting fenced examples or inline code.
use anyhow::{Result, ensure};
use regex::Regex;
use resvg::{tiny_skia, usvg};
use std::sync::LazyLock;

pub enum Fragment {
    Text(String),
    Image { source: String, diagram: bool },
}

fn cells(row: &str) -> Vec<String> {
    let mut cols = vec![];
    let mut field = String::new();
    let mut code = false;
    let row = row.trim();
    let mut chars = row.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' if chars.peek() == Some(&'|') => {
                field.push('|');
                chars.next();
            }
            '`' => {
                code = !code;
                field.push(ch);
            }
            '|' if !code => {
                cols.push(field.trim().to_owned());
                field.clear();
            }
            _ => field.push(ch),
        }
    }
    if cols.is_empty() {
        return vec![];
    }
    if !row.ends_with('|') {
        cols.push(field.trim().to_owned());
    }
    if row.starts_with('|') {
        cols.remove(0);
    }
    cols
}

fn table(lines: &[&str]) -> Option<(usize, String)> {
    if lines.len() < 3 {
        return None;
    }
    let header = cells(lines[0]);
    let rules = cells(lines[1]);
    if header.is_empty()
        || header.len() != rules.len()
        || !rules.iter().all(|s| {
            let d = s.trim_matches(':');
            !d.is_empty() && d.bytes().all(|b| b == b'-')
        })
    {
        return None;
    }
    let rows: Vec<_> = lines
        .iter()
        .skip(2)
        .map(|line| cells(line))
        .take_while(|r| r.len() == header.len())
        .collect();
    if rows.is_empty() {
        return None;
    }
    let widths: Vec<usize> = header
        .iter()
        .enumerate()
        .map(|(i, h)| rows.iter().map(|r| r[i].len()).max().unwrap().max(h.len()))
        .collect();
    let body = if widths.iter().sum::<usize>() + 2 * (header.len() - 1) <= 38
        && rows
            .iter()
            .chain([&header])
            .flatten()
            .all(|s| s.is_ascii() && !s.contains(['`', '*']) && !s.contains("]("))
    {
        let align = |r: &Vec<String>| {
            r.iter()
                .zip(&widths)
                .zip(&rules)
                .map(
                    |((s, w), rule)| match (rule.starts_with(':'), rule.ends_with(':')) {
                        (true, true) => format!("{s:^w$}"),
                        (_, true) => format!("{s:>w$}"),
                        _ => format!("{s:<w$}"),
                    },
                )
                .collect::<Vec<_>>()
                .join("  ")
                .trim_end()
                .to_owned()
        };
        format!(
            "```\n{}\n{}\n{}\n```",
            align(&header),
            widths
                .iter()
                .map(|n| "-".repeat(*n))
                .collect::<Vec<_>>()
                .join("  "),
            rows.iter().map(align).collect::<Vec<_>>().join("\n")
        )
    } else {
        rows.iter()
            .map(|r| {
                r.iter()
                    .zip(&header)
                    .enumerate()
                    .map(|(i, (s, h))| {
                        let s = if s.is_empty() { "—" } else { s };
                        if i == 0 {
                            format!("{h} · **{s}**")
                        } else {
                            format!("**{h}**  {s}")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    Some((2 + rows.len(), body))
}

pub fn tables(text: &str) -> String {
    let lines: Vec<_> = text.lines().collect();
    let mut i = 0;
    let mut out = vec![];
    while i < lines.len() {
        if let Some((n, body)) = table(&lines[i..]) {
            out.push(body);
            i += n;
        } else {
            out.push(lines[i].into());
            i += 1;
        }
    }
    out.join("\n")
}

fn inline(expr: &str) -> String {
    static COMMAND: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\\[a-zA-Z]+|[\^_](?:\{\d+\}|\d)").unwrap());
    let value = COMMAND.replace_all(expr, |c: &regex::Captures| {
        let name = &c[0];
        if name.starts_with(['^', '_']) {
            let alphabet = if name.starts_with('^') {
                "⁰¹²³⁴⁵⁶⁷⁸⁹"
            } else {
                "₀₁₂₃₄₅₆₇₈₉"
            };
            return name
                .chars()
                .filter_map(|v| alphabet.chars().nth(v.to_digit(10)? as usize))
                .collect::<String>();
        }
        match name {
            r"\times" => "×",
            r"\cdot" => "·",
            r"\infty" => "∞",
            r"\leq" => "≤",
            r"\geq" => "≥",
            r"\sum" => "∑",
            r"\int" => "∫",
            r"\pi" => "π",
            r"\alpha" => "α",
            r"\beta" => "β",
            r"\theta" => "θ",
            r"\lambda" => "λ",
            r"\sigma" => "σ",
            r"\approx" => "≈",
            r"\to" => "→",
            _ => name,
        }
        .to_owned()
    });
    if value.contains(['\\', '_', '^', '{', '}', '*']) {
        format!("`{expr}`")
    } else {
        value.into_owned()
    }
}

pub fn sections(text: &str) -> Vec<Fragment> {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?ms)^ {0,3}(?:`{3,}|~{3,})[^\n]*\n.*?(?:^ {0,3}(?:`{3,}|~{3,})[ \t]*$|\z)|`[^`\n]*`|\\\[(.*?)\\\]|\$\$(.*?)\$\$|\\\(([^\n]*?)\\\)|\$([^\s$](?:[^\n$]*?[^\s$])?)\$").unwrap()
    });
    let mut out = vec![];
    let mut cursor = 0;
    let mut prose = String::new();
    for captures in TOKEN.captures_iter(text) {
        let token = captures.get(0).unwrap();
        prose.push_str(&text[cursor..token.start()]);
        cursor = token.end();
        let raw = token.as_str();
        if text[..token.start()].ends_with('\\') {
            prose.push_str(raw);
            continue;
        }
        if let Some(expr) = captures.get(3).or(captures.get(4)) {
            if captures.get(4).is_some() && text[cursor..].starts_with(|c: char| c.is_ascii_digit())
            {
                prose.push_str(raw);
            } else {
                prose.push_str(&inline(expr.as_str()));
            }
            continue;
        }
        let (source, diagram) = if let Some(expr) = captures.get(1).or(captures.get(2)) {
            (expr.as_str().trim(), false)
        } else {
            let Some((head, rest)) = raw.trim().split_once('\n') else {
                prose.push_str(raw);
                continue;
            };
            let Some((src, end)) = rest.rsplit_once('\n') else {
                prose.push_str(raw);
                continue;
            };
            let lang = head.trim_start_matches(['`', '~']).trim().to_lowercase();
            let looks_like = ["flowchart ", "graph ", "sequenceDiagram"]
                .iter()
                .any(|p| src.trim_start().starts_with(p));
            if !head.starts_with(end.trim())
                || !(lang == "mermaid"
                    || matches!(lang.as_str(), "" | "text" | "plaintext") && looks_like)
            {
                prose.push_str(raw);
                continue;
            }
            (src.trim(), true)
        };
        if !prose.trim().is_empty() {
            out.push(Fragment::Text(std::mem::take(&mut prose)));
        }
        out.push(Fragment::Image {
            source: source.into(),
            diagram,
        });
    }
    prose.push_str(&text[cursor..]);
    if !prose.trim().is_empty() {
        out.push(Fragment::Text(prose));
    }
    out
}

fn style(svg: String) -> String {
    static SHAPE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"<polygon points="(?:[^ "]+ ){3}[^ "]+"[^>]*>|<rect [^>]+>|<path id="edge-\d+" [^>]*>(?:<g transform="[^"]+"><polygon [^>]*></g>)?(?:<rect [^>]*><g class="edgeLabel"[^>]*><text [^>]*><tspan [^>]*>(?i:yes|no)</tspan></text></g>)?"#).unwrap()
    });
    SHAPE
        .replace_all(&svg, |caps: &regex::Captures| {
            let element = &caps[0];
            if element.starts_with("<polygon") {
                return element
                    .replace("#182B42", "#27304D")
                    .replace("#3F6280", "#A999EF");
            }
            if element.starts_with("<rect") {
                return element.replace("rx=\"3\" ry=\"3\"", "rx=\"10\" ry=\"10\"");
            }
            let lower = element.to_ascii_lowercase();
            let color = if lower.contains(">yes<") {
                "#65E6A8"
            } else if lower.contains(">no<") {
                "#FF8996"
            } else {
                return element.to_owned();
            };
            element.replace("#61DBE7", color).replace("#F3F8FE", color)
        })
        .into_owned()
}

pub fn png(source: &str, diagram: bool) -> Result<Vec<u8>> {
    ensure!(!source.is_empty());
    let mut opt = usvg::Options::default();
    let mut fonts = usvg::fontdb::Database::new();
    let svg = if diagram {
        use mermaid_rs_renderer::{RenderOptions, Theme, render_with_options};
        let theme = Theme {
            font_family: "Segoe UI".into(),
            font_size: 14.,
            primary_color: "#182B42".into(),
            primary_text_color: "#F3F8FE".into(),
            primary_border_color: "#3F6280".into(),
            line_color: "#61DBE7".into(),
            text_color: "#F3F8FE".into(),
            edge_label_background: "#0D1626".into(),
            background: "#0D1626".into(),
            sequence_actor_fill: "#182B42".into(),
            sequence_actor_line: "#61DBE7".into(),
            ..Theme::modern()
        };
        opt.font_family = "Segoe UI".into();
        let dir = std::path::PathBuf::from(
            std::env::var_os("SystemRoot").ok_or_else(|| anyhow::anyhow!("system fonts"))?,
        )
        .join("Fonts");
        for f in ["segoeui.ttf", "segoeuib.ttf", "arial.ttf", "seguisym.ttf"] {
            let _ = fonts.load_font_file(dir.join(f));
        }
        fonts.set_sans_serif_family("Segoe UI");
        style(render_with_options(
            source,
            RenderOptions {
                theme,
                ..Default::default()
            },
        )?)
    } else {
        mathra::convert(
            source,
            &mathra::Options {
                display: true,
                strict: true,
                ..Default::default()
            },
        )
        .map_err(|_| anyhow::anyhow!("unsupported formula"))?
        .svg
    };
    ensure!(!svg.to_ascii_lowercase().contains("<image"));
    let resolver = usvg::FontdbResolver::new(move || fonts);
    let mut resources = usvg::Resolvers {
        font: &resolver,
        ..Default::default()
    };
    resources.image_href.resolve_string = Box::new(|_, _, _| None);
    let tree = usvg::Tree::from_str(&svg, &opt, &resources)?;
    let size = tree.size();
    let scale = f32::min(
        if diagram { 2. } else { 3. },
        4096. / size.width().max(size.height()),
    );
    let mut image = tiny_skia::Pixmap::new(
        (size.width() * scale).ceil() as u32 + 48,
        (size.height() * scale).ceil() as u32 + 48,
    )
    .ok_or_else(|| anyhow::anyhow!("invalid dimensions"))?;
    image.fill(if diagram {
        tiny_skia::Color::from_rgba8(13, 22, 38, 255)
    } else {
        tiny_skia::Color::WHITE
    });
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale).post_translate(24., 24.),
        &mut image.as_mut(),
    );
    image.encode_png().map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn render_examples() {
        for (s, d) in [
            (r"\sum_{i=0}^{49}(10000+2000i)", false),
            (
                "flowchart TD\nA[Observe] --> B{Check}\nB -->|Yes| C[Act]",
                true,
            ),
        ] {
            let data = png(s, d).unwrap();
            assert!(data.starts_with(b"\x89PNG") && data.len() > 600);
        }
    }
    #[test]
    fn inline_and_display() {
        let sections = sections(
            "Cost $2 to $3. $x^2$ and `$y$`\n\\[x^2\\]\n```mermaid\nflowchart TD\nA-->B\n```",
        );
        assert!(
            matches!(&sections[0],Fragment::Text(s) if s.contains("x²")&&s.contains("$2 to $3"))
        );
        assert_eq!(sections.len(), 3);
    }
    #[test]
    fn table_alignment() {
        assert!(tables("key|value\n---|---:\nRAM|110").contains("RAM    110"));
        assert!(tables("key|value\n---|---:\nRAM|✅").contains("**RAM**"));
    }
}
