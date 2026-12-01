//! The UI state and the event loop.

use std::time::Duration;

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::DefaultTerminal;
use ratatui::layout::{Position, Rect};

use crate::input;
use crate::manager::{Manager, Shared};
use crate::ui;

pub enum Mode {
    Normal,
    /// The prefix key was pressed. The next key is a command.
    Prefix,
    Palette(Palette),
    Confirm(Confirm),
    Help,
}

pub enum Confirm {
    Close(usize),
    Quit,
}

#[derive(Clone)]
pub enum PaletteKind {
    NewSession,
    SendTarget,
    SendText { target_id: String },
    Rename { target_id: String },
    Handoff,
}

pub struct Palette {
    pub kind: PaletteKind,
    pub title: String,
    /// (key, label). The key is a provider name or a session id.
    pub items: Vec<(String, String)>,
    pub selected: usize,
    pub text: String,
}

impl Palette {
    pub fn is_text(&self) -> bool {
        matches!(self.kind, PaletteKind::SendText { .. } | PaletteKind::Rename { .. })
    }

    /// True if the text input can have only one line.
    pub fn is_single_line(&self) -> bool {
        matches!(self.kind, PaletteKind::Rename { .. })
    }
}

pub struct App {
    pub mode: Mode,
    pub quit: bool,
    pub prefix: char,
    /// Screen areas of the sidebar entries, for mouse clicks.
    pub sidebar_hits: Vec<(Rect, usize)>,
    pub plus_hit: Option<Rect>,
    /// True: the sidebar shows the folder and heading of each session.
    /// False: the sidebar shows only icons.
    pub sidebar_wide: bool,
    /// Screen area of the main pane, for mouse wheel events.
    pub pane: Rect,
    /// The selected text in the main pane: (start, end) as (row, col) cells
    /// relative to the pane. It is set only if the agent did not ask for mouse events.
    pub selection: Option<Selection>,
    /// True while the user holds the left mouse button to select text.
    selecting: bool,
}

/// The two ends of a text selection, as (row, col) relative to the pane.
pub type Selection = ((u16, u16), (u16, u16));

impl App {
    pub fn new(prefix: char) -> Self {
        Self {
            mode: Mode::Normal,
            quit: false,
            prefix,
            sidebar_hits: Vec::new(),
            plus_hit: None,
            sidebar_wide: true,
            pane: Rect::default(),
            selection: None,
            selecting: false,
        }
    }

    fn is_prefix(&self, k: &KeyEvent) -> bool {
        k.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(k.code, KeyCode::Char(c) if c.eq_ignore_ascii_case(&self.prefix))
    }

    fn open_new_session(&mut self, m: &Manager) {
        let items = m
            .config
            .providers
            .iter()
            .map(|p| (p.name.clone(), format!("{}  {}  ({})", p.icon_text(), p.display_name(), p.command)))
            .collect();
        self.mode = Mode::Palette(Palette {
            kind: PaletteKind::NewSession,
            title: " New session: select a provider ".into(),
            items,
            selected: 0,
            text: String::new(),
        });
    }

    fn open_send(&mut self, m: &mut Manager) {
        let cur = m.current().map(|s| s.id.clone());
        let items: Vec<(String, String)> = m
            .sessions
            .iter()
            .enumerate()
            .filter(|(_, s)| Some(&s.id) != cur.as_ref())
            .map(|(i, s)| (s.id.clone(), format!("{}  {}  {} · {}  [{}]", i + 1, s.provider.icon_text(), s.folder(), s.heading_or_label(), s.status().as_str())))
            .collect();
        if items.is_empty() {
            m.notify("Send: there is no other session. Press the prefix key, then `n`.");
            self.mode = Mode::Normal;
            return;
        }
        self.mode = Mode::Palette(Palette {
            kind: PaletteKind::SendTarget,
            title: " Send a prompt to: ".into(),
            items,
            selected: 0,
            text: String::new(),
        });
    }

