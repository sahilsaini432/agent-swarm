//! The mini-grid: a small view of the tiles for the send and handoff picks.
//!
//! Each tile shows as a small box with its number and icon. The user selects
//! the target with the mouse or with the arrow keys, in a spatial direction.

use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};

use super::grid::truncate;
use super::{centered, palette, parse_color};
use crate::app::{App, Mode, PickKind};
use crate::manager::Manager;

/// A direction of the selection in the mini-grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir4 {
    Left,
    Right,
    Up,
    Down,
}

/// The width of a box in the hidden row and in the provider row.
const SMALL_W: u16 = 8;

/// Maps the rect `r` of the area `from` into the area `to`. The function
/// scales the edges, not the sizes, so that neighbor boxes touch and do not overlap.
pub fn scale(r: Rect, from: Rect, to: Rect) -> Rect {
    let sx = |x: u16| to.x + ((x - from.x) as u32 * to.width as u32 / from.width.max(1) as u32) as u16;
    let sy = |y: u16| to.y + ((y - from.y) as u32 * to.height as u32 / from.height.max(1) as u32) as u16;
    let (x0, y0, x1, y1) = (sx(r.x), sy(r.y), sx(r.x + r.width), sy(r.y + r.height));
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

/// Returns the item index of the nearest box in the direction `dir` from
/// the box of `cur`. Returns `None` if no box is in that direction.
pub fn neighbor(hits: &[(Rect, usize)], cur: usize, dir: Dir4) -> Option<usize> {
    let Some(&(from, _)) = hits.iter().find(|(_, i)| *i == cur) else {
        return hits.first().map(|(_, i)| *i);
    };
    // The centers use doubled units, so that all values stay integers.
    let center = |r: Rect| (2 * r.x as i32 + r.width as i32, 2 * r.y as i32 + r.height as i32);
    let (fx, fy) = center(from);
    let horizontal = matches!(dir, Dir4::Left | Dir4::Right);
    hits.iter()
        .filter(|(_, i)| *i != cur)
        .filter_map(|&(r, i)| {
            let (cx, cy) = center(r);
            let (primary, cross) = match dir {
                Dir4::Right => (cx - fx, cy - fy),
                Dir4::Left => (fx - cx, cy - fy),
                Dir4::Down => (cy - fy, cx - fx),
                Dir4::Up => (fy - cy, cx - fx),
            };
            if primary <= 0 {
                return None;
            }
            // A box that shares rows (or columns) with the current box is better.
            let overlaps = if horizontal {
                r.y < from.y + from.height && from.y < r.y + r.height
            } else {
                r.x < from.x + from.width && from.x < r.x + r.width
            };
            Some(((!overlaps, primary + 2 * cross.abs()), i))
        })
        .min_by_key(|(score, _)| *score)
        .map(|(_, i)| i)
}

/// Draws the mini-grid over `pane` and fills `app.pick_hits`.
pub fn draw(f: &mut Frame, pane: Rect, app: &mut App, m: &Manager) {
    app.pick_hits.clear();
    let Mode::Pick(p) = &app.mode else { return };
    let (kind, source_id, items, selected) = (p.kind, p.source_id.clone(), p.items.clone(), p.selected);

    let providers: Vec<(usize, &String)> =
        items.iter().enumerate().filter(|(_, k)| !k.starts_with("session:")).collect();
    let rects: Vec<(String, Rect)> = app.layout.rects(pane);
    let hidden: Vec<usize> = items
        .iter()
        .enumerate()
        .filter_map(|(pos, k)| {
            let id = k.strip_prefix("session:")?;
            (!rects.iter().any(|(rid, _)| rid == id)).then_some(pos)
        })
        .collect();

    // Extra rows: the hidden row, the provider row and the name line.
    let extra = 1 + if hidden.is_empty() { 0 } else { 3 } + if providers.is_empty() { 0 } else { 3 };
    let width = (pane.width * 2 / 3).clamp(30, 90).min(pane.width);
    let grid_w = width.saturating_sub(2);
    // A cell is about twice as high as it is wide, for the pane and for the
    // mini-grid. So the same ratio of cells keeps the shape of the pane.
    let wanted_h = (grid_w as u32 * pane.height as u32 / pane.width.max(1) as u32) as u16;
    let max_h = pane.height.saturating_sub(extra + 2);
    let grid_h = wanted_h.max(6).min(max_h);
    let height = (grid_h + extra + 2).min(pane.height);
    let outer = centered(pane, width, height);

    let title = match kind {
        PickKind::Send => " Send a prompt to ".to_string(),
        PickKind::Handoff => match m.index_of(&source_id) {
            Some(i) => format!(" Hand off session {} to ", i + 1),
            None => " Hand off this session to ".to_string(),
        },
    };
    f.render_widget(Clear, outer);
    let block = palette::frame(&title).title_bottom(" Alt+←↑↓→ / 1-9 / click · Enter = OK · Esc = cancel ");
    let inner = block.inner(outer);
    f.render_widget(block, outer);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let grid_area = Rect::new(inner.x, inner.y, inner.width, grid_h.min(inner.height));

    // The tiles, scaled into the grid area.
    for (id, r) in &rects {
        let b = scale(*r, pane, grid_area);
        let Some(i) = m.index_of(id) else { continue };
        let s = &m.sessions[i];
        let color = parse_color(&s.provider.color);
        if *id == source_id {
            let label = format!("{} {} ·", i + 1, s.provider.icon_text());
            draw_box(f, b, &label, Style::default().fg(Color::DarkGray).add_modifier(Modifier::DIM), Style::default().fg(Color::DarkGray).add_modifier(Modifier::DIM));
            continue;
        }
        let Some(pos) = items.iter().position(|k| k.strip_prefix("session:") == Some(id.as_str())) else { continue };
        let label = format!("{} {}", i + 1, s.provider.icon_text());
        draw_item(f, b, &label, color, pos == selected);
        app.pick_hits.push((b, pos));
    }

    // The row of the sessions that have no tile.
    let mut y = grid_area.y + grid_area.height;
    if !hidden.is_empty() && y + 3 <= inner.y + inner.height {
        for (n, pos) in hidden.iter().enumerate() {
            let x = inner.x + n as u16 * SMALL_W;
            if x + SMALL_W > inner.x + inner.width {
                break;
            }
            let Some(id) = items[*pos].strip_prefix("session:") else { continue };
            let Some(i) = m.index_of(id) else { continue };
            let s = &m.sessions[i];
            let b = Rect::new(x, y, SMALL_W, 3);
            draw_item(f, b, &format!("{} {}", i + 1, s.provider.icon_text()), parse_color(&s.provider.color), *pos == selected);
            app.pick_hits.push((b, *pos));
        }
        y += 3;
    }

    // The row of the providers for a new session.
    if !providers.is_empty() && y + 3 <= inner.y + inner.height {
        for (n, (pos, key)) in providers.iter().enumerate() {
            let x = inner.x + n as u16 * SMALL_W;
            if x + SMALL_W > inner.x + inner.width {
                break;
            }
            let Some(pr) = m.config.provider(key) else { continue };
            let b = Rect::new(x, y, SMALL_W, 3);
            draw_item(f, b, &format!("+ {}", pr.icon_text()), parse_color(&pr.color), *pos == selected);
            app.pick_hits.push((b, *pos));
        }
    }

    // The name line shows the full label of the selected target.
    let name = match items.get(selected).map(|k| k.as_str()) {
        Some(k) => match k.strip_prefix("session:") {
            Some(id) => m.index_of(id).map(|i| format!("{}  {}  {}", i + 1, m.sessions[i].provider.icon_text(), m.sessions[i].name())),
            None => m.config.provider(k).map(|pr| format!("+  {}  {} (new session)", pr.icon_text(), pr.display_name())),
        },
        None => None,
    };
    if let Some(name) = name {
        let line = Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);
        f.render_widget(
            Paragraph::new(truncate(&name, line.width as usize))
                .style(Style::default().fg(Color::White).add_modifier(Modifier::BOLD))
                .alignment(Alignment::Center),
            line,
        );
    }
}

