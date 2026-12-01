//! The UI state and the event loop.

use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::DefaultTerminal;
use ratatui::layout::{Position, Rect};

use crate::input;
use crate::manager::{Manager, Shared};
use crate::plan::PlanState;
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
    WorkerProvider,
    WorkerTask { provider: String },
    PlanProvider,
    PlanTask { provider: String },
    /// The user examines the plan of the planner `source_id` and selects
    /// where it goes.
    PlanReview { source_id: String },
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
        matches!(
            self.kind,
            PaletteKind::SendText { .. }
                | PaletteKind::Rename { .. }
                | PaletteKind::WorkerTask { .. }
                | PaletteKind::PlanTask { .. }
        )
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
    /// The width of the wide sidebar in columns. The user can change it.
    pub sidebar_cols: u16,
    /// Screen area of the sidebar. Its right border is the drag handle.
    pub side: Rect,
    /// True while the user drags the sidebar border to change the width.
    resizing: bool,
    /// True if the pointer is on the sidebar border or the user drags it.
    pub border_hover: bool,
    /// Screen area of the main pane, for mouse wheel events.
    pub pane: Rect,
    /// The selected text in the main pane: (start, end) as (row, col) cells
    /// relative to the pane. It is set only if the agent did not ask for mouse events.
    pub selection: Option<Selection>,
    /// True while the user holds the left mouse button to select text.
    selecting: bool,
    /// The time and pane cell of the last left click, to find a double click.
    last_click: Option<(Instant, (u16, u16))>,
}

