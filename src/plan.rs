//! Plan mode. One session (the planner) writes an implementation plan. The
//! user examines the plan, and then sends it to a different session (the
//! executor), which implements it.
//!
//! A plan arrives in one of three ways:
//! 1. The planner calls the MCP tool `submit_plan`.
//! 2. The planner writes the plan to the file `.<name>/plan-<id>.md`.
//! 3. A `PreToolUse` hook of the CLI (for example on `ExitPlanMode` in Claude
//!    Code) runs `<exe> hook plan`. That command sends the plan to the
//!    route `/s/<id>/plan-hook` and waits for the decision of the user.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::oneshot;

/// The maximum time that the plan hook waits for the decision of the user.
pub const HOOK_WAIT: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanState {
    /// The planner writes the plan.
    Planning,
    /// The plan arrived. It waits for the user.
    Ready,
    /// The user sent the plan to an executor.
    Sent,
}

/// The decision of the user that goes back to a waiting plan hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookDecision {
    /// The CLI continues and shows its own approval menu.
    Continue,
    /// The CLI must not implement the plan. The text is the reason.
    Deny(String),
}

#[derive(Debug)]
pub struct PendingPlan {
    /// The session id of the planner.
    pub source_id: String,
    pub source_label: String,
    /// The task of a new planner session. `None` if the plan comes from the
    /// conversation of an open session.
    pub task: Option<String>,
    /// The plan file in the `.<name>/` folder of the working folder.
    pub file: PathBuf,
    pub plan: Option<String>,
    pub state: PlanState,
    /// The plan hook that waits for the decision of the user, if there is one.
    pub waiter: Option<oneshot::Sender<HookDecision>>,
}

impl PendingPlan {
    /// Sends `d` to the waiting plan hook, if there is one.
    pub fn decide(&mut self, d: HookDecision) {
        if let Some(tx) = self.waiter.take() {
            let _ = tx.send(d);
        }
    }
}

/// Returns the text that tells the planner how to give the plan.
fn delivery(app: &str, has_mcp: bool, file: &str) -> String {
    if has_mcp {
        format!(
            "When the plan is complete, call the MCP tool `submit_plan` of the `{app}` MCP server. \
             Give the full plan as the `plan` argument. If that tool is not available, write the plan \
             to the file `{file}`. If the plan mode of your CLI blocks the tool, exit the plan mode, \
             then only call `submit_plan`."
        )
    } else {
        format!("When the plan is complete, write it to the file `{file}`.")
    }
}

/// The rules and the sections of a plan.
const PLAN_RULES: &str = "Do not edit files. Do not run commands that change the project. \
     Examine the code and ask the user questions if the task is not clear. \
     Write an implementation plan in Markdown, with these sections: \
     1) Context: the problem and the result that the user wants. \
     2) Approach: the design that you recommend, and why. \
     3) Files: the files to change or to make, with one line about each. \
     4) Steps: numbered implementation steps. \
     5) Verification: the tests and the commands that prove the change works. \
     6) Risks: known problems and open questions. \
     A different AI agent will implement the plan. That agent cannot see this conversation, \
     so give all the context that it needs.";

/// Returns the first prompt of a new planner session.
pub fn request_prompt_new(app: &str, has_mcp: bool, task: &str, file: &str) -> String {
    format!(
        "[{app}] PLAN REQUEST. Make an implementation plan for the task below. Do not implement it. \
         {PLAN_RULES} {}\n\nTASK:\n{task}",
        delivery(app, has_mcp, file)
    )
}

/// Returns the prompt that asks an open session for a plan from its
/// conversation.
pub fn request_prompt_context(app: &str, has_mcp: bool, file: &str) -> String {
    format!(
        "[{app}] PLAN REQUEST. If you already wrote an implementation plan in this conversation \
         (for example in the plan mode of your CLI), give that plan without changes. If not, make \
         a plan for the work that the user discussed in this conversation. Do not implement the plan. \
         {PLAN_RULES} {}",
        delivery(app, has_mcp, file)
    )
}

/// Returns the prompt that gives an approved plan to the executor.
pub fn execute_prompt(app: &str, planner_label: &str, folder: &str, file: &str, plan: &str) -> String {
    format!(
        "[{app}] EXECUTE PLAN. A different AI agent ({planner_label}) wrote this plan for the folder \
         `{folder}`, and the user approved it. Implement it step by step. Do the verification steps \
         at the end. The plan is also in the file `{file}`.\n\n{plan}"
    )
}

/// Returns the reason that the plan hook gives to the planner CLI when the
/// user sends the plan to a different agent.
pub fn deny_reason(app: &str, target: &str) -> String {
    format!(
        "The user sent this plan to {target} with {app}. Do not implement the plan. \
         Do not change files. Stop and wait for the user."
    )
}

