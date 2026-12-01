//! The local MCP server. Agents use it to see the other sessions, to send
//! tasks to them and to give a handoff summary.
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

#[tool_router]
impl AgentTools {
    pub fn new(caller: String, shared: Shared) -> Self {
        Self { caller, shared }
    }

    #[tool(description = "List all agent sessions in this multiplexer: number, id, provider, status (starting, busy, idle, exited) and queued prompts. Your own session has \"you\": true.")]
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
}

#[tool_handler]
impl ServerHandler for AgentTools {
    fn get_info(&self) -> ServerConfig {
        let app = self.shared.lock().map(|m| m.app.clone()).unwrap_or_default();
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_instructions(format!(
            "This server belongs to `{app}`, a terminal multiplexer that runs many AI agent CLIs. \
             Use it to see the other agent sessions, to send tasks to them, and to read their output."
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
    Router::new().route("/s/{id}/mcp", axum::routing::any(handle)).with_state(state)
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
        for t in ["list_sessions", "send_to_session", "read_session_output", "submit_handoff"] {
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
        shared.lock().unwrap().sessions.clear();
    }
}