/// Maximum time between two clicks that make a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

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
            sidebar_cols: ui::SIDEBAR_WIDE,
            side: Rect::default(),
            resizing: false,
            border_hover: false,
            pane: Rect::default(),
            selection: None,
            selecting: false,
            last_click: None,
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
            .map(|(i, s)| (s.id.clone(), format!("{}  {}  {} · {}  [{}]", i + 1, s.provider.icon_text(), s.name(), s.heading_or_label(), s.status().as_str())))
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
                    format!("{}  {}  {} (open)", i + 1, s.provider.icon_text(), s.name()),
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

    /// Opens the provider list for a new worker of the current session. The
    /// provider of the current session comes first.
    fn open_worker(&mut self, m: &mut Manager) {
        let Some(cur) = m.current() else {
            m.notify("Worker: there is no session. Press the prefix key, then `n`.");
            return;
        };
        let cur_name = cur.provider.name.clone();
        let mut providers: Vec<_> = m.config.providers.iter().collect();
        providers.sort_by_key(|p| p.name != cur_name);
        let items = providers
            .into_iter()
            .map(|p| (p.name.clone(), format!("{}  {}", p.icon_text(), p.display_name())))
            .collect();
        self.mode = Mode::Palette(Palette {
            kind: PaletteKind::WorkerProvider,
            title: format!(" Worker for session {}: select a provider ", m.selected + 1),
            items,
            selected: 0,
            text: String::new(),
        });
    }

    /// Opens the provider list for a new planner session. The provider of the
    /// current session comes first.
    fn open_planner(&mut self, m: &Manager) {
        let cur_name = m.current().map(|s| s.provider.name.clone()).unwrap_or_default();
        let mut providers: Vec<_> = m.config.providers.iter().collect();
        providers.sort_by_key(|p| p.name != cur_name);
        let items = providers
            .into_iter()
            .map(|p| {
                let native = if p.plan_args.is_empty() { "" } else { "  (native plan mode)" };
                (p.name.clone(), format!("{}  {}{native}", p.icon_text(), p.display_name()))
            })
            .collect();
        self.mode = Mode::Palette(Palette {
            kind: PaletteKind::PlanProvider,
            title: " Plan: select the provider of the planner ".into(),
            items,
            selected: 0,
            text: String::new(),
        });
    }

    /// Opens the review of the plan of the planner `source_id`: where the
    /// plan goes. If a plan hook waits, the first item lets the CLI continue.
    fn open_plan_review(&mut self, m: &mut Manager, source_id: &str) {
        let Some(p) = m.plan_of(source_id) else {
            m.notify("Plan: this session has no plan. Press the prefix key, then `m` or `P`.");
            return;
        };
        if p.state == PlanState::Planning {
            m.notify("Plan: the plan is not ready.");
            return;
        }
        let (hook, label, file) = (p.waiter.is_some(), p.source_label.clone(), p.file.display().to_string());
        let mut items: Vec<(String, String)> = Vec::new();
        if hook {
            items.push(("continue".into(), format!("Continue in {label} (its own approval menu)")));
        }
        items.extend(m.sessions.iter().enumerate().filter(|(_, s)| s.id != source_id).map(|(i, s)| {
            (format!("session:{}", s.id), format!("{}  {}  {} (open)", i + 1, s.provider.icon_text(), s.name()))
        }));
        items.extend(
            m.config
                .providers
                .iter()
                .map(|p| (p.name.clone(), format!("{}  {} (new session)", p.icon_text(), p.display_name()))),
        );
        items.push(("edit".into(), "Open the plan file in the default editor".into()));
        items.push(("discard".into(), "Discard the plan".into()));
        let num = m.index_of(source_id).map_or(0, |i| i + 1);
        self.mode = Mode::Palette(Palette {
            kind: PaletteKind::PlanReview { source_id: source_id.to_string() },
            title: format!(" Plan of session {num} ({file}): send it to "),
            items,
            selected: 0,
            text: String::new(),
        });
    }

    /// Opens the plan review when a plan hook waits for the user. If the user
    /// works in a different popup, the request waits.
    fn check_review(&mut self, m: &mut Manager) {
        if !matches!(self.mode, Mode::Normal) {
            return;
        }
        let Some(id) = m.review_request.take() else { return };
        // `tick_plans` must save the plan first.
        if m.plan_of(&id).is_some_and(|p| p.state == PlanState::Planning) {
            m.review_request = Some(id);
            return;
        }
        if let Some(i) = m.index_of(&id) {
            m.select(i);
            self.selection = None;
            self.open_plan_review(m, &id);
        }
    }

    /// Handles all events that are ready at one time.
    ///
    /// The Windows console does not send paste events. A paste arrives as many
    /// key events, and each new line looks like an Enter key. This function
    /// joins a long run of plain key events into one paste. The agent then
    /// gets the full text at once and does not submit a part of it.
    pub fn handle_batch(&mut self, events: Vec<Event>, shared: &Shared) {
        let mut i = 0;
        while i < events.len() && !self.quit {
            let mut end = i;
            while end < events.len() && plain_char(&events[end]).is_some() {
                end += 1;
            }
            if matches!(self.mode, Mode::Normal) && end - i >= PASTE_RUN_MIN {
                let text: String = events[i..end].iter().filter_map(plain_char).collect();
                let mut m = shared.lock().unwrap();
                self.selection = None;
                self.selecting = false;
                self.on_paste(&text, &mut m);
                i = end;
            } else {
                self.handle(events[i].clone(), shared);
                i += 1;
            }
        }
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
        if self.on_resize_mouse(me, pos) {
            return;
        }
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
                    let now = Instant::now();
                    let double = self
                        .last_click
                        .is_some_and(|(t, c)| c == cell && now.duration_since(t) <= DOUBLE_CLICK);
                    if double {
                        self.last_click = None;
                        if let Some((a, b)) = word_bounds(m, cell) {
                            let text = selected_text(m, a, b);
                            self.selection = Some((a, b));
                            copy_to_clipboard(&text);
                            m.notify("Copied the selected text.");
                            return;
                        }
                    } else {
                        self.last_click = Some((now, cell));
                    }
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

    /// Handles the drag of the sidebar border. Returns true if the event is
    /// part of a resize, so that the caller does not handle it again.
    fn on_resize_mouse(&mut self, me: &crossterm::event::MouseEvent, pos: Position) -> bool {
        let border = self.side.right().saturating_sub(1);
        let on_border = self.side.width > 0 && pos.x == border && pos.y >= self.side.y && pos.y < self.side.bottom();
        // Highlight the border while the pointer is on it or the user drags it.
        self.border_hover = self.resizing || (on_border && matches!(self.mode, Mode::Normal));
        match me.kind {
            MouseEventKind::Down(MouseButton::Left)
                if matches!(self.mode, Mode::Normal)
                    && self.side.width > 0
                    && pos.x == border
                    && pos.y >= self.side.y
                    && pos.y < self.side.bottom() =>
            {
                self.selection = None;
                self.selecting = false;
                self.resizing = true;
                true
            }
            MouseEventKind::Drag(MouseButton::Left) if self.resizing => {
                let total = self.side.width + self.pane.width;
                self.sidebar_wide = true;
                self.sidebar_cols = (pos.x + 1).clamp(ui::SIDEBAR_COMPACT, ui::sidebar_max(total));
                true
            }
            MouseEventKind::Up(MouseButton::Left) if self.resizing => {
                self.resizing = false;
                true
            }
            _ => false,
        }
    }

    /// Changes the width of the wide sidebar by `delta` columns.
    fn resize_sidebar(&mut self, delta: i16, total: u16) {
        let cols = self.sidebar_cols.saturating_add_signed(delta);
        self.sidebar_cols = cols.clamp(ui::SIDEBAR_COMPACT, ui::sidebar_max(total));
        self.sidebar_wide = true;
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
                let n = m.sessions.len();
                let ctrl_shift = KeyModifiers::CONTROL | KeyModifiers::SHIFT;
                // Alt+PageUp/PageDown selects the previous or next session without the prefix key.
                // Windows Terminal uses Ctrl+Shift+Up/Down to scroll, so Alt+PageUp/PageDown is the primary key.
                // Ctrl+Shift+Up/Down also works in terminals that send it to the program.
                let switch_next = match k.code {
                    KeyCode::PageUp | KeyCode::PageDown if k.modifiers == KeyModifiers::ALT => Some(k.code == KeyCode::PageDown),
                    KeyCode::Up | KeyCode::Down if k.modifiers.contains(ctrl_shift) => Some(k.code == KeyCode::Down),
                    _ => None,
                };
                if self.is_prefix(&k) {
                    self.mode = Mode::Prefix;
                } else if let Some(next) = switch_next {
                    if n > 0 {
                        let step = if next { 1 } else { n - 1 };
                        m.select((m.selected + step) % n);
                    }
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
            'w' => self.open_worker(m),
            'P' => self.open_planner(m),
            'm' if n > 0 => {
                let sel = m.selected;
                if let Err(e) = m.request_plan(sel) {
                    m.notify(format!("Plan: {e:#}"));
                }
            }
            'o' if n > 0 => {
                let id = m.sessions[m.selected].id.clone();
                self.open_plan_review(m, &id);
            }
            'u' => {
                let sel = m.selected;
                if m.cancel_handoff(sel) {
                    m.notify("Handoff cancelled.");
                } else if m.discard_plan(sel) {
                    m.notify("Plan discarded.");
                }
            }
            'x' if n > 0 => self.mode = Mode::Confirm(Confirm::Close(m.selected)),
            'q' => self.mode = Mode::Confirm(Confirm::Quit),
            'b' => self.sidebar_wide = !self.sidebar_wide,
            '<' => self.resize_sidebar(-2, self.side.width + self.pane.width),
            '>' => self.resize_sidebar(2, self.side.width + self.pane.width),
            '?' => self.mode = Mode::Help,
            _ => {}
        }
    }

    fn on_palette_key(&mut self, k: KeyEvent, mut p: Palette, m: &mut Manager) {
        match k.code {
            KeyCode::Esc => {
                // Esc in the review lets a waiting CLI continue as usual.
                if let PaletteKind::PlanReview { source_id } = &p.kind {
                    m.continue_plan(source_id);
                }
                return;
            }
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
            PaletteKind::WorkerProvider => {
                if let Some(provider) = key {
                    let label = p.items[p.selected].1.clone();
                    self.mode = Mode::Palette(Palette {
                        kind: PaletteKind::WorkerTask { provider },
                        title: format!(" Task for the {label} worker (Enter = start, Alt+Enter = new line) "),
                        items: Vec::new(),
                        selected: 0,
                        text: String::new(),
                    });
                }
            }
            PaletteKind::WorkerTask { provider } => {
                let sel = m.selected;
                if let Err(e) = m.start_worker(sel, &provider, p.text, true) {
                    m.notify(format!("Worker: {e:#}"));
                }
            }
            PaletteKind::PlanProvider => {
                if let Some(provider) = key {
                    let label = p.items[p.selected].1.clone();
                    self.mode = Mode::Palette(Palette {
                        kind: PaletteKind::PlanTask { provider },
                        title: format!(" Task for the {label} planner (Enter = start, Alt+Enter = new line) "),
                        items: Vec::new(),
                        selected: 0,
                        text: String::new(),
                    });
                }
            }
            PaletteKind::PlanTask { provider } => {
                if let Err(e) = m.start_planner(&provider, p.text, true) {
                    m.notify(format!("Plan: {e:#}"));
                }
            }
            PaletteKind::PlanReview { source_id } => match key.as_deref() {
                None => {}
                Some("continue") => {
                    m.continue_plan(&source_id);
                    m.notify("The CLI continues with its own approval menu.");
                }
                Some("edit") => {
                    if let Some(f) = m.plan_of(&source_id).map(|p| p.file.clone()) {
                        open_file(&f);
                    }
                    // Keep the review open. The user sends the plan after the edit.
                    self.open_plan_review(m, &source_id);
                    if let Mode::Palette(r) = &mut self.mode {
                        r.selected = p.selected;
                    }
                }
                Some("discard") => {
                    if let Some(i) = m.index_of(&source_id)
                        && m.discard_plan(i)
                    {
                        m.notify("Plan discarded.");
                    }
                }
                Some(target) => {
                    if let Err(e) = m.send_plan(&source_id, target) {
                        m.notify(format!("Plan: {e:#}"));
                    }
                }
            },
        }
    }
}

