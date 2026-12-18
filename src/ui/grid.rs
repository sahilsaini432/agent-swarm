//! The tiles: each session shows in its own tile in the main pane.
//!
//! The tiles are a split tree. A new session splits the largest tile that is
//! safe to split. If no tile is safe to split, the session stays hidden until
//! the user selects it. Then it takes the place of the focused tile.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use ratatui::widgets::{Block, BorderType, Borders};
use unicode_width::UnicodeWidthChar;

use super::pane;
use super::parse_color;
use crate::app::{App, Mode};
use crate::manager::Manager;
use crate::plan::PlanState;
use crate::session::{Session, Status};
use crate::worker::WorkerState;

/// The smallest tile, with its border. A smaller tile cannot show an agent.
pub const MIN_TILE_W: u16 = 40;
pub const MIN_TILE_H: u16 = 10;

/// The direction of a split.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    /// The two parts are side by side.
    Across,
    /// The two parts are one above the other.
    Down,
}

#[derive(Clone, Debug)]
enum Node {
    /// A tile with the id of its session.
    Leaf(String),
    /// Two parts of equal size. The second part is right of or below the first.
    Split(Dir, Box<Node>, Box<Node>),
}

/// The split tree of the tiles.
#[derive(Default, Debug)]
pub struct Tiles {
    root: Option<Node>,
}

/// Returns the two parts of `r` for a split in the direction `dir`.
fn halves(r: Rect, dir: Dir) -> (Rect, Rect) {
    match dir {
        Dir::Across => {
            let w = r.width / 2;
            (Rect::new(r.x, r.y, w, r.height), Rect::new(r.x + w, r.y, r.width - w, r.height))
        }
        Dir::Down => {
            let h = r.height / 2;
            (Rect::new(r.x, r.y, r.width, h), Rect::new(r.x, r.y + h, r.width, r.height - h))
        }
    }
}

/// Returns true if the two parts of `r` are not smaller than the minimum tile.
fn safe(r: Rect, dir: Dir) -> bool {
    let (a, _) = halves(r, dir);
    a.width >= MIN_TILE_W && a.height >= MIN_TILE_H
}

/// Returns the split direction for `r`, or `None` if `r` is not safe to split.
/// The split cuts the longer side. A terminal cell is about two times as high
/// as it is wide, so the width counts half. A square tile splits down,
/// because wide tiles are easier to read than narrow ones.
pub fn split_dir(r: Rect) -> Option<Dir> {
    let first = if r.width / 2 > r.height { Dir::Across } else { Dir::Down };
    let second = if first == Dir::Across { Dir::Down } else { Dir::Across };
    [first, second].into_iter().find(|d| safe(r, *d))
}

fn collect(node: &Node, r: Rect, out: &mut Vec<(String, Rect)>) {
    match node {
        Node::Leaf(id) => out.push((id.clone(), r)),
        Node::Split(dir, a, b) => {
            let (ra, rb) = halves(r, *dir);
            collect(a, ra, out);
            collect(b, rb, out);
        }
    }
}

/// Removes the leaf `id`. The other part of its split takes the full space.
fn remove_node(node: Node, id: &str) -> Option<Node> {
    match node {
        Node::Leaf(x) if x == id => None,
        Node::Leaf(x) => Some(Node::Leaf(x)),
        Node::Split(dir, a, b) => match (remove_node(*a, id), remove_node(*b, id)) {
            (Some(a), Some(b)) => Some(Node::Split(dir, Box::new(a), Box::new(b))),
            (Some(n), None) | (None, Some(n)) => Some(n),
            (None, None) => None,
        },
    }
}

/// Finds the leaf `id` and changes it with `f`. Returns true if it found the leaf.
fn change_leaf(node: &mut Node, id: &str, f: &mut dyn FnMut(&mut Node)) -> bool {
    match node {
        Node::Leaf(x) if x == id => {
            f(node);
            true
        }
        Node::Leaf(_) => false,
        Node::Split(_, a, b) => change_leaf(a, id, f) || change_leaf(b, id, f),
    }
}

