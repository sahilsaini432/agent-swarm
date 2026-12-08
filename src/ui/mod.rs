//! Draws the screen: the session tiles, the status bar and popups.

mod grid;
mod minimap;
mod palette;
mod pane;
mod prompt;
mod status;

pub use grid::Tiles;
pub use minimap::{Dir4, neighbor};

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Color;

use crate::app::App;
use crate::manager::Manager;

/// Splits the full area into (pane, status bar).
pub fn split(area: Rect) -> (Rect, Rect) {
    let [pane, status] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(area);
    (pane, status)
}

pub fn draw(f: &mut Frame, app: &mut App, m: &mut Manager) {
    let (pane, status) = split(f.area());
    app.main = pane;
    app.pane = pane;
    // A new session starts with the size of a full tile. The next frame
    // gives it the size of its own tile.
    m.set_default_size(pane.height.saturating_sub(2), pane.width.saturating_sub(2));
    let inline = matches!(app.mode, crate::app::Mode::Rename { .. } | crate::app::Mode::Prompt(_));
    grid::sync(pane, app, m);
    // A resize makes the agents draw again. Mark the time, so that the
    // attention check ignores this output.
    if grid::resize(pane, app, m) {
        app.resized_at = Some(std::time::Instant::now());
    }
    if m.sessions.is_empty() {
        app.tiles.clear();
        app.pick_hits.clear();
        pane::draw(f, pane, m, None, inline);
    } else {
        grid::draw(f, pane, app, m, inline);
        minimap::draw(f, pane, app, m);
    }
    status::draw(f, status, app, m);
    palette::draw_overlay(f, app.main, app, m);
    prompt::draw(f, app.main, app);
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

/// Returns the spans of an input field: the text, with the cell at column
/// `col` reversed as the cursor. At the end of the text the cursor is a space.
pub fn field_spans(text: &str, col: usize, style: ratatui::style::Style) -> Vec<ratatui::text::Span<'static>> {
    use ratatui::style::Modifier;
    use ratatui::text::Span;
    use unicode_width::UnicodeWidthChar;
    let (mut before, mut cursor, mut after) = (String::new(), String::new(), String::new());
    let mut used = 0;
    for c in text.chars() {
        if used < col {
            before.push(c);
        } else if cursor.is_empty() {
            cursor.push(c);
        } else {
            after.push(c);
        }
        used += c.width().unwrap_or(0);
    }
    if cursor.is_empty() {
        cursor.push(' ');
    }
    vec![
        Span::styled(before, style),
        Span::styled(cursor, style.add_modifier(Modifier::REVERSED)),
        Span::styled(after, style),
    ]
}
