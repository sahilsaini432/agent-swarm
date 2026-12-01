//! Holds all sessions. The UI and the MCP server share one `Manager`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Result, anyhow};

use crate::config::Config;
use crate::handoff::{self, PendingHandoff};
use crate::session::{self, Session, SpawnOpts, Status};

pub type Shared = Arc<Mutex<Manager>>;

pub struct Manager {
    pub app: String,
    pub config: Config,
    pub sessions: Vec<Session>,
    pub selected: usize,
    /// The size of the main pane: (rows, cols).
    pub size: (u16, u16),
    /// The base URL of the MCP server, for example "http://127.0.0.1:5000".
    pub mcp_base: String,
    pub handoffs: Vec<PendingHandoff>,
    notice: Option<(String, Instant)>,
    next_id: u64,
}

/// The data about one session that `list_sessions` returns.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SessionInfo {
    pub number: usize,
    pub id: String,
    pub provider: String,
    pub label: String,
    /// The heading that the agent put in its window title, or "".
    pub title: String,
    pub status: String,
    pub queued: usize,
    pub cwd: String,
}

impl Manager {
    pub fn new(app: String, config: Config, mcp_base: String) -> Self {
        Self {
            app,
            config,
            sessions: Vec::new(),
            selected: 0,
            size: (24, 80),
            mcp_base,
            handoffs: Vec::new(),
            notice: None,
            next_id: 1,
        }
    }

    pub fn notify(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        tracing::info!("notice: {msg}");
        self.notice = Some((msg, Instant::now()));
    }

    pub fn notice(&self) -> Option<&str> {
        match &self.notice {
            Some((m, t)) if t.elapsed().as_secs() < 8 => Some(m),
            _ => None,
        }
    }

    pub fn current(&self) -> Option<&Session> {
        self.sessions.get(self.selected)
    }

    /// Starts a new session and selects it. Returns its id.
    pub fn create(&mut self, provider_name: &str, cwd: Option<PathBuf>) -> Result<String> {
        let provider = self
            .config
            .provider(provider_name)
            .cloned()
            .ok_or_else(|| anyhow!("unknown provider `{provider_name}`"))?;
        let id = format!("s{}", self.next_id);
        self.next_id += 1;
        let cwd = match cwd {
            Some(c) => c,
            None => std::env::current_dir()?,
        };
        let idle_ms = if provider.idle_ms > 0 { provider.idle_ms } else { self.config.idle_ms };
        let session = Session::spawn(SpawnOpts {
            app: &self.app,
            id: id.clone(),
            provider,
            cwd,
            rows: self.size.0.max(2),
            cols: self.size.1.max(10),
            mcp_url: format!("{}/s/{}/mcp", self.mcp_base, id),
            idle_ms,
        })?;
        self.sessions.push(session);
        self.selected = self.sessions.len() - 1;
        Ok(id)
    }

    pub fn close(&mut self, index: usize) {
        if index < self.sessions.len() {
            let mut s = self.sessions.remove(index);
            s.kill();
            self.handoffs.retain(|h| h.source_id != s.id);
            // Keep the same session selected when an earlier session closes.
            if index < self.selected {
                self.selected -= 1;
            }
            if self.selected >= self.sessions.len() && self.selected > 0 {
                self.selected = self.sessions.len() - 1;
            }
        }
    }

    pub fn select(&mut self, index: usize) {
        if index < self.sessions.len() {
            self.selected = index;
        }
    }

