//! Adapted from Reality Marble's agents/tree.rs. Hierarchy is supplied by
//! provider IDs. A search includes the path to each matching subagent.
use super::organize::Editor;
use super::*;
use crate::library::{Edit, Library, folder_label};
use std::collections::{HashMap, HashSet};

enum Entry {
    Heading {
        folder: String,
        count: usize,
        folded: bool,
        unread: bool,
    },
    Chat(Row),
}
impl Entry {
    fn row(&self) -> Option<&Row> {
        match self {
            Self::Chat(row) => Some(row),
            _ => None,
        }
    }
}
struct FolderDrag {
    name: String,
    machine: usize,
}
struct Dragged {
    id: String,
    machine: usize,
}
type Placement = (String, String, Option<(String, bool)>);

#[derive(Default)]
pub(super) struct Tree {
    pub(super) expanded: HashSet<String>,
    search: String,
    query: String,
    rows: Vec<Entry>,
    error: Option<&'static str>,
    version: u64,
    dirty: bool,
    latest: bool,
    sorting: bool,
    find: bool,
    pub(super) reveal: bool,
}
struct Row {
    item: usize,
    depth: usize,
    children: usize,
    last: bool,
    guides: u64,
    unread: bool,
}

fn matches(s: &Value, book: &Library, query: &str) -> bool {
    query.is_empty()
        || book.title(s).to_lowercase().contains(query)
        || ["agent", "state", "name"]
            .iter()
            .any(|key| field(s, key).to_lowercase().contains(query))
        || (s["parent"].is_null()
            && folder_label(book.folder(field(s, "id")))
                .to_lowercase()
                .contains(query))
}

