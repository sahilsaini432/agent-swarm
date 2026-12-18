//! Reads the config file. If the file does not exist, writes the defaults.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::provider::Provider;

/// The default config. It is also the documentation of the config format.
pub const DEFAULT_CONFIG: &str = r##"# Config for the AI CLI multiplexer.
# Placeholders in provider fields:
#   {app}             the command name of this program
#   {session_id}      the id of the session
#   {mcp_url}         the URL of the MCP server for this session
#   {mcp_config_file} the file that holds the expanded `mcp_config`
#   {hook_settings_file} the file that holds the expanded `hook_settings`
#   {exe}             the path of this program, with / as the separator
#
# Plan mode fields:
#   plan_args      extra args for a planner session (the native plan mode of the CLI)
#   hook_settings  JSON settings with a hook that sends a finished plan to this program
#   hook_args      extra args that give the hook settings file to the CLI
#
# Orchestrator fields:
#   orchestrator   true = the "new session" list offers an orchestrator session of this provider
#   orch_args      extra args for an orchestrator session (they block the file edit tools)

# The key that starts a command. Format: "ctrl-<letter>".
prefix = "ctrl-a"

# Milliseconds without output before a session is "idle".
idle_ms = 1500

# Orchestrator sessions. The cloud agent divides the work, and local models
# (llama-server + opencode) write the code. See the orchestrator skill.
[orchestrator]
# The folder of scheduler.js and tail-worker.js. "~" is the home folder.
scripts = "~/.claude/skills/orchestrator/scripts"
# The instructions that an orchestrator session gets as its first prompt.
prompt_file = "~/.claude/skills/orchestrator/orchestrator-prompt.md"
# The program that runs the scripts.
node = "node"
# The llama-server port for runs from this program. Use a port that no other server uses.
port = 8092
# Extra env vars for the scripts (optional), for example:
# env = { ORCH_LLAMA_SERVER = "C:/llama/llama-server.exe" }

[[provider]]
name = "claude"
label = "Claude Code"
icon = "CC"
color = "#d97757"
command = "claude"
mcp_config = '{"mcpServers":{"{app}":{"type":"http","url":"{mcp_url}"}}}'
mcp_args = ["--mcp-config", "{mcp_config_file}"]
plan_args = ["--permission-mode", "plan"]
# When Claude finishes a plan (ExitPlanMode), this hook asks the user in the
# multiplexer: continue in Claude, or send the plan to a different agent.
hook_settings = '{"hooks":{"PreToolUse":[{"matcher":"ExitPlanMode","hooks":[{"type":"command","command":"\"{exe}\" --name {app} hook plan","timeout":600}]}]}}'
hook_args = ["--settings", "{hook_settings_file}"]
orchestrator = true
orch_args = ["--disallowedTools", "Edit,Write,NotebookEdit,Bash(git push:*)"]

[[provider]]
name = "opencode"
label = "opencode"
icon = "OC"
color = "#7dd3fc"
command = "opencode"
mcp_config = '{"$schema":"https://opencode.ai/config.json","mcp":{"{app}":{"type":"remote","url":"{mcp_url}","enabled":true}}}'
mcp_env = { OPENCODE_CONFIG = "{mcp_config_file}" }

[[provider]]
name = "copilot"
label = "GitHub Copilot CLI"
icon = "GH"
color = "#a78bfa"
command = "copilot"
mcp_config = '{"mcpServers":{"{app}":{"type":"http","url":"{mcp_url}","tools":["*"]}}}'
mcp_args = ["--additional-mcp-config", "@{mcp_config_file}"]
orchestrator = true
# Not tested: examine `copilot --help` and correct these flags if necessary.
orch_args = ["--deny-tool", "write", "--deny-tool", "shell(git push)"]

[[provider]]
name = "qwen"
label = "Qwen Code"
icon = "QW"
color = "#facc15"
# A .cmd file (npm install) is also correct: it starts through cmd.exe.
command = "qwen"
# Qwen Code reads MCP servers only from its settings.json. Add this server
# there by hand, or leave this empty. The keybind routing works without MCP.
mcp_config = ""

[[provider]]
name = "shell"
label = "PowerShell"
icon = "PS"
color = "gray"
command = "pwsh"
args = ["-NoLogo"]

[[provider]]
name = "gitbash"
label = "Git Bash"
icon = "GB"
color = "green"
# Use the full path. On Windows, a bare "bash" can start WSL instead.
# Change the path if Git for Windows is in another folder.
command = 'C:\Program Files\Git\bin\bash.exe'
args = ["--login", "-i"]
"##;

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    #[serde(default = "default_prefix")]
    pub prefix: String,
    #[serde(default = "default_idle")]
    pub idle_ms: u64,
    #[serde(default, rename = "provider")]
    pub providers: Vec<Provider>,
    #[serde(default)]
    pub orchestrator: OrchConfig,
}

/// The `[orchestrator]` table: where the orchestrator scripts are.
#[derive(Debug, Clone, Deserialize)]
pub struct OrchConfig {
    #[serde(default = "default_orch_scripts")]
    pub scripts: String,
    #[serde(default = "default_orch_prompt")]
    pub prompt_file: String,
    #[serde(default = "default_node")]
    pub node: String,
    #[serde(default = "default_orch_port")]
    pub port: u16,
    /// Extra env vars for the scripts, for example `ORCH_LLAMA_SERVER`.
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
}

impl Default for OrchConfig {
    fn default() -> Self {
        Self {
            scripts: default_orch_scripts(),
            prompt_file: default_orch_prompt(),
            node: default_node(),
            port: default_orch_port(),
            env: Default::default(),
        }
    }
}

