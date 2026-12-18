//! One agent CLI that runs in a pseudo-terminal (PTY).

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::provider::{self, Provider, Vars};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Starting,
    Busy,
    Idle,
    Exited,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Starting => "starting",
            Status::Busy => "busy",
            Status::Idle => "idle",
            Status::Exited => "exited",
        }
    }
}

type SharedWriter = Arc<Mutex<Box<dyn Write + Send>>>;

/// The terminal parser of a session. Its callbacks keep the window title.
pub type SessionParser = vt100::Parser<TitleCb>;

/// Keeps the last window title that the agent set (OSC 0 or OSC 2).
/// Agent CLIs put a short heading of the current task there.
#[derive(Default)]
pub struct TitleCb {
    pub title: String,
}

impl vt100::Callbacks for TitleCb {
    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        self.title = clean_title(&String::from_utf8_lossy(title));
    }
}

/// Removes the spinner and status glyphs (for example "✳" or "⠋") at the
/// start of a title, and the spaces at the two ends.
pub fn clean_title(raw: &str) -> String {
    raw.trim_start_matches(|c: char| !c.is_alphanumeric()).trim().to_string()
}

pub struct Session {
    pub id: String,
    pub provider: Provider,
    pub cwd: PathBuf,
    pub parser: Arc<Mutex<SessionParser>>,
    /// Prompts that wait until the session is idle.
    pub queue: VecDeque<String>,
    /// A name that the user set. It replaces the heading of the agent.
    pub custom_name: Option<String>,
    writer: SharedWriter,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    started: Instant,
    /// Milliseconds after `started` of the last output. 0 = no output yet.
    last_output_ms: Arc<AtomicU64>,
    eof: Arc<AtomicBool>,
    exited: bool,
    idle_ms: u64,
    mcp_file: Option<PathBuf>,
    hook_file: Option<PathBuf>,
    /// The id of the session that started this one by a handoff, or `None`.
    pub parent: Option<String>,
    /// An orchestrator session: it plans and starts runs of local workers.
    pub orchestrator: bool,
    /// A viewer session (for example the live log of an orchestrator task).
    /// It gets no keys, no pastes and no prompts.
    pub read_only: bool,
}

/// Settings that `Session::spawn` needs.
pub struct SpawnOpts<'a> {
    pub app: &'a str,
    pub id: String,
    pub provider: Provider,
    pub cwd: PathBuf,
    pub rows: u16,
    pub cols: u16,
    pub mcp_url: String,
    pub idle_ms: u64,
    /// Args after the provider args, for example the `plan_args` of a planner.
    pub extra_args: Vec<String>,
}

