//! Moves the work of one session to a session with a different provider.
//!
//! The source agent writes a compacted summary of its context. It gives the
//! summary to the MCP tool `submit_handoff`, or it writes the summary to a
//! file. Then the manager starts the target provider and sends the summary.

use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The maximum time that a handoff waits for the summary.
pub const TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug)]
pub struct PendingHandoff {
    pub source_id: String,
    pub source_label: String,
    pub target_provider: String,
    /// The id of an open target session. If `None`, a new session starts.
    pub target_session: Option<String>,
    pub file: PathBuf,
    pub started: Instant,
    pub summary: Option<String>,
}

/// Returns the prompt that tells the source agent to write the summary.
pub fn request_prompt(app: &str, has_mcp: bool, target_label: &str, file: &str) -> String {
    let delivery = if has_mcp {
        format!(
            "When the summary is complete, call the MCP tool `submit_handoff` of the `{app}` MCP server. \
             Give the full summary as the `summary` argument. If that tool is not available, write the \
             summary to the file `{file}`."
        )
    } else {
        format!("When the summary is complete, write it to the file `{file}`.")
    };
    format!(
        "[{app}] HANDOFF REQUEST. The user moves this work to a different AI agent ({target_label}). \
         That agent cannot see this conversation. Write a compact summary of this session for that agent, \
         in Markdown, with these sections: \
         1) Goal: what the user wants. \
         2) Decisions: the important decisions and the reasons for them. \
         3) Files: the files that you changed or that are important, with one line about each. \
         4) Current state: what works now and what does not. \
         5) Open tasks: the work that is not done, and known problems. \
         6) Next step: the first thing the new agent must do. \
         Keep the summary shorter than 600 words. Do not do other work. {delivery}"
    )
}

/// Returns the first prompt for the target agent.
pub fn continue_prompt(app: &str, source_label: &str, summary: &str) -> String {
    format!(
        "[{app}] You continue work that a different AI agent ({source_label}) started in this folder. \
         Its handoff summary follows. Read it, examine the files that it names, then continue with the \
         next step.\n\n{summary}"
    )
}

/// Returns the prompt for an open target session. That session can work in a
/// different folder, so the prompt names the folder of the source session.
pub fn continue_prompt_open(app: &str, source_label: &str, folder: &str, summary: &str) -> String {
    format!(
        "[{app}] You receive work from a different AI agent ({source_label}). That agent worked in the \
         folder `{folder}`. Its handoff summary follows. Read it, examine the files that it names, then \
         continue with the next step.\n\n{summary}"
    )
}

impl PendingHandoff {
    pub fn timed_out(&self) -> bool {
        self.summary.is_none() && self.started.elapsed() > TIMEOUT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_name_the_tool_and_file() {
        let p = request_prompt("crew", true, "opencode", "C:/w/.crew/handoff-1.md");
        assert!(p.contains("submit_handoff"));
        assert!(p.contains("`crew` MCP server"));
        assert!(p.contains("C:/w/.crew/handoff-1.md"));
        let p = request_prompt("crew", false, "opencode", "f.md");
        assert!(!p.contains("submit_handoff"));
        let c = continue_prompt("crew", "Claude Code", "SUMMARY");
        assert!(c.ends_with("SUMMARY"));
        let o = continue_prompt_open("crew", "Claude Code", "C:/w", "SUMMARY");
        assert!(o.contains("`C:/w`"));
        assert!(o.ends_with("SUMMARY"));
    }
}
