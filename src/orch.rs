//! Orchestrator sessions. A cloud agent (Claude Code or Copilot CLI) plans
//! and divides the work. Local models (llama-server + opencode workers) write
//! the code. The Node scripts of the orchestrator skill do the run.

use anyhow::{Context, Result};

use crate::config::OrchConfig;

/// Returns the first prompt of an orchestrator session: one line that names
/// the MCP server, then the instructions from `prompt_file`.
pub fn first_prompt(app: &str, cfg: &OrchConfig) -> Result<String> {
    let path = cfg.prompt_path();
    let text = std::fs::read_to_string(&path).with_context(|| {
        format!(
            "cannot read the orchestrator instructions `{}`. Install the orchestrator skill (node install.js), or set `prompt_file` in [orchestrator]",
            path.display()
        )
    })?;
    Ok(format!(
        "[{app}] This is an orchestrator session. The `orch_*` tools are in the MCP server `{app}`.\n\n{}",
        text.trim()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_prompt_reads_the_file_or_names_it_in_the_error() {
        let dir = std::env::temp_dir().join(format!("orch-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("p.md");
        std::fs::write(&file, "# ORCHESTRATOR SESSION\n\nRules.\n").unwrap();
        let cfg = OrchConfig { prompt_file: file.display().to_string(), ..OrchConfig::default() };
        let p = first_prompt("crew", &cfg).unwrap();
        assert!(p.starts_with("[crew] This is an orchestrator session."));
        assert!(p.ends_with("# ORCHESTRATOR SESSION\n\nRules."));
        let missing = OrchConfig { prompt_file: dir.join("none.md").display().to_string(), ..OrchConfig::default() };
        let e = format!("{:#}", first_prompt("crew", &missing).unwrap_err());
        assert!(e.contains("none.md") && e.contains("install.js"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
