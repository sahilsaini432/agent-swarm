//! Draws the screen: the sidebar, the main pane, the status bar and popups.

mod palette;
mod pane;
mod sidebar;
mod status;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Color;

use crate::app::App;
use crate::manager::Manager;

/// The width of the compact sidebar: icons and status dots only.
pub const SIDEBAR_COMPACT: u16 = 6;
/// The largest width of the wide sidebar: folder and heading of each session.
pub const SIDEBAR_WIDE: u16 = 28;

/// Returns the sidebar width. The wide sidebar uses one third of a narrow
/// terminal at most, so the pane keeps most of the space.
pub fn sidebar_width(total: u16, wide: bool) -> u16 {
    if wide { SIDEBAR_WIDE.min(total / 3).max(SIDEBAR_COMPACT) } else { SIDEBAR_COMPACT }
}

/// Splits the full area into (sidebar, pane, status bar).
pub fn split(area: Rect, wide: bool) -> (Rect, Rect, Rect) {
    let [main, status] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(area);
    let width = sidebar_width(main.width, wide);
    let [side, pane] = Layout::horizontal([Constraint::Length(width), Constraint::Min(1)]).areas(main);
    (side, pane, status)
}

pub fn pane_area(area: Rect, wide: bool) -> Rect {
    split(area, wide).1
}

pub fn draw(f: &mut Frame, app: &mut App, m: &mut Manager) {
    let (side, pane, status) = split(f.area(), app.sidebar_wide);
    app.pane = pane;
    m.resize_all(pane.height, pane.width);
    sidebar::draw(f, side, app, m);
    pane::draw(f, pane, m, app.selection);
    status::draw(f, status, app, m);
    palette::draw_overlay(f, pane, app, m);
}

pub fn parse_color(s: &str) -> Color {
    s.parse::<Color>().unwrap_or(Color::White)
}

/// Returns a centered rect of the given size inside `area`.
pub fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}
