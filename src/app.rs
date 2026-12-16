//! The UI state and the event loop.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::DefaultTerminal;
use ratatui::layout::{Position, Rect};

use crate::input;
use crate::manager::{Manager, Shared};
use crate::plan::PlanState;
use crate::session::Status;
use crate::textinput::TextInput;
use crate::ui;
use crate::ui::Dir4;

pub enum Mode {
    Normal,
    /// The prefix key was pressed. The next key is a command.
    Prefix,
    /// Popup lists: new session, worker provider, planner provider, plan review.
    Palette(Palette),
    /// A question in the status bar.
    Confirm(Confirm),
    Help,
    /// The user edits the name of a session in the status bar.
    Rename { target_id: String, input: TextInput },
    /// The user types a prompt or a task in the input bar of the pane.
    Prompt(Prompt),
    /// The user picks a target. A highlight moves over the tiles and the pick list.
    Pick(Pick),
}

pub enum Confirm {
    Close(usize),
    Quit,
}

#[derive(Clone)]
pub enum PaletteKind {
    NewSession,
    WorkerProvider,
    PlanProvider,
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
}

#[derive(Clone)]
pub enum PromptKind {
    Send { target_id: String },
    WorkerTask { provider: String },
    PlanTask { provider: String },
}

pub struct Prompt {
    pub kind: PromptKind,
    /// The name of the target or the provider, for the title of the bar.
    pub label: String,
    pub input: TextInput,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PickKind {
    Send,
    Handoff,
}

pub struct Pick {
    pub kind: PickKind,
    pub source_id: String,
    /// Keys in session order: `session:<id>` or a provider name.
    pub items: Vec<String>,
    pub selected: usize,
}

pub struct App {
    pub mode: Mode,
    pub quit: bool,
    /// Set when the user quits while orchestrator runs are active. The app
    /// quits when the schedulers have ended, or after `ORCH_QUIT_WAIT`.
    pub quitting: Option<Instant>,
    pub prefix: char,
    /// Screen areas of the pick targets (tiles and rows of the pick list):
    /// (area, index in `Pick.items`).
    pub pick_hits: Vec<(Rect, usize)>,
    /// Screen area of the selected session: the inner area of its tile.
    pub pane: Rect,
    /// The selected text in the main pane: (start, end) as (row, col) cells
    /// relative to the pane. It is set only if the agent did not ask for mouse events.
    pub selection: Option<Selection>,
    /// True while the user holds the left mouse button to select text.
    selecting: bool,
    /// The time and pane cell of the last left click, to find a double click.
    last_click: Option<(Instant, (u16, u16))>,
    /// True: only the focused session shows, at full size.
    pub zoom: bool,
    /// The full area above the status bar. Overlays use it.
    pub main: Rect,
    /// The split tree of the session tiles.
    pub layout: ui::Tiles,
    /// The id of the session that had the focus in the last frame. A hidden
    /// session that the user selects takes the tile of this session.
    pub last_focus: Option<String>,
    /// The number of sessions that have no tile, because no tile is safe to split.
    pub hidden: usize,
    /// Screen areas of the tiles: (inner area, session index).
    pub tiles: Vec<(Rect, usize)>,
    /// Ids of sessions that stopped work while they were not focused.
    pub attention: HashSet<String>,
    /// The last status of each session, to find a change from busy to idle.
    last_status: HashMap<String, Status>,
    /// Ids of sessions that were idle at least one time. The first change to
    /// idle is the end of the start of the agent, and this is not real work.
    started: HashSet<String>,
    /// The time of the last change of a session size. A resize makes the
    /// agent draw again, and this is not real work.
    pub resized_at: Option<Instant>,
    /// The text of the open paste. See `handle_batch`.
    paste: String,
    /// The time of the last key of the open paste. `None` if no paste is open.
    paste_at: Option<Instant>,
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
            quitting: None,
            prefix,
            pick_hits: Vec::new(),
            pane: Rect::default(),
            selection: None,
            selecting: false,
            last_click: None,
            zoom: false,
            main: Rect::default(),
            layout: ui::Tiles::default(),
            last_focus: None,
            hidden: 0,
            tiles: Vec::new(),
            attention: HashSet::new(),
            last_status: HashMap::new(),
            resized_at: None,
            started: HashSet::new(),
            paste: String::new(),
            paste_at: None,
        }
    }

    fn is_prefix(&self, k: &KeyEvent) -> bool {
        k.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(k.code, KeyCode::Char(c) if c.eq_ignore_ascii_case(&self.prefix))
    }

    fn open_new_session(&mut self, m: &Manager) {
        let mut items: Vec<(String, String)> = m
            .config
            .providers
            .iter()
            .map(|p| (p.name.clone(), format!("{}  {}  ({})", p.icon_text(), p.display_name(), p.command)))
            .collect();
        // An orchestrator session plans the work and local models write the code.
        // The key starts with "orch:".
        items.extend(m.config.providers.iter().filter(|p| p.orchestrator).map(|p| {
            (format!("orch:{}", p.name), format!("◆  Orchestrator session · {}", p.display_name()))
        }));
        self.mode = Mode::Palette(Palette {
            kind: PaletteKind::NewSession,
            title: " New session: select a provider ".into(),
            items,
            selected: 0,
        });
    }

    fn open_rename(&mut self, m: &Manager) {
        let Some(s) = m.current() else { return };
        self.mode = Mode::Rename {
            target_id: s.id.clone(),
            input: TextInput::new(s.custom_name.as_deref().unwrap_or(""), true),
        };
    }

    fn open_handoff(&mut self, m: &mut Manager) {
        let Some(cur) = m.current() else {
            self.mode = Mode::Normal;
            return;
        };
        let cur_name = cur.provider.name.clone();
        let source_id = cur.id.clone();
        // Open sessions come first, in session order. Their key starts with "session:".
        let mut items: Vec<String> = m
            .tree()
            .into_iter()
            .map(|(i, _)| &m.sessions[i])
            .filter(|s| s.id != source_id)
            .map(|s| format!("session:{}", s.id))
            .collect();
        items.extend(m.config.providers.iter().filter(|p| p.name != cur_name).map(|p| p.name.clone()));
        if items.is_empty() {
            m.notify("Handoff: there is no target.");
            return;
        }
        self.mode = Mode::Pick(Pick { kind: PickKind::Handoff, source_id, items, selected: 0 });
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

    /// Finds sessions that stopped work while they were not focused, and marks
    /// them for attention. The focused session never has the mark.
    fn track_status(&mut self, m: &Manager) {
        // A resize makes the agents draw again. Ignore this output.
        let settle = self.resized_at.is_some_and(|t| t.elapsed() < Duration::from_secs(2));
        let mut seen = HashMap::new();
        for (i, s) in m.sessions.iter().enumerate() {
            let now = s.status();
            let before = self.last_status.get(&s.id).copied();
            let became_idle = before == Some(Status::Busy) && now == Status::Idle;
            if !settle && became_idle && i != m.selected && self.started.contains(&s.id) {
                self.attention.insert(s.id.clone());
            }
            if now == Status::Idle {
                self.started.insert(s.id.clone());
            }
            seen.insert(s.id.clone(), now);
        }
        if let Some(s) = m.current() {
            self.attention.remove(&s.id);
        }
        // Remove closed sessions.
        self.attention.retain(|id| seen.contains_key(id));
        self.started.retain(|id| seen.contains_key(id));
        self.last_status = seen;
    }

    /// Handles all events that are ready at one time.
    ///
    /// The Windows console does not send paste events. A paste arrives as many
    /// key events, and each new line looks like an Enter key. This function
    /// joins a long run of plain key events into one paste. The agent then
    /// gets the full text at once and does not submit a part of it.
    ///
    /// The console writes a big paste in many chunks, and the gap between
    /// two chunks can be long. Thus a paste stays open after its batch: the
    /// plain keys of the next batches join it, also a short run. The paste
    /// goes to the target when no key comes for `PASTE_IDLE`
    /// (`flush_idle_paste`), or when a different event comes.
    pub fn handle_batch(&mut self, events: Vec<Event>, shared: &Shared) {
        let mut i = 0;
        while i < events.len() && !self.quit {
            let ev = &events[i];
            if self.paste_at.is_some() {
                if is_release(ev) {
                    i += 1;
                    continue;
                }
                if let Some(c) = plain_char(ev) {
                    self.paste.push(c);
                    self.paste_at = Some(Instant::now());
                    i += 1;
                    continue;
                }
                // A different event ends the paste. Send the paste first.
                self.flush_paste(shared);
            }
            let end = run_end(&events, i);
            if matches!(self.mode, Mode::Normal | Mode::Rename { .. } | Mode::Prompt(_)) && end - i >= PASTE_RUN_MIN {
                self.paste.extend(events[i..end].iter().filter_map(plain_char));
                self.paste_at = Some(Instant::now());
                i = end;
            } else {
                self.handle(events[i].clone(), shared);
                i += 1;
            }
        }
    }

    /// Sends the open paste if no key came for `PASTE_IDLE`.
    pub fn flush_idle_paste(&mut self, shared: &Shared) {
        if self.paste_at.is_some_and(|t| t.elapsed() >= PASTE_IDLE) {
            self.flush_paste(shared);
        }
    }

    /// Sends the open paste to its target as one paste.
    fn flush_paste(&mut self, shared: &Shared) {
        self.paste_at = None;
        let text = std::mem::take(&mut self.paste);
        if text.is_empty() {
            return;
        }
        let mut m = shared.lock().unwrap();
        self.selection = None;
        self.selecting = false;
        self.on_paste(&text, &mut m);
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
        if matches!(self.mode, Mode::Pick(_)) {
            // In a pick, only a click on a target counts. This keeps the selected session.
            if matches!(me.kind, MouseEventKind::Down(MouseButton::Left))
                // The pick list is above the tiles, so its rows come last and win.
                && let Some(&(_, idx)) = self.pick_hits.iter().rev().find(|(r, _)| r.contains(pos))
                && let Mode::Pick(mut p) = std::mem::replace(&mut self.mode, Mode::Normal)
            {
                p.selected = idx;
                self.choose_pick(p, m);
            }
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
                if let Some(&(_, i)) = self.tiles.iter().find(|(r, _)| r.contains(pos))
                    && i != m.selected
                {
                    // A click on a tile that is not focused only moves the focus.
                    m.select(i);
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
        if !matches!(self.mode, Mode::Normal) {
            return;
        }
        let pos = Position::new(me.column, me.row);
        // In the grid, the wheel acts on the tile under the pointer.
        let (area, index) = if let Some(&(a, i)) = self.tiles.iter().find(|(r, _)| r.contains(pos)) {
            (a, i)
        } else if self.pane.contains(pos) {
            (self.pane, m.selected)
        } else {
            return;
        };
        let up = me.kind == MouseEventKind::ScrollUp;
        let Some(s) = m.sessions.get(index) else { return };
        let Ok(mut parser) = s.parser.lock() else { return };
        let (mode, enc, alt, app_cursor) = {
            let sc = parser.screen();
            (sc.mouse_protocol_mode(), sc.mouse_protocol_encoding(), sc.alternate_screen(), sc.application_cursor())
        };
        if mode != vt100::MouseProtocolMode::None {
            drop(parser);
            let col = me.column.saturating_sub(area.x) + 1;
            let row = me.row.saturating_sub(area.y) + 1;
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
            Mode::Rename { input, .. } => input.insert_str(text),
            Mode::Prompt(p) => p.input.insert_str(text),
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
                // Alt+Arrows and Alt+PageUp/PageDown select the previous or next session without the prefix key.
                // Windows Terminal uses Ctrl+Shift+Up/Down to scroll, so Alt+PageUp/PageDown is the primary key.
                // Ctrl+Shift+Up/Down also works in terminals that send it to the program.
                let switch_next = match k.code {
                    KeyCode::PageUp | KeyCode::PageDown if k.modifiers == KeyModifiers::ALT => Some(k.code == KeyCode::PageDown),
                    KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down if k.modifiers == KeyModifiers::ALT => {
                        Some(matches!(k.code, KeyCode::Right | KeyCode::Down))
                    }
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
                } else if m.current().is_some_and(|s| s.read_only) {
                    let msg = "This tile is read-only: it shows the live work of an orchestrator task.";
                    if m.notice() != Some(msg) {
                        m.notify(msg);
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
                        Confirm::Quit if m.active_orch_runs() > 0 => {
                            m.stop_orch_runs(None);
                            self.quitting = Some(Instant::now());
                            m.notify("Stopping the orchestrator runs before quit...");
                        }
                        Confirm::Quit => self.quit = true,
                    }
                }
            }
            Mode::Palette(p) => self.on_palette_key(k, p, m),
            Mode::Rename { target_id, mut input } => match k.code {
                KeyCode::Esc => {}
                KeyCode::Enter if !k.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) => {
                    self.submit_rename(&target_id, &input, m)
                }
                _ => {
                    input.handle_key(&k);
                    self.mode = Mode::Rename { target_id, input };
                }
            },
            Mode::Prompt(mut p) => match k.code {
                KeyCode::Esc => {}
                KeyCode::Enter if !k.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) => {
                    self.submit_prompt(p, m)
                }
                _ => {
                    p.input.handle_key(&k);
                    self.mode = Mode::Prompt(p);
                }
            },
            Mode::Pick(p) => self.on_pick_key(k, p, m),
        }
    }

    fn on_pick_key(&mut self, k: KeyEvent, mut p: Pick, m: &mut Manager) {
        let n = p.items.len();
        let dir = match k.code {
            KeyCode::Left => Some(Dir4::Left),
            KeyCode::Right => Some(Dir4::Right),
            KeyCode::Up => Some(Dir4::Up),
            KeyCode::Down => Some(Dir4::Down),
            _ => None,
        };
        // The arrow keys move in space, with or without Alt.
        if let Some(d) = dir {
            if let Some(i) = ui::neighbor(&self.pick_hits, p.selected, d) {
                p.selected = i;
            }
            self.mode = Mode::Pick(p);
            return;
        }
        match k.code {
            KeyCode::Esc => return,
            KeyCode::BackTab | KeyCode::Char('k') if n > 0 => p.selected = (p.selected + n - 1) % n,
            KeyCode::Tab | KeyCode::Char('j') if n > 0 => p.selected = (p.selected + 1) % n,
            KeyCode::Char(c @ '1'..='9') => {
                // The number is the number of the session in its tile title.
                if let Some(s) = m.sessions.get(c as usize - '1' as usize)
                    && let Some(pos) = p.items.iter().position(|k| k.strip_prefix("session:") == Some(s.id.as_str()))
                {
                    p.selected = pos;
                    self.choose_pick(p, m);
                    return;
                }
            }
            KeyCode::Enter => {
                self.choose_pick(p, m);
                return;
            }
            _ => {}
        }
        self.mode = Mode::Pick(p);
    }

    /// Acts on the picked target of a `Pick`.
    fn choose_pick(&mut self, p: Pick, m: &mut Manager) {
        let Some(key) = p.items.get(p.selected).cloned() else { return };
        match p.kind {
            PickKind::Send => {
                let Some(id) = key.strip_prefix("session:") else { return };
                let Some(i) = m.index_of(id) else {
                    m.notify("The target session does not exist now.");
                    return;
                };
                let label = format!("{} {}  {}", i + 1, m.sessions[i].provider.icon_text(), m.sessions[i].name());
                self.mode = Mode::Prompt(Prompt {
                    kind: PromptKind::Send { target_id: id.to_string() },
                    label,
                    input: TextInput::new("", false),
                });
            }
            PickKind::Handoff => {
                let Some(sel) = m.index_of(&p.source_id) else {
                    m.notify("The session does not exist now.");
                    return;
                };
                let res = match key.strip_prefix("session:") {
                    Some(id) => m.start_handoff_to_session(sel, id),
                    None => m.start_handoff(sel, &key),
                };
                if let Err(e) = res {
                    m.notify(format!("Handoff: {e:#}"));
                }
            }
        }
    }

    fn submit_rename(&mut self, target_id: &str, input: &TextInput, m: &mut Manager) {
        let name = input.text.trim().to_string();
        match m.index_of(target_id) {
            Some(i) => {
                m.sessions[i].custom_name = if name.is_empty() { None } else { Some(name) };
                m.notify(format!("Session {} renamed.", i + 1));
            }
            None => m.notify("The session does not exist now."),
        }
    }

    fn submit_prompt(&mut self, p: Prompt, m: &mut Manager) {
        match p.kind {
            PromptKind::Send { target_id } => {
                let text = p.input.text.trim().to_string();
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
            PromptKind::WorkerTask { provider } => {
                let sel = m.selected;
                if let Err(e) = m.start_worker(sel, &provider, p.input.text, true) {
                    m.notify(format!("Worker: {e:#}"));
                }
            }
            PromptKind::PlanTask { provider } => {
                if let Err(e) = m.start_planner(&provider, p.input.text, true) {
                    m.notify(format!("Plan: {e:#}"));
                }
            }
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
            'z' => {
                self.zoom = !self.zoom;
                m.notify(if self.zoom { "Zoom on." } else { "Zoom off." });
            }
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
            KeyCode::Enter => {
                self.choose(p, m);
                return;
            }
            _ => {}
        }
        self.mode = Mode::Palette(p);
    }

    fn choose(&mut self, p: Palette, m: &mut Manager) {
        let key = p.items.get(p.selected).map(|(k, _)| k.clone());
        match p.kind {
            PaletteKind::NewSession => match key {
                Some(k) if k.starts_with("orch:") => {
                    let name = &k["orch:".len()..];
                    if let Err(e) = m.start_orchestrator(name, None, true) {
                        m.notify(format!("Cannot start the orchestrator session: {e:#}"));
                    }
                }
                Some(name) => {
                    if let Err(e) = m.create(&name, None) {
                        m.notify(format!("Cannot start `{name}`: {e:#}"));
                    }
                }
                None => {}
            },
            PaletteKind::WorkerProvider => {
                if let Some(provider) = key {
                    let label = p.items[p.selected].1.clone();
                    self.mode = Mode::Prompt(Prompt {
                        kind: PromptKind::WorkerTask { provider },
                        label,
                        input: TextInput::new("", false),
                    });
                }
            }
            PaletteKind::PlanProvider => {
                if let Some(provider) = key {
                    let label = p.items[p.selected].1.clone();
                    self.mode = Mode::Prompt(Prompt {
                        kind: PromptKind::PlanTask { provider },
                        label,
                        input: TextInput::new("", false),
                    });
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

/// The longest wait at quit for the orchestrator schedulers to stop.
const ORCH_QUIT_WAIT: Duration = Duration::from_secs(30);

/// Runs the UI until the user quits.
pub fn run(terminal: &mut DefaultTerminal, shared: Shared, start: Vec<String>) -> Result<()> {
    let prefix = shared.lock().unwrap().config.prefix_char();
    let mut app = App::new(prefix);
    {
        let size = terminal.size()?;
        let pane = ui::split(Rect::new(0, 0, size.width, size.height)).0;
        let mut m = shared.lock().unwrap();
        // A tile border uses 2 rows and 2 columns.
        m.set_default_size(pane.height.saturating_sub(2), pane.width.saturating_sub(2));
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
            if let Some(t) = app.quitting
                && (m.active_orch_runs() == 0 || t.elapsed() >= ORCH_QUIT_WAIT)
            {
                if m.active_orch_runs() > 0 {
                    tracing::warn!("quit: {} scheduler(s) did not stop in time. They stop alone.", m.active_orch_runs());
                }
                app.quit = true;
            }
            app.check_review(&mut m);
            app.track_status(&m);
            terminal.draw(|f| ui::draw(f, &mut app, &mut m))?;
        }
        if event::poll(Duration::from_millis(30))? {
            let mut batch = Vec::new();
            let start = Instant::now();
            loop {
                batch.push(event::read()?);
                if event::poll(Duration::ZERO)? {
                    continue;
                }
                // A paste can arrive in chunks. Wait a short time for the next chunk.
                if paste_tail(&batch) >= PASTE_RUN_MIN
                    && start.elapsed() < PASTE_MAX_WAIT
                    && event::poll(PASTE_GAP)?
                {
                    continue;
                }
                break;
            }
            app.handle_batch(batch, &shared);
        }
        app.flush_idle_paste(&shared);
    }
    Ok(())
}

/// Returns true if the event is a key release.
fn is_release(ev: &Event) -> bool {
    matches!(ev, Event::Key(k) if k.kind == KeyEventKind::Release)
}

/// Returns the end of the run of plain key events that starts at `start`.
/// The run includes key release events.
fn run_end(events: &[Event], start: usize) -> usize {
    let mut end = start;
    while end < events.len() && (is_release(&events[end]) || plain_char(&events[end]).is_some()) {
        end += 1;
    }
    end
}

/// Returns the character that a plain key event types, or `None`.
///
/// Ctrl and Alt together are AltGr on Windows. Many keyboard layouts type
/// characters such as `@`, `{` or `\` with AltGr, so these keys are plain.
fn plain_char(ev: &Event) -> Option<char> {
    let Event::Key(k) = ev else { return None };
    if k.kind == KeyEventKind::Release {
        return None;
    }
    let ctrl_alt = KeyModifiers::CONTROL | KeyModifiers::ALT;
    let alt_gr = k.modifiers.contains(ctrl_alt);
    if k.modifiers.intersects(ctrl_alt) && !alt_gr {
        return None;
    }
    match k.code {
        KeyCode::Char(c) if !c.is_control() => Some(c),
        KeyCode::Enter if !alt_gr => Some('\n'),
        KeyCode::Tab if !alt_gr => Some('\t'),
        _ => None,
    }
}

/// A run of this many plain key events in one batch counts as a paste.
const PASTE_RUN_MIN: usize = 8;

/// An open paste goes to its target when no key comes for this time.
const PASTE_IDLE: Duration = Duration::from_millis(150);

/// Wait between the chunks of a paste that arrives in chunks.
const PASTE_GAP: Duration = Duration::from_millis(50);

/// Maximum total wait for the chunks of one paste.
const PASTE_MAX_WAIT: Duration = Duration::from_secs(2);

/// Counts the plain char events at the end of the batch.
///
/// The scan goes from the end to the start. It skips key release events
/// and does not count them. It stops at the first other event.
fn paste_tail(events: &[Event]) -> usize {
    let mut count = 0;
    for ev in events.iter().rev() {
        if matches!(ev, Event::Key(k) if k.kind == KeyEventKind::Release) {
            continue;
        }
        if plain_char(ev).is_some() {
            count += 1;
        } else {
            break;
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEventState;

    fn key_char(c: char) -> Event {
        Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
    }

    fn key_release(c: char) -> Event {
        Event::Key(KeyEvent {
            code: KeyCode::Char(c),
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Release,
            state: KeyEventState::NONE,
        })
    }

    fn shared() -> Shared {
        let cfg = crate::config::Config::parse("").unwrap();
        std::sync::Arc::new(std::sync::Mutex::new(Manager::new("asmtest".into(), cfg, "http://127.0.0.1:1".into())))
    }

    fn chars(text: &str) -> Vec<Event> {
        text.chars()
            .map(|c| if c == '\n' { Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)) } else { key_char(c) })
            .collect()
    }

    #[test]
    fn paste_joins_chunks_of_many_batches() {
        let shared = shared();
        let mut app = App::new('a');
        app.handle_batch(chars("first chunk\nof the paste\n"), &shared);
        // A short chunk with an Enter key joins the open paste. It is not a key.
        app.handle_batch(chars("x\n"), &shared);
        app.handle_batch(chars("last chunk"), &shared);
        assert_eq!(app.paste, "first chunk\nof the paste\nx\nlast chunk");
        assert!(app.paste_at.is_some());
    }

    #[test]
    fn paste_ends_at_a_different_event() {
        let shared = shared();
        let mut app = App::new('a');
        let mut events = chars("pasted text here");
        events.push(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
        app.handle_batch(events, &shared);
        assert!(app.paste.is_empty());
        assert!(app.paste_at.is_none());
    }

    #[test]
    fn idle_paste_is_sent() {
        let shared = shared();
        let mut app = App::new('a');
        app.handle_batch(chars("pasted text here"), &shared);
        app.flush_idle_paste(&shared);
        assert!(app.paste_at.is_some(), "the paste must wait for PASTE_IDLE");
        app.paste_at = Some(Instant::now() - PASTE_IDLE);
        app.flush_idle_paste(&shared);
        assert!(app.paste.is_empty());
        assert!(app.paste_at.is_none());
    }

    #[test]
    fn short_typing_is_not_a_paste() {
        let shared = shared();
        let mut app = App::new('a');
        app.handle_batch(chars("hi\n"), &shared);
        assert!(app.paste_at.is_none());
    }

    #[test]
    fn alt_gr_chars_are_plain() {
        let ctrl_alt = KeyModifiers::CONTROL | KeyModifiers::ALT;
        assert_eq!(plain_char(&Event::Key(KeyEvent::new(KeyCode::Char('@'), ctrl_alt))), Some('@'));
        assert_eq!(plain_char(&Event::Key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL))), None);
        assert_eq!(plain_char(&Event::Key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::ALT))), None);
    }

    #[test]
    fn paste_tail_empty_batch() {
        assert_eq!(paste_tail(&[]), 0);
    }

    #[test]
    fn paste_tail_short_run() {
        let events = (0..5).map(|_| key_char('a')).collect::<Vec<_>>();
        assert_eq!(paste_tail(&events), 5);
    }

    #[test]
    fn paste_tail_run_ends_with_enter() {
        let mut events = (0..10).map(|_| key_char('a')).collect::<Vec<_>>();
        events.push(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
        assert_eq!(paste_tail(&events), 11);
    }

    #[test]
    fn paste_tail_skips_release_events() {
        let events = vec![key_char('a'), key_release('a'), key_char('b')];
        assert_eq!(paste_tail(&events), 2);
    }

    #[test]
    fn paste_tail_stops_at_non_char_key() {
        let mut events = (0..10).map(|_| key_char('a')).collect::<Vec<_>>();
        events.push(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
        assert_eq!(paste_tail(&events), 0);
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
    }
}
