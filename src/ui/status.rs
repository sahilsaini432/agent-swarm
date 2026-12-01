//! The status bar at the bottom.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::parse_color;
use crate::app::{App, Mode};
use crate::manager::Manager;

pub fn draw(f: &mut Frame, area: Rect, app: &App, m: &Manager) {
    let bar = Style::default().bg(Color::Rgb(30, 30, 36)).fg(Color::Gray);
    let mut spans: Vec<Span> = Vec::new();

    if matches!(app.mode, Mode::Prefix) {
        spans.push(Span::styled(" CMD ", Style::default().bg(Color::Yellow).fg(Color::Black).add_modifier(Modifier::BOLD)));
    } else {
        spans.push(Span::styled(format!(" {} ", m.app), Style::default().bg(Color::Blue).fg(Color::White)));
    }

    if let Some(s) = m.current() {
        let color = parse_color(&s.provider.color);
        spans.push(Span::raw(" "));
        spans.push(Span::styled(format!("{} {}", m.selected + 1, s.title()), Style::default().fg(color)));
        if let Some(n) = &s.custom_name {
            spans.push(Span::styled(format!(" · {n}"), Style::default().fg(Color::White).add_modifier(Modifier::BOLD)));
        }
        if let Some(h) = s.heading() {
            spans.push(Span::styled(format!(" · {h}"), Style::default().fg(Color::White)));
        }
        spans.push(Span::raw(format!(" · {} · {}", s.status().as_str(), s.cwd.display())));
        if !s.queue.is_empty() {
            spans.push(Span::styled(format!(" · {} queued", s.queue.len()), Style::default().fg(Color::Cyan)));
        }
    }

    if let Some(n) = m.notice() {
        spans.push(Span::styled(format!("  {n}"), Style::default().fg(Color::Yellow)));
    }

    let help = format!(" {} ? = help ", m.config.prefix);
    // Show the help hint only if it fits after the other text.
    let used: usize = spans.iter().map(|s| s.width()).sum();
    if used + help.len() <= area.width as usize {
        spans.push(Span::raw(" ".repeat(area.width as usize - used - help.len())));
        spans.push(Span::styled(help, Style::default().fg(Color::DarkGray)));
    }

    f.render_widget(Paragraph::new(Line::from(spans)).style(bar), area);
}