impl Tiles {
    /// Returns each tile as (session id, outer area), in tree order.
    pub fn rects(&self, area: Rect) -> Vec<(String, Rect)> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            collect(root, area, &mut out);
        }
        out
    }

    pub fn contains(&self, id: &str) -> bool {
        self.rects(Rect::new(0, 0, 0, 0)).iter().any(|(x, _)| x == id)
    }

    pub fn len(&self) -> usize {
        self.rects(Rect::new(0, 0, 0, 0)).len()
    }

    /// Removes the tile of `id`.
    pub fn remove(&mut self, id: &str) {
        if let Some(root) = self.root.take() {
            self.root = remove_node(root, id);
        }
    }

    /// Adds a tile for `id`. The largest tile that is safe to split gives
    /// half of its space. Returns false if no tile is safe to split.
    pub fn insert(&mut self, id: &str, area: Rect) -> bool {
        let Some(root) = &mut self.root else {
            self.root = Some(Node::Leaf(id.to_string()));
            return true;
        };
        let mut tiles = Vec::new();
        collect(root, area, &mut tiles);
        // The largest tile first. The sort is stable, so the first tile wins a tie.
        tiles.sort_by_key(|(_, r)| std::cmp::Reverse(r.width as u32 * r.height as u32));
        let Some((target, dir)) = tiles.iter().find_map(|(t, r)| split_dir(*r).map(|d| (t.clone(), d))) else {
            return false;
        };
        let new = id.to_string();
        change_leaf(root, &target, &mut |n| {
            let old = std::mem::replace(n, Node::Leaf(String::new()));
            *n = Node::Split(dir, Box::new(old), Box::new(Node::Leaf(new.clone())));
        })
    }

    /// Puts `new` in the tile of `old`. `old` has no tile after this.
    pub fn replace(&mut self, old: &str, new: &str) -> bool {
        let Some(root) = &mut self.root else { return false };
        change_leaf(root, old, &mut |n| *n = Node::Leaf(new.to_string()))
    }
}

/// Updates the tiles to the sessions of the manager. It removes the tiles of
/// closed sessions and adds tiles for new sessions. If the selected session
/// has no tile and no tile is safe to split, it takes the tile of the session
/// that had the focus before.
pub fn sync(area: Rect, app: &mut App, m: &Manager) {
    let ids: Vec<String> = m.sessions.iter().map(|s| s.id.clone()).collect();
    for (id, _) in app.layout.rects(area) {
        if !ids.contains(&id) {
            app.layout.remove(&id);
        }
    }
    let selected = m.current().map(|s| s.id.clone());
    // The selected session first, then the other sessions in their order.
    let order = selected.iter().chain(ids.iter().filter(|id| Some(*id) != selected.as_ref()));
    for id in order {
        if !app.layout.contains(id) && !app.layout.insert(id, area) {
            break;
        }
    }
    if let Some(sel) = &selected
        && !app.layout.contains(sel)
    {
        let rects = app.layout.rects(area);
        let target = rects
            .iter()
            .find(|(id, _)| Some(id) == app.last_focus.as_ref())
            .or(rects.first())
            .map(|(id, _)| id.clone());
        if let Some(t) = target {
            app.layout.replace(&t, sel);
        }
    }
    app.last_focus = selected;
    app.hidden = m.sessions.len().saturating_sub(app.layout.len());
}

/// Returns the visible tiles as (session index, outer area). If the zoom is
/// on, the focused session uses the full area.
fn visible(area: Rect, app: &App, m: &Manager) -> Vec<(usize, Rect)> {
    if app.zoom {
        return m.current().map(|_| vec![(m.selected, area)]).unwrap_or_default();
    }
    app.layout.rects(area).into_iter().filter_map(|(id, r)| m.index_of(&id).map(|i| (i, r))).collect()
}

/// Resizes the sessions of the visible tiles to the inner size of their
/// tiles. The border of a tile uses 2 rows and 2 columns. Returns true if
/// the size of a session changed.
pub fn resize(area: Rect, app: &App, m: &Manager) -> bool {
    let mut changed = false;
    for (i, r) in visible(area, app, m) {
        changed |= m.resize(i, r.height.saturating_sub(2), r.width.saturating_sub(2));
    }
    changed
}

