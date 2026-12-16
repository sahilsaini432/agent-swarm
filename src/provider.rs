//! The definition of one AI CLI provider (for example Claude Code).

use std::collections::BTreeMap;

use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Provider {
    /// Short unique key, for example "claude". Agents use it as a target.
    pub name: String,
    /// The text for the UI, for example "Claude Code".
    #[serde(default)]
    pub label: String,
    /// One or two characters that the tile title shows.
    #[serde(default)]
    pub icon: String,
    /// The color of the icon and the focused tile border: a ratatui color name or "#rrggbb".
    #[serde(default = "default_color")]
    pub color: String,
    /// The program to start.
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// The JSON that the program reads as its MCP config. If it is empty, the
    /// session gets no MCP server. Placeholders: see `expand`.
    #[serde(default)]
    pub mcp_config: String,
    /// Extra args that give the MCP config to the program.
    #[serde(default)]
    pub mcp_args: Vec<String>,
    /// Extra env vars that give the MCP config to the program.
    #[serde(default)]
    pub mcp_env: BTreeMap<String, String>,
    /// The bytes that submit a prompt. Escapes `\r`, `\n`, `\t`, `\e` are allowed.
    #[serde(default = "default_submit")]
    pub submit: String,
    /// Milliseconds without output before the session is "idle".
    /// If 0, the global value applies.
    #[serde(default)]
    pub idle_ms: u64,
    /// Extra args for a planner session. They start the native plan mode of
    /// the CLI, for example `["--permission-mode", "plan"]` for Claude Code.
    #[serde(default)]
    pub plan_args: Vec<String>,
    /// The JSON settings that give hooks to the program, for example the
    /// plan hook. If it is empty, the session gets no hook settings.
    #[serde(default)]
    pub hook_settings: String,
    /// Extra args that give the hook settings file to the program.
    #[serde(default)]
    pub hook_args: Vec<String>,
    /// If true, the "new session" list offers an orchestrator session of
    /// this provider. Use it only for cloud CLIs (Claude Code, Copilot CLI).
    #[serde(default)]
    pub orchestrator: bool,
    /// Extra args for an orchestrator session. They block the file edit tools
    /// of the CLI, because only the local workers write product code.
    #[serde(default)]
    pub orch_args: Vec<String>,
}

fn default_color() -> String {
    "white".into()
}

fn default_submit() -> String {
    "\\r".into()
}

/// Values for the placeholders in provider fields.
pub struct Vars<'a> {
    pub app: &'a str,
    pub session_id: &'a str,
    pub mcp_url: &'a str,
    pub mcp_config_file: &'a str,
    pub hook_settings_file: &'a str,
    /// The path of this program, with `/` as the separator.
    pub exe: &'a str,
}

/// Replaces `{app}`, `{session_id}`, `{mcp_url}`, `{mcp_config_file}`,
/// `{hook_settings_file}` and `{exe}`.
pub fn expand(s: &str, v: &Vars) -> String {
    s.replace("{app}", v.app)
        .replace("{session_id}", v.session_id)
        .replace("{mcp_url}", v.mcp_url)
        .replace("{mcp_config_file}", v.mcp_config_file)
        .replace("{hook_settings_file}", v.hook_settings_file)
        .replace("{exe}", v.exe)
}

/// Returns the path of this program with `/` as the separator. The path goes
/// into JSON and shell commands, where a `\` is an escape character.
pub fn exe_path() -> String {
    std::env::current_exe().map(|p| p.display().to_string().replace('\\', "/")).unwrap_or_default()
}

/// Converts the escapes in `submit` to bytes.
pub fn unescape(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            let mut b = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
            continue;
        }
        match chars.next() {
            Some('r') => out.push(b'\r'),
            Some('n') => out.push(b'\n'),
            Some('t') => out.push(b'\t'),
            Some('e') => out.push(0x1b),
            Some('\\') => out.push(b'\\'),
            Some(o) => {
                out.push(b'\\');
                let mut b = [0u8; 4];
                out.extend_from_slice(o.encode_utf8(&mut b).as_bytes());
            }
            None => out.push(b'\\'),
        }
    }
    out
}

impl Provider {
    pub fn display_name(&self) -> &str {
        if self.label.is_empty() { &self.name } else { &self.label }
    }

    pub fn icon_text(&self) -> String {
        if self.icon.is_empty() {
            self.name.chars().take(2).collect::<String>().to_uppercase()
        } else {
            self.icon.chars().take(2).collect()
        }
    }

    pub fn has_mcp(&self) -> bool {
        !self.mcp_config.trim().is_empty()
    }

    pub fn has_hooks(&self) -> bool {
        !self.hook_settings.trim().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_replaces_all_placeholders() {
        let v = Vars {
            app: "crew",
            session_id: "s1",
            mcp_url: "http://x/mcp",
            mcp_config_file: "C:\\t\\m.json",
            hook_settings_file: "h.json",
            exe: "C:/bin/crew.exe",
        };
        let out = expand("{app}|{session_id}|{mcp_url}|@{mcp_config_file}|{hook_settings_file}|{exe}", &v);
        assert_eq!(out, "crew|s1|http://x/mcp|@C:\\t\\m.json|h.json|C:/bin/crew.exe");
    }

    #[test]
    fn unescape_handles_escapes() {
        assert_eq!(unescape("\\r"), b"\r");
        assert_eq!(unescape("a\\e\\n"), b"a\x1b\n");
        assert_eq!(unescape("\\q"), b"\\q");
    }
}
