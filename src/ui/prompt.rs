//! The input bar at the bottom of the main pane. It collects a prompt or a task.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::app::{App, Mode, PromptKind};

/// The most rows that the bar can use, with the border and the hint.
const MAX_HEIGHT: u16 = 8;

pub fn draw(f: &mut Frame, pane: Rect, app: &App) {
    let Mode::Prompt(p) = &app.mode else { return };
    if pane.height < 3 || pane.width == 0 {
        return;
    }
    let (rows, (cur_row, cur_col)) = p.input.wrap(pane.width as usize);
    let height = (rows.len() as u16 + 2).min(MAX_HEIGHT).min(pane.height);
    let rect = Rect::new(pane.x, pane.bottom() - height, pane.width, height);
    let (title, hint) = match &p.kind {
        PromptKind::Send { .. } => (
            format!(" Prompt for {} ", p.label),
            " Enter = send · Alt+Enter = new line · Esc = cancel ",
        ),
        PromptKind::WorkerTask { .. } => (
            format!(" Task for the {} worker ", p.label),
            " Enter = start · Alt+Enter = new line · Esc = cancel ",
        ),
        PromptKind::PlanTask { .. } => (
            format!(" Task for the {} planner ", p.label),
            " Enter = start · Alt+Enter = new line · Esc = cancel ",
        ),
    };
    f.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(Color::Cyan))
        .title(title)
        .style(Style::default().bg(Color::Rgb(20, 20, 26)));
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    // The last row of the bar is the hint. The rows above it show the text.
    let visible = inner.height.saturating_sub(1) as usize;
    if visible == 0 {
        return;
    }
    // Scroll so that the row of the cursor is visible.
    let first = (cur_row + 1).saturating_sub(visible);
    let lines: Vec<Line> = rows.iter().skip(first).take(visible).map(|r| Line::raw(r.as_str())).collect();
    f.render_widget(Paragraph::new(lines), Rect::new(inner.x, inner.y, inner.width, visible as u16));
    f.render_widget(
        Paragraph::new(Line::styled(hint, Style::default().fg(Color::DarkGray))),
        Rect::new(inner.x, inner.y + visible as u16, inner.width, 1),
    );
    if let Some(cell) = f.buffer_mut().cell_mut((inner.x + cur_col as u16, inner.y + (cur_row - first) as u16)) {
        cell.modifier.insert(Modifier::REVERSED);
    }
}
