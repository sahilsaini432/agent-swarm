//! Holds all sessions. The UI and the MCP server share one `Manager`.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Result, anyhow};
use tokio::sync::oneshot;

use crate::config::Config;
use crate::handoff::{self, PendingHandoff};
use crate::plan::{self, HookDecision, PendingPlan, PlanState};
use crate::session::{self, Session, SpawnOpts, Status};
use crate::worker::{self, Phase, Worker, WorkerState};

pub type Shared = Arc<Mutex<Manager>>;

/// A git snapshot that a background thread made: (worker id, phase, text).
type Snapshot = (String, Phase, String);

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
    pub workers: Vec<Worker>,
    pub plans: Vec<PendingPlan>,
    /// The id of a planner session whose plan the user must examine now. The
    /// UI opens the plan review for it. A waiting plan hook sets it.
    pub review_request: Option<String>,
    /// The scheduler processes of the orchestrator sessions.
    pub orch_runs: Vec<crate::orch::OrchRun>,
    /// RUN REPORT prompts that background threads made: (session id, run, prompt).
    report_tx: Sender<(String, String, String)>,
    report_rx: Receiver<(String, String, String)>,
    snap_tx: Sender<Snapshot>,
    snap_rx: Receiver<Snapshot>,
    notice: Option<(String, Instant)>,
    next_id: u64,
}

/// The data about one worker that `list_workers` returns.
#[derive(Debug, Clone, serde::Serialize)]
pub struct WorkerInfo {
    pub id: String,
    /// The number of the session in the list, or `None` if it closed.
    pub number: Option<usize>,
    pub provider: String,
    pub task: String,
    /// running, reporting or done.
    pub state: String,
    /// The status of the worker session, or "closed".
    pub status: String,
    pub elapsed_secs: u64,
}

/// The data about one session that `list_sessions` returns.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SessionInfo {
    pub number: usize,
    pub id: String,
    /// The id of the session that started this one by a handoff, or `None`.
    pub parent: Option<String>,
    pub provider: String,
    pub label: String,
    /// The heading that the agent put in its window title, or "".
    pub title: String,
    pub status: String,
    pub queued: usize,
    pub cwd: String,
    /// "worker" if a parent session started this session for one task,
    /// "planner", "orchestrator", or "viewer" for a read-only session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