fn rows(
    items: &[Value],
    open: &HashSet<String>,
    query: &str,
    book: &Library,
    latest: bool,
) -> Vec<Row> {
    let indices: HashMap<_, _> = items
        .iter()
        .enumerate()
        .map(|(i, v)| (field(v, "id"), i))
        .collect();
    let mut groups = vec![Vec::new(); items.len()];
    let mut roots = vec![];
    let mut matched = vec![query.is_empty(); items.len()];
    let mut activity: Vec<_> = items
        .iter()
        .map(|v| v["activity_ms"].as_i64().unwrap_or_default())
        .collect();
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
        matched[i] |= matches(s, book, query);
        for j in chain {
            counts[j] += 1;
            activity[j] = activity[j].max(activity[i]);
            matched[j] |= matched[i];
        }
    }
    if latest {
        roots.retain(|&i| {
            !book
                .folder(field(&items[i], "id"))
                .eq_ignore_ascii_case("Archived")
        });
        roots.sort_by_key(|&i| std::cmp::Reverse(activity[i]));
    } else {
        book.sort(&mut roots, items);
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
            unread: crate::unread_lead(&items[item]),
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

#[test]
fn archived_branch_stays_in_folders_only() {
    let book: Library = serde_json::from_value(
        serde_json::json!({"folders":{"Archived":false},"titles":{},"members":{"a":"Archived"}}),
    )
    .unwrap();
    let items = [
        serde_json::json!({"id":"a","name":"Lead"}),
        serde_json::json!({"id":"b","name":"Child","parent":"a"}),
    ];
    let open = HashSet::from(["a".to_owned()]);
    assert_eq!(rows(&items, &open, "", &book, false).len(), 2);
    assert!(rows(&items, &open, "", &book, true).is_empty());
}

fn arranged(
    s: &State,
    expanded: &HashSet<String>,
    query: &str,
    latest: bool,
    sorting: bool,
) -> Vec<Entry> {
    let raw = rows(&s.sessions, expanded, query, &s.library, latest);
    if latest {
        return raw.into_iter().map(Entry::Chat).collect();
    }
    let mut groups = HashMap::<&str, Vec<Row>>::new();
    let mut folder = "";
    for row in raw {
        if row.depth == 0 {
            folder = s.library.folder(field(&s.sessions[row.item], "id"));
        }
        groups.entry(folder).or_default().push(row);
    }
    let mut out = vec![];
    for folder in s.library.ordered_folders() {
        let collapsed = s.library.collapsed(folder);
        let bucket = groups.remove(folder).unwrap_or_default();
        if bucket.is_empty() && !query.is_empty() {
            continue;
        }
        let folded = sorting || (collapsed && query.is_empty());
        out.push(Entry::Heading {
            folder: folder.into(),
            unread: bucket.iter().any(|r| r.unread),
            count: bucket.iter().filter(|r| r.depth == 0).count(),
            folded,
        });
        if !folded {
            out.extend(bucket.into_iter().map(Entry::Chat));
        }
    }
    out
}

fn unread_dot(p: &Painter, center: Pos2, t: &Theme) {
    p.circle_filled(center, 6., t.panel);
    p.circle_filled(center, 4., Color32::from_rgb(105, 184, 255));
}

fn heading(
    ui: &mut Ui,
    area: Rect,
    entry: &Entry,
    machine: usize,
    t: &Theme,
    editor: &mut Editor,
    can_create: bool,
) -> (bool, bool, Option<std::sync::Arc<Dragged>>) {
    let Entry::Heading {
        folder: name,
        count,
        folded,
        unread,
    } = entry
    else {
        unreachable!()
    };
    let folded = *folded;
    let options = Rect::from_center_size(area.right_center() - vec2(16., 0.), vec2(29., 29.));
    let mut hit = area;
    let dragging = DragAndDrop::has_payload_of_type::<Dragged>(ui.ctx())
        || DragAndDrop::has_payload_of_type::<FolderDrag>(ui.ctx());
    let archived = name.eq_ignore_ascii_case("Archived");
    let editing = !archived && !name.is_empty() && !dragging;
    let can_create = !archived && can_create && !dragging;
    let add = if editing {
        options.translate(vec2(-30., 0.))
    } else {
        options
    };
    if can_create {
        hit.max.x = add.left();
    } else if editing {
        hit.max.x = options.left();
    }
    let r = ui.interact(hit, ui.id().with(("group", name)), Sense::click_and_drag());
    if r.drag_started() {
        r.dnd_set_drag_payload(FolderDrag {
            name: name.clone(),
            machine,
        });
    }
    let label_text = folder_label(name);
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label_text));
    let hot = hover(ui, &r);
    let p = ui.painter();
    let drop = r.dnd_hover_payload::<Dragged>().is_some();
    p.rect_filled(
        area.shrink2(vec2(0., 6.)),
        9,
        t.accent
            .gamma_multiply(if drop { 0.21 } else { 0.035 + 0.045 * hot }),
    );
    let left = area.left_center();
    icon(
        p,
        left + vec2(12., 0.),
        if folded { Icon::Right } else { Icon::Down },
        MUTED,
    );
    icon(p, left + vec2(32., 0.), Icon::Folder, t.accent);
    if *unread {
        unread_dot(p, left + vec2(40., -8.), t);
    }
    let count_text = p.text(
        hit.right_center() - vec2(7., 0.),
        Align2::RIGHT_CENTER,
        count.to_string(),
        FontId::proportional(12.),
        MUTED,
    );
    label(
        p,
        Rect::from_min_max(
            area.min + vec2(49., 0.),
            pos2(count_text.left() - 6., area.bottom()),
        ),
        label_text,
        14.,
        TEXT,
    );
    let mut create = false;
    if can_create {
        let plus = ui
            .interact(add, Id::new(("start-in", machine, name)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let tip = format!("New session in {label_text}");
        plus.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &tip));
        let hot = hover(ui, &plus);
        p.rect_filled(add, 8, t.accent.gamma_multiply(0.13 * hot));
        icon(
            p,
            add.center(),
            Icon::New,
            if plus.hovered() { TEXT } else { t.accent },
        );
        create = plus.clicked();
        plus.on_hover_text(tip);
    }
    if editing {
        let more = ui
            .interact(
                options,
                ui.id().with(("folder-options", name)),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        more.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Edit folder"));
        icon(
            p,
            options.center(),
            Icon::More,
            if more.hovered() { TEXT } else { MUTED },
        );
        if more.clicked() || r.secondary_clicked() {
            editor.folder(Some(name))
        }
        more.on_hover_text("Rename or remove folder");
    }
    let toggle = r.clicked();
    let moved = r.dnd_release_payload::<Dragged>();
    r.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(if folded {
            "Expand · Drag to reorder"
        } else {
            "Collapse · Drag to reorder"
        });
    (toggle, create, moved)
}