/// Draws a box of a target. The selected box has a thick cyan border.
fn draw_item(f: &mut Frame, b: Rect, label: &str, color: Color, selected: bool) {
    let (border, kind) = if selected {
        (Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD), BorderType::Thick)
    } else {
        (Style::default().fg(Color::DarkGray), BorderType::Plain)
    };
    let text = Style::default().fg(color).add_modifier(if selected { Modifier::BOLD } else { Modifier::empty() });
    draw_box_with(f, b, label, border, text, kind);
}

fn draw_box(f: &mut Frame, b: Rect, label: &str, border: Style, text: Style) {
    draw_box_with(f, b, label, border, text, BorderType::Plain);
}

/// Draws a bordered box with a centered label. A box that is too small for
/// a border shows only the label.
fn draw_box_with(f: &mut Frame, b: Rect, label: &str, border: Style, text: Style, kind: BorderType) {
    if b.width == 0 || b.height == 0 {
        return;
    }
    if b.width >= 3 && b.height >= 3 {
        let block = Block::bordered().border_type(kind).border_style(border);
        let inner = block.inner(b);
        f.render_widget(block, b);
        // The label goes in the middle row of the box.
        let row = Rect::new(inner.x, inner.y + inner.height / 2, inner.width, 1);
        f.render_widget(
            Paragraph::new(truncate(label, row.width as usize)).style(text).alignment(Alignment::Center),
            row,
        );
    } else {
        let row = Rect::new(b.x, b.y, b.width, 1);
        f.render_widget(
            Paragraph::new(truncate(label, row.width as usize)).style(text).alignment(Alignment::Center),
            row,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlap(a: Rect, b: Rect) -> bool {
        a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
    }

    #[test]
    fn scale_fills_without_overlap() {
        let from = Rect::new(0, 0, 200, 50);
        let to = Rect::new(5, 3, 60, 15);
        let tiles = [
            Rect::new(0, 0, 100, 25),
            Rect::new(100, 0, 100, 25),
            Rect::new(0, 25, 100, 25),
            Rect::new(100, 25, 100, 25),
        ];
        let out: Vec<Rect> = tiles.iter().map(|r| scale(*r, from, to)).collect();
        for (i, a) in out.iter().enumerate() {
            for b in &out[i + 1..] {
                assert!(!overlap(*a, *b));
            }
        }
        let area: u32 = out.iter().map(|r| r.width as u32 * r.height as u32).sum();
        assert_eq!(area, 60 * 15);
    }

    #[test]
    fn neighbor_moves_in_space() {
        let hits = [
            (Rect::new(0, 0, 10, 3), 0),
            (Rect::new(10, 0, 10, 3), 1),
            (Rect::new(0, 3, 10, 3), 2),
            (Rect::new(10, 3, 10, 3), 3),
            (Rect::new(0, 6, 8, 3), 4),
        ];
        assert_eq!(neighbor(&hits, 0, Dir4::Right), Some(1));
        assert_eq!(neighbor(&hits, 0, Dir4::Down), Some(2));
        assert_eq!(neighbor(&hits, 2, Dir4::Down), Some(4));
        assert_eq!(neighbor(&hits, 1, Dir4::Right), None);
        assert_eq!(neighbor(&hits, 0, Dir4::Up), None);
    }

    #[test]
    fn neighbor_prefers_overlap() {
        let hits = [
            (Rect::new(0, 0, 10, 8), 0),
            (Rect::new(10, 0, 10, 4), 1),
            (Rect::new(10, 4, 10, 4), 2),
        ];
        assert_eq!(neighbor(&hits, 2, Dir4::Left), Some(0));
    }
}