/// Returns the JSON that a `PreToolUse` hook prints to block the tool.
pub fn deny_json(reason: &str) -> String {
    serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        }
    })
    .to_string()
}

/// Gets the plan from the JSON input of a hook. The plan is in
/// `tool_input.plan`. If it is not there, this function reads the file in
/// `tool_input.planFilePath`.
pub fn plan_from_hook(v: &Value) -> Option<String> {
    let input = v.get("tool_input")?;
    if let Some(p) = input.get("plan").and_then(Value::as_str)
        && !p.trim().is_empty()
    {
        return Some(p.to_string());
    }
    let path = ["planFilePath", "plan_file_path"].iter().find_map(|k| input.get(*k).and_then(Value::as_str))?;
    std::fs::read_to_string(path).ok().filter(|t| !t.trim().is_empty())
}

/// Runs the `hook plan` command. A CLI hook starts it. It reads the hook JSON
/// from stdin, sends it to the URL in `url_var` and prints the answer.
///
/// On an error, it prints nothing. Thus the CLI continues as usual.
pub fn run_hook(url_var: &str) {
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return;
    }
    let Ok(url) = std::env::var(url_var) else { return };
    if let Some(body) = post(&url, &input) {
        print!("{body}");
    }
}

/// Sends `body` with HTTP POST to a URL "http://host:port/path" and returns
/// the response body. It uses no TLS and no HTTP library, because the server
/// is always local.
pub fn post(url: &str, body: &str) -> Option<String> {
    let rest = url.strip_prefix("http://")?;
    let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}")))?;
    let mut s = TcpStream::connect(host).ok()?;
    s.set_read_timeout(Some(HOOK_WAIT + Duration::from_secs(30))).ok()?;
    let req = format!(
        "POST {path} HTTP/1.0\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).ok()?;
    let mut out = Vec::new();
    s.read_to_end(&mut out).ok()?;
    let text = String::from_utf8_lossy(&out);
    let (head, body) = text.split_once("\r\n\r\n")?;
    head.starts_with("HTTP/1.").then_some(())?;
    head.split_whitespace().nth(1).filter(|c| *c == "200")?;
    Some(body.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_name_the_tool_file_and_task() {
        let p = request_prompt_new("crew", true, "Add login", "C:/w/.crew/plan-s1.md");
        assert!(p.contains("PLAN REQUEST") && p.contains("submit_plan") && p.contains("`crew` MCP server"));
        assert!(p.contains("C:/w/.crew/plan-s1.md"));
        assert!(p.ends_with("Add login"));
        let p = request_prompt_context("crew", false, "f.md");
        assert!(!p.contains("submit_plan") && p.contains("already wrote"));
        let e = execute_prompt("crew", "Claude Code", "C:/w", "f.md", "PLAN");
        assert!(e.contains("EXECUTE PLAN") && e.contains("`C:/w`") && e.ends_with("PLAN"));
    }

    #[test]
    fn deny_json_blocks_the_tool() {
        let v: Value = serde_json::from_str(&deny_json("why")).unwrap();
        let o = &v["hookSpecificOutput"];
        assert_eq!(o["hookEventName"], "PreToolUse");
        assert_eq!(o["permissionDecision"], "deny");
        assert_eq!(o["permissionDecisionReason"], "why");
    }

    #[test]
    fn reads_the_plan_from_hook_input() {
        let v = serde_json::json!({"tool_name": "ExitPlanMode", "tool_input": {"plan": "# Plan"}});
        assert_eq!(plan_from_hook(&v).as_deref(), Some("# Plan"));

        let file = std::env::temp_dir().join("agent-swarm-plan-hook-test.md");
        std::fs::write(&file, "# From file").unwrap();
        let v = serde_json::json!({"tool_input": {"plan": "", "planFilePath": file.display().to_string()}});
        assert_eq!(plan_from_hook(&v).as_deref(), Some("# From file"));

        assert!(plan_from_hook(&serde_json::json!({"tool_input": {}})).is_none());
        assert!(plan_from_hook(&serde_json::json!({})).is_none());
    }

    #[test]
    fn decide_sends_once() {
        let (tx, mut rx) = oneshot::channel();
        let mut p = PendingPlan {
            source_id: "s1".into(),
            source_label: "x".into(),
            task: None,
            file: PathBuf::new(),
            plan: None,
            state: PlanState::Ready,
            waiter: Some(tx),
        };
        p.decide(HookDecision::Deny("r".into()));
        p.decide(HookDecision::Continue);
        assert_eq!(rx.try_recv().unwrap(), HookDecision::Deny("r".into()));
    }
}
