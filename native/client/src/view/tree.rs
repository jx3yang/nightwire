//! Adapted from Reality Marble's agents/tree.rs. Hierarchy is supplied by
//! provider IDs. A search includes the path to each matching subagent.
use super::*;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct Tree {
    expanded: HashSet<String>,
    search: String,
    query: String,
    rows: Vec<Row>,
    version: u64,
    dirty: bool,
    find: bool,
    reveal: bool,
}
struct Row {
    item: usize,
    depth: usize,
    children: usize,
    last: bool,
    guides: u64,
}

fn rows(items: &[Value], open: &HashSet<String>, query: &str) -> Vec<Row> {
    let indices: HashMap<_, _> = items
        .iter()
        .enumerate()
        .map(|(i, v)| (field(v, "id"), i))
        .collect();
    let mut groups = vec![Vec::new(); items.len()];
    let mut roots = vec![];
    let mut matched = vec![query.is_empty(); items.len()];
    let mut counts = vec![0; items.len()];
    let parent = |i: usize| indices.get(field(&items[i], "parent")).copied();
    for (i, s) in items.iter().enumerate() {
        if field(s, "id").starts_with("new:") {
            continue;
        }
        let mut chain = vec![];
        let mut next = parent(i);
        while let Some(j) = next {
            if i == j || chain.contains(&j) || chain.len() >= 63 {
                chain.clear();
                break;
            }
            chain.push(j);
            next = parent(j);
        }
        if let Some(&p) = chain.first() {
            groups[p].push(i);
        } else {
            roots.push(i);
        }
        let hit = query.is_empty()
            || ["name", "agent", "state"]
                .iter()
                .any(|key| field(s, key).to_lowercase().contains(query));
        matched[i] |= hit;
        for j in chain {
            counts[j] += 1;
            matched[j] |= hit;
        }
    }
    let mut stack: Vec<_> = roots
        .iter()
        .rev()
        .map(|&i| (i, 0usize, true, 0u64))
        .collect();
    let mut visible = Vec::new();
    while let Some((item, depth, last, guides)) = stack.pop() {
        if !matched[item] {
            continue;
        }
        visible.push(Row {
            item,
            depth,
            last,
            children: counts[item],
            guides,
        });
        if !query.is_empty() || open.contains(field(&items[item], "id")) {
            let guides = if !last { guides | (1 << depth) } else { guides };
            for (n, &child) in groups[item]
                .iter()
                .rev()
                .filter(|&&c| matched[c])
                .enumerate()
            {
                stack.push((child, depth + 1, n == 0, guides));
            }
        }
    }
    visible
}

fn guides(p: &Painter, r: Rect, row: &Row, color: Color32) {
    let width = 16.;
    let pen = Stroke::new(1.4_f32, color);
    for d in 1..=row.depth.min(5) {
        let x = r.left() + width * (d - 1) as f32 + 9.;
        if d == row.depth.min(5) {
            let y = r.center().y;
            let end = if row.last { y - 3. } else { r.bottom() };
            p.vline(x, r.top()..=end, pen);
            p.add(Shape::line(
                vec![
                    pos2(x, y - 3.),
                    pos2(x + 1., y - 1.),
                    pos2(x + 3., y),
                    pos2(x + 8., y),
                ],
                pen,
            ));
        } else if row.guides & (1 << d) != 0 {
            p.vline(x, r.y_range(), pen);
        }
    }
}

pub(super) fn short_state(status: &str) -> &str {
    match status {
        "Working" | "Running" => "Working",
        "Completed" | "Done" | "Complete" | "Succeeded" => "Done",
        "Subagent" => "Subagent",
        "Idle" | "Ready" | "" => "Ready",
        s => s,
    }
}

impl Tree {
    pub fn cycle(&mut self, state: &mut State, back: bool) {
        if self.version != state.list_version || self.dirty {
            self.rows = rows(&state.sessions, &self.expanded, &self.query);
            self.version = state.list_version;
            self.dirty = false;
        }
        let n = self.rows.len();
        if n == 0 {
            return;
        }
        let current = self
            .rows
            .iter()
            .position(|r| state.sessions[r.item]["id"] == state.target.1);
        let i = if back {
            (current.unwrap_or(0) + n - 1) % n
        } else {
            current.map_or(0, |i| (i + 1) % n)
        };
        let id = field(&state.sessions[self.rows[i].item], "id").to_owned();
        state.select(&id);
        self.reveal = true;
    }

