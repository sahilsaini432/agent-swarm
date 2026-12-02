//! The nav bar on the left: one entry for each session.
//!
//! The wide view shows the folder and the heading of each session. The
//! compact view shows only the icon and the status dot.
//!
//! A session that a handoff or a worker task starts appears under its parent, indented with a
//! `└` mark for each level.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use unicode_width::UnicodeWidthChar;

use super::{field_spans, parse_color};
use crate::app::{App, Mode, PickKind};
use crate::manager::Manager;
use crate::plan::PlanState;
use crate::session::{Session, Status};
use crate::worker::WorkerState;

/// Each entry uses 3 rows: two rows of text and one empty row.
const ENTRY_ROWS: u16 = 3;

pub fn draw(f: &mut Frame, area: Rect, app: &mut App, m: &Manager) {
    // The border is the drag handle. It changes color when the pointer is on it.
    let border_color = if app.border_hover { Color::Cyan } else { Color::DarkGray };
    let border_set = if app.border_hover { ratatui::symbols::border::THICK } else { ratatui::symbols::border::PLAIN };
    let block = Block::default()
        .borders(Borders::RIGHT)
        .border_set(border_set)
        .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let wide = app.sidebar_wide;
    app.sidebar_hits.clear();
    app.pick_hits.clear();
    // Copy the input state first. The loop changes the hit lists of `app`.
    let rename = match &app.mode {
        Mode::Rename { target_id, input } => Some((target_id.clone(), input.clone())),
        _ => None,
    };
    let pick = match &app.mode {
        Mode::Pick(p) => Some((p.kind, p.source_id.clone(), p.items.clone(), p.selected)),
        _ => None,
    };
    let mut lines: Vec<Line> = Vec::new();
    let mut y = inner.y;
    for (i, depth) in m.tree() {
        let s = &m.sessions[i];
        if y + ENTRY_ROWS > inner.bottom() {
            break;
        }
        let selected = i == m.selected;
        let color = parse_color(&s.provider.color);
        let mut icon_style = Style::default().fg(color).add_modifier(Modifier::BOLD);
        if selected {
            icon_style = icon_style.add_modifier(Modifier::REVERSED);
        }
        // In a pick, the target has an index in the item list.
        let pick_pos = pick
            .as_ref()
            .and_then(|(_, _, items, _)| items.iter().position(|k| k.strip_prefix("session:") == Some(s.id.as_str())));
        let picked = pick.as_ref().zip(pick_pos).is_some_and(|((_, _, _, sel), pos)| *sel == pos);
        let is_source = pick.as_ref().is_some_and(|(_, src, _, _)| *src == s.id);
        let marker = if picked {
            Span::styled("›", Style::default().fg(Color::Black).add_modifier(Modifier::BOLD))
        } else if selected {
            Span::styled("▌", Style::default().fg(color))
        } else {
            Span::raw(" ")
        };
        let first_line = lines.len();
        let num = Span::styled(format!("{}", (i + 1) % 10), Style::default().fg(Color::DarkGray));
        let icon = Span::styled(format!("{:<2}", s.provider.icon_text()), icon_style);
        let status = status_spans(s, m);

        if wide {
            // Row 1: marker, tree indent, number, icon, status, name.
            // The name is the custom name, or the folder if there is no custom name.
            let mut row: Vec<Span> = vec![marker];
            row.extend(tree_spans(depth));
            row.push(num);
            row.push(icon);
            row.push(Span::raw(" "));
            row.extend(status);
            let used: usize = row.iter().map(|sp| sp.width()).sum::<usize>() + 1;
            let room = (inner.width as usize).saturating_sub(used);
            let mut folder_style = Style::default().add_modifier(Modifier::BOLD);
            folder_style = folder_style.fg(if selected { Color::White } else { Color::Gray });
            row.push(Span::raw(" "));
            match &rename {
                Some((id, input)) if *id == s.id => {
                    // The name field: the input text with the cursor, in place of the name.
                    let (text, col) = input.view(room.saturating_sub(1));
                    let field = Style::default().fg(Color::Cyan).add_modifier(Modifier::UNDERLINED);
                    row.extend(field_spans(&text, col, field));
                }
                _ => row.push(Span::styled(truncate(&s.name(), room), folder_style)),
            }
            lines.push(Line::from(row));

            // Row 2: the heading of the agent, or the provider name.
            let pad = 3 + 2 * depth as usize;
            let room = (inner.width as usize).saturating_sub(pad);
            let heading_style =
                if s.heading().is_some() { Style::default().fg(Color::Gray) } else { Style::default().fg(Color::DarkGray) };
            lines.push(Line::from(vec![
                Span::raw(" ".repeat(pad)),
                Span::styled(truncate(&s.heading_or_label(), room), heading_style),
            ]));
        } else {
            let mut row = vec![marker];
            row.extend(tree_spans(depth));
            row.push(num);
            row.push(icon);
            lines.push(Line::from(row));
            let mut row = vec![Span::raw("  ".repeat(1 + depth as usize))];
            row.extend(status);
            lines.push(Line::from(row));
        }
        // A pick colors both rows of the target. The source session is dim.
        if picked {
            for l in &mut lines[first_line..] {
                l.style = Style::default().bg(Color::Cyan).fg(Color::Black);
            }
        } else if is_source {
            for l in &mut lines[first_line..] {
                l.style = Style::default().add_modifier(Modifier::DIM);
            }
        }
        lines.push(Line::raw(""));

        if let Some(pos) = pick_pos {
            app.pick_hits.push((Rect::new(inner.x, y, inner.width, ENTRY_ROWS - 1), pos));
        }
        app.sidebar_hits.push((Rect::new(inner.x, y, inner.width, ENTRY_ROWS - 1), i));
        y += ENTRY_ROWS;
    }

    app.plus_hit = None;
    if let Some((PickKind::Handoff, _, items, sel)) = &pick {
        // The providers for a new session replace the "+ new" row.
        for (pos, key) in items.iter().enumerate() {
            if key.starts_with("session:") {
                continue;
            }
            if y >= inner.bottom() {
                break;
            }
            let Some(p) = m.config.providers.iter().find(|p| p.name == *key) else { continue };
            let mark = if pos == *sel { "›" } else { " " };
            let text = if wide {
                format!("{mark} + {} {} (new)", p.icon_text(), p.display_name())
            } else {
                format!("{mark} + {}", p.icon_text())
            };
            let style = if pos == *sel {
                Style::default().bg(Color::Cyan).fg(Color::Black)
            } else {
                Style::default().fg(parse_color(&p.color))
            };
            lines.push(Line::styled(truncate(&text, inner.width as usize), style));
            app.pick_hits.push((Rect::new(inner.x, y, inner.width, 1), pos));
            y += 1;
        }
    } else if y < inner.bottom() {
        let label = if wide { "  + new" } else { "  +" };
        lines.push(Line::styled(label, Style::default().fg(Color::DarkGray)));
        app.plus_hit = Some(Rect::new(inner.x, y, inner.width, 1));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

/// Returns the status dot, the queue count, the handoff arrow, the plan mark
/// and the worker marks.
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
    // A planner shows "P" while it plans and "P✓" when its plan waits for the user.
    match m.plan_of(&s.id).map(|p| p.state) {
        Some(PlanState::Planning) => spans.push(Span::styled("P", Style::default().fg(Color::Magenta))),
        Some(PlanState::Ready) => spans.push(Span::styled("P✓", Style::default().fg(Color::Magenta))),
        _ => {}
    }
    // A worker shows its state. A parent shows the number of its active workers.
    match m.worker(&s.id).map(|w| w.state) {
        Some(WorkerState::Done) => spans.push(Span::styled("✓", Style::default().fg(Color::Green))),
        Some(_) => spans.push(Span::styled("⚙", Style::default().fg(Color::Blue))),
        None => {}
    }
    let active = m.workers.iter().filter(|w| w.parent_id == s.id && w.state != WorkerState::Done).count();
    if active > 0 {
        spans.push(Span::styled(format!("⚙{}", active.min(9)), Style::default().fg(Color::Blue)));
    }
    spans
}

/// Returns the tree indent of a session: two spaces per level above the
/// first, and a "└ " mark for the link to the parent.
fn tree_spans(depth: u8) -> Vec<Span<'static>> {
    if depth == 0 {
        return Vec::new();
    }
    vec![
        Span::raw("  ".repeat(depth as usize - 1)),
        Span::styled("└ ", Style::default().fg(Color::DarkGray)),
    ]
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