impl Manager {
    pub fn new(app: String, config: Config, mcp_base: String) -> Self {
        let (snap_tx, snap_rx) = channel();
        let (report_tx, report_rx) = channel();
        Self {
            orch_runs: Vec::new(),
            report_tx,
            report_rx,
            workers: Vec::new(),
            plans: Vec::new(),
            review_request: None,
            snap_tx,
            snap_rx,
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
        self.create_with(provider_name, cwd, true)
    }

    /// Starts a new session. If `focus` is false, the selection does not change.
    pub fn create_with(&mut self, provider_name: &str, cwd: Option<PathBuf>, focus: bool) -> Result<String> {
        self.create_opts(provider_name, cwd, focus, Vec::new())
    }

    /// Starts a new session with `extra_args` after the provider args.
    fn create_opts(
        &mut self,
        provider_name: &str,
        cwd: Option<PathBuf>,
        focus: bool,
        extra_args: Vec<String>,
    ) -> Result<String> {
        let provider = self
            .config
            .provider(provider_name)
            .cloned()
            .ok_or_else(|| anyhow!("unknown provider `{provider_name}`"))?;
        self.spawn_with(provider, cwd, focus, extra_args)
    }

    /// Starts a new session of a provider that does not need to be in the config.
    fn spawn_with(
        &mut self,
        provider: crate::provider::Provider,
        cwd: Option<PathBuf>,
        focus: bool,
        extra_args: Vec<String>,
    ) -> Result<String> {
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
            extra_args,
        })?;
        self.sessions.push(session);
        if focus || self.sessions.len() == 1 {
            self.selected = self.sessions.len() - 1;
        }
        Ok(id)
    }

    pub fn close(&mut self, index: usize) {
        if index < self.sessions.len() {
            // An orchestrator run stops with its session. Its task tiles close when the scheduler ends.
            if self.sessions[index].orchestrator {
                let id = self.sessions[index].id.clone();
                self.stop_orch_runs(Some(&id));
            }
            let mut s = self.sessions.remove(index);
            s.kill();
            self.handoffs.retain(|h| h.source_id != s.id);
            // A worker whose parent closes stays open as a normal session.
            self.workers.retain(|w| w.parent_id != s.id);
            // A waiting plan hook gets an error and its CLI continues as usual.
            self.plans.retain(|p| p.source_id != s.id);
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

    /// Sets the size for new sessions. A new session starts with this size.
    /// The next frame gives it the size of its tile.
    pub fn set_default_size(&mut self, rows: u16, cols: u16) {
        self.size = (rows.max(2), cols.max(10));
    }

    /// Resizes the session at `index`. Small sizes are made larger, because an
    /// agent cannot draw in fewer than 2 rows or 10 columns. Returns true if
    /// the size changed.
    pub fn resize(&self, index: usize, rows: u16, cols: u16) -> bool {
        self.sessions.get(index).is_some_and(|s| s.resize(rows.max(2), cols.max(10)))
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
                parent: s.parent.clone(),
                provider: s.provider.name.clone(),
                label: s.provider.display_name().to_string(),
                title: s.custom_name.clone().or_else(|| s.heading()).unwrap_or_default(),
                status: s.status().as_str().to_string(),
                queued: s.queue.len(),
                cwd: s.cwd.display().to_string(),
                role: if s.orchestrator {
                    Some("orchestrator".to_string())
                } else if s.read_only {
                    Some("viewer".to_string())
                } else if self.worker(&s.id).is_some() {
                    Some("worker".to_string())
                } else {
                    self.plan_of(&s.id).map(|_| "planner".to_string())
                },
            })
            .collect()
    }

    /// Returns the worker entry of the session `id`, if it is a worker.
    pub fn worker(&self, id: &str) -> Option<&Worker> {
        self.workers.iter().find(|w| w.id == id)
    }

    /// Starts a worker session for `task`. The worker is a child of the
    /// session at `parent_index` and uses its folder. Returns the worker id.
    pub fn start_worker(&mut self, parent_index: usize, provider: &str, task: String, focus: bool) -> Result<String> {
        let task = task.trim().to_string();
        if task.is_empty() {
            return Err(anyhow!("the task is empty"));
        }
        let parent = self.sessions.get(parent_index).ok_or_else(|| anyhow!("no session"))?;
        let (parent_id, parent_label, cwd) =
            (parent.id.clone(), parent.provider.display_name().to_string(), parent.cwd.clone());
        let dir = session::handoff_dir(&self.app, &cwd);
        std::fs::create_dir_all(&dir)?;

        let id = self.create_with(provider, Some(cwd.clone()), focus)?;
        let idx = self.sessions.len() - 1;
        let s = &mut self.sessions[idx];
        s.parent = Some(parent_id.clone());
        let (has_mcp, label) = (s.provider.has_mcp(), s.provider.display_name().to_string());

        let file = dir.join(format!("worker-{id}.md"));
        let _ = std::fs::remove_file(&file);
        let prompt =
            worker::task_prompt(&self.app, has_mcp, &parent_label, &task, &file.display().to_string().replace('\\', "/"));
        self.enqueue(idx, prompt);
        self.workers.push(Worker {
            id: id.clone(),
            parent_id,
            provider_label: label.clone(),
            task,
            cwd: cwd.clone(),
            file,
            started: Instant::now(),
            report: None,
            before: None,
            after: None,
            state: WorkerState::Running,
        });
        self.snapshot(&id, Phase::Before, cwd);
        self.notify(format!("Worker {id} ({label}) started for session {}.", parent_index + 1));
        Ok(id)
    }

    /// Runs `git_snapshot` on a background thread. The result arrives on the
    /// channel, so the lock is not held while git runs.
    fn snapshot(&self, id: &str, phase: Phase, cwd: PathBuf) {
        let tx = self.snap_tx.clone();
        let id = id.to_string();
        std::thread::spawn(move || {
            let _ = tx.send((id, phase, worker::git_snapshot(&cwd)));
        });
    }

    /// Stores the report from the MCP tool `finish_task`.
    pub fn finish_task(&mut self, caller: &str, report: String) -> Result<String> {
        let w = self
            .workers
            .iter_mut()
            .find(|w| w.id == caller && w.state == WorkerState::Running)
            .ok_or_else(|| anyhow!("this session has no worker task in progress"))?;
        w.report = Some(report);
        Ok("Report received. The parent session will get it.".into())
    }

    /// Returns the workers of the session `parent_id`.
    pub fn workers_of(&self, parent_id: &str) -> Vec<WorkerInfo> {
        self.workers
            .iter()
            .filter(|w| w.parent_id == parent_id)
            .map(|w| {
                let idx = self.index_of(&w.id);
                WorkerInfo {
                    id: w.id.clone(),
                    number: idx.map(|i| i + 1),
                    provider: w.provider_label.clone(),
                    task: w.task.chars().take(120).collect(),
                    state: w.state.as_str().to_string(),
                    status: idx.map_or("closed", |i| self.sessions[i].status().as_str()).to_string(),
                    elapsed_secs: w.started.elapsed().as_secs(),
                }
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

    /// Returns the sessions in tree order as (index, depth). A session that a
    /// handoff started comes right after its parent. A child whose parent is
    /// closed stays at its own place, as a root.
    pub fn tree(&self) -> Vec<(usize, u8)> {
        let ids: Vec<String> = self.sessions.iter().map(|s| s.id.clone()).collect();
        let parents: Vec<Option<String>> = self.sessions.iter().map(|s| s.parent.clone()).collect();
        tree_order(&ids, &parents)
    }

    /// Puts a prompt on the queue of a session. `tick` sends it when the
    /// session is idle.
    pub fn enqueue(&mut self, index: usize, prompt: String) {
        if let Some(s) = self.sessions.get_mut(index) {
            if s.read_only {
                tracing::warn!("prompt for the read-only session {} dropped", s.id);
                return;
            }
            s.queue.push_back(prompt);
        }
    }

    /// Opens a read-only viewer tile for one task of an orchestrator run, under
    /// the orchestrator session `parent_id`. The viewer is `tail-worker.js`.
    /// It shows the live work of the task and puts its state in the title.
    pub fn open_task_viewer(&mut self, parent_id: &str, repo: &std::path::Path, run: &str, task: &str) -> Result<String> {
        let cfg = self.config.orchestrator.clone();
        let script = cfg.scripts_dir().join("tail-worker.js");
        let provider = crate::provider::Provider {
            name: "orch-task".into(),
            label: format!("Task {task}"),
            icon: "⚙".into(),
            color: "#60a5fa".into(),
            command: cfg.node.clone(),
            args: vec![
                script.display().to_string(),
                "--repo".into(),
                repo.display().to_string(),
                "--task".into(),
                task.into(),
                "--run".into(),
                run.into(),
                "--stay".into(),
            ],
            env: cfg.env.clone(),
            submit: "\\r".into(),
            ..Default::default()
        };
        let id = self.spawn_with(provider, Some(repo.to_path_buf()), false, Vec::new())?;
        let s = self.sessions.last_mut().expect("the viewer was pushed");
        s.read_only = true;
        s.parent = Some(parent_id.to_string());
        Ok(id)
    }

    /// Starts an orchestrator session of `provider` with its `orch_args`, and
    /// queues the orchestrator instructions as its first prompt. Returns its id.
    pub fn start_orchestrator(&mut self, provider: &str, cwd: Option<PathBuf>, focus: bool) -> Result<String> {
        let p = self.config.provider(provider).cloned().ok_or_else(|| anyhow!("unknown provider `{provider}`"))?;
        if !p.orchestrator {
            return Err(anyhow!(
                "`{}` is not an orchestrator provider. Set `orchestrator = true` in its config",
                p.name
            ));
        }
        if !p.has_mcp() {
            return Err(anyhow!("`{}` has no `mcp_config`. An orchestrator session needs the MCP tools", p.name));
        }
        let prompt = crate::orch::first_prompt(&self.app, &self.config.orchestrator)?;
        let id = self.create_opts(&p.name, cwd, focus, p.orch_args.clone())?;
        let idx = self.sessions.len() - 1;
        self.sessions[idx].orchestrator = true;
        self.enqueue(idx, prompt);
        self.notify(format!("Orchestrator session {} ({}) started.", idx + 1, p.display_name()));
        Ok(id)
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

    /// Returns the plan of the planner session `id`, if there is one.
    pub fn plan_of(&self, id: &str) -> Option<&PendingPlan> {
        self.plans.iter().find(|p| p.source_id == id)
    }

    fn plan_mut(&mut self, id: &str) -> Option<&mut PendingPlan> {
        self.plans.iter_mut().find(|p| p.source_id == id)
    }

    /// Returns the plan file of the session at `index`, and the same path
    /// with `/` as the separator for a prompt.
    fn plan_file(&self, index: usize) -> Result<(PathBuf, String)> {
        let s = self.sessions.get(index).ok_or_else(|| anyhow!("no session"))?;
        let dir = session::handoff_dir(&self.app, &s.cwd);
        std::fs::create_dir_all(&dir)?;
        let file = dir.join(format!("plan-{}.md", s.id));
        let shown = slash(&file);
        Ok((file, shown))
    }

    /// Adds a new plan entry for the session at `index` and removes an old
    /// one. If an old hook waits, its CLI continues as usual.
    fn new_plan(&mut self, index: usize, task: Option<String>, file: PathBuf) -> &mut PendingPlan {
        let s = &self.sessions[index];
        let (id, label) = (s.id.clone(), s.provider.display_name().to_string());
        self.plans.retain(|p| p.source_id != id);
        self.plans.push(PendingPlan {
            source_id: id,
            source_label: label,
            task,
            file,
            plan: None,
            state: PlanState::Planning,
            waiter: None,
        });
        self.plans.last_mut().expect("the plan was pushed")
    }

    /// Starts a planner session for `task` in the folder of the current
    /// session. The planner uses the `plan_args` of its provider. Returns its id.
    pub fn start_planner(&mut self, provider: &str, task: String, focus: bool) -> Result<String> {
        let task = task.trim().to_string();
        if task.is_empty() {
            return Err(anyhow!("the task is empty"));
        }
        let args = self
            .config
            .provider(provider)
            .map(|p| p.plan_args.clone())
            .ok_or_else(|| anyhow!("unknown provider `{provider}`"))?;
        let cwd = self.current().map(|s| s.cwd.clone());
        let id = self.create_opts(provider, cwd, focus, args)?;
        let idx = self.sessions.len() - 1;
        let (file, shown) = self.plan_file(idx)?;
        let _ = std::fs::remove_file(&file);
        let has_mcp = self.sessions[idx].provider.has_mcp();
        let prompt = plan::request_prompt_new(&self.app, has_mcp, &task, &shown);
        self.enqueue(idx, prompt);
        self.new_plan(idx, Some(task), file);
        self.notify(format!("Planner {id} started. Its plan will wait for your review."));
        Ok(id)
    }

    /// Asks the open session at `index` for a plan from its conversation. If
    /// the agent already wrote a plan, it gives that plan.
    pub fn request_plan(&mut self, index: usize) -> Result<()> {
        let s = self.sessions.get(index).ok_or_else(|| anyhow!("no session"))?;
        if self.plan_of(&s.id).is_some_and(|p| p.state == PlanState::Planning) {
            return Err(anyhow!("a plan request for this session is already in progress"));
        }
        if self.handoffs.iter().any(|h| h.source_id == s.id) {
            return Err(anyhow!("a handoff for this session is in progress"));
        }
        let has_mcp = s.provider.has_mcp();
        let (file, shown) = self.plan_file(index)?;
        let _ = std::fs::remove_file(&file);
        let prompt = plan::request_prompt_context(&self.app, has_mcp, &shown);
        self.enqueue(index, prompt);
        self.new_plan(index, None, file);
        self.notify(format!("Plan: session {} writes a plan...", index + 1));
        Ok(())
    }

    /// Stores the plan from the MCP tool `submit_plan`. A session without a
    /// plan request can also give a plan.
    pub fn submit_plan(&mut self, caller: &str, text: String) -> Result<String> {
        if text.trim().is_empty() {
            return Err(anyhow!("the plan is empty"));
        }
        let index = self.index_of(caller).ok_or_else(|| anyhow!("your session does not exist"))?;
        if !self.plan_of(caller).is_some_and(|p| p.state == PlanState::Planning) {
            let (file, _) = self.plan_file(index)?;
            self.new_plan(index, None, file);
        }
        if let Some(p) = self.plan_mut(caller) {
            p.plan = Some(text);
        }
        Ok("Plan received. The user will examine it and send it to an agent. \
            Do not implement it. Stop and wait for the user."
            .into())
    }

    /// Stores a plan from the plan hook of the session `caller`. Returns the
    /// channel that gets the decision of the user.
    pub fn hook_plan(&mut self, caller: &str, text: String) -> Result<oneshot::Receiver<HookDecision>> {
        let index = self.index_of(caller).ok_or_else(|| anyhow!("unknown session"))?;
        let (file, _) = self.plan_file(index)?;
        let task = self.plan_of(caller).and_then(|p| p.task.clone());
        let (tx, rx) = oneshot::channel();
        let p = self.new_plan(index, task, file);
        p.plan = Some(text);
        p.waiter = Some(tx);
        // `tick_plans` saves the file and sets the state. The UI then opens
        // the review, because a hook waits.
        self.review_request = Some(caller.to_string());
        Ok(rx)
    }

    /// Sends the plan of the planner `source_id` to `target`: a provider name
    /// (a new session in the folder of the planner) or "session:<id>". The
    /// manager reads the plan file again, so the edits of the user apply.
    pub fn send_plan(&mut self, source_id: &str, target: &str) -> Result<()> {
        let p = self.plan_of(source_id).ok_or_else(|| anyhow!("this session has no plan"))?;
        if p.state == PlanState::Planning {
            return Err(anyhow!("the plan is not ready"));
        }
        let text = std::fs::read_to_string(&p.file)
            .ok()
            .or_else(|| p.plan.clone())
            .filter(|t| !t.trim().is_empty())
            .ok_or_else(|| anyhow!("the plan file {} is empty", p.file.display()))?;
        let (label, shown) = (p.source_label.clone(), slash(&p.file));
        let cwd = self.sessions.iter().find(|s| s.id == source_id).map(|s| s.cwd.clone());
        let folder = cwd.as_deref().map(|c| c.display().to_string()).unwrap_or_default();
        let prompt = plan::execute_prompt(&self.app, &label, &folder, &shown, &text);

        let idx = match target.strip_prefix("session:") {
            Some(id) if id == source_id => return Err(anyhow!("the target session is the planner")),
            Some(id) => self.index_of(id).ok_or_else(|| anyhow!("the target session does not exist"))?,
            None => {
                self.create(target, cwd)?;
                let idx = self.sessions.len() - 1;
                // The executor is a child of the planner.
                self.sessions[idx].parent = Some(source_id.to_string());
                idx
            }
        };
        self.enqueue(idx, prompt);
        let target_label = format!("session {} ({})", idx + 1, self.sessions[idx].provider.display_name());
        let reason = plan::deny_reason(&self.app, &target_label);
        if let Some(p) = self.plan_mut(source_id) {
            p.state = PlanState::Sent;
            p.decide(HookDecision::Deny(reason));
        }
        self.notify(format!("Plan sent to {target_label}."));
        Ok(())
    }

    /// Tells a waiting plan hook that the CLI of the planner continues with
    /// its own approval menu. The plan stays ready.
    pub fn continue_plan(&mut self, source_id: &str) {
        if let Some(p) = self.plan_mut(source_id) {
            p.decide(HookDecision::Continue);
        }
    }

    /// Removes the plan of the session at `index`. Returns false if there is none.
    pub fn discard_plan(&mut self, index: usize) -> bool {
        let Some(id) = self.sessions.get(index).map(|s| s.id.clone()) else { return false };
        let before = self.plans.len();
        // The waiter drops. Thus a waiting hook lets its CLI continue as usual.
        self.plans.retain(|p| p.source_id != id);
        before != self.plans.len()
    }

    /// Reads the plan files and saves the plans that arrived.
    fn tick_plans(&mut self) {
        let mut ready = Vec::new();
        for p in &mut self.plans {
            if p.state != PlanState::Planning {
                continue;
            }
            // The planner can write the plan to the file when it has no MCP.
            let s = self.sessions.iter().position(|s| s.id == p.source_id);
            let idle = s.is_some_and(|i| self.sessions[i].status() == Status::Idle && self.sessions[i].queue.is_empty());
            if p.plan.is_none()
                && idle
                && let Ok(text) = std::fs::read_to_string(&p.file)
                && !text.trim().is_empty()
            {
                p.plan = Some(text);
            }
            if let Some(text) = &p.plan {
                let _ = std::fs::write(&p.file, text);
                p.state = PlanState::Ready;
                if p.waiter.is_none() {
                    ready.push(s.map_or(0, |i| i + 1));
                }
            }
        }
        for num in ready {
            self.notify(format!("The plan of session {num} is ready. Press the prefix key, then `o`."));
        }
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
        self.tick_workers();
        self.tick_plans();
        self.close_exited();
        self.tick_handoffs();
        self.tick_orch();
    }

    /// The number of orchestrator runs whose scheduler still runs.
    pub fn active_orch_runs(&self) -> usize {
        self.orch_runs.iter().filter(|r| r.exit.is_none()).count()
    }

    /// Writes the stop file `now` for the active runs of the session
    /// `session_id`, or of all sessions. The schedulers stop their workers and
    /// their llama-server, then exit.
    pub fn stop_orch_runs(&mut self, session_id: Option<&str>) {
        for r in self.orch_runs.iter().filter(|r| r.exit.is_none() && session_id.is_none_or(|id| r.session_id == id)) {
            match crate::orch::write_stop(&r.repo, "now") {
                Ok(()) => tracing::info!("stop file written for run {}", r.run),
                Err(e) => tracing::warn!("cannot write the stop file of run {}: {e}", r.run),
            }
        }
    }

    /// The status bar text of the run of the session `id`: its orchestrator
    /// run, or the run of a task tile.
    pub fn orch_badge(&self, id: &str) -> Option<String> {
        let r = self.orch_runs.iter().rev().find(|r| r.session_id == id || r.tiles.iter().any(|t| t == id))?;
        Some(match r.exit {
            None => r.summary.clone(),
            Some(c) => format!("{} · ended (exit {c})", r.summary),
        })
    }

    /// Finds the scheduler processes that ended. A background thread makes the
    /// RUN REPORT (it runs git), and the next tick queues it on the session.
    pub fn tick_orch(&mut self) {
        for r in &mut self.orch_runs {
            // Read run.json at most once a second, while the run is active.
            if (r.exit.is_none() || r.summary_at.is_none()) && r.summary_at.is_none_or(|t| t.elapsed().as_millis() >= 1000) {
                if let Some(s) = crate::orch::summary_of(&r.repo, &r.run) {
                    r.summary = s;
                }
                r.summary_at = Some(Instant::now());
            }
            if r.exit.is_some() {
                continue;
            }
            let code = match r.child.try_wait() {
                Ok(Some(st)) => st.code().unwrap_or(-1),
                Ok(None) => continue,
                Err(e) => {
                    tracing::warn!("cannot read the state of the scheduler of run {}: {e}", r.run);
                    -1
                }
            };
            r.exit = Some(code);
            if let Some(s) = crate::orch::summary_of(&r.repo, &r.run) {
                r.summary = s;
            }
            tracing::info!("orchestrator run {} ended with exit {code}", r.run);
            let (tx, app, repo, run, base, sid) =
                (self.report_tx.clone(), self.app.clone(), r.repo.clone(), r.run.clone(), r.base.clone(), r.session_id.clone());
            std::thread::spawn(move || {
                let prompt = crate::orch::report(&app, &repo, &run, &base, code);
                let _ = tx.send((sid, run, prompt));
            });
        }
        while let Ok((sid, run, prompt)) = self.report_rx.try_recv() {
            if let Some(r) = self.orch_runs.iter_mut().find(|r| r.session_id == sid && r.run == run) {
                r.report = Some(prompt.clone());
            }
            match self.index_of(&sid) {
                Some(i) => {
                    self.enqueue(i, prompt);
                    self.notify(format!("Session {}: the orchestrator run ended. RUN REPORT queued.", i + 1));
                }
                None => tracing::warn!("the RUN REPORT for the closed session {sid} is dropped"),
            }
        }
        // The task tiles of a run close when its RUN REPORT has gone to the agent.
        let mut close = Vec::new();
        for r in &mut self.orch_runs {
            let Some(report) = &r.report else { continue };
            if r.tiles.is_empty() {
                continue;
            }
            let waiting = self.sessions.iter().any(|s| s.id == r.session_id && s.queue.iter().any(|q| q == report));
            if !waiting {
                close.append(&mut r.tiles);
            }
        }
        for id in close {
            if let Some(i) = self.index_of(&id) {
                self.close(i);
            }
        }
    }

    /// Finds the finished workers and sends their reports to the parents.
    fn tick_workers(&mut self) {
        while let Ok((id, phase, text)) = self.snap_rx.try_recv() {
            if let Some(w) = self.workers.iter_mut().find(|w| w.id == id) {
                match phase {
                    Phase::Before => w.before = Some(text),
                    Phase::After => w.after = Some(text),
                }
            }
        }

        let mut snaps = Vec::new();
        for w in &mut self.workers {
            if w.state != WorkerState::Running {
                continue;
            }
            let s = self.sessions.iter().find(|s| s.id == w.id);
            if w.report.is_none() {
                match s {
                    // The worker can write the report to the file when it has no MCP.
                    Some(s) if s.status() == Status::Idle && s.queue.is_empty() && w.file.exists() => {
                        if let Ok(text) = std::fs::read_to_string(&w.file)
                            && !text.trim().is_empty()
                        {
                            w.report = Some(text);
                        }
                    }
                    Some(s) if s.status() != Status::Exited => {}
                    _ => w.report = Some("(the worker session ended without a report)".into()),
                }
            }
            if w.report.is_some() {
                w.state = WorkerState::Reporting;
                snaps.push((w.id.clone(), w.cwd.clone()));
            }
        }
        for (id, cwd) in snaps {
            self.snapshot(&id, Phase::After, cwd);
        }

        let ready: Vec<usize> = (0..self.workers.len())
            .filter(|&i| self.workers[i].state == WorkerState::Reporting && self.workers[i].after.is_some())
            .collect();
        for i in ready {
            let w = &mut self.workers[i];
            w.state = WorkerState::Done;
            let report = w.report.clone().unwrap_or_default();
            let _ = std::fs::write(&w.file, &report);
            let prompt = worker::report_prompt(
                &self.app,
                &w.provider_label,
                &w.id,
                &w.task,
                &report,
                w.before.as_deref().unwrap_or("(no snapshot)"),
                w.after.as_deref().unwrap_or_default(),
            );
            let (id, parent_id, file) = (w.id.clone(), w.parent_id.clone(), w.file.display().to_string());
            match self.index_of(&parent_id) {
                Some(p) => {
                    self.enqueue(p, prompt);
                    self.notify(format!("Worker {id} finished. The report goes to session {}.", p + 1));
                }
                None => self.notify(format!("Worker {id} finished. The parent closed. The report is in {file}.")),
            }
        }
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
                    // The new session is a child of the source in the nav bar.
                    self.sessions[idx].parent = Some(h.source_id.clone());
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

/// Returns a path with `/` as the separator, for a prompt.
fn slash(p: &std::path::Path) -> String {
    p.display().to_string().replace('\\', "/")
}

/// The values of a session that a target can match.
pub struct Key<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub label: &'a str,
}

/// Returns the indexes of the sessions in tree order, with the depth of each.
/// A child comes right after its parent, and after the children of that
/// child. A child whose parent is not in the list stays at its own place,
/// as a root.
pub fn tree_order(ids: &[String], parents: &[Option<String>]) -> Vec<(usize, u8)> {
    let n = ids.len();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, p) in parents.iter().enumerate() {
        if let Some(p) = p.as_deref()
            && let Some(pi) = ids.iter().take(i).position(|id| id == p) {
                children[pi].push(i);
            }
    }
    let mut out: Vec<(usize, u8)> = Vec::with_capacity(n);
    fn visit(i: usize, depth: u8, children: &[Vec<usize>], out: &mut Vec<(usize, u8)>) {
        out.push((i, depth));
        for c in &children[i] {
            visit(*c, depth.saturating_add(1), children, out);
        }
    }
    for (i, p) in parents.iter().enumerate() {
        let has_parent = p.as_deref().is_some_and(|p| ids.iter().take(i).any(|id| id == p));
        if !has_parent {
            visit(i, 0, &children, &mut out);
        }
    }
    out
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

    /// Starts real `cmd` sessions: an orchestrator session and a read-only session.
    #[cfg(windows)]
    #[test]
    fn orchestrator_session_gets_its_args_and_prompt_and_viewers_get_no_input() {
        let dir = std::env::temp_dir().join(format!("asm-orch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let prompt = dir.join("prompt.md");
        std::fs::write(&prompt, "# ORCHESTRATOR SESSION\nORCH_BODY_MARK\n").unwrap();
        let cfg = Config::parse(&format!(
            r#"
[orchestrator]
prompt_file = "{}"
[[provider]]
name = "os"
command = "cmd"
args = ["/q", "/k", "prompt", "$G"]
mcp_config = '{{"url":"{{mcp_url}}"}}'
orchestrator = true
orch_args = ["ORCH_ARG_MARK"]
[[provider]]
name = "plain"
command = "cmd"
args = ["/q", "/k", "prompt $G"]
mcp_config = '{{"url":"{{mcp_url}}"}}'
"#,
            prompt.display().to_string().replace('\\', "/")
        ))
        .unwrap();
        let mut m = Manager::new("asmorch".into(), cfg, "http://127.0.0.1:9".into());

        let e = m.start_orchestrator("plain", Some(dir.clone()), true).unwrap_err();
        assert!(format!("{e:#}").contains("not an orchestrator provider"));
        assert!(m.sessions.is_empty());

        m.start_orchestrator("os", Some(dir.clone()), true).unwrap();
        let s = &m.sessions[0];
        assert!(s.orchestrator && !s.read_only);
        let q = s.queue.front().cloned().unwrap_or_default();
        assert!(q.starts_with("[asmorch] This is an orchestrator session.") && q.contains("ORCH_BODY_MARK"), "{q}");
        assert_eq!(m.list()[0].role.as_deref(), Some("orchestrator"));
        // The orch_args go after the provider args: the prompt of cmd shows the mark.
        let start = Instant::now();
        while !m.sessions[0].output_text(20).contains("ORCH_ARG_MARK") && start.elapsed().as_secs() < 10 {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(m.sessions[0].output_text(20).contains("ORCH_ARG_MARK"), "{}", m.sessions[0].output_text(20));

        m.create("plain", Some(dir.clone())).unwrap();
        m.sessions[1].read_only = true;
        m.enqueue(1, "dropped".into());
        assert!(m.sessions[1].queue.is_empty());
        assert_eq!(m.list()[1].role.as_deref(), Some("viewer"));

        // A missing prompt file stops the start before a session opens.
        m.config.orchestrator.prompt_file = dir.join("none.md").display().to_string();
        assert!(m.start_orchestrator("os", Some(dir.clone()), true).is_err());
        assert_eq!(m.sessions.len(), 2);
        m.sessions.clear();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn provider_match_skips_the_caller() {
        let k = keys();
        assert_eq!(resolve_target(&k, "claude", Some("s1")), Some(2));
        assert_eq!(resolve_target(&k, "opencode", Some("s2")), Some(1));
    }

    #[test]
    fn tree_order_puts_children_after_their_parent() {
        let ids = vec!["s1".into(), "s2".into(), "s3".into(), "s4".into(), "s5".into()];
        // s3 and s5 are children of s1. s4 is a child of s3 (a grandchild).
        let parents = vec![None, None, Some("s1".into()), Some("s3".into()), Some("s1".into())];
        assert_eq!(tree_order(&ids, &parents), vec![(0, 0), (2, 1), (3, 2), (4, 1), (1, 0)]);
    }

    #[test]
    fn tree_order_keeps_an_orphan_at_its_place() {
        let ids = vec!["s1".into(), "s2".into(), "s3".into()];
        let parents = vec![None, Some("s9".into()), Some("s1".into())];
        assert_eq!(tree_order(&ids, &parents), vec![(0, 0), (2, 1), (1, 0)]);
    }
}
