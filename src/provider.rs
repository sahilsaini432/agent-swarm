//! The definition of one AI CLI provider (for example Claude Code).

use std::collections::BTreeMap;

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct Provider {
    /// Short unique key, for example "claude". Agents use it as a target.
    pub name: String,
    /// The text for the UI, for example "Claude Code".
    #[serde(default)]
    pub label: String,
    /// One or two characters that the sidebar shows.
    #[serde(default)]
    pub icon: String,
    /// The sidebar color: a ratatui color name or "#rrggbb".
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
}

/// Replaces `{app}`, `{session_id}`, `{mcp_url}` and `{mcp_config_file}`.
pub fn expand(s: &str, v: &Vars) -> String {
    s.replace("{app}", v.app)
        .replace("{session_id}", v.session_id)
        .replace("{mcp_url}", v.mcp_url)
        .replace("{mcp_config_file}", v.mcp_config_file)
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_replaces_all_placeholders() {
        let v = Vars { app: "crew", session_id: "s1", mcp_url: "http://x/mcp", mcp_config_file: "C:\\t\\m.json" };
        let out = expand("{app}|{session_id}|{mcp_url}|@{mcp_config_file}", &v);
        assert_eq!(out, "crew|s1|http://x/mcp|@C:\\t\\m.json");
    }

    #[test]
    fn unescape_handles_escapes() {
        assert_eq!(unescape("\\r"), b"\r");
        assert_eq!(unescape("a\\e\\n"), b"a\x1b\n");
        assert_eq!(unescape("\\q"), b"\\q");
    }
}
