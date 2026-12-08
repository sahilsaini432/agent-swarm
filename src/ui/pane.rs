//! The main pane: the live screen of the selected session.

use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use tui_term::widget::{Cursor, PseudoTerminal};

use super::centered;
use crate::app::Selection;
use crate::manager::Manager;
use crate::session::Session;

/// If `hide_cursor` is true, the agent cursor is not shown. An inline input has its own cursor.
pub fn draw(f: &mut Frame, area: Rect, m: &Manager, selection: Option<Selection>, hide_cursor: bool) {
    let Some(s) = m.current() else {
        let prefix = m.config.prefix.clone();
        let text = vec![
            Line::raw(format!("{} - AI CLI multiplexer", m.app)),
            Line::raw(""),
            Line::raw("There are no sessions."),
            Line::raw(format!("Press {prefix}, then `n` to start a session.")),
            Line::raw(format!("Press {prefix}, then `?` for help.")),
        ];
        let p = Paragraph::new(text).alignment(Alignment::Center).style(Style::default().fg(Color::Gray));
        f.render_widget(p, centered(area, area.width, 5));
        return;
    };
    draw_screen(f, area, s, selection, hide_cursor);
}

/// Draws the screen of a session in `area`. If `hide_cursor` is true, the
/// agent cursor is not shown. An inline input has its own cursor.
pub fn draw_screen(f: &mut Frame, area: Rect, s: &Session, selection: Option<Selection>, hide_cursor: bool) {
    let Ok(parser) = s.parser.lock() else { return };
    let screen = parser.screen();
    let mut cursor = Cursor::default();
    if screen.hide_cursor() || hide_cursor {
        cursor.hide();
    }
    f.render_widget(PseudoTerminal::new(screen).cursor(cursor), area);
    drop(parser);
    if let Some((a, b)) = selection {
        highlight(f, area, a, b);
    }
}

/// Reverses the colors of the selected cells. The cells run from the start
/// to the end like text: the full width in each row between the two ends.
fn highlight(f: &mut Frame, area: Rect, a: (u16, u16), b: (u16, u16)) {
    let ((r1, c1), (r2, c2)) = if a <= b { (a, b) } else { (b, a) };
    let buf = f.buffer_mut();
    for row in r1..=r2.min(area.height.saturating_sub(1)) {
        let from = if row == r1 { c1 } else { 0 };
        let to = if row == r2 { c2 } else { area.width.saturating_sub(1) };
        for col in from..=to.min(area.width.saturating_sub(1)) {
            if let Some(cell) = buf.cell_mut((area.x + col, area.y + row)) {
                cell.modifier.toggle(Modifier::REVERSED);
            }
        }
    }
}
