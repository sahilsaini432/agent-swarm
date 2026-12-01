//! Popups: the palette, the confirmation box and the help box.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};

use super::centered;
use crate::app::{App, Confirm, Mode, Palette};
use crate::manager::Manager;

pub fn draw_overlay(f: &mut Frame, area: Rect, app: &App, m: &Manager) {
    match &app.mode {
        Mode::Palette(p) if p.is_text() => draw_text(f, area, p),
        Mode::Palette(p) => draw_list(f, area, p),
        Mode::Confirm(c) => draw_confirm(f, area, c, m),
        Mode::Help => draw_help(f, area, m),
        _ => {}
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

fn draw_text(f: &mut Frame, area: Rect, p: &Palette) {
    let width = 80.min(area.width);
    let rect = centered(area, width, 10.min(area.height));
    f.render_widget(Clear, rect);
    let mut text = p.text.clone();
    text.push('▏');
    let para = Paragraph::new(text)
        .wrap(Wrap { trim: false })
        .block(frame(&p.title).title_bottom(" Esc = cancel "));
    f.render_widget(para, rect);
}

fn draw_confirm(f: &mut Frame, area: Rect, c: &Confirm, m: &Manager) {
    let msg = match c {
        Confirm::Close(i) => {
            let name = m.sessions.get(*i).map(|s| s.title()).unwrap_or_default();
            format!("Close session {} ({name})? The agent process stops.", i + 1)
        }
        Confirm::Quit => format!("Quit {}? All {} sessions stop.", m.app, m.sessions.len()),
    };
    let rect = centered(area, 56, 5);
    f.render_widget(Clear, rect);
    let para = Paragraph::new(vec![Line::raw(msg), Line::raw(""), Line::raw("y = yes · other key = no")])
        .wrap(Wrap { trim: true })
        .block(frame(" Confirm "));
    f.render_widget(para, rect);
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
        ("b", "Show or hide the folder and heading in the sidebar"),
        ("< >", "Make the sidebar narrower or wider (or drag its right border)"),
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
    lines.push(Line::raw("Mouse: click a sidebar entry to select it. Click + for a new session."));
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