/// Opens a file with the default program of the system. The program runs
/// detached, so it does not use the terminal of the TUI.
fn open_file(path: &std::path::Path) {
    use std::process::{Command, Stdio};
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", "start", ""]).arg(path);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(path);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(path);
        c
    };
    let res = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    if let Err(e) = res {
        tracing::warn!("cannot open {}: {e}", path.display());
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

/// Returns true if the text of a cell is part of a word.
/// Letters, digits and the characters of paths and names are word characters.
fn is_word_cell(text: &str) -> bool {
    text.chars().next().is_some_and(|c| c.is_alphanumeric() || "_-./\\:~@".contains(c))
}

/// Returns the first and last cell of the word under a pane cell.
/// Returns `None` if the cell is not part of a word.
fn word_bounds(m: &Manager, cell: (u16, u16)) -> Option<((u16, u16), (u16, u16))> {
    let s = m.current()?;
    let parser = s.parser.lock().ok()?;
    let screen = parser.screen();
    let (row, col) = cell;
    let word = |c: u16| screen.cell(row, c).is_some_and(|x| is_word_cell(x.contents()));
    if !word(col) {
        return None;
    }
    let cols = screen.size().1;
    let mut lo = col;
    while lo > 0 && word(lo - 1) {
        lo -= 1;
    }
    let mut hi = col;
    while hi + 1 < cols && word(hi + 1) {
        hi += 1;
    }
    Some(((row, lo), (row, hi)))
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
        let pane = ui::pane_area(Rect::new(0, 0, size.width, size.height), app.sidebar_wide, app.sidebar_cols);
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
            app.check_review(&mut m);
            terminal.draw(|f| ui::draw(f, &mut app, &mut m))?;
        }
        if event::poll(Duration::from_millis(30))? {
            let mut batch = Vec::new();
            loop {
                batch.push(event::read()?);
                if batch.len() >= 8192 || !event::poll(Duration::ZERO)? {
                    break;
                }
            }
            app.handle_batch(batch, &shared);
        }
    }
    Ok(())
}

/// Returns the character that a plain key event types, or `None`.
fn plain_char(ev: &Event) -> Option<char> {
    let Event::Key(k) = ev else { return None };
    if k.kind == KeyEventKind::Release || k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
        return None;
    }
    match k.code {
        KeyCode::Char(c) => Some(c),
        KeyCode::Enter => Some('\n'),
        KeyCode::Tab => Some('\t'),
        _ => None,
    }
}

/// A run of this many plain key events in one batch counts as a paste.
const PASTE_RUN_MIN: usize = 8;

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