impl Session {
    pub fn spawn(o: SpawnOpts) -> Result<Self> {
        let pty = native_pty_system();
        let pair = pty
            .openpty(PtySize { rows: o.rows, cols: o.cols, pixel_width: 0, pixel_height: 0 })
            .context("cannot open a pseudo-terminal")?;

        let mcp_file = if o.provider.has_mcp() {
            Some(temp_file_path(o.app, "mcp", &o.id))
        } else {
            None
        };
        let mcp_file_str = mcp_file.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        let hook_file = o.provider.has_hooks().then(|| temp_file_path(o.app, "hooks", &o.id));
        let hook_file_str = hook_file.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        let exe = provider::exe_path();
        let vars = Vars {
            app: o.app,
            session_id: &o.id,
            mcp_url: &o.mcp_url,
            mcp_config_file: &mcp_file_str,
            hook_settings_file: &hook_file_str,
            exe: &exe,
        };

        let (program, pre_args) = resolve_program(&o.provider.command);
        let mut cmd = CommandBuilder::new(&program);
        // On Windows, portable-pty reads the env from the registry. Agents must
        // get the env of this process (for example a PATH from a shell profile).
        cmd.env_clear();
        for (k, v) in std::env::vars_os() {
            cmd.env(k, v);
        }
        cmd.args(&pre_args);
        cmd.cwd(&o.cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env(format!("{}_SESSION_ID", env_prefix(o.app)), &o.id);
        for a in &o.provider.args {
            cmd.arg(provider::expand(a, &vars));
        }
        for (k, v) in &o.provider.env {
            cmd.env(k, provider::expand(v, &vars));
        }
        // The `hook plan` command reads this URL. The route exists for each
        // session, also if the provider has no MCP config.
        let hook_url = o.mcp_url.strip_suffix("/mcp").map(|b| format!("{b}/plan-hook")).unwrap_or_default();
        cmd.env(hook_url_var(o.app), hook_url);
        if let Some(file) = &mcp_file {
            write_temp(file, &provider::expand(&o.provider.mcp_config, &vars))?;
            cmd.env(format!("{}_MCP_URL", env_prefix(o.app)), &o.mcp_url);
            for a in &o.provider.mcp_args {
                cmd.arg(provider::expand(a, &vars));
            }
            for (k, v) in &o.provider.mcp_env {
                cmd.env(k, provider::expand(v, &vars));
            }
        }
        if let Some(file) = &hook_file {
            write_temp(file, &provider::expand(&o.provider.hook_settings, &vars))?;
            for a in &o.provider.hook_args {
                cmd.arg(provider::expand(a, &vars));
            }
        }
        for a in &o.extra_args {
            cmd.arg(provider::expand(a, &vars));
        }

        let child = pair
            .slave
            .spawn_command(cmd)
            .with_context(|| format!("cannot start `{}`", o.provider.command))?;
        drop(pair.slave);

        let reader = pair.master.try_clone_reader()?;
        let writer: SharedWriter = Arc::new(Mutex::new(pair.master.take_writer()?));
        let parser = Arc::new(Mutex::new(vt100::Parser::new_with_callbacks(o.rows, o.cols, 2000, TitleCb::default())));
        let started = Instant::now();
        let last_output_ms = Arc::new(AtomicU64::new(0));
        let eof = Arc::new(AtomicBool::new(false));

        spawn_reader(reader, parser.clone(), writer.clone(), started, last_output_ms.clone(), eof.clone());

        Ok(Self {
            id: o.id,
            provider: o.provider,
            cwd: o.cwd,
            parser,
            queue: VecDeque::new(),
            custom_name: None,
            writer,
            master: pair.master,
            child,
            started,
            last_output_ms,
            eof,
            exited: false,
            idle_ms: o.idle_ms,
            mcp_file,
            hook_file,
            parent: None,
            orchestrator: false,
            read_only: false,
        })
    }

    /// Writes bytes to the PTY. A read-only session drops them.
    pub fn write_bytes(&self, bytes: &[u8]) {
        if self.read_only {
            return;
        }
        if let Ok(mut w) = self.writer.lock() {
            let _ = w.write_all(bytes);
            let _ = w.flush();
        }
    }

    /// Types a prompt into the agent and submits it.
    ///
    /// If the agent uses bracketed paste, a multi-line prompt goes in as one
    /// paste. If not, new lines become spaces, because each new line would
    /// submit a part of the prompt.
    pub fn send_prompt(&self, text: &str) {
        let bracketed = self.parser.lock().map(|p| p.screen().bracketed_paste()).unwrap_or(false);
        let mut data = Vec::new();
        if bracketed {
            data.extend_from_slice(b"\x1b[200~");
            data.extend_from_slice(text.replace("\r\n", "\n").as_bytes());
            data.extend_from_slice(b"\x1b[201~");
        } else {
            data.extend_from_slice(text.replace("\r\n", " ").replace('\n', " ").as_bytes());
        }
        self.write_bytes(&data);
        // Many TUIs ignore an Enter that arrives in the same read as the paste.
        let submit = provider::unescape(&self.provider.submit);
        let writer = self.writer.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            if let Ok(mut w) = writer.lock() {
                let _ = w.write_all(&submit);
                let _ = w.flush();
            }
        });
        // The agent now works, so it is not idle.
        self.mark_output();
    }

    fn mark_output(&self) {
        let ms = self.started.elapsed().as_millis() as u64;
        self.last_output_ms.store(ms.max(1), Ordering::Relaxed);
    }

    /// Resizes the PTY and the screen. If the screen already has this size,
    /// this function does nothing, so a call on each frame is cheap.
    /// Returns true if the size changed.
    pub fn resize(&self, rows: u16, cols: u16) -> bool {
        if let Ok(p) = self.parser.lock()
            && p.screen().size() == (rows, cols)
        {
            return false;
        }
        let _ = self.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
        if let Ok(mut p) = self.parser.lock() {
            p.screen_mut().set_size(rows, cols);
        }
        true
    }

    /// Updates the exit state. Call it often.
    pub fn poll_exit(&mut self) {
        if !self.exited
            && let Ok(Some(_)) = self.child.try_wait() {
                self.exited = true;
            }
    }

    pub fn status(&self) -> Status {
        if self.exited || self.eof.load(Ordering::Relaxed) {
            return Status::Exited;
        }
        let last = self.last_output_ms.load(Ordering::Relaxed);
        let now = self.started.elapsed().as_millis() as u64;
        if last == 0 {
            return Status::Starting;
        }
        if now.saturating_sub(last) < self.idle_ms { Status::Busy } else { Status::Idle }
    }

    pub fn title(&self) -> String {
        self.provider.display_name().to_string()
    }

    /// Returns the name that the user set with rename, or the last part of the
    /// working folder if there is no custom name.
    pub fn name(&self) -> String {
        self.custom_name.clone().unwrap_or_else(|| self.folder())
    }

    /// Returns the heading that the agent put in the window title.
    /// Returns `None` if there is no title, or if the title is only the name
    /// of the program (for example "opencode").
    pub fn heading(&self) -> Option<String> {
        let title = self.parser.lock().ok()?.callbacks().title.clone();
        let p = &self.provider;
        let generic = [p.name.as_str(), p.label.as_str(), p.command.as_str()];
        if title.is_empty() || generic.iter().any(|g| title.eq_ignore_ascii_case(g)) {
            return None;
        }
        Some(title)
    }

    /// Returns the last part of the working folder. For a drive root, it
    /// returns the full path.
    pub fn folder(&self) -> String {
        match self.cwd.file_name() {
            Some(n) => n.to_string_lossy().into_owned(),
            None => self.cwd.display().to_string(),
        }
    }

    /// Returns the last `lines` lines of the screen and the scrollback as text.
    pub fn output_text(&self, lines: usize) -> String {
        let Ok(mut p) = self.parser.lock() else { return String::new() };
        let (rows, cols) = p.screen().size();
        let rows = rows as usize;
        let mut all: Vec<String> = Vec::new();
        // Read the scrollback from the oldest page to the newest page.
        p.screen_mut().set_scrollback(usize::MAX);
        let mut back = p.screen().scrollback();
        let mut prev: Option<usize> = None;
        loop {
            p.screen_mut().set_scrollback(back);
            let page: Vec<String> = p.screen().rows(0, cols).collect();
            // The first page gives all lines. Each later page gives only the
            // lines at the bottom that the last page did not show.
            let take = match prev { None => page.len(), Some(pb) => (pb - back).min(page.len()) };
            let start = page.len() - take;
            all.extend(page[start..].iter().map(|s| s.trim_end().to_string()));
            if back == 0 {
                break;
            }
            prev = Some(back);
            back = back.saturating_sub(rows);
        }
        p.screen_mut().set_scrollback(0);
        while all.last().is_some_and(|l| l.is_empty()) {
            all.pop();
        }
        let start = all.len().saturating_sub(lines);
        all[start..].join("\n")
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
        self.exited = true;
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        for f in [&self.mcp_file, &self.hook_file].into_iter().flatten() {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// Finds the program file for a command name. It searches PATH with the
/// extensions in PATHEXT. A `.cmd` or `.bat` file must start through
/// `cmd.exe /c`, so this function returns those args too.
pub fn resolve_program(command: &str) -> (PathBuf, Vec<String>) {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    let found = find_program(command, &dirs, &exts);
    match found {
        Some(p) if cfg!(windows) && is_batch(&p) => {
            (PathBuf::from("cmd.exe"), vec!["/c".into(), p.display().to_string()])
        }
        Some(p) => (p, Vec::new()),
        None => (PathBuf::from(command), Vec::new()),
    }
}

fn is_batch(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
}

pub fn find_program(command: &str, dirs: &[PathBuf], exts: &str) -> Option<PathBuf> {
    let given = Path::new(command);
    let exts: Vec<&str> = if cfg!(windows) { exts.split(';').filter(|e| !e.is_empty()).collect() } else { vec![] };
    let try_one = |base: &Path| -> Option<PathBuf> {
        let has_ext = base.extension().is_some();
        if has_ext && base.is_file() {
            return Some(base.to_path_buf());
        }
        for e in &exts {
            let mut s = base.as_os_str().to_owned();
            s.push(e);
            let p = PathBuf::from(s);
            if p.is_file() {
                return Some(p);
            }
        }
        (!cfg!(windows) && base.is_file()).then(|| base.to_path_buf())
    };
    // A command with a folder part does not use PATH.
    if given.components().count() > 1 || given.is_absolute() {
        return try_one(given);
    }
    dirs.iter().find_map(|d| try_one(&d.join(given)))
}

/// Returns the prefix for env vars, for example "AGENT_SWARM".
pub fn env_prefix(app: &str) -> String {
    app.to_ascii_uppercase().replace('-', "_")
}

/// Returns the name of the env var that holds the URL for the plan hook,
/// for example "AGENT_SWARM_PLAN_HOOK_URL".
pub fn hook_url_var(app: &str) -> String {
    format!("{}_PLAN_HOOK_URL", env_prefix(app))
}

/// Returns a temp file for a session, for example `<temp>/<app>/mcp-s1.json`.
fn temp_file_path(app: &str, kind: &str, id: &str) -> PathBuf {
    std::env::temp_dir().join(app).join(format!("{kind}-{id}.json"))
}

/// Writes `text` to `file` and makes its folder first.
fn write_temp(file: &Path, text: &str) -> Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(file, text).with_context(|| format!("cannot write {}", file.display()))
}

/// Reads the PTY output on a thread. It sends the bytes to the parser and
/// answers terminal queries, because some programs wait for the answer.
fn spawn_reader(
    mut reader: Box<dyn Read + Send>,
    parser: Arc<Mutex<SessionParser>>,
    writer: SharedWriter,
    started: Instant,
    last_output_ms: Arc<AtomicU64>,
    eof: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 16 * 1024];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let chunk = &buf[..n];
                    let reply = {
                        let Ok(mut p) = parser.lock() else { break };
                        p.process(chunk);
                        query_replies(chunk, p.screen())
                    };
                    if !reply.is_empty()
                        && let Ok(mut w) = writer.lock() {
                            let _ = w.write_all(&reply);
                            let _ = w.flush();
                        }
                    let ms = started.elapsed().as_millis() as u64;
                    last_output_ms.store(ms.max(1), Ordering::Relaxed);
                }
            }
        }
        eof.store(true, Ordering::Relaxed);
    });
}

