//! The nav bar on the left: one entry for each session.
//!
//! The wide view shows the folder and the heading of each session. The
//! compact view shows only the icon and the status dot.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use unicode_width::UnicodeWidthChar;

use super::parse_color;
use crate::app::App;
use crate::manager::Manager;
use crate::session::{Session, Status};

/// Each entry uses 3 rows: two rows of text and one empty row.
const ENTRY_ROWS: u16 = 3;

pub fn draw(f: &mut Frame, area: Rect, app: &mut App, m: &Manager) {
    let block = Block::default().borders(Borders::RIGHT).border_style(Style::default().fg(Color::DarkGray));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let wide = app.sidebar_wide;
    app.sidebar_hits.clear();
    let mut lines: Vec<Line> = Vec::new();
    let mut y = inner.y;
    for (i, s) in m.sessions.iter().enumerate() {
        if y + ENTRY_ROWS > inner.bottom() {
            break;
        }
        let selected = i == m.selected;
        let color = parse_color(&s.provider.color);
        let mut icon_style = Style::default().fg(color).add_modifier(Modifier::BOLD);
        if selected {
            icon_style = icon_style.add_modifier(Modifier::REVERSED);
        }
        let marker = if selected { Span::styled("▌", Style::default().fg(color)) } else { Span::raw(" ") };
        let num = Span::styled(format!("{}", (i + 1) % 10), Style::default().fg(Color::DarkGray));
        let icon = Span::styled(format!("{:<2}", s.provider.icon_text()), icon_style);
        let status = status_spans(s, m);

        if wide {
            // Row 1: marker, number, icon, status, folder.
            let mut row: Vec<Span> = vec![marker, num, icon, Span::raw(" ")];
            row.extend(status);
            let used: usize = row.iter().map(|sp| sp.width()).sum::<usize>() + 1;
            let room = (inner.width as usize).saturating_sub(used);
            let mut folder_style = Style::default().add_modifier(Modifier::BOLD);
            folder_style = folder_style.fg(if selected { Color::White } else { Color::Gray });
            row.push(Span::raw(" "));
            row.push(Span::styled(truncate(&s.folder(), room), folder_style));
            lines.push(Line::from(row));

            // Row 2: the heading of the agent, or the provider name.
            let room = (inner.width as usize).saturating_sub(3);
            let heading_style =
                if s.heading().is_some() { Style::default().fg(Color::Gray) } else { Style::default().fg(Color::DarkGray) };
            lines.push(Line::from(vec![
                Span::raw("   "),
                Span::styled(truncate(&s.heading_or_label(), room), heading_style),
            ]));
        } else {
            lines.push(Line::from(vec![marker, num, icon]));
            let mut row = vec![Span::raw("  ")];
            row.extend(status);
            lines.push(Line::from(row));
        }
        lines.push(Line::raw(""));

        app.sidebar_hits.push((Rect::new(inner.x, y, inner.width, ENTRY_ROWS - 1), i));
        y += ENTRY_ROWS;
    }

    app.plus_hit = None;
    if y < inner.bottom() {
        let label = if wide { "  + new" } else { "  +" };
        lines.push(Line::styled(label, Style::default().fg(Color::DarkGray)));
        app.plus_hit = Some(Rect::new(inner.x, y, inner.width, 1));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

/// Returns the status dot, the queue count and the handoff arrow.
fn status_spans(s: &Session, m: &Manager) -> Vec<Span<'static>> {
    let (dot, dot_color) = match s.status() {
        Status::Starting => ("○", Color::DarkGray),
        Status::Busy => ("●", Color::Yellow),
        Status::Idle => ("●", Color::Green),
        Status::Exited => ("✕", Color::Red),
    };
    let mut spans = vec![Span::styled(dot, Style::default().fg(dot_color))];
    if !s.queue.is_empty() {
        spans.push(Span::styled(format!("{}", s.queue.len().min(9)), Style::default().fg(Color::Cyan)));
    }
    if m.handoffs.iter().any(|h| h.source_id == s.id) {
        spans.push(Span::styled("→", Style::default().fg(Color::Magenta)));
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
    use super::truncate;

    #[test]
    fn truncates_to_the_column_width() {
        assert_eq!(truncate("agent-swarm", 20), "agent-swarm");
        assert_eq!(truncate("agent-swarm", 6), "agent…");
        assert_eq!(truncate("abc", 0), "");
        // A wide character uses two columns.
        assert_eq!(truncate("日本語テキスト", 5), "日本…");
    }
}
