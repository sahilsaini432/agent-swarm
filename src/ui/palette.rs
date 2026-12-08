//! Popups: the provider lists, the plan review and the help box.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};

use super::centered;
use crate::app::{App, Mode, Palette, PickKind};
use crate::manager::Manager;

pub fn draw_overlay(f: &mut Frame, area: Rect, app: &App, m: &Manager) {
    match &app.mode {
        Mode::Palette(p) => draw_list(f, area, p),
        Mode::Help => draw_help(f, area, m),
        _ => {}
    }
}

/// Draws the list of a pick (send or handoff): the sessions, and for a
/// handoff also the providers for a new session. It stores the screen area of
/// each row in `app.pick_hits`.
pub fn draw_pick(f: &mut Frame, area: Rect, app: &mut App, m: &Manager) {
    let Mode::Pick(p) = &app.mode else { return };
    let labels: Vec<String> = p
        .items
        .iter()
        .map(|key| match key.strip_prefix("session:") {
            Some(id) => match m.index_of(id) {
                Some(i) => {
                    let s = &m.sessions[i];
                    format!("{}  {}  {}", i + 1, s.provider.icon_text(), s.name())
                }
                None => id.to_string(),
            },
            None => match m.config.provider(key) {
                Some(pr) => format!("+  {}  {} (new session)", pr.icon_text(), pr.display_name()),
                None => key.clone(),
            },
        })
        .collect();
    let title = if p.kind == PickKind::Send { " Send a prompt to " } else { " Hand off this session to " };
    let height = (labels.len() as u16 + 4).min(area.height);
    let rect = centered(area, 60, height);
    f.render_widget(Clear, rect);
    let items: Vec<ListItem> = labels.iter().map(|l| ListItem::new(l.as_str())).collect();
    let list = List::new(items)
        .block(frame(title).title_bottom(" ↑↓ / 1-9 / click · Enter = OK · Esc = cancel "))
        .highlight_style(Style::default().bg(Color::Cyan).fg(Color::Black))
        .highlight_symbol("› ");
    let mut state = ListState::default().with_selected(Some(p.selected));
    f.render_stateful_widget(list, rect, &mut state);
    // The rows of the list that show now. The list scrolls to keep the selected row visible.
    let rows = rect.height.saturating_sub(2) as usize;
    let first = state.offset();
    for (n, pos) in (first..labels.len()).take(rows).enumerate() {
        app.pick_hits.push((Rect::new(rect.x + 1, rect.y + 1 + n as u16, rect.width.saturating_sub(2), 1), pos));
    }
}

fn frame(title: &str) -> Block<'_> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::Cyan))
        .title(Span::styled(title, Style::default().add_modifier(Modifier::BOLD)))
        .style(Style::default().bg(Color::Rgb(20, 20, 26)))
}

fn draw_list(f: &mut Frame, area: Rect, p: &Palette) {
    let height = (p.items.len() as u16 + 4).min(area.height);
    let rect = centered(area, 60, height);
    f.render_widget(Clear, rect);
    let items: Vec<ListItem> = p.items.iter().map(|(_, l)| ListItem::new(l.as_str())).collect();
    let list = List::new(items)
        .block(frame(&p.title).title_bottom(" ↑↓ select · Enter = OK · Esc = cancel "))
        .highlight_style(Style::default().bg(Color::Cyan).fg(Color::Black))
        .highlight_symbol("› ");
    let mut state = ListState::default().with_selected(Some(p.selected));
    f.render_stateful_widget(list, rect, &mut state);
}

fn draw_help(f: &mut Frame, area: Rect, m: &Manager) {
    let p = &m.config.prefix;
    let rows = [
        ("n", "New session"),
        ("1-9", "Select a session"),
        ("j / k", "Next / previous session"),
        ("s", "Send a prompt to a different session"),
        ("r", "Rename this session"),
        ("h", "Handoff: move this session to a different provider"),
        ("u", "Cancel the handoff or discard the plan of this session"),
        ("w", "Start a worker for one task. This session gets its report"),
        ("P", "Plan: start a planner session for a task"),
        ("m", "Plan: ask this session for a plan from its conversation"),
        ("o", "Plan: examine the plan of this session and send it to an agent"),
        ("x", "Close this session"),
        ("z", "Zoom: show only this session, at full size. Press again for all tiles"),
        ("q", "Quit"),
        (p.as_str(), "Send the prefix key to the agent"),
        ("?", "This help"),
    ];
    let mut lines = vec![Line::raw(format!("Press {p}, then one of these keys:")), Line::raw("")];
    for (k, d) in rows {
        lines.push(Line::from(vec![
            Span::styled(format!("  {k:<8}"), Style::default().fg(Color::Yellow)),
            Span::raw(d),
        ]));
    }
    lines.push(Line::raw(""));
    lines.push(Line::raw("Alt+PageUp / Alt+PageDown (or Ctrl+Shift+Up / Down): previous / next session (no prefix key)."));
    lines.push(Line::raw("Mouse: click a tile to select it. A new session splits the largest tile."));
    lines.push(Line::raw(format!("MCP server: {}/s/<id>/mcp", m.mcp_base)));
    // Wrap long lines. Count the wrapped rows to size the box.
    let width = 100.min(area.width);
    let inner = width.saturating_sub(2).max(1) as usize;
    let rows_needed: usize = lines
        .iter()
        .map(|l| l.width().max(1).div_ceil(inner))
        .sum();
    let height = (rows_needed as u16 + 2).min(area.height);
    let rect = centered(area, width, height);
    f.render_widget(Clear, rect);
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(frame(" Help (any key = close) ")),
        rect,
    );
}