    pub fn resize_all(&mut self, rows: u16, cols: u16) {
        let (rows, cols) = (rows.max(2), cols.max(10));
        if self.size == (rows, cols) {
            return;
        }
        self.size = (rows, cols);
        for s in &self.sessions {
            s.resize(rows, cols);
        }
    }

    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.sessions.iter().position(|s| s.id == id)
    }

    pub fn list(&self) -> Vec<SessionInfo> {
        self.sessions
            .iter()
            .enumerate()
            .map(|(i, s)| SessionInfo {
                number: i + 1,
                id: s.id.clone(),
                provider: s.provider.name.clone(),
                label: s.provider.display_name().to_string(),
                title: s.heading().unwrap_or_default(),
                status: s.status().as_str().to_string(),
                queued: s.queue.len(),
                cwd: s.cwd.display().to_string(),
            })
            .collect()
    }

    /// Finds a session from an id ("s3"), a number ("2") or a provider name.
    /// For a provider name, a session other than `caller` comes first.
    pub fn resolve(&self, target: &str, caller: Option<&str>) -> Option<usize> {
        let keys: Vec<Key> = self
            .sessions
            .iter()
            .map(|s| Key { id: &s.id, name: &s.provider.name, label: &s.provider.label })
            .collect();
        resolve_target(&keys, target, caller)
    }

    /// Puts a prompt on the queue of a session. `tick` sends it when the
    /// session is idle.
    pub fn enqueue(&mut self, index: usize, prompt: String) {
        if let Some(s) = self.sessions.get_mut(index) {
            s.queue.push_back(prompt);
        }
    }

    /// Starts a handoff from the session at `index` to `target_provider`.
    pub fn start_handoff(&mut self, index: usize, target_provider: &str) -> Result<()> {
        let target = self
            .config
            .provider(target_provider)
            .cloned()
            .ok_or_else(|| anyhow!("unknown provider `{target_provider}`"))?;
        self.begin_handoff(index, target.name.clone(), target.display_name().to_string(), None)
    }

    /// Starts a handoff from the session at `index` to the open session with
    /// the id `target_id`. No new session starts.
    pub fn start_handoff_to_session(&mut self, index: usize, target_id: &str) -> Result<()> {
        let t = self
            .sessions
            .iter()
            .find(|s| s.id == target_id)
            .ok_or_else(|| anyhow!("the target session does not exist"))?;
        if self.sessions.get(index).is_some_and(|s| s.id == t.id) {
            return Err(anyhow!("the target session is the source session"));
        }
        let (name, label, id) = (t.provider.name.clone(), t.provider.display_name().to_string(), t.id.clone());
        self.begin_handoff(index, name, label, Some(id))
    }

    /// Queues the summary request. `target_session` is `None` if a new
    /// session must start for `target_provider`.
    fn begin_handoff(
        &mut self,
        index: usize,
        target_provider: String,
        target_label: String,
        target_session: Option<String>,
    ) -> Result<()> {
        let s = self.sessions.get(index).ok_or_else(|| anyhow!("no session"))?;
        if self.handoffs.iter().any(|h| h.source_id == s.id) {
            return Err(anyhow!("a handoff for this session is already in progress"));
        }
        let dir = session::handoff_dir(&self.app, &s.cwd);
        std::fs::create_dir_all(&dir)?;
        let file = dir.join(format!("handoff-{}.md", s.id));
        let _ = std::fs::remove_file(&file);
        let prompt = handoff::request_prompt(
            &self.app,
            s.provider.has_mcp(),
            &target_label,
            &file.display().to_string().replace('\\', "/"),
        );
        let h = PendingHandoff {
            source_id: s.id.clone(),
            source_label: s.provider.display_name().to_string(),
            target_provider,
            target_session,
            file,
            started: Instant::now(),
            summary: None,
        };
        let label = h.source_label.clone();
        self.handoffs.push(h);
        self.enqueue(index, prompt);
        self.notify(format!("Handoff: {label} writes a summary for {target_label}..."));
        Ok(())
    }

    /// Stores the summary from the MCP tool `submit_handoff`.
    pub fn submit_handoff(&mut self, caller: &str, summary: String) -> Result<String> {
        let h = self
            .handoffs
            .iter_mut()
            .find(|h| h.source_id == caller)
            .ok_or_else(|| anyhow!("no handoff is in progress for this session"))?;
        h.summary = Some(summary);
        Ok(format!("Summary received. {} will continue the work in a new session.", h.target_provider))
    }

    pub fn cancel_handoff(&mut self, index: usize) -> bool {
        let Some(id) = self.sessions.get(index).map(|s| s.id.clone()) else { return false };
        let before = self.handoffs.len();
        self.handoffs.retain(|h| h.source_id != id);
        before != self.handoffs.len()
    }

    /// Does the periodic work: exit state, prompt delivery and handoffs.
    pub fn tick(&mut self) {
        for s in &mut self.sessions {
            s.poll_exit();
            if s.status() == Status::Idle
                && let Some(p) = s.queue.pop_front() {
                    s.send_prompt(&p);
                }
        }
        self.close_exited();
        self.tick_handoffs();
    }

    /// Closes each session whose agent process ended, for example after
    /// the user ran `/exit` in the agent.
    fn close_exited(&mut self) {
        let mut i = 0;
        while i < self.sessions.len() {
            if self.sessions[i].status() == Status::Exited {
                let label = self.sessions[i].title();
                let id = self.sessions[i].id.clone();
                self.close(i);
                self.notify(format!("{label} ({id}) exited. Session closed."));
            } else {
                i += 1;
            }
        }
    }

    fn tick_handoffs(&mut self) {
        // Read the summary file when the source agent is idle again.
        for h in &mut self.handoffs {
            if h.summary.is_some() {
                continue;
            }
            let idle = self
                .sessions
                .iter()
                .find(|s| s.id == h.source_id)
                .is_some_and(|s| s.status() == Status::Idle && s.queue.is_empty());
            if idle && h.file.exists()
                && let Ok(text) = std::fs::read_to_string(&h.file)
                    && !text.trim().is_empty() {
                        h.summary = Some(text);
                    }
        }

        let mut i = 0;
        while i < self.handoffs.len() {
            if self.handoffs[i].timed_out() {
                let h = self.handoffs.remove(i);
                self.notify(format!("Handoff from {} timed out. No summary arrived.", h.source_label));
                continue;
            }
            if self.handoffs[i].summary.is_none() {
                i += 1;
                continue;
            }
            let h = self.handoffs.remove(i);
            let summary = h.summary.clone().unwrap_or_default();
            let cwd = self.sessions.iter().find(|s| s.id == h.source_id).map(|s| s.cwd.clone());
            if let Some(target_id) = &h.target_session {
                // The target is an open session. Do not start a new one.
                match self.index_of(target_id) {
                    Some(idx) => {
                        let folder = cwd.as_deref().map(|p| p.display().to_string()).unwrap_or_default();
                        let prompt = handoff::continue_prompt_open(&self.app, &h.source_label, &folder, &summary);
                        self.enqueue(idx, prompt);
                        let _ = std::fs::write(&h.file, &summary);
                        self.notify(format!(
                            "Handoff done. Summary sent to session {}. It is saved in {}.",
                            idx + 1,
                            h.file.display()
                        ));
                    }
                    None => self.notify("Handoff failed: the target session closed."),
                }
                continue;
            }
            match self.create(&h.target_provider, cwd) {
                Ok(_) => {
                    let idx = self.sessions.len() - 1;
                    let prompt = handoff::continue_prompt(&self.app, &h.source_label, &summary);
                    self.enqueue(idx, prompt);
                    let _ = std::fs::write(&h.file, &summary);
                    self.notify(format!(
                        "Handoff done. Summary saved in {}. The old session is still open.",
                        h.file.display()
                    ));
                }
                Err(e) => self.notify(format!("Handoff failed: {e:#}")),
            }
        }
    }
}

