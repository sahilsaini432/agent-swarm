//! Worker sessions. A parent session gives one task to a new session of the
//! same or a different provider. The worker uses the folder of the parent.
//!
//! The worker gives a report to the MCP tool `finish_task`, or it writes the
//! report to a file. Then the manager sends the report and a git snapshot of
//! the folder to the parent. The parent then tells the user about the changes.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

/// The maximum number of bytes of each git output in a snapshot.
const GIT_LIMIT: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerState {
    /// The worker does its task.
    Running,
    /// The report arrived. The manager waits for the git snapshot.
    Reporting,
    /// The parent received the report.
    Done,
}

impl WorkerState {
    pub fn as_str(self) -> &'static str {
        match self {
            WorkerState::Running => "running",
            WorkerState::Reporting => "reporting",
            WorkerState::Done => "done",
        }
    }
}

/// The time of a git snapshot: before the task starts or after it ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Before,
    After,
}

#[derive(Debug)]
pub struct Worker {
    /// The session id of the worker.
    pub id: String,
    /// The session id of the parent.
    pub parent_id: String,
    pub provider_label: String,
    pub task: String,
    /// The working folder of the parent and the worker.
    pub cwd: PathBuf,
    /// The report file in the `.<name>/` folder of the working folder.
    pub file: PathBuf,
    pub started: Instant,
    pub report: Option<String>,
    pub before: Option<String>,
    pub after: Option<String>,
    pub state: WorkerState,
}

/// Returns the first prompt for the worker agent.
pub fn task_prompt(app: &str, has_mcp: bool, parent_label: &str, task: &str, file: &str) -> String {
    let delivery = if has_mcp {
        format!(
            "When the task is complete, call the MCP tool `finish_task` of the `{app}` MCP server. \
             Give the full report as the `report` argument. If that tool is not available, write the \
             report to the file `{file}`."
        )
    } else {
        format!("When the task is complete, write the report to the file `{file}`.")
    };
    format!(
        "[{app}] WORKER TASK from a parent session ({parent_label}). The parent works in this folder too. \
         Do only this task. Do not commit. When you are done, write a short report in Markdown, \
         with these sections: 1) Result: what you did. 2) Files changed: one line about each file. \
         3) Tests: what you ran and the result. 4) Open problems. {delivery}\n\nTASK:\n{task}"
    )
}

/// Returns the prompt that gives the result of a worker to the parent.
pub fn report_prompt(
    app: &str,
    worker_label: &str,
    worker_id: &str,
    task: &str,
    report: &str,
    before: &str,
    after: &str,
) -> String {
    format!(
        "[{app}] WORKER REPORT. Worker {worker_id} ({worker_label}) finished its task. \
         Examine the changes, then give the user a short report of the changes. \
         The git snapshot from before the task can contain changes that the worker did not make.\n\n\
         TASK:\n{task}\n\nREPORT OF THE WORKER:\n{report}\n\n\
         GIT BEFORE THE TASK:\n{before}\n\nGIT AFTER THE TASK:\n{after}"
    )
}

/// Returns the output of `git status --short` and `git diff --stat` in `cwd`.
/// This function starts processes. Do not call it while the manager lock is held.
pub fn git_snapshot(cwd: &Path) -> String {
    let run = |args: &[&str]| -> Option<String> {
        let out = Command::new("git").args(args).current_dir(cwd).output().ok()?;
        out.status.success().then(|| cut(&String::from_utf8_lossy(&out.stdout), GIT_LIMIT))
    };
    let Some(status) = run(&["status", "--short"]) else {
        return "(not a git repository)".into();
    };
    let stat = run(&["diff", "--stat"]).unwrap_or_default();
    let status = if status.trim().is_empty() { "(no changes)".to_string() } else { status };
    format!("$ git status --short\n{status}\n$ git diff --stat\n{stat}")
}

/// Cuts `text` to at most `max` bytes at a character boundary.
fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n... (cut)", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_name_the_tool_file_and_task() {
        let p = task_prompt("crew", true, "Claude Code", "Add tests", "C:/w/.crew/worker-s2.md");
        assert!(p.contains("finish_task"));
        assert!(p.contains("`crew` MCP server"));
        assert!(p.contains("C:/w/.crew/worker-s2.md"));
        assert!(p.ends_with("Add tests"));
        let p = task_prompt("crew", false, "Claude Code", "Add tests", "f.md");
        assert!(!p.contains("finish_task"));
        let r = report_prompt("crew", "opencode", "s2", "Add tests", "REPORT", "B", "A");
        assert!(r.contains("WORKER REPORT") && r.contains("s2") && r.contains("REPORT"));
        assert!(r.ends_with("A"));
    }

    #[test]
    fn cut_keeps_char_boundaries() {
        assert_eq!(cut("abc", 10), "abc");
        assert!(cut("日本語", 4).starts_with("日"));
    }
}