impl OrchConfig {
    pub fn scripts_dir(&self) -> PathBuf {
        expand_home(&self.scripts)
    }

    pub fn prompt_path(&self) -> PathBuf {
        expand_home(&self.prompt_file)
    }
}

fn default_orch_scripts() -> String {
    "~/.claude/skills/orchestrator/scripts".into()
}

fn default_orch_prompt() -> String {
    "~/.claude/skills/orchestrator/orchestrator-prompt.md".into()
}

fn default_node() -> String {
    "node".into()
}

fn default_orch_port() -> u16 {
    8092
}

/// Replaces a "~" at the start of a path with the home folder.
pub fn expand_home(path: &str) -> PathBuf {
    let home = || directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf());
    if path == "~" {
        return home().unwrap_or_default();
    }
    match (path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")), home()) {
        (Some(rest), Some(h)) => h.join(rest),
        _ => PathBuf::from(path),
    }
}

fn default_prefix() -> String {
    "ctrl-a".into()
}

fn default_idle() -> u64 {
    1500
}

impl Config {
    pub fn parse(text: &str) -> Result<Self> {
        let cfg: Config = toml::from_str(text).context("config file is not valid TOML")?;
        Ok(cfg)
    }

    pub fn provider(&self, name: &str) -> Option<&Provider> {
        self.providers
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name) || p.label.eq_ignore_ascii_case(name))
    }

    /// Returns the control byte of the prefix key, for example 0x01 for "ctrl-a".
    pub fn prefix_char(&self) -> char {
        parse_prefix(&self.prefix).unwrap_or('a')
    }
}

/// Parses "ctrl-<letter>" and returns the letter.
pub fn parse_prefix(s: &str) -> Option<char> {
    let rest = s.trim().to_ascii_lowercase();
    let rest = rest.strip_prefix("ctrl-").or_else(|| rest.strip_prefix("ctrl+"))?.to_string();
    let mut c = rest.chars();
    match (c.next(), c.next()) {
        (Some(ch), None) if ch.is_ascii_lowercase() => Some(ch),
        _ => None,
    }
}

/// Returns the default config path for the app name.
pub fn default_path(app: &str) -> PathBuf {
    directories::ProjectDirs::from("", "", app)
        .map(|d| d.config_dir().join("config.toml"))
        .unwrap_or_else(|| PathBuf::from(format!("{app}.toml")))
}

/// Loads the config. If the file does not exist, it writes the defaults first.
pub fn load(path: &Path) -> Result<Config> {
    if !path.exists() {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("cannot make {}", dir.display()))?;
        }
        std::fs::write(path, DEFAULT_CONFIG)
            .with_context(|| format!("cannot write {}", path.display()))?;
    }
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    Config::parse(&text).with_context(|| format!("error in {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_parses() {
        let cfg = Config::parse(DEFAULT_CONFIG).unwrap();
        assert_eq!(cfg.prefix_char(), 'a');
        assert!(cfg.provider("claude").unwrap().has_mcp());
        assert!(!cfg.provider("qwen").unwrap().has_mcp());
        assert_eq!(cfg.provider("Claude Code").unwrap().name, "claude");
        assert_eq!(cfg.provider("Git Bash").unwrap().name, "gitbash");
        assert!(!cfg.provider("gitbash").unwrap().has_mcp());
        assert_eq!(cfg.provider("opencode").unwrap().mcp_env["OPENCODE_CONFIG"], "{mcp_config_file}");
        let claude = cfg.provider("claude").unwrap();
        assert_eq!(claude.plan_args, ["--permission-mode", "plan"]);
        assert!(claude.has_hooks() && !cfg.provider("opencode").unwrap().has_hooks());
        // The hook settings must be valid JSON after the expansion.
        let v = crate::provider::Vars {
            app: "crew",
            session_id: "s1",
            mcp_url: "",
            mcp_config_file: "",
            hook_settings_file: "",
            exe: "C:/Program Files/crew/crew.exe",
        };
        let json: serde_json::Value =
            serde_json::from_str(&crate::provider::expand(&claude.hook_settings, &v)).unwrap();
        let cmd = &json["hooks"]["PreToolUse"][0]["hooks"][0]["command"];
        assert_eq!(cmd, "\"C:/Program Files/crew/crew.exe\" --name crew hook plan");
        // Only the cloud CLIs are orchestrator candidates.
        let orch: Vec<_> = cfg.providers.iter().filter(|p| p.orchestrator).map(|p| p.name.as_str()).collect();
        assert_eq!(orch, ["claude", "copilot"]);
        assert_eq!(claude.orch_args[0], "--disallowedTools");
        assert_eq!(cfg.orchestrator.port, 8092);
        assert!(cfg.orchestrator.scripts_dir().ends_with(".claude/skills/orchestrator/scripts"));
    }

    #[test]
    fn orchestrator_table_is_optional_and_home_expands() {
        let cfg = Config::parse("[[provider]]\nname = \"x\"\ncommand = \"x\"\n").unwrap();
        assert_eq!(cfg.orchestrator.node, "node");
        assert!(!cfg.providers[0].orchestrator);
        let home = directories::BaseDirs::new().unwrap().home_dir().to_path_buf();
        assert_eq!(expand_home("~/a/b"), home.join("a/b"));
        assert_eq!(expand_home("~"), home);
        assert_eq!(expand_home("C:/x"), PathBuf::from("C:/x"));
    }

    #[test]
    fn prefix_parse() {
        assert_eq!(parse_prefix("ctrl-b"), Some('b'));
        assert_eq!(parse_prefix("Ctrl+Q"), Some('q'));
        assert_eq!(parse_prefix("alt-a"), None);
        assert_eq!(parse_prefix("ctrl-ab"), None);
    }
}