// A non-interactive preview follows the pointer, including when scrolling
// has moved the original row outside the virtualized part of the tree.
fn drag_preview(ctx: &Context, s: &State, t: &Theme, drag: &Dragged) {
    let Some(at) = ctx.input(|i| i.pointer.hover_pos().filter(|_| i.pointer.primary_down())) else {
        return;
    };
    let Some(row) = s.sessions.iter().find(|r| field(r, "id") == drag.id) else {
        return;
    };
    let p = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::new("moving session")));
    let bounds = ctx.content_rect().shrink(6.);
    let size = vec2(194., 40.).min(bounds.size());
    let top = (at + vec2(16., 13.)).min(bounds.max - size).max(bounds.min);
    let r = Rect::from_min_size(top, size);
    p.rect_filled(r.translate(vec2(0., 3.)), 10, Color32::from_black_alpha(70));
    p.rect(
        r,
        10,
        t.panel.lerp_to_gamma(t.accent, 0.085),
        Stroke::new(1_f32, t.accent.gamma_multiply(0.6)),
        StrokeKind::Inside,
    );
    agent_mark(&p, r.left_center() + vec2(21., 0.), field(row, "agent"));
    label(
        &p,
        Rect::from_min_max(r.min + vec2(42., 0.), r.max - vec2(10., 0.)),
        s.library.title(row),
        14.,
        TEXT,
    );
}

fn drop_target(ui: &mut Ui, t: &Theme, editor: &mut Editor) {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 29.), Sense::hover());
    let hot = resp.dnd_hover_payload::<Dragged>().is_some();
    ui.painter()
        .rect_filled(r, 8, t.accent.gamma_multiply(if hot { 0.22 } else { 0.07 }));
    ui.painter().rect_stroke(
        r,
        8,
        Stroke::new(
            1_f32,
            t.accent.gamma_multiply(if hot { 0.75 } else { 0.25 }),
        ),
        StrokeKind::Inside,
    );
    icon(
        ui.painter(),
        r.left_center() + vec2(18., 0.),
        Icon::NewFolder,
        t.accent,
    );
    label(
        ui.painter(),
        Rect::from_min_max(r.min + vec2(35., 0.), r.max),
        "Drop in new folder",
        13.5,
        t.accent,
    );
    if let Some(drag) = resp.dnd_release_payload::<Dragged>() {
        editor.folder_for(drag.id.clone());
    }
}

fn scroll_at_edge(ui: &mut Ui) {
    let Some(at) = ui.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    let rect = ui.clip_rect();
    if !rect.contains(at) {
        return;
    }
    let top = at.y - rect.top();
    let bottom = rect.bottom() - at.y;
    let speed = (1. - top.min(bottom) / 38.).clamp(0., 1.);
    if speed > 0. {
        let dt = ui.input(|i| i.stable_dt.min(0.05));
        let delta = speed * dt * if top < bottom { 625. } else { -625. };
        ui.scroll_with_delta_animation(vec2(0., delta), style::ScrollAnimation::none());
        ui.ctx().request_repaint();
    }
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
        "External" => "Open elsewhere",
        "Idle" | "Ready" | "" => "Ready",
        s => s,
    }
}