    fn open_rename(&mut self, m: &Manager) {
        let Some(s) = m.current() else { return };
        self.mode = Mode::Palette(Palette {
            kind: PaletteKind::Rename { target_id: s.id.clone() },
            title: format!(" Rename session {} (Enter = save, empty = reset) ", m.selected + 1),
            items: Vec::new(),
            selected: 0,
            text: s.custom_name.clone().unwrap_or_default(),
        });
    }

    fn open_handoff(&mut self, m: &mut Manager) {
        let Some(cur) = m.current() else {
            self.mode = Mode::Normal;
            return;
        };
        let cur_name = cur.provider.name.clone();
        let cur_id = cur.id.clone();
        // Open sessions come first. Their key starts with "session:".
        let mut items: Vec<(String, String)> = m
            .sessions
            .iter()
            .enumerate()
            .filter(|(_, s)| s.id != cur_id)
            .map(|(i, s)| {
                (
                    format!("session:{}", s.id),
                    format!("{}  {}  {} (open)", i + 1, s.provider.icon_text(), s.folder()),
                )
            })
            .collect();
        items.extend(
            m.config
                .providers
                .iter()
                .filter(|p| p.name != cur_name)
                .map(|p| (p.name.clone(), format!("{}  {} (new session)", p.icon_text(), p.display_name()))),
        );
        self.mode = Mode::Palette(Palette {
            kind: PaletteKind::Handoff,
            title: " Handoff: move this session to ".into(),
            items,
            selected: 0,
            text: String::new(),
        });
    }