/// The values of a session that a target can match.
pub struct Key<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub label: &'a str,
}

/// Finds a session from an id ("s3"), a number ("2" or "#2") or a provider
/// name or label. For a provider, a session other than `caller` comes first.
pub fn resolve_target(keys: &[Key], target: &str, caller: Option<&str>) -> Option<usize> {
    let t = target.trim();
    if let Some(i) = keys.iter().position(|k| k.id == t) {
        return Some(i);
    }
    if let Ok(n) = t.trim_start_matches('#').parse::<usize>() {
        return (n >= 1 && n <= keys.len()).then(|| n - 1);
    }
    let matches = |k: &Key| k.name.eq_ignore_ascii_case(t) || k.label.eq_ignore_ascii_case(t);
    keys.iter()
        .position(|k| matches(k) && Some(k.id) != caller)
        .or_else(|| keys.iter().position(matches))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> Vec<Key<'static>> {
        vec![
            Key { id: "s1", name: "claude", label: "Claude Code" },
            Key { id: "s2", name: "opencode", label: "opencode" },
            Key { id: "s5", name: "claude", label: "Claude Code" },
        ]
    }

    #[test]
    fn resolves_id_number_and_name() {
        let k = keys();
        assert_eq!(resolve_target(&k, "s5", None), Some(2));
        assert_eq!(resolve_target(&k, "2", None), Some(1));
        assert_eq!(resolve_target(&k, "#3", None), Some(2));
        assert_eq!(resolve_target(&k, "4", None), None);
        assert_eq!(resolve_target(&k, "OpenCode", None), Some(1));
        assert_eq!(resolve_target(&k, "claude code", None), Some(0));
        assert_eq!(resolve_target(&k, "gemini", None), None);
    }

    #[test]
    fn provider_match_skips_the_caller() {
        let k = keys();
        assert_eq!(resolve_target(&k, "claude", Some("s1")), Some(2));
        assert_eq!(resolve_target(&k, "opencode", Some("s2")), Some(1));
    }
}
