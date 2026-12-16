//! The local MCP server. Agents use it to see the other sessions, to send
//! tasks to them, to start workers and to give a handoff summary, a worker
//! report or an implementation plan.
//!
//! The route `/s/<session id>/plan-hook` receives plans from the `hook plan`
//! command. See `crate::plan`.
//!
//! Each session has its own URL, `/s/<session id>/mcp`. Thus the server knows
//! which session calls a tool.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{ServerCapabilities, ServerConfig};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ServerHandler, schemars, tool, tool_handler, tool_router};
use serde::Deserialize;

use crate::manager::Shared;
use crate::plan::{self, HookDecision};

#[derive(Clone)]
pub struct AgentTools {
    caller: String,
    shared: Shared,

}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SendArgs {
    #[schemars(description = "The target session: its number (for example \"2\"), its id (for example \"s3\") or a provider name (for example \"opencode\").")]
    pub target: String,
    #[schemars(description = "The full task or prompt for the target agent.")]
    pub prompt: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ReadArgs {
    #[schemars(description = "The target session: its number, its id or a provider name.")]
    pub target: String,
    #[schemars(description = "The number of lines to return. The default is 80.")]
    pub lines: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct HandoffArgs {
    #[schemars(description = "The full handoff summary in Markdown.")]
    pub summary: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WorkerArgs {
    #[schemars(description = "The full task for the worker. The worker cannot see your conversation, so give all the context that it needs.")]
    pub task: String,
    #[schemars(description = "The provider of the worker, for example \"claude\" or \"opencode\". The default is your own provider.")]
    pub provider: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FinishArgs {
    #[schemars(description = "The full report in Markdown: result, files changed, tests and open problems.")]
    pub report: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PlanArgs {
    #[schemars(description = "The full implementation plan in Markdown: context, approach, files, steps, verification and risks.")]
    pub plan: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct OrchRunArgs {
    #[schemars(description = "The plan: { run, base?, verify?, tasks: [{ id, title, kind?, model, budget, prompt_text, verify, files_write, dependsOn, complexity }] }. Give each task prompt as text in prompt_text.")]
    pub plan: serde_json::Value,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct OrchEstimateArgs {
    #[schemars(description = "The complexity level of the task: S, M or L.")]
    pub level: String,
    #[schemars(description = "The repo files that the worker must read, relative to the repo root.")]
    pub files: Option<Vec<String>>,
    #[schemars(description = "The prompt of the task.")]
    pub prompt_text: Option<String>,
    #[schemars(description = "The expected number of edit and check loops. Optional.")]
    pub loops: Option<u32>,
    #[schemars(description = "The model of the task, for the cap of its context. Optional.")]
    pub model: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct OrchStopArgs {
    #[schemars(description = "\"now\": stop all workers at once. \"graceful\": start no new job and let the running workers finish.")]
    pub mode: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct OrchCleanupArgs {
    #[schemars(description = "The run name.")]
    pub run: String,
}

/// Runs an orch_* tool on a blocking thread: the tools start git and node.
async fn blocking<F: FnOnce() -> String + Send + 'static>(f: F) -> String {
    tokio::task::spawn_blocking(f).await.unwrap_or_else(|e| format!("error: {e}"))
}

#[tool_router]
impl AgentTools {
    pub fn new(caller: String, shared: Shared) -> Self {
        Self { caller, shared }
    }

    #[tool(description = "List all agent sessions in this multiplexer: number, id, parent (the session that started this one by a handoff), provider, status (starting, busy, idle, exited) and queued prompts. Your own session has \"you\": true.")]
    fn list_sessions(&self) -> String {
        let m = self.shared.lock().unwrap();
        let list: Vec<serde_json::Value> = m
            .list()
            .into_iter()
            .map(|s| {
                let mut v = serde_json::to_value(&s).unwrap_or_default();
                v["you"] = serde_json::Value::Bool(s.id == self.caller);
                v
            })
            .collect();
        serde_json::to_string_pretty(&list).unwrap_or_default()
    }

    #[tool(description = "Send a task or prompt to a different agent session. The prompt waits in a queue until the target agent is idle, then the multiplexer types it into the agent. Use list_sessions to find the target.")]
    fn send_to_session(&self, Parameters(a): Parameters<SendArgs>) -> String {
        let mut m = self.shared.lock().unwrap();
        let Some(index) = m.resolve(&a.target, Some(&self.caller)) else {
            return format!("error: no session matches `{}`. Use list_sessions.", a.target);
        };
        if m.sessions[index].id == self.caller {
            return "error: the target is your own session.".into();
        }
        if m.sessions[index].read_only {
            return format!("error: session {} is a read-only viewer. It cannot take prompts.", index + 1);
        }
        let from = m
            .index_of(&self.caller)
            .map(|i| format!("session {} ({})", i + 1, m.sessions[i].provider.display_name()))
            .unwrap_or_else(|| "a different session".into());
        let app = m.app.clone();
        let prompt = format!("[{app}] Task from {from}:\n{}", a.prompt);
        m.enqueue(index, prompt);
        let s = &m.sessions[index];
        let msg = format!(
            "Queued for session {} ({}, status {}). It will receive the prompt when it is idle.",
            index + 1,
            s.provider.display_name(),
            s.status().as_str()
        );
        m.notify(format!("{from} sent a task to session {}", index + 1));
        msg
    }

    #[tool(description = "Read the last lines of the screen and scrollback of a different agent session, as plain text.")]
    fn read_session_output(&self, Parameters(a): Parameters<ReadArgs>) -> String {
        let m = self.shared.lock().unwrap();
        match m.resolve(&a.target, Some(&self.caller)) {
            Some(i) => m.sessions[i].output_text(a.lines.unwrap_or(80).clamp(1, 2000)),
            None => format!("error: no session matches `{}`.", a.target),
        }
    }

    #[tool(description = "Give the handoff summary of your session. Use this tool only after a HANDOFF REQUEST from the multiplexer.")]
    fn submit_handoff(&self, Parameters(a): Parameters<HandoffArgs>) -> String {
        let mut m = self.shared.lock().unwrap();
        match m.submit_handoff(&self.caller, a.summary) {
            Ok(msg) => msg,
            Err(e) => format!("error: {e}"),
        }
    }

    #[tool(
        description = "Give the implementation plan of your session to the user. The user examines it and sends it to an agent that implements it. Use this tool after a PLAN REQUEST from the multiplexer, or when the user tells you to give your plan. Do not implement the plan after this call.",
        annotations(read_only_hint = true)
    )]
    fn submit_plan(&self, Parameters(a): Parameters<PlanArgs>) -> String {
        let mut m = self.shared.lock().unwrap();
        match m.submit_plan(&self.caller, a.plan) {
            Ok(msg) => msg,
            Err(e) => format!("error: {e}"),
        }
    }

    #[tool(description = "Start a worker: a new agent session that does one task in your folder. You get a WORKER REPORT prompt with the result and a git snapshot when the worker finishes. Then give the user a report of the changes.")]
    fn start_worker(&self, Parameters(a): Parameters<WorkerArgs>) -> String {
        let mut m = self.shared.lock().unwrap();
        let Some(index) = m.index_of(&self.caller) else {
            return "error: your session does not exist.".into();
        };
        let provider = a.provider.unwrap_or_else(|| m.sessions[index].provider.name.clone());
        match m.start_worker(index, &provider, a.task, false) {
            Ok(id) => format!(
                "Worker {id} started. You will get a WORKER REPORT prompt when it finishes. \
                 Use list_workers or read_session_output (target \"{id}\") to see the progress."
            ),
            Err(e) => format!("error: {e:#}"),
        }
    }

    #[tool(description = "List the workers that your session started: id, provider, task, state (running, reporting, done), session status and elapsed seconds.")]
    fn list_workers(&self) -> String {
        let m = self.shared.lock().unwrap();
        serde_json::to_string_pretty(&m.workers_of(&self.caller)).unwrap_or_default()
    }

    #[tool(description = "Orchestrator sessions only. Check a plan of tasks with a dry run, then start the run: local models do the tasks in git worktrees, and the results merge into orch/<run>/main. You get a RUN REPORT prompt when the run ends.")]
    async fn orch_run(&self, Parameters(a): Parameters<OrchRunArgs>) -> String {
        let (s, c) = (self.shared.clone(), self.caller.clone());
        blocking(move || crate::orch::tool_run(&s, &c, a.plan)).await
    }

    #[tool(description = "Orchestrator sessions only. The state of the current run: the loaded model, each task with its state, attempts and peak tokens, and the final check.", annotations(read_only_hint = true))]
    async fn orch_status(&self) -> String {
        let (s, c) = (self.shared.clone(), self.caller.clone());
        blocking(move || crate::orch::tool_status(&s, &c)).await
    }

    #[tool(description = "Orchestrator sessions only. Stop the current run: mode \"now\" or \"graceful\".")]
    async fn orch_stop(&self, Parameters(a): Parameters<OrchStopArgs>) -> String {
        let (s, c) = (self.shared.clone(), self.caller.clone());
        blocking(move || crate::orch::tool_stop(&s, &c, &a.mode)).await
    }

    #[tool(description = "Orchestrator sessions only. Remove the task worktrees and branches of a run that ended. The branch orch/<run>/main stays.")]
    async fn orch_cleanup(&self, Parameters(a): Parameters<OrchCleanupArgs>) -> String {
        let (s, c) = (self.shared.clone(), self.caller.clone());
        blocking(move || crate::orch::tool_cleanup(&s, &c, &a.run)).await
    }

    #[tool(description = "Orchestrator sessions only. The context budget (tokens) of one task, from its level, the files that it reads and its prompt.", annotations(read_only_hint = true))]
    async fn orch_estimate(&self, Parameters(a): Parameters<OrchEstimateArgs>) -> String {
        let (s, c) = (self.shared.clone(), self.caller.clone());
        let args = crate::orch::EstimateArgs { level: a.level, files: a.files.unwrap_or_default(), prompt_text: a.prompt_text, loops: a.loops, model: a.model };
        blocking(move || crate::orch::tool_estimate(&s, &c, args)).await
    }

    #[tool(description = "Give the report of your worker task to the parent session. Use this tool only after a WORKER TASK from the multiplexer.")]
    fn finish_task(&self, Parameters(a): Parameters<FinishArgs>) -> String {
        let mut m = self.shared.lock().unwrap();
        match m.finish_task(&self.caller, a.report) {
            Ok(msg) => msg,
            Err(e) => format!("error: {e}"),
        }
    }
}

#[tool_handler]
impl ServerHandler for AgentTools {
    fn get_info(&self) -> ServerConfig {
        let app = self.shared.lock().map(|m| m.app.clone()).unwrap_or_default();
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_instructions(format!(
            "This server belongs to `{app}`, a terminal multiplexer that runs many AI agent CLIs. \
             Use it to see the other agent sessions, to send tasks to them, and to read their output. \
             Use start_worker to give one task to a new worker session, and list_workers to see its progress."
        ))
    }
}

type Service = Arc<StreamableHttpService<AgentTools, LocalSessionManager>>;

#[derive(Clone)]
struct McpState {
    shared: Shared,
    services: Arc<Mutex<HashMap<String, Service>>>,
}

/// Makes the HTTP router of the MCP server.
pub fn router(shared: Shared) -> Router {
    let state = McpState { shared, services: Arc::new(Mutex::new(HashMap::new())) };
    Router::new()
        .route("/s/{id}/mcp", axum::routing::any(handle))
        .route("/s/{id}/plan-hook", axum::routing::post(plan_hook))
        .with_state(state)
}

/// Receives the JSON of a `PreToolUse` hook from the `hook plan` command. It
/// waits for the decision of the user, then answers with the JSON that the
/// hook prints. An empty answer lets the CLI continue as usual.
async fn plan_hook(State(st): State<McpState>, Path(id): Path<String>, body: String) -> Response {
    let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
    let Some(text) = plan::plan_from_hook(&v) else {
        return String::new().into_response();
    };
    // Release the lock before the wait.
    let rx = match st.shared.lock() {
        Ok(mut m) => m.hook_plan(&id, text),
        Err(_) => return String::new().into_response(),
    };
    let Ok(rx) = rx else {
        return String::new().into_response();
    };
    match tokio::time::timeout(plan::HOOK_WAIT, rx).await {
        Ok(Ok(HookDecision::Deny(reason))) => plan::deny_json(&reason).into_response(),
        _ => String::new().into_response(),
    }
}

async fn handle(State(st): State<McpState>, Path(id): Path<String>, req: Request) -> Response {
    let known = st.shared.lock().map(|m| m.index_of(&id).is_some()).unwrap_or(false);
    if !known {
        return (StatusCode::NOT_FOUND, "unknown session").into_response();
    }
    let service = {
        let mut map = st.services.lock().unwrap();
        map.entry(id.clone())
            .or_insert_with(|| {
                let shared = st.shared.clone();
                let caller = id.clone();
                Arc::new(StreamableHttpService::new(
                    move || Ok(AgentTools::new(caller.clone(), shared.clone())),
                    Arc::new(LocalSessionManager::default()),
                    StreamableHttpServerConfig::default(),
                ))
            })
            .clone()
    };
    service.handle(req).await.map(axum::body::Body::new)
}

/// End-to-end tests: real PTY sessions (`cmd`) and real HTTP calls to the
/// MCP server.
#[cfg(all(test, windows))]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::router;
    use crate::config::Config;
    use crate::manager::{Manager, Shared};
    use crate::plan::PlanState;
    use crate::session::Status;

    const CFG: &str = r#"
idle_ms = 700
[[provider]]
name = "cmd"
command = "cmd"
args = ["/q", "/k", "prompt $G"]
mcp_config = '{"url":"{mcp_url}"}'
[[provider]]
name = "cmd2"
command = "cmd"
args = ["/q", "/k", "prompt $G"]
"#;

    /// Sends one JSON-RPC message and returns the response text and the
    /// MCP session id header.
    async fn post(port: u16, path: &str, sid: Option<&str>, body: &str) -> (String, Option<String>) {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let sid_h = sid.map(|v| format!("mcp-session-id: {v}\r\n")).unwrap_or_default();
        let req = format!(
            "POST {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\n\
             Accept: application/json, text/event-stream\r\nmcp-protocol-version: 2025-06-18\r\n{sid_h}\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(300), s.read(&mut buf)).await {
                Ok(Ok(0)) => break,
                Ok(Ok(n)) => out.extend_from_slice(&buf[..n]),
                Ok(Err(_)) => break,
                Err(_) => {
                    let t = String::from_utf8_lossy(&out);
                    if t.contains("\"result\"") || t.contains("\"error\"") || t.contains(" 202 ") {
                        break;
                    }
                }
            }
        }
        let text = String::from_utf8_lossy(&out).into_owned();
        let sid = text
            .lines()
            .find_map(|l| l.strip_prefix("mcp-session-id: ").map(|v| v.trim().to_string()));
        (text, sid)
    }

    async fn connect(port: u16, path: &str) -> String {
        let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#;
        let (text, sid) = post(port, path, None, init).await;
        assert!(text.contains("serverInfo"), "initialize failed: {text}");
        let sid = sid.expect("no session id");
        post(port, path, Some(&sid), r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).await;
        sid
    }

    async fn call(port: u16, path: &str, sid: &str, tool: &str, args: &str) -> String {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{{"name":"{tool}","arguments":{args}}}}}"#
        );
        post(port, path, Some(sid), &body).await.0
    }

    /// Calls `tick` until `cond` is true or the time ends.
    async fn wait(shared: &Shared, secs: u64, cond: impl Fn(&Manager) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            {
                let mut m = shared.lock().unwrap();
                m.tick();
                if cond(&m) {
                    return true;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        false
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mcp_tools_route_prompts_and_handoffs() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let cfg = Config::parse(CFG).unwrap();
        let shared: Shared =
            Arc::new(Mutex::new(Manager::new("asmtest".into(), cfg, format!("http://127.0.0.1:{port}"))));
        let app = router(shared.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let tmp = std::env::temp_dir().join("asmtest-work");
        std::fs::create_dir_all(&tmp).unwrap();
        {
            let mut m = shared.lock().unwrap();
            m.create("cmd", Some(tmp.clone())).unwrap();
            m.create("cmd2", Some(tmp.clone())).unwrap();
        }
        assert!(
            wait(&shared, 15, |m| m.sessions.iter().all(|s| s.status() == Status::Idle)).await,
            "sessions did not become idle"
        );

        // An unknown session id gets 404.
        let (text, _) = post(port, "/s/nope/mcp", None, "{}").await;
        assert!(text.contains("404"), "{text}");

        let path = "/s/s1/mcp";
        let sid = connect(port, path).await;

        let list = post(port, path, Some(&sid), r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#).await.0;
        for t in [
            "list_sessions",
            "send_to_session",
            "read_session_output",
            "submit_handoff",
            "start_worker",
            "list_workers",
            "finish_task",
            "submit_plan",
            "orch_run",
            "orch_status",
            "orch_stop",
            "orch_cleanup",
            "orch_estimate",
        ] {
            assert!(list.contains(t), "tool {t} is missing: {list}");
        }

        let sessions = call(port, path, &sid, "list_sessions", "{}").await;
        assert!(sessions.contains("s2") && sessions.contains(r#"\"you\": true"#), "{sessions}");

        let sent = call(port, path, &sid, "send_to_session", r#"{"target":"2","prompt":"& echo MARKER_42"}"#).await;
        assert!(sent.contains("Queued for session 2"), "{sent}");

        assert!(
            wait(&shared, 15, |m| m.sessions[1].output_text(50).matches("MARKER_42").count() >= 2).await,
            "the prompt did not run in session 2: {}",
            shared.lock().unwrap().sessions[1].output_text(50)
        );
        let out = call(port, path, &sid, "read_session_output", r#"{"target":"cmd2","lines":20}"#).await;
        assert!(out.contains("MARKER_42"), "{out}");

        // Handoff: session 1 moves to provider cmd2.
        shared.lock().unwrap().start_handoff(0, "cmd2").unwrap();
        let r = call(port, path, &sid, "submit_handoff", r#"{"summary":"echo HANDOFF_OK"}"#).await;
        assert!(r.contains("Summary received"), "{r}");
        assert!(wait(&shared, 5, |m| m.sessions.len() == 3).await, "no new session for the handoff");
        {
            let m = shared.lock().unwrap();
            assert!(m.handoffs.is_empty());
            assert_eq!(m.sessions[2].provider.name, "cmd2");
            assert_eq!(m.sessions[2].parent.as_deref(), Some("s1"));
            let q = m.sessions[2].queue.front().cloned().unwrap_or_default();
            assert!(q.contains("HANDOFF_OK"), "{q}");
            assert!(tmp.join(".asmtest").join("handoff-s1.md").exists());
        }

        // Handoff to an open session: session 1 moves to session 2. No new session starts.
        shared.lock().unwrap().start_handoff_to_session(0, "s2").unwrap();
        assert!(shared.lock().unwrap().start_handoff_to_session(0, "s1").is_err(), "source as target");
        let r = call(port, path, &sid, "submit_handoff", r#"{"summary":"echo HANDOFF_OPEN"}"#).await;
        assert!(r.contains("Summary received"), "{r}");
        assert!(
            wait(&shared, 15, |m| m.sessions[1].output_text(80).contains("HANDOFF_OPEN")).await,
            "the summary did not reach session 2: {}",
            shared.lock().unwrap().sessions[1].output_text(80)
        );
        {
            let m = shared.lock().unwrap();
            assert!(m.handoffs.is_empty());
            assert_eq!(m.sessions.len(), 3, "a new session started");
        }

        // Worker: session 1 starts a worker. The worker gives its report and
        // session 1 gets the WORKER REPORT prompt.
        let selected = shared.lock().unwrap().selected;
        let r = call(port, path, &sid, "start_worker", r#"{"task":"echo WORKER_TASK","provider":"cmd"}"#).await;
        assert!(r.contains("Worker s4 started"), "{r}");
        {
            let m = shared.lock().unwrap();
            assert_eq!(m.sessions.len(), 4);
            assert_eq!(m.sessions[3].parent.as_deref(), Some("s1"));
            assert_eq!(m.selected, selected, "the worker took the focus");
        }
        let list = call(port, path, &sid, "list_workers", "{}").await;
        assert!(list.contains("s4") && list.contains("running"), "{list}");
        let wpath = "/s/s4/mcp";
        let wsid = connect(port, wpath).await;
        let r = call(port, path, &sid, "finish_task", r#"{"report":"x"}"#).await;
        assert!(r.contains("no worker task"), "{r}");
        let r = call(port, wpath, &wsid, "finish_task", r#"{"report":"echo WORKER_DONE"}"#).await;
        assert!(r.contains("Report received"), "{r}");
        assert!(
            wait(&shared, 20, |m| {
                let s = &m.sessions[0];
                s.queue.iter().any(|q| q.contains("WORKER_DONE")) || s.output_text(200).contains("WORKER_DONE")
            })
            .await,
            "the report did not reach session 1"
        );
        {
            let m = shared.lock().unwrap();
            assert_eq!(m.worker("s4").map(|w| w.state), Some(crate::worker::WorkerState::Done));
            assert!(tmp.join(".asmtest").join("worker-s4.md").exists());
        }

        // Plan: a planner session gives its plan with `submit_plan`. The user
        // sends it to a new session and to an open session.
        let planner = shared.lock().unwrap().start_planner("cmd", "echo PLAN_TASK".into(), false).unwrap();
        assert_eq!(planner, "s5");
        {
            let mut m = shared.lock().unwrap();
            let q = m.sessions[4].queue.front().cloned().unwrap_or_default();
            assert!(q.contains("PLAN REQUEST") && q.contains("PLAN_TASK"), "{q}");
            assert!(m.send_plan("s5", "cmd2").is_err(), "a plan in progress was sent");
        }
        let ppath = "/s/s5/mcp";
        let psid = connect(port, ppath).await;
        let r = call(port, ppath, &psid, "submit_plan", r#"{"plan":"echo PLAN_BODY"}"#).await;
        assert!(r.contains("Plan received"), "{r}");
        assert!(
            wait(&shared, 5, |m| m.plan_of("s5").is_some_and(|p| p.state == PlanState::Ready)).await,
            "the plan did not become ready"
        );
        assert!(tmp.join(".asmtest").join("plan-s5.md").exists());
        {
            let mut m = shared.lock().unwrap();
            m.send_plan("s5", "cmd2").unwrap();
            assert_eq!(m.sessions.len(), 6);
            assert_eq!(m.sessions[5].parent.as_deref(), Some("s5"));
            let q = m.sessions[5].queue.front().cloned().unwrap_or_default();
            assert!(q.contains("EXECUTE PLAN") && q.contains("PLAN_BODY"), "{q}");
            assert!(m.send_plan("s5", "session:s5").is_err(), "the planner as target");
            m.send_plan("s5", "session:s2").unwrap();
            assert_eq!(m.sessions.len(), 6, "a new session started");
            assert!(m.sessions[1].queue.iter().any(|q| q.contains("PLAN_BODY")));
        }

        // Plan hook: the hook of session 1 waits until the user sends the plan.
        let hook_url = format!("http://127.0.0.1:{port}/s/s1/plan-hook");
        let hook = |body: &'static str| {
            let url = hook_url.clone();
            tokio::task::spawn_blocking(move || crate::plan::post(&url, body))
        };
        let h = hook(r#"{"tool_name":"ExitPlanMode","tool_input":{"plan":"echo HOOK_PLAN"}}"#);
        assert!(
            wait(&shared, 5, |m| m.plan_of("s1").is_some_and(|p| p.state == PlanState::Ready && p.waiter.is_some()))
                .await,
            "the hook plan did not arrive"
        );
        assert_eq!(shared.lock().unwrap().review_request.as_deref(), Some("s1"));
        shared.lock().unwrap().send_plan("s1", "session:s2").unwrap();
        let out = h.await.unwrap().expect("no hook answer");
        assert!(out.contains("\"deny\"") && out.contains("Do not implement"), "{out}");
        assert!(shared.lock().unwrap().sessions[1].queue.iter().any(|q| q.contains("HOOK_PLAN")));

        // Continue: the hook prints nothing, so the CLI shows its own menu.
        let h = hook(r#"{"tool_input":{"plan":"echo HOOK_PLAN_2"}}"#);
        assert!(
            wait(&shared, 5, |m| m.plan_of("s1").is_some_and(|p| p.state == PlanState::Ready && p.waiter.is_some()))
                .await
        );
        shared.lock().unwrap().continue_plan("s1");
        assert_eq!(h.await.unwrap().as_deref(), Some(""));
        // A hook input without a plan gets an empty answer at once.
        assert_eq!(hook(r#"{"tool_input":{}}"#).await.unwrap().as_deref(), Some(""));
        shared.lock().unwrap().sessions.clear();
    }
}