    pub fn focus(&mut self) {
        self.find = true;
    }
    pub fn show_lead(&mut self) {
        self.search.clear();
        self.reveal = true;
        self.dirty = true;
    }
    fn search_bar(&mut self, ui: &mut Ui) -> bool {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.), Sense::hover());
        ui.painter()
            .rect_filled(r, 10, Color32::from_black_alpha(51));
        icon(
            ui.painter(),
            r.left_center() + vec2(17., 0.),
            Icon::Search,
            MUTED,
        );
        let mut input = r.shrink2(vec2(31., 7.));
        input.max.x += 4.;
        let resp = ui.put(
            input,
            TextEdit::singleline(&mut self.search)
                .frame(false)
                .hint_text("Find a session")
                .font(FontId::proportional(14.))
                .desired_width(input.width()),
        );
        if std::mem::take(&mut self.find) {
            resp.request_focus();
        }
        if self.search.is_empty() {
            label(
                ui.painter(),
                Rect::from_center_size(r.right_center() - vec2(27., 0.), vec2(40., 20.)),
                "Ctrl+K",
                11.,
                MUTED,
            );
        } else {
            let close = Rect::from_center_size(r.right_center() - vec2(16., 0.), vec2(24., 26.));
            icon(ui.painter(), close.center(), Icon::Close, MUTED);
            if ui
                .interact(close, ui.id().with("clear"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .clicked()
                || resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape))
            {
                self.search.clear();
            }
        }
        resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
    }
    pub fn show(&mut self, ui: &mut Ui, s: &mut State, t: &Theme) -> bool {
        let open_match = self.search_bar(ui);
        let leads = s
            .sessions
            .iter()
            .filter(|v| v["parent"].is_null() && v["id"] != NEW)
            .count();
        ui.add_space(5.);
        ui.horizontal(|ui| {
            ui.add_space(5.);
            ui.label(
                RichText::new("SESSIONS")
                    .size(11.)
                    .extra_letter_spacing(1.4)
                    .color(MUTED),
            );
            ui.label(RichText::new(leads.to_string()).size(12.).color(t.accent));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if tool(ui, Icon::Refresh, "Refresh sessions   F5", MUTED).clicked() {
                    s.refresh();
                    s.read(false);
                }
            });
        });
        let q = self.search.trim().to_lowercase();
        let changed = q != self.query;
        if self.dirty || self.version != s.list_version || changed {
            self.query = q;
            self.rows = rows(&s.sessions, &self.expanded, &self.query);
            self.version = s.list_version;
            self.dirty = false;
        }
        if self.rows.is_empty() {
            ui.add_space(14.);
            ui.vertical_centered(|ui| {
                ui.weak(if s.list_job.is_some() {
                    "Loading…"
                } else if self.query.is_empty() {
                    "No sessions yet"
                } else {
                    "No matching sessions"
                });
            });
            return false;
        }
        let mut pick = None;
        if open_match
            && let Some(row) = self.rows.iter().find(|r| {
                ["name", "agent", "state"].iter().any(|key| {
                    field(&s.sessions[r.item], key)
                        .to_lowercase()
                        .contains(&self.query)
                })
            })
        {
            pick = Some(field(&s.sessions[row.item], "id").to_owned());
            self.reveal = true;
        }
        let mut toggle = None;
        let mut list = ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt(("sessions", s.target.0));
        if changed {
            list = list.vertical_scroll_offset(0.);
        }
        if std::mem::take(&mut self.reveal)
            && let Some(i) = self
                .rows
                .iter()
                .position(|r| s.sessions[r.item]["id"] == s.target.1)
        {
            list = list.vertical_scroll_offset((i as f32 * 55. - 55.).max(0.));
        }
        ui.spacing_mut().item_spacing.y = 0.;
        list.show_rows(ui, 55., self.rows.len(), |ui, range| {
            for i in range {
                let info = &self.rows[i];
                let item = &s.sessions[info.item];
                let id = field(item, "id");
                let agent = field(item, "agent");
                let title = field(item, "name");
                let active = id == s.target.1;
                let state = short_state(if active {
                    s.status()
                } else {
                    field(item, "state")
                });
                let (_, mut area) = ui.allocate_space(vec2(ui.available_width() - 7., 55.));
                guides(ui.painter(), area, info, t.accent.gamma_multiply(0.57));
                area.min.x += info.depth.min(5) as f32 * 16.;
                let area = area.shrink2(vec2(0., 2.));
                let expanded = self.expanded.contains(id) || !self.query.is_empty();
                let mut hit = area;
                let branch = info.children > 0;
                if branch {
                    hit.max.x -= 49.;
                }
                let resp = ui
                    .interact(hit, ui.id().with(id), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, title));
                if resp.clicked() {
                    pick = Some(id.to_owned());
                }
                let h = hover(ui, &resp);
                let p = ui.painter();
                let base = if active {
                    t.panel.lerp_to_gamma(t.accent, 0.12)
                } else {
                    Color32::TRANSPARENT
                };
                p.rect_filled(
                    area,
                    12,
                    base.lerp_to_gamma(t.panel.lerp_to_gamma(t.accent, 0.17), h * 0.78),
                );
                if active {
                    p.rect_stroke(
                        area,
                        12,
                        Stroke::new(1_f32, t.accent.gamma_multiply(0.30)),
                        StrokeKind::Inside,
                    );
                }
                let c = area.left_center() + vec2(22., 0.);
                agent_mark(p, c, agent);
                let mut text = hit;
                text.min.x = c.x + 22.;
                text.max.x -= 5.;
                let mut line = text;
                line.max.y = area.center().y + 4.;
                label(
                    p,
                    line,
                    title,
                    14.5,
                    if active { Color32::WHITE } else { TEXT },
                );
                let sub = Rect::from_min_max(pos2(text.left(), area.center().y), text.max);
                let draft = !active
                    && s.drafts
                        .get(&(s.target.0, id.to_owned()))
                        .is_some_and(|d| !d.text.trim().is_empty());
                label(
                    p,
                    sub,
                    &format!(
                        "{}  ·  {}",
                        agent_name(agent),
                        if draft { "Draft" } else { state }
                    ),
                    12.,
                    match state {
                        _ if draft => t.accent,
                        "Working" => LIVE,
                        "Failed" => Color32::LIGHT_RED,
                        _ if active => t.accent,
                        _ => MUTED,
                    },
                );
                let width = ui.fonts_mut(|f| {
                    f.layout_no_wrap(title.to_owned(), FontId::proportional(14.5), TEXT)
                        .size()
                        .x
                });
                if width > line.width() {
                    resp.on_hover_text(title);
                }
                if branch {
                    let chip =
                        Rect::from_center_size(area.right_center() - vec2(25., 0.), vec2(44., 26.));
                    let resp = ui
                        .interact(chip, ui.id().with(("children", id)), Sense::click())
                        .on_hover_cursor(CursorIcon::PointingHand);
                    let hot = hover(ui, &resp);
                    p.rect_filled(chip, 9, t.accent.gamma_multiply(0.09 + 0.12 * hot));
                    let at = chip.left_center() + vec2(9., 0.);
                    let stem = if expanded {
                        vec![vec2(-3., -2.), vec2(0., 1.), vec2(3., -2.)]
                    } else {
                        vec![vec2(-1., -3.), vec2(2., 0.), vec2(-1., 3.)]
                    };
                    p.add(Shape::line(
                        stem.into_iter().map(|v| at + v).collect(),
                        Stroke::new(1.5_f32, t.accent),
                    ));
                    p.text(
                        chip.center() + vec2(5., 0.),
                        Align2::CENTER_CENTER,
                        info.children.to_string(),
                        FontId::proportional(12.),
                        t.accent,
                    );
                    let action = if expanded {
                        "Collapse subagents"
                    } else {
                        "Show subagents"
                    };
                    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, action));
                    if resp.on_hover_text(action).clicked() {
                        toggle = Some(id.to_owned());
                    }
                }
            }
        });
        let picked = pick.is_some();
        if let Some(id) = pick {
            s.select(&id);
            s.focus_editor = !s.is_child();
            if !self.query.is_empty() {
                // Expand only the ancestors of the selected result. The
                // selected subagent stays visible when search is cleared.
                let mut cursor = s.row();
                for _ in 0..s.sessions.len() {
                    let Some(parent) = cursor.and_then(|v| v["parent"].as_str()) else {
                        break;
                    };
                    self.expanded.insert(parent.to_owned());
                    cursor = s.sessions.iter().find(|v| v["id"] == parent);
                }
                self.show_lead();
                ui.ctx().request_repaint();
            }
        }
        if let Some(id) = toggle {
            if self.query.is_empty() && !self.expanded.remove(&id) {
                self.expanded.insert(id);
            }
            self.search.clear();
            self.dirty = true;
            ui.ctx().request_repaint();
        }
        picked
    }
}

#[test]
fn expand_and_search_include_real_ancestors() {
    use serde_json::json;
    let items = vec![
        json!({"id":"lead"}),
        json!({"id":"other"}),
        json!({"id":"child","parent":"lead"}),
        json!({"id":"grandchild","name":"Typesetter","parent":"child"}),
    ];
    let folded = rows(&items, &Default::default(), "");
    assert_eq!(folded.len(), 2);
    assert_eq!(folded[0].children, 2);
    assert_eq!(rows(&items, &HashSet::from(["lead".into()]), "").len(), 3);
    let found = rows(&items, &Default::default(), "type");
    assert_eq!(
        found.iter().map(|r| (r.item, r.depth)).collect::<Vec<_>>(),
        [(0, 0), (2, 1), (3, 2)]
    );
}
