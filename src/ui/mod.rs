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
/// The default width of the wide sidebar: folder and heading of each session.
pub const SIDEBAR_WIDE: u16 = 28;

/// Returns the largest sidebar width: half of the terminal, so the pane keeps
/// at least half of the space.
pub fn sidebar_max(total: u16) -> u16 {
    (total / 2).max(SIDEBAR_COMPACT)
}

/// Returns the sidebar width. `cols` is the width that the user chose for the
/// wide sidebar. The result is never more than `sidebar_max`.
pub fn sidebar_width(total: u16, wide: bool, cols: u16) -> u16 {
    if wide { cols.clamp(SIDEBAR_COMPACT, sidebar_max(total)) } else { SIDEBAR_COMPACT }
}

/// Splits the full area into (sidebar, pane, status bar).
pub fn split(area: Rect, wide: bool, cols: u16) -> (Rect, Rect, Rect) {
    let [main, status] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(area);
    let width = sidebar_width(main.width, wide, cols);
    let [side, pane] = Layout::horizontal([Constraint::Length(width), Constraint::Min(1)]).areas(main);
    (side, pane, status)
}

pub fn pane_area(area: Rect, wide: bool, cols: u16) -> Rect {
    split(area, wide, cols).1
}

pub fn draw(f: &mut Frame, app: &mut App, m: &mut Manager) {
    let (side, pane, status) = split(f.area(), app.sidebar_wide, app.sidebar_cols);
    app.side = side;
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
