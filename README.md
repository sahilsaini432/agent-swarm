# agent-swarm

`agent-swarm` is a terminal multiplexer for AI CLI agents. It runs Claude Code, opencode, GitHub Copilot CLI, Qwen Code and other CLIs in one terminal.

- A nav bar on the left shows one entry for each open session. Each entry shows the folder of the session and the heading that the agent gives to its current task. Click an entry, or use the keys, to view that session.
- You can send a prompt from one session to a different session.
- Agents can send tasks to other sessions through a local MCP server.
- A handoff moves a session to a different provider. The old agent writes a compact summary of its context, and the new agent continues from that summary.

```
+----------------------------+--------------------------------+
| 1CC ●  agent-swarm         |                                |
|   Fix sidebar layout       |  live screen of the selected   |
|                            |  agent                         |
|▌2OC ●2 api-server          |                                |
|   Write parser tests       |                                |
|                            |                                |
|  + new                     |                                |
+----------------------------+--------------------------------+
| agent-swarm  2 opencode · Write parser tests · idle · E:pi-server |
+-------------------------------------------------------------+
```

The heading comes from the terminal window title that the agent sets (OSC 0 or OSC 2). Claude Code sets a short heading for each task. If an agent sets no title, the entry shows the provider name. Press `Ctrl+A`, then `b`, to change between the wide sidebar and a compact sidebar with icons only.

Status dots: `○` starting, yellow `●` busy, green `●` idle, red `✕` exited. A cyan number shows the queued prompts. A magenta `→` shows a handoff in progress.

## Install

You need Rust (stable). On Windows, you also need the MSVC C++ build tools.

```powershell
./scripts/install.ps1                # installs agent-swarm.exe into $CARGO_HOME\bin
./scripts/install.ps1 -Name crew     # installs the same program as crew.exe
```

```sh
./scripts/install.sh --name crew --dir ~/bin
```

To run it without an install, use `cargo run --release -- claude opencode`.

## Use

```
agent-swarm                     # opens the "new session" palette
agent-swarm claude opencode     # starts these providers
agent-swarm --list-providers
agent-swarm --print-config-path
```

All keys go to the selected agent. To give a command to `agent-swarm`, press the prefix key (`Ctrl+A`), then one of these keys:

| Key | Action |
|---|---|
| `n` | New session |
| `1`-`9` | Select a session |
| `j` / `k` | Next / previous session |
| `s` | Send a prompt to a different session |
| `r` | Rename this session. An empty name resets it to the heading of the agent |
| `h` | Handoff: move this session to a different provider |
| `u` | Cancel the handoff of this session |
| `x` | Close this session |
| `b` | Show or hide the folder and heading in the sidebar |
| `q` | Quit |
| `Ctrl+A` | Send `Ctrl+A` to the agent |
| `?` | Help |

In the prompt box, `Enter` sends the prompt. `Alt+Enter` or `Ctrl+J` adds a new line.

### Prompt delivery

A prompt goes into the queue of the target session. When the target is idle, `agent-swarm` types the prompt into the agent and submits it. "Idle" means that the agent sent no output for `idle_ms` milliseconds.

### MCP tools for agents

Each session gets its own MCP URL: `http://127.0.0.1:<port>/s/<session id>/mcp`. `agent-swarm` gives this URL to each provider that has an `mcp_config`. The tools are:

| Tool | Function |
|---|---|
| `list_sessions` | Lists all sessions with the folder (`cwd`) and the heading (`title`) of each. Your own session has `"you": true`. |
| `send_to_session(target, prompt)` | Puts a task on the queue of a different session. |
| `read_session_output(target, lines)` | Returns the last lines of the screen of a different session. |
| `submit_handoff(summary)` | The source agent gives its summary during a handoff. |

A `target` is a session number (`"2"`), a session id (`"s3"`) or a provider name (`"opencode"`).

Example prompt for Claude Code: "Use list_sessions. Then send the opencode session a task to write tests for `src/parser.rs`."

### Handoff

1. Press `Ctrl+A`, then `h`, then select the target provider.
2. `agent-swarm` asks the current agent for a summary. The summary has these parts: goal, decisions, files, current state, open tasks and next step.
3. The agent calls `submit_handoff`. If the agent has no MCP, it writes the summary to `.agent-swarm/handoff-<id>.md` in the working folder.
4. `agent-swarm` starts the new provider in the same folder and sends it the summary.
5. The old session stays open. Close it with `Ctrl+A x`.

If no summary arrives in 5 minutes, the handoff stops.

## Config

The first run writes the default config. To find the file, run `agent-swarm --print-config-path`. On Windows, the path is `%APPDATA%\agent-swarm\config\config.toml`.

```toml
prefix = "ctrl-a"
idle_ms = 1500

[[provider]]
name = "claude"              # the key for the CLI and for MCP targets
label = "Claude Code"
icon = "CC"                  # 1-2 characters for the sidebar
color = "#d97757"
command = "claude"           # found on PATH; a .cmd file also works
args = []
env = {}
mcp_config = '{"mcpServers":{"{app}":{"type":"http","url":"{mcp_url}"}}}'
mcp_args = ["--mcp-config", "{mcp_config_file}"]
mcp_env = {}
submit = "\\r"               # the bytes that submit a prompt
idle_ms = 0                  # 0 = use the global value
```

Placeholders: `{app}`, `{session_id}`, `{mcp_url}` and `{mcp_config_file}`. `agent-swarm` writes the expanded `mcp_config` to `{mcp_config_file}` before it starts the session.

To add a provider, add a `[[provider]]` block. No code change is necessary. If you do not know how a CLI loads MCP servers, set `mcp_config = ""`. The keybind routing still works.

**Caution:** CLI flags change between versions. If an agent does not show the `agent-swarm` MCP server, examine `<cli> --help` and correct `mcp_args` or `mcp_env`.

| Provider | How it gets the MCP config |
|---|---|
| Claude Code | `--mcp-config <file>` |
| opencode | env var `OPENCODE_CONFIG=<file>` (examined: `opencode mcp list` shows "connected") |
| GitHub Copilot CLI | `--additional-mcp-config @<file>` |
| Qwen Code | No flag. Add the server to `.qwen/settings.json` by hand. |

## Command name

The default name is `agent-swarm`. You can change it. The name controls the help text, the config folder, the MCP server name, the handoff folder (`.<name>/`) and the env vars (`<NAME>_SESSION_ID`, `<NAME>_MCP_URL`).

The program uses the first name that it finds in this list:

1. The `--name <name>` flag.
2. The env var `AGENT_SWARM_NAME` when the program runs.
3. The env var `AGENT_SWARM_NAME` when the program was built (`install.ps1 -Name` sets it).
4. The file name of the binary. For example, if you rename `agent-swarm.exe` to `pack.exe`, the name is `pack`.

## Development

```powershell
cargo test      # unit tests and an end-to-end test (real cmd sessions + MCP over HTTP)
cargo clippy --all-targets
```

Logs go to `%TEMP%\<name>\<name>.log`, because the TUI uses the terminal.

## Known limits

- The idle detection uses the time since the last output. If an agent animates its screen when it waits, it stays "busy". Set a larger `idle_ms` for that provider, or a smaller one for a fast agent.
- `read_session_output` reads the screen and the scrollback of the terminal emulator. It cannot read a full-screen TUI history that the agent itself scrolls.
- The heading is only as good as the window title of the agent. Some CLIs set no title, or set only their own name.
- The mouse is used for the sidebar. Agents do not get mouse events.