    pub fn handle(&mut self, ev: Event, shared: &Shared) {
        let mut m = shared.lock().unwrap();
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k, &mut m),
            Event::Paste(text) => self.on_paste(&text, &mut m),
            Event::Mouse(me) => self.on_mouse(&me, &mut m),
            _ => {}
        }
    }

    /// Handles a mouse event that is not a wheel event.
    /// In the main pane, the event goes to the agent if the agent asked for mouse events.
    /// If not, the left button selects text and copies it when the user releases the button.
    fn on_mouse(&mut self, me: &crossterm::event::MouseEvent, m: &mut Manager) {
        if matches!(me.kind, MouseEventKind::ScrollUp | MouseEventKind::ScrollDown) {
            self.on_wheel(me, m);
            return;
        }
        let pos = Position::new(me.column, me.row);
        let in_pane = matches!(self.mode, Mode::Normal) && self.pane.contains(pos);
        if in_pane && self.forward_mouse(me, m) {
            self.selection = None;
            self.selecting = false;
            return;
        }
        match me.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.selection = None;
                self.selecting = false;
                if let Some((_, i)) = self.sidebar_hits.iter().find(|(r, _)| r.contains(pos)) {
                    m.select(*i);
                } else if self.plus_hit.is_some_and(|r| r.contains(pos)) {
                    self.open_new_session(m);
                } else if in_pane {
                    let cell = self.pane_cell(pos);
                    self.selection = Some((cell, cell));
                    self.selecting = true;
                }
            }
            MouseEventKind::Drag(MouseButton::Left) if self.selecting => {
                let cell = self.pane_cell(pos);
                if let Some((start, _)) = self.selection {
                    self.selection = Some((start, cell));
                }
            }
            MouseEventKind::Up(MouseButton::Left) if self.selecting => {
                self.selecting = false;
                match self.selection {
                    Some((a, b)) if a != b => {
                        let text = selected_text(m, a, b);
                        if text.trim().is_empty() {
                            self.selection = None;
                        } else {
                            copy_to_clipboard(&text);
                            m.notify("Copied the selected text.");
                        }
                    }
                    _ => self.selection = None,
                }
            }
            _ => {}
        }
    }

    /// Returns the (row, col) of a screen position inside the main pane.
    /// A position outside the pane is moved to the nearest cell of the pane.
    fn pane_cell(&self, pos: Position) -> (u16, u16) {
        let p = self.pane;
        let col = pos.x.clamp(p.x, (p.x + p.width).saturating_sub(1)) - p.x;
        let row = pos.y.clamp(p.y, (p.y + p.height).saturating_sub(1)) - p.y;
        (row, col)
    }

    /// Sends a mouse event to the agent if the agent asked for mouse events.
    /// Returns true if the agent got the event.
    fn forward_mouse(&self, me: &crossterm::event::MouseEvent, m: &mut Manager) -> bool {
        use crossterm::event::KeyModifiers as K;
        use vt100::MouseProtocolMode as Proto;
        let Some(s) = m.current() else { return false };
        let Ok(parser) = s.parser.lock() else { return false };
        let (mode, enc) = {
            let sc = parser.screen();
            (sc.mouse_protocol_mode(), sc.mouse_protocol_encoding())
        };
        drop(parser);
        let code = |b: MouseButton| match b {
            MouseButton::Left => 0u16,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
        };
        // (button code, is release)
        let (button, release) = match me.kind {
            MouseEventKind::Down(b) if mode != Proto::None => (code(b), false),
            MouseEventKind::Up(b) if matches!(mode, Proto::PressRelease | Proto::ButtonMotion | Proto::AnyMotion) => {
                (code(b), true)
            }
            MouseEventKind::Drag(b) if matches!(mode, Proto::ButtonMotion | Proto::AnyMotion) => (code(b) + 32, false),
            MouseEventKind::Moved if mode == Proto::AnyMotion => (35, false),
            _ => return false,
        };
        let mut button = button;
        if me.modifiers.contains(K::SHIFT) {
            button += 4;
        }
        if me.modifiers.contains(K::ALT) {
            button += 8;
        }
        if me.modifiers.contains(K::CONTROL) {
            button += 16;
        }
        let col = me.column.saturating_sub(self.pane.x) + 1;
        let row = me.row.saturating_sub(self.pane.y) + 1;
        let bytes = if enc == vt100::MouseProtocolEncoding::Sgr {
            let end = if release { 'm' } else { 'M' };
            format!("\x1b[<{button};{col};{row}{end}").into_bytes()
        } else {
            // The old encodings have no release button. They use code 3.
            let b = if release { 3 } else { button };
            let c = |v: u16| (v.min(222) + 32) as u8;
            vec![0x1b, b'[', b'M', (b + 32) as u8, c(col), c(row)]
        };
        s.write_bytes(&bytes);
        true
    }

    /// Handles the mouse wheel over the main pane.
    /// If the agent asked for mouse events, this function sends the wheel event to the agent.
    /// On the alternate screen without mouse events, it sends arrow keys.
    /// Otherwise it scrolls the scrollback of the screen.
    fn on_wheel(&mut self, me: &crossterm::event::MouseEvent, m: &mut Manager) {
        // The view moves, so the old selection points to other text.
        self.selection = None;
        self.selecting = false;
        if !matches!(self.mode, Mode::Normal) || !self.pane.contains(Position::new(me.column, me.row)) {
            return;
        }
        let up = me.kind == MouseEventKind::ScrollUp;
        let Some(s) = m.current() else { return };
        let Ok(mut parser) = s.parser.lock() else { return };
        let (mode, enc, alt, app_cursor) = {
            let sc = parser.screen();
            (sc.mouse_protocol_mode(), sc.mouse_protocol_encoding(), sc.alternate_screen(), sc.application_cursor())
        };
        if mode != vt100::MouseProtocolMode::None {
            drop(parser);
            let col = me.column.saturating_sub(self.pane.x) + 1;
            let row = me.row.saturating_sub(self.pane.y) + 1;
            let button: u16 = if up { 64 } else { 65 };
            let bytes = if enc == vt100::MouseProtocolEncoding::Sgr {
                format!("\x1b[<{button};{col};{row}M").into_bytes()
            } else {
                let c = |v: u16| (v.min(222) + 32) as u8;
                vec![0x1b, b'[', b'M', (button + 32) as u8, c(col), c(row)]
            };
            s.write_bytes(&bytes);
        } else if alt {
            drop(parser);
            let seq: &[u8] = match (up, app_cursor) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            s.write_bytes(&seq.repeat(3));
        } else {
            let cur = parser.screen().scrollback();
            let next = if up { cur.saturating_add(3) } else { cur.saturating_sub(3) };
            parser.screen_mut().set_scrollback(next);
        }
    }

    fn on_paste(&mut self, text: &str, m: &mut Manager) {
        match &mut self.mode {
            Mode::Palette(p) if p.is_single_line() => p.text.push_str(&text.replace(['\r', '\n'], " ")),
            Mode::Palette(p) if p.is_text() => p.text.push_str(text),
            Mode::Normal => {
                if let Some(s) = m.current() {
                    let bracketed = s.parser.lock().map(|p| p.screen().bracketed_paste()).unwrap_or(false);
                    s.write_bytes(&input::paste_bytes(text, bracketed));
                }
            }
            _ => {}
        }
    }

    fn on_key(&mut self, k: KeyEvent, m: &mut Manager) {
        self.selection = None;
        self.selecting = false;
        let mode = std::mem::replace(&mut self.mode, Mode::Normal);
        match mode {
            Mode::Normal => {
                if self.is_prefix(&k) {
                    self.mode = Mode::Prefix;
                } else if let Some(s) = m.current() {
                    // Typing returns the view to the live screen.
                    if let Ok(mut p) = s.parser.lock() {
                        p.screen_mut().set_scrollback(0);
                    }
                    let app_cursor = s.parser.lock().map(|p| p.screen().application_cursor()).unwrap_or(false);
                    if let Some(bytes) = input::key_to_bytes(&k, app_cursor) {
                        s.write_bytes(&bytes);
                    }
                } else if k.code == KeyCode::Enter || k.code == KeyCode::Char('n') {
                    self.open_new_session(m);
                }
            }
            Mode::Prefix => self.on_command(k, m),
            Mode::Help => {}
            Mode::Confirm(c) => {
                if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                    match c {
                        Confirm::Close(i) => m.close(i),
                        Confirm::Quit => self.quit = true,
                    }
                }
            }
            Mode::Palette(p) => self.on_palette_key(k, p, m),
        }
    }

    fn on_command(&mut self, k: KeyEvent, m: &mut Manager) {
        if self.is_prefix(&k) {
            // The prefix key two times sends the prefix key to the agent.
            if let (Some(s), Some(b)) = (m.current(), input::ctrl_byte(self.prefix)) {
                s.write_bytes(&[b]);
            }
            return;
        }
        let KeyCode::Char(c) = k.code else { return };
        let n = m.sessions.len();
        match c {
            'n' => self.open_new_session(m),
            '1'..='9' => m.select(c as usize - '1' as usize),
            'j' if n > 0 => m.select((m.selected + 1) % n),
            'k' | 'p' if n > 0 => m.select((m.selected + n - 1) % n),
            's' => self.open_send(m),
            'r' if n > 0 => self.open_rename(m),
            'h' => self.open_handoff(m),
            'u' => {
                let sel = m.selected;
                if m.cancel_handoff(sel) {
                    m.notify("Handoff cancelled.");
                }
            }
            'x' if n > 0 => self.mode = Mode::Confirm(Confirm::Close(m.selected)),
            'q' => self.mode = Mode::Confirm(Confirm::Quit),
            'b' => self.sidebar_wide = !self.sidebar_wide,
            '?' => self.mode = Mode::Help,
            _ => {}
        }
    }

    fn on_palette_key(&mut self, k: KeyEvent, mut p: Palette, m: &mut Manager) {
        match k.code {
            KeyCode::Esc => return,
            KeyCode::Up if !p.items.is_empty() => p.selected = (p.selected + p.items.len() - 1) % p.items.len(),
            KeyCode::Down if !p.items.is_empty() => p.selected = (p.selected + 1) % p.items.len(),
            KeyCode::Enter if p.is_text() && !p.is_single_line() && k.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) => {
                p.text.push('\n')
            }
            KeyCode::Char('j') if p.is_text() && !p.is_single_line() && k.modifiers.contains(KeyModifiers::CONTROL) => p.text.push('\n'),
            KeyCode::Enter => {
                self.choose(p, m);
                return;
            }
            KeyCode::Backspace if p.is_text() => {
                p.text.pop();
            }
            KeyCode::Char(c) if p.is_text() && !k.modifiers.contains(KeyModifiers::CONTROL) => p.text.push(c),
            _ => {}
        }
        self.mode = Mode::Palette(p);
    }

    fn choose(&mut self, p: Palette, m: &mut Manager) {
        let key = p.items.get(p.selected).map(|(k, _)| k.clone());
        match p.kind {
            PaletteKind::NewSession => {
                if let Some(name) = key
                    && let Err(e) = m.create(&name, None) {
                        m.notify(format!("Cannot start `{name}`: {e:#}"));
                    }
            }
            PaletteKind::SendTarget => {
                if let Some(id) = key {
                    let label = p.items[p.selected].1.clone();
                    self.mode = Mode::Palette(Palette {
                        kind: PaletteKind::SendText { target_id: id },
                        title: format!(" Prompt for {label} (Enter = send, Alt+Enter = new line) "),
                        items: Vec::new(),
                        selected: 0,
                        text: String::new(),
                    });
                }
            }
            PaletteKind::SendText { target_id } => {
                let text = p.text.trim().to_string();
                if text.is_empty() {
                    return;
                }
                match m.index_of(&target_id) {
                    Some(i) => {
                        m.enqueue(i, text);
                        m.notify(format!("Prompt queued for session {}.", i + 1));
                    }
                    None => m.notify("The target session does not exist now."),
                }
            }
            PaletteKind::Rename { target_id } => {
                let name = p.text.trim().to_string();
                match m.index_of(&target_id) {
                    Some(i) => {
                        m.sessions[i].custom_name = if name.is_empty() { None } else { Some(name) };
                        m.notify(format!("Session {} renamed.", i + 1));
                    }
                    None => m.notify("The session does not exist now."),
                }
            }
            PaletteKind::Handoff => {
                if let Some(name) = key {
                    let sel = m.selected;
                    let res = match name.strip_prefix("session:") {
                        Some(id) => m.start_handoff_to_session(sel, id),
                        None => m.start_handoff(sel, &name),
                    };
                    if let Err(e) = res {
                        m.notify(format!("Handoff: {e:#}"));
                    }
                }
            }
        }
    }
}