/// Draws the tiles. Each tile has a border with a title and the screen of
/// its session. Only the focused tile shows the cursor and the selection.
pub fn draw(f: &mut Frame, area: Rect, app: &mut App, m: &Manager, hide_cursor: bool) {
    app.tiles.clear();
    // In a pick, the tile of the selected target shows as a cyan echo of the mini-grid.
    let pick = match &app.mode {
        Mode::Pick(p) => Some((p.source_id.clone(), p.items.clone(), p.selected)),
        _ => None,
    };
    for (index, outer) in visible(area, app, m) {
        let s = &m.sessions[index];
        let focused = index == m.selected;
        let pick_pos = pick
            .as_ref()
            .and_then(|(_, items, _)| items.iter().position(|k| k.strip_prefix("session:") == Some(s.id.as_str())));
        let picked = pick.as_ref().zip(pick_pos).is_some_and(|((_, _, sel), pos)| *sel == pos);
        let (color, thick) = if picked {
            (Color::Cyan, true)
        } else if pick.is_some() {
            (Color::DarkGray, false)
        } else if focused {
            (parse_color(&s.provider.color), true)
        } else if app.attention.contains(&s.id) {
            (Color::Yellow, false)
        } else {
            (Color::DarkGray, false)
        };
        let mut border_style = Style::default().fg(color);
        if thick {
            border_style = border_style.add_modifier(Modifier::BOLD);
        }
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(if thick { BorderType::Thick } else { BorderType::Plain })
            .border_style(border_style)
            .title(title(s, index, outer.width, app.attention.contains(&s.id), m));
        let inner = block.inner(outer);
        f.render_widget(block, outer);
        app.tiles.push((inner, index));
        let sel = if focused { app.selection } else { None };
        let hide = if focused { hide_cursor } else { true };
        pane::draw_screen(f, inner, s, sel, hide);
        if focused {
            app.pane = inner;
        }
    }
}

/// Returns the title of a tile: number, icon, status marks, name and heading.
fn title(s: &Session, index: usize, width: u16, attention: bool, m: &Manager) -> Vec<Span<'static>> {
    let color = parse_color(&s.provider.color);
    let mut spans = vec![
        Span::raw(" "),
        Span::styled(format!("{} ", index + 1), Style::default().fg(Color::Gray)),
        Span::styled(format!("{} ", s.provider.icon_text()), Style::default().fg(color).add_modifier(Modifier::BOLD)),
    ];
    if attention {
        spans.push(Span::styled("!", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)));
    }
    spans.extend(status_spans(s, m));
    spans.push(Span::raw(" "));
    let used: usize = spans.iter().map(|sp| sp.width()).sum::<usize>() + 3;
    let room = (width as usize).saturating_sub(used);
    let mut text = s.name();
    if let Some(h) = s.heading() {
        text = format!("{text} · {h}");
    }
    spans.push(Span::styled(truncate(&text, room), Style::default().fg(Color::White).add_modifier(Modifier::BOLD)));
    spans.push(Span::raw(" "));
    spans
}

/// Returns the status dot, the queue count, the handoff arrow, the plan mark
/// and the worker marks.
fn status_spans(s: &Session, m: &Manager) -> Vec<Span<'static>> {
    let (dot, dot_color) = match s.status() {
        Status::Starting => ("○", Color::DarkGray),
        Status::Busy => ("●", Color::Yellow),
        Status::Idle => ("●", Color::Green),
        Status::Exited => ("✕", Color::Red),
    };
    let mut spans = vec![Span::styled(dot, Style::default().fg(dot_color))];
    if s.orchestrator {
        spans.push(Span::styled("◆", Style::default().fg(Color::LightMagenta)));
    }
    if !s.queue.is_empty() {
        spans.push(Span::styled(format!("{}", s.queue.len().min(9)), Style::default().fg(Color::Cyan)));
    }
    if m.handoffs.iter().any(|h| h.source_id == s.id) {
        spans.push(Span::styled("→", Style::default().fg(Color::Magenta)));
    }
    // A planner shows "P" while it plans and "P✓" when its plan waits for the user.
    match m.plan_of(&s.id).map(|p| p.state) {
        Some(PlanState::Planning) => spans.push(Span::styled("P", Style::default().fg(Color::Magenta))),
        Some(PlanState::Ready) => spans.push(Span::styled("P✓", Style::default().fg(Color::Magenta))),
        _ => {}
    }
    // A worker shows its state. A parent shows the number of its active workers.
    match m.worker(&s.id).map(|w| w.state) {
        Some(WorkerState::Done) => spans.push(Span::styled("✓", Style::default().fg(Color::Green))),
        Some(_) => spans.push(Span::styled("⚙", Style::default().fg(Color::Blue))),
        None => {}
    }
    let active = m.workers.iter().filter(|w| w.parent_id == s.id && w.state != WorkerState::Done).count();
    if active > 0 {
        spans.push(Span::styled(format!("⚙{}", active.min(9)), Style::default().fg(Color::Blue)));
    }
    spans
}