/// Makes the answers for the cursor position query (DSR) and the device
/// attributes query (DA1). ConPTY and many TUIs send these at start.
pub fn query_replies(chunk: &[u8], screen: &vt100::Screen) -> Vec<u8> {
    let mut out = Vec::new();
    if contains(chunk, b"\x1b[6n") {
        let (r, c) = screen.cursor_position();
        out.extend_from_slice(format!("\x1b[{};{}R", r + 1, c + 1).as_bytes());
    }
    if contains(chunk, b"\x1b[c") || contains(chunk, b"\x1b[0c") {
        out.extend_from_slice(b"\x1b[?62;22c");
    }
    out
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// Returns the folder for handoff files in a working dir.
pub fn handoff_dir(app: &str, cwd: &Path) -> PathBuf {
    cwd.join(format!(".{app}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_to_cursor_and_device_queries() {
        let mut p = vt100::Parser::new(24, 80, 0);
        p.process(b"abc");
        let r = query_replies(b"x\x1b[6ny", p.screen());
        assert_eq!(r, b"\x1b[1;4R");
        let r = query_replies(b"\x1b[c", p.screen());
        assert_eq!(r, b"\x1b[?62;22c");
        assert!(query_replies(b"plain", p.screen()).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn finds_programs_with_pathext() {
        let dir = std::env::temp_dir().join("agent-swarm-find-test");
        let sub = dir.join("tool");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(dir.join("tool.cmd"), "@echo off").unwrap();
        // The folder "tool" must not match. The file "tool.cmd" must match.
        let dirs = std::slice::from_ref(&dir);
        let found = find_program("tool", dirs, ".EXE;.CMD").unwrap();
        // Windows file names ignore case, and PATHEXT gives ".CMD".
        let lower = |p: &Path| p.display().to_string().to_lowercase();
        assert_eq!(lower(&found), lower(&dir.join("tool.cmd")));
        assert!(is_batch(&found));
        assert!(find_program("nothing", dirs, ".EXE;.CMD").is_none());
        let abs = dir.join("tool.cmd").display().to_string();
        assert_eq!(find_program(&abs, &[], ".EXE").unwrap(), dir.join("tool.cmd"));
    }

    #[test]
    fn keeps_the_window_title_without_glyphs() {
        let mut p = vt100::Parser::new_with_callbacks(24, 80, 0, TitleCb::default());
        p.process("]0;✳ Fix bug".as_bytes());
        assert_eq!(p.callbacks().title, "Fix bug");
        p.process("]2;⠋  Write tests \\".as_bytes());
        assert_eq!(p.callbacks().title, "Write tests");
        assert_eq!(clean_title("--"), "");
    }

    #[test]
    fn env_prefix_is_upper() {
        assert_eq!(env_prefix("my-crew"), "MY_CREW");
    }
}