impl Tree {
    pub fn cycle(&mut self, state: &mut State, back: bool) {
        if self.version != state.list_version || self.dirty {
            self.rows = arranged(
                state,
                &self.expanded,
                &self.query,
                self.latest,
                self.sorting,
            );
            self.version = state.list_version;
            self.dirty = false;
        }
        let visible: Vec<_> = self.rows.iter().filter_map(Entry::row).collect();
        let n = visible.len();
        if n == 0 {
            return;
        }
        let current = visible
            .iter()
            .position(|r| state.sessions[r.item]["id"] == state.target.1);
        let i = if back {
            (current.unwrap_or(0) + n - 1) % n
        } else {
            current.map_or(0, |i| (i + 1) % n)
        };
        let id = field(&state.sessions[visible[i].item], "id").to_owned();
        state.home.open = false;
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
    pub fn show(&mut self, ui: &mut Ui, s: &mut State, t: &Theme, editor: &mut Editor) -> bool {
        let open_match = self.search_bar(ui);
        ui.add_space(5.);
        let sorting =
            DragAndDrop::payload::<FolderDrag>(ui.ctx()).filter(|d| d.machine == s.target.0);
        if sorting.is_some() != self.sorting {
            self.dirty = true;
            self.sorting = sorting.is_some();
        }
        if self.sorting {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        }
        let drag = DragAndDrop::payload::<Dragged>(ui.ctx()).filter(|d| d.machine == s.target.0);
        if let Some(ref source) = drag {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            drag_preview(ui.ctx(), s, t, source);
            drop_target(ui, t, editor);
        } else {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.;
                for (latest, caption) in [(false, "Folders"), (true, "Latest")] {
                    let (area, r) = ui.allocate_exact_size(
                        vec2(if latest { 56. } else { 62. }, 28.),
                        Sense::click(),
                    );
                    let active = self.latest == latest;
                    let hot = hover(ui, &r);
                    ui.painter().rect_filled(
                        area,
                        9,
                        t.accent
                            .gamma_multiply(if active { 0.16 } else { 0.085 * hot }),
                    );
                    ui.painter().text(
                        area.center(),
                        Align2::CENTER_CENTER,
                        caption,
                        FontId::proportional(13.),
                        if active { t.accent } else { MUTED },
                    );
                    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, caption));
                    if r.on_hover_cursor(CursorIcon::PointingHand).clicked() && !active {
                        self.latest = latest;
                        self.dirty = true;
                        self.reveal = false;
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if tool(ui, Icon::Refresh, "Refresh sessions   F5", MUTED).clicked() {
                        s.refresh();
                        s.read(false);
                    }
                    if !self.latest && tool(ui, Icon::NewFolder, "New folder", MUTED).clicked() {
                        editor.folder(None);
                    }
                });
            });
        }
        if let Some(err) = self.error.or(s
            .library
            .unreadable
            .then_some("The saved library is unavailable."))
        {
            ui.colored_label(Color32::LIGHT_RED, err);
        }
        let q = self.search.trim().to_lowercase();
        let changed = q != self.query;
        if self.dirty || self.version != s.list_version || changed {
            self.query = q;
            self.rows = arranged(s, &self.expanded, &self.query, self.latest, self.sorting);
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
            && let Some(row) = self
                .rows
                .iter()
                .filter_map(Entry::row)
                .find(|r| matches(&s.sessions[r.item], &s.library, &self.query))
        {
            pick = Some(field(&s.sessions[row.item], "id").to_owned());
            self.reveal = true;
        }
        let can_create = s.sessions.iter().any(|row| row["id"] == NEW);
        let mut new_in = None;
        let mut toggle = None;
        let mut collapse = None;
        let mut reorder = None;
        let mut moved: Option<Placement> = None;
        let mut list = ScrollArea::vertical().auto_shrink([false, false]).id_salt((
            "sessions",
            s.target.0,
            self.latest,
            self.sorting,
        ));
        if changed {
            list = list.vertical_scroll_offset(0.);
        }
        if std::mem::take(&mut self.reveal)
            && let Some(i) = self.rows.iter().position(|r| {
                r.row()
                    .is_some_and(|row| s.sessions[row.item]["id"] == s.target.1)
            })
        {
            list = list.vertical_scroll_offset((i as f32 * 55. - 55.).max(0.));
        }
        ui.spacing_mut().item_spacing.y = 0.;
        list.show_rows(ui, 55., self.rows.len(), |ui, range| {
            if drag.is_some() || self.sorting {
                scroll_at_edge(ui);
            }
            for i in range {
                let (_, mut area) = ui.allocate_space(vec2(ui.available_width() - 7., 55.));
                let info = match &self.rows[i] {
                    entry @ Entry::Heading { folder, .. } => {
                        let (flip, create, drop) =
                            heading(ui, area, entry, s.target.0, t, editor, can_create);
                        if create {
                            new_in = Some(folder.clone());
                        }
                        if let Some(src) = &sorting {
                            if &src.name == folder {
                                ui.painter().rect_stroke(
                                    area.shrink2(vec2(0., 6.)),
                                    9,
                                    Stroke::new(1_f32, t.accent),
                                    StrokeKind::Inside,
                                );
                            } else if let Some(at) = ui.input(|i| i.pointer.interact_pos())
                                && ui.clip_rect().contains(at)
                                && area.contains(at)
                            {
                                let after = at.y >= area.center().y;
                                let y = if after {
                                    area.bottom() - 1.
                                } else {
                                    area.top() + 1.
                                };
                                ui.painter()
                                    .hline(area.x_range(), y, Stroke::new(2_f32, t.accent));
                                if ui.input(|i| i.pointer.primary_released()) {
                                    reorder = Some((src.name.clone(), folder.clone(), after));
                                }
                            }
                        }
                        if flip {
                            collapse = Some(folder.clone());
                        }
                        if let Some(src) = drop
                            && src.machine == s.target.0
                        {
                            moved = Some((src.id.clone(), folder.clone(), None));
                        }
                        continue;
                    }
                    Entry::Chat(info) => info,
                };
                let item = &s.sessions[info.item];
                let id = field(item, "id");
                let agent = field(item, "agent");
                let title = s.library.title(item);
                let active = !s.home.open && id == s.target.1;
                let state = short_state(if active {
                    s.status()
                } else {
                    field(item, "state")
                });
                let limited = state == "Failed"
                    && (item["limit_reset"].is_u64()
                        || (active && s.history.autoresume["due"].is_u64()));
                guides(ui.painter(), area, info, t.accent.gamma_multiply(0.57));
                area.min.x += info.depth.min(5) as f32 * 16.;
                let area = area.shrink2(vec2(0., 2.));
                let expanded = self.expanded.contains(id) || !self.query.is_empty();
                let mut hit = area;
                let branch = info.children > 0;
                let chip_width = 44.;
                if branch {
                    hit.max.x -= chip_width + 5.;
                }
                let menu = drag.is_none() && ui.rect_contains_pointer(hit) && hit.width() > 120.;
                let actions =
                    Rect::from_center_size(hit.right_center() - vec2(15., 0.), vec2(29., 29.));
                if menu {
                    hit.max.x -= 29.;
                }
                let resp = ui
                    .interact(
                        hit,
                        ui.id().with(id),
                        if info.depth == 0 && !self.latest {
                            Sense::click_and_drag()
                        } else {
                            Sense::click()
                        },
                    )
                    .on_hover_cursor(CursorIcon::PointingHand);
                resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, title));
                if resp.clicked() {
                    pick = Some(id.to_owned());
                }
                if resp.secondary_clicked() {
                    editor.session(s, item)
                }
                if resp.drag_started() && info.depth == 0 {
                    resp.dnd_set_drag_payload(Dragged {
                        id: id.into(),
                        machine: s.target.0,
                    });
                }
                if resp.dragged() && info.depth == 0 {
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                }
                let h = hover(ui, &resp);
                let p = ui.painter();
                if let Some(src) = drag.as_ref()
                    && let Some(at) = ui.input(|i| i.pointer.interact_pos())
                    && ui.clip_rect().contains(at)
                    && area.expand2(vec2(0., 2.)).contains(at)
                    && let Some(lead) = self.rows[..=i]
                        .iter()
                        .rev()
                        .filter_map(Entry::row)
                        .find(|r| r.depth == 0)
                {
                    let other = field(&s.sessions[lead.item], "id");
                    if other != src.id {
                        // Never insert a lead between a parent and its subagents.
                        let after = info.depth > 0 || at.y >= area.center().y;
                        let more = if after {
                            self.rows[i + 1..]
                                .iter()
                                .take_while(|e| e.row().is_some_and(|r| r.depth > 0))
                                .count()
                        } else {
                            0
                        };
                        let y = if after {
                            area.bottom() + more as f32 * 55. + 2.
                        } else {
                            area.top() - 2.
                        };
                        let x = area.left() - info.depth.min(5) as f32 * 16. + 6.;
                        p.circle_filled(pos2(x, y), 3.2, t.accent);
                        p.hline(x..=area.right() - 5., y, Stroke::new(2_f32, t.accent));
                        if ui.input(|i| i.pointer.primary_released()) {
                            moved = Some((
                                src.id.clone(),
                                s.library.folder(other).to_owned(),
                                Some((other.into(), after)),
                            ));
                        }
                    }
                }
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
                if menu {
                    let more = ui
                        .interact(actions, ui.id().with(("options", id)), Sense::click())
                        .on_hover_cursor(CursorIcon::PointingHand);
                    more.widget_info(|| {
                        WidgetInfo::labeled(WidgetType::Button, true, "Edit session")
                    });
                    icon(
                        p,
                        actions.center(),
                        Icon::More,
                        if more.hovered() { TEXT } else { MUTED },
                    );
                    if more.clicked() || more.secondary_clicked() {
                        editor.session(s, item);
                    }
                    more.on_hover_text("Rename or move   F2");
                }
                let c = area.left_center() + vec2(22., 0.);
                agent_mark(p, c, agent);
                if info.unread {
                    unread_dot(p, c + vec2(11., -11.), t);
                }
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
                        .is_some_and(|d| d.has_content() || d.loading > 0);
                label(
                    p,
                    sub,
                    &format!(
                        "{}  ·  {}",
                        agent_name(agent),
                        if limited {
                            "5h limit"
                        } else if draft {
                            "Draft"
                        } else {
                            state
                        }
                    ),
                    12.,
                    match state {
                        _ if limited => Color32::from_rgb(244, 184, 124),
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
                    let chip = Rect::from_center_size(
                        area.right_center() - vec2(chip_width * 0.5 + 3., 0.),
                        vec2(chip_width, 26.),
                    );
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
        if let Some((name, anchor, after)) = reorder {
            self.error = s
                .organize(Edit::MoveFolder {
                    name: &name,
                    anchor: &anchor,
                    after,
                })
                .err();
            ui.ctx().request_repaint();
        }
        if let Some(folder) = collapse {
            self.error = s.organize(Edit::Toggle(&folder)).err();
            self.search.clear();
            ui.ctx().request_repaint();
        }
        if let Some((id, folder, anchor)) = moved {
            self.error = s
                .organize(Edit::Place {
                    id: &id,
                    folder: &folder,
                    anchor: anchor.as_ref().map(|(key, after)| (key.as_str(), *after)),
                    create: false,
                })
                .err();
            self.reveal = !self.search.is_empty() && id == s.target.1;
            self.search.clear();
            ui.ctx().request_repaint();
        }
        if let Some(folder) = new_in {
            if s.library.collapsed(&folder) {
                self.error = s.organize(Edit::Toggle(&folder)).err();
            }
            self.search.clear();
            self.dirty = true;
            s.start_in(&folder);
            ui.ctx().request_repaint();
            return true;
        }
        let picked = pick.is_some();
        if let Some(id) = pick {
            s.home.open = false;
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
                let folder = s
                    .lead()
                    .map(|v| s.library.folder(field(v, "id")).to_owned())
                    .unwrap_or_default();
                if s.library.collapsed(&folder) {
                    self.error = s.organize(Edit::Toggle(&folder)).err();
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
fn only_leads_get_dots_even_when_an_older_host_marks_nested_children_unread() {
    let (mut s, mut jobs) = crate::tests::fixture();
    let lead = s
        .sessions
        .iter()
        .position(|row| row["id"] == "linked:0")
        .unwrap();
    s.sessions.push(
        serde_json::json!({"id":"nested","parent":"child:0:1","agent":"codex","state":"Subagent"}),
    );
    for row in &mut s.sessions {
        if matches!(field(row, "id"), "linked:0" | "child:0:1" | "nested") {
            row["unread"] = true.into();
            row["version"] = 7.into();
        }
    }
    let check = |s: &State, own: bool| {
        for latest in [true, false] {
            for open in [
                HashSet::new(),
                HashSet::from(["linked:0".into(), "child:0:1".into()]),
            ] {
                let entries = arranged(s, &open, "", latest, false);
                let row = entries
                    .iter()
                    .filter_map(Entry::row)
                    .find(|r| r.item == lead)
                    .unwrap();
                assert_eq!(row.unread, own);
                assert_eq!(row.children, 4);
                if !open.is_empty() {
                    assert_eq!(
                        entries
                            .iter()
                            .filter_map(Entry::row)
                            .filter(|r| r.depth > 0 && r.unread)
                            .count(),
                        0
                    );
                }
                if !latest {
                    assert_eq!(
                        entries
                            .iter()
                            .any(|e| matches!(e, Entry::Heading { unread: true, .. })),
                        own
                    );
                }
            }
        }
    };
    check(&s, true);
    s.history.unread_version = Some(7);
    s.mark_visible(true);
    let job = jobs.try_recv().unwrap();
    assert_eq!(
        job.body,
        serde_json::json!({"op":"seen","id":"linked:0","version":7})
    );
    s.reply((job, Some(serde_json::json!({"unread":false}))));
    assert!(jobs.try_recv().is_err(), "never mark hidden subagents read");
    check(&s, false);
    for id in ["child:0:1", "nested"] {
        s.target.1 = id.into();
        s.history.unread_version = Some(7);
        s.mark_visible(true);
        assert!(jobs.try_recv().is_err(), "no seen receipt for a child");
    }
}

#[test]
fn collapsed_folder_tracks_lead_replies_only() {
    let (mut s, _) = crate::tests::fixture();
    s.organize(Edit::Session {
        id: "linked:0",
        title: "",
        folder: Some("Testing"),
    })
    .unwrap();
    s.organize(Edit::Toggle("Testing")).unwrap();
    let child = s
        .sessions
        .iter()
        .position(|v| v["id"] == "child:0:1")
        .unwrap();
    s.sessions[child]["unread"] = true.into();
    for unread in [false, true, false] {
        s.sessions
            .iter_mut()
            .find(|r| r["id"] == "linked:0")
            .unwrap()["unread"] = unread.into();
        let entries = arranged(&s, &HashSet::new(), "", false, false);
        assert!(
            matches!(&entries[0],Entry::Heading{folder,unread:flag,folded:true,..} if folder=="Testing" && *flag==unread)
        );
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
    let folded = rows(&items, &Default::default(), "", &Library::default(), false);
    assert_eq!(folded.len(), 2);
    assert_eq!(folded[0].children, 2);
    let mut active = items.clone();
    active[1]["activity_ms"] = 10.into();
    active[3]["activity_ms"] = 15.into();
    active[3]["unread"] = true.into();
    let latest = rows(&active, &Default::default(), "", &Library::default(), true);
    assert!(!latest[0].unread && latest[0].item == 0);
    assert_eq!(latest[0].children, 2);
    active[1]["activity_ms"] = 20.into();
    assert_eq!(
        rows(&active, &Default::default(), "", &Library::default(), true)[0].item,
        1
    );
    assert_eq!(
        rows(
            &items,
            &HashSet::from(["lead".into()]),
            "",
            &Library::default(),
            false
        )
        .len(),
        3
    );
    let found = rows(
        &items,
        &Default::default(),
        "type",
        &Library::default(),
        false,
    );
    assert_eq!(
        found.iter().map(|r| (r.item, r.depth)).collect::<Vec<_>>(),
        [(0, 0), (2, 1), (3, 2)]
    );
}