/// Returns the text between two pane cells. The order of the cells does not matter.
fn selected_text(m: &Manager, a: (u16, u16), b: (u16, u16)) -> String {
    let (start, end) = if a <= b { (a, b) } else { (b, a) };
    let Some(s) = m.current() else { return String::new() };
    let Ok(parser) = s.parser.lock() else { return String::new() };
    // The end column of `contents_between` is not part of the text. Add one cell.
    parser.screen().contents_between(start.0, start.1, end.0, end.1 + 1)
}

/// Puts the text in the clipboard of the host terminal with the OSC 52 escape sequence.
fn copy_to_clipboard(text: &str) {
    use std::io::Write;
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()));
    let _ = out.flush();
}

/// Encodes bytes in standard base64 with padding.
fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (*chunk.get(1).unwrap_or(&0) as u32) << 8
            | *chunk.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Runs the UI until the user quits.
pub fn run(terminal: &mut DefaultTerminal, shared: Shared, start: Vec<String>) -> Result<()> {
    let prefix = shared.lock().unwrap().config.prefix_char();
    let mut app = App::new(prefix);
    {
        let size = terminal.size()?;
        let pane = ui::pane_area(Rect::new(0, 0, size.width, size.height), app.sidebar_wide);
        let mut m = shared.lock().unwrap();
        m.resize_all(pane.height, pane.width);
        for name in &start {
            if let Err(e) = m.create(name, None) {
                m.notify(format!("Cannot start `{name}`: {e:#}"));
            }
        }
        if m.sessions.is_empty() {
            app.open_new_session(&m);
        }
    }

    while !app.quit {
        {
            let mut m = shared.lock().unwrap();
            m.tick();
            terminal.draw(|f| ui::draw(f, &mut app, &mut m))?;
        }
        if event::poll(Duration::from_millis(30))? {
            loop {
                let ev = event::read()?;
                app.handle(ev, &shared);
                if app.quit || !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
    }
}
