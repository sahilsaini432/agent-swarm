//! The status bar at the bottom.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{field_spans, parse_color};
use crate::app::{App, Confirm, Mode, PickKind, PromptKind};
use crate::manager::Manager;

pub fn draw(f: &mut Frame, area: Rect, app: &App, m: &Manager) {
    let bar = Style::default().bg(Color::Rgb(30, 30, 36)).fg(Color::Gray);
    let mut spans: Vec<Span> = Vec::new();

    // The badge shows the mode. `text` replaces the session info in some modes.
    let badge = |t: &str, bg: Color| Span::styled(t.to_string(), Style::default().bg(bg).fg(Color::Black).add_modifier(Modifier::BOLD));
    let mut text: Option<Vec<Span>> = None;
    match &app.mode {
        Mode::Prefix => spans.push(badge(" CMD ", Color::Yellow)),
        Mode::Confirm(c) => {
            spans.push(badge(" CONFIRM ", Color::Red));
            text = Some(vec![Span::raw(format!(" {}  y = yes · other key = no", confirm_message(c, m)))]);
        }
        Mode::Pick(p) => {
            let (name, bg) = if p.kind == PickKind::Send { (" SEND ", Color::Cyan) } else { (" HANDOFF ", Color::Magenta) };
            spans.push(badge(name, bg));
            text = Some(vec![Span::raw(" select a session (↑↓ / 1-9, Enter = OK, Esc = cancel)")]);
        }
        Mode::Rename { target_id, input } => {
            spans.push(badge(" RENAME ", Color::Cyan));
            let num = m.index_of(target_id).map_or(0, |i| i + 1);
            let label = format!(" Rename session {num}: ");
            let used = spans.iter().map(|s| s.width()).sum::<usize>() + label.chars().count();
            let (t, col) = input.view((area.width as usize).saturating_sub(used + 1));
            let mut v = vec![Span::raw(label)];
            v.extend(field_spans(&t, col, Style::default().fg(Color::Cyan).add_modifier(Modifier::UNDERLINED)));
            text = Some(v);
        }
        Mode::Prompt(p) => {
            let (name, bg) = match p.kind {
                PromptKind::Send { .. } => (" SEND ", Color::Cyan),
                PromptKind::WorkerTask { .. } => (" WORKER ", Color::Blue),
                PromptKind::PlanTask { .. } => (" PLAN ", Color::Magenta),
            };
            spans.push(badge(name, bg));
        }
        _ => spans.push(Span::styled(format!(" {} ", m.app), Style::default().bg(Color::Blue).fg(Color::White))),
    }

    if let Some(t) = text {
        spans.extend(t);
    } else if let Some(s) = m.current() {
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
        if let Some(b) = m.orch_badge(&s.id) {
            spans.push(Span::raw(" "));
            spans.push(badge(" ORCH ", Color::LightMagenta));
            spans.push(Span::styled(format!(" {b}"), Style::default().fg(Color::LightMagenta)));
        }
    }

    if app.hidden > 0 {
        let text = format!(" · {} hidden (select one with 1-9 or j/k)", app.hidden);
        spans.push(Span::styled(text, Style::default().fg(Color::Cyan)));
    }
    if app.zoom {
        spans.push(Span::styled(" · zoom", Style::default().fg(Color::Cyan)));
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

/// Returns the question of a confirmation.
fn confirm_message(c: &Confirm, m: &Manager) -> String {
    match c {
        Confirm::Close(i) => {
            let name = m.sessions.get(*i).map(|s| s.title()).unwrap_or_default();
            let run = m
                .sessions
                .get(*i)
                .is_some_and(|s| m.orch_runs.iter().any(|r| r.session_id == s.id && r.exit.is_none()));
            let extra = if run { " Its orchestrator run stops too." } else { "" };
            format!("Close session {} ({name})? The agent process stops.{extra}", i + 1)
        }
        Confirm::Quit if m.active_orch_runs() > 0 => format!(
            "Quit {}? All {} sessions stop. The orchestrator runs stop first (up to 30 s).",
            m.app,
            m.sessions.len()
        ),
        Confirm::Quit => format!("Quit {}? All {} sessions stop.", m.app, m.sessions.len()),
    }
}