/// Cuts `text` to `width` terminal columns. If the text is too long, the
/// last column shows "…".
pub fn truncate(text: &str, width: usize) -> String {
    let full: usize = text.chars().map(|c| c.width().unwrap_or(0)).sum();
    if full <= width {
        return text.to_string();
    }
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > width - 1 {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(0, 0, 200, 50);

    fn ids(t: &Tiles) -> Vec<String> {
        t.rects(AREA).into_iter().map(|(id, _)| id).collect()
    }

    /// Makes sure that the tiles fill the area with no overlap.
    fn assert_fills(t: &Tiles, area: Rect) {
        let rects: Vec<Rect> = t.rects(area).into_iter().map(|(_, r)| r).collect();
        let mut total = 0u32;
        for (i, a) in rects.iter().enumerate() {
            assert_eq!(area.intersection(*a), *a, "tile {i} is outside the area");
            total += a.width as u32 * a.height as u32;
            for b in rects.iter().skip(i + 1) {
                assert!(!a.intersects(*b), "tiles overlap: {a:?} {b:?}");
            }
        }
        assert_eq!(total, area.width as u32 * area.height as u32);
    }

    #[test]
    fn first_tile_fills_the_area() {
        let mut t = Tiles::default();
        assert!(t.insert("s1", AREA));
        assert_eq!(t.rects(AREA), vec![("s1".to_string(), AREA)]);
    }

    #[test]
    fn a_wide_tile_splits_across_and_a_tall_tile_splits_down() {
        assert_eq!(split_dir(Rect::new(0, 0, 200, 50)), Some(Dir::Across));
        assert_eq!(split_dir(Rect::new(0, 0, 100, 50)), Some(Dir::Down));
        assert_eq!(split_dir(Rect::new(0, 0, 90, 50)), Some(Dir::Down));
        // Too narrow to split across, so it splits down.
        assert_eq!(split_dir(Rect::new(0, 0, 70, 30)), Some(Dir::Down));
        assert_eq!(split_dir(Rect::new(0, 0, 60, 15)), None);
    }

    #[test]
    fn new_tiles_split_the_largest_tile() {
        let mut t = Tiles::default();
        for id in ["s1", "s2", "s3", "s4"] {
            assert!(t.insert(id, AREA));
            assert_fills(&t, AREA);
        }
        // s1 | s2. Then s3 splits s1 (the first of two equal tiles) and s4 splits s2.
        let rects = t.rects(AREA);
        assert_eq!(ids(&t), vec!["s1", "s3", "s2", "s4"]);
        assert!(rects.iter().all(|(_, r)| r.width == 100 && r.height == 25));
    }

    #[test]
    fn no_split_when_no_tile_is_safe() {
        let small = Rect::new(0, 0, 78, 20);
        let mut t = Tiles::default();
        assert!(t.insert("s1", small));
        assert!(t.insert("s2", small));
        assert!(!t.insert("s3", small));
        assert_eq!(t.len(), 2);
        assert_fills(&t, small);
    }

    #[test]
    fn remove_gives_the_space_to_the_other_part() {
        let mut t = Tiles::default();
        for id in ["s1", "s2", "s3"] {
            t.insert(id, AREA);
        }
        t.remove("s1");
        assert_eq!(ids(&t), vec!["s3", "s2"]);
        assert_fills(&t, AREA);
        t.remove("s3");
        t.remove("s2");
        assert_eq!(t.len(), 0);
    }

    #[test]
    fn replace_keeps_the_area() {
        let mut t = Tiles::default();
        t.insert("s1", AREA);
        t.insert("s2", AREA);
        let before = t.rects(AREA)[1].1;
        assert!(t.replace("s2", "s9"));
        assert_eq!(t.rects(AREA)[1], ("s9".to_string(), before));
        assert!(!t.contains("s2"));
    }

    #[test]
    fn truncates_to_the_column_width() {
        assert_eq!(truncate("agent-swarm", 20), "agent-swarm");
        assert_eq!(truncate("agent-swarm", 6), "agent…");
        assert_eq!(truncate("abc", 0), "");
        // A wide character uses two columns.
        assert_eq!(truncate("日本語テキスト", 5), "日本…");
    }
}
