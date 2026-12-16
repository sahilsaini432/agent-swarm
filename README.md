# agent-swarm

`agent-swarm` is a terminal multiplexer for AI CLI agents. It runs Claude Code, opencode, GitHub Copilot CLI, Qwen Code and other CLIs in one terminal.

- Each open session shows in its own tile, so you see all agents at the same time. The title of a tile shows the number, the status, the folder of the session and the heading that the agent gives to its current task. Click a tile, or use the keys, to focus that session.
- You can send a prompt from one session to a different session.
- Agents can send tasks to other sessions through a local MCP server.
- A handoff moves a session to a different provider. The old agent writes a compact summary of its context, and the new agent continues from that summary.
- A session can start a worker for one task. When the worker finishes, the parent session gets its report and a git snapshot, and tells you about the changes.
- Orchestrator sessions: a cloud agent (Claude Code or Copilot CLI) divides the work, and local models (llama-server + opencode) write the code. Each task of the run shows live in its own read-only tile.
- Plan mode: one session (model) writes an implementation plan. You examine and edit the plan, then send it to a different session (model) that implements it.

```
+--------------------------------+--------------------------------+
|┏ 1 CC ● agent-swarm · Fix la… ┓|┌ 2 OC ●2 api-server · Write… ┐|
|┃ live screen of the focused   ┃|│ live screen of session 2    │|
|┃ agent                        ┃|│                             │|
|┃                              ┃|├ 3 CC ● docs ────────────────┤|
|┃                              ┃|│ live screen of session 3    │|
|┗━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┛|└─────────────────────────────┘|
| agent-swarm  1 claude · Fix layout · busy · E:gent-swarm        |
+-----------------------------------------------------------------+
```

The heading comes from the terminal window title that the agent sets (OSC 0 or OSC 2). Claude Code sets a short heading for each task. If an agent sets no title, the tile shows only the folder.

Status dots: `○` starting, yellow `●` busy, green `●` idle, red `✕` exited. A cyan number shows the queued prompts. A magenta `→` shows a handoff in progress. A blue `⚙` shows a worker that works on its task, and a green `✓` shows a worker that finished. A blue `⚙2` on a parent shows the number of its active workers. A magenta `P` shows a session that writes a plan, and `P✓` shows a plan that waits for your review. A magenta `◆` shows an orchestrator session.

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
| `r` | Rename this session. You edit the name in the status bar. An empty name resets it to the folder of the session |
| `h` | Handoff: move this session to a different provider. A list of the open sessions and the providers opens |
| `u` | Cancel the handoff or discard the plan of this session |
| `w` | Start a worker for one task. This session gets its report |
| `P` | Plan: start a planner session for a task |
| `m` | Plan: ask this session for a plan from its conversation |
| `o` | Plan: examine the plan of this session and send it to an agent |
| `x` | Close this session. The status bar asks for confirmation: `y` = yes, other key = no |
| `z` | Zoom: show only the focused session, at full size. Press `z` again for all tiles. The status bar shows `zoom` |
| `q` | Quit. The status bar asks for confirmation |
| `Ctrl+A` | Send `Ctrl+A` to the agent |
| `?` | Help |

To select the previous or next session without the prefix key, press `Alt+Left` or `Alt+Right`. `Alt+Up`, `Alt+Down`, `Alt+PageUp` and `Alt+PageDown` also work. Left and Up select the previous session. Right and Down select the next session. These keys no longer reach the agent. `Ctrl+Shift+Up` and `Ctrl+Shift+Down` also work, but Windows Terminal uses these keys to scroll by default.

In the prompt box, `Enter` sends the prompt. `Alt+Enter` or `Ctrl+J` adds a new line.

### Prompt delivery

A prompt goes into the queue of the target session. When the target is idle, `agent-swarm` types the prompt into the agent and submits it. "Idle" means that the agent sent no output for `idle_ms` milliseconds.

### Tiles

All sessions show as tiles. There is no sidebar.

- A new session splits the largest tile into two equal parts. The cut goes across the longer side of the tile, so the parts stay easy to read.
- The program splits a tile only if each part is at least 40 columns wide and 10 rows high. If no tile is safe to split, the new session has no tile. The status bar shows the number of hidden sessions. When you select a hidden session (`1`-`9`, `j`/`k`), it takes the tile of the session that had the focus.
- When a session closes, the other part of its split gets the full space.
- The tile with the thick border is the focused session. Keys go to this session. Click a tile to focus it. The mouse wheel scrolls the tile under the pointer.
- If a session that is not focused stops work, the border of its tile becomes yellow and its title shows `!`. The mark goes when you focus the session. The first stop after the agent starts and the redraw after a resize do not set the mark.

### MCP tools for agents

Each session gets its own MCP URL: `http://127.0.0.1:<port>/s/<session id>/mcp`. `agent-swarm` gives this URL to each provider that has an `mcp_config`. The tools are:

| Tool | Function |
|---|---|
| `list_sessions` | Lists all sessions with the folder (`cwd`), the heading (`title`) and the parent session of each. Your own session has `"you": true`. |
| `send_to_session(target, prompt)` | Puts a task on the queue of a different session. |
| `read_session_output(target, lines)` | Returns the last lines of the screen of a different session. |
| `submit_handoff(summary)` | The source agent gives its summary during a handoff. |
| `start_worker(task, provider?)` | Starts a worker session for one task in your folder. The default provider is your own provider. |
| `list_workers` | Lists your workers with their state (`running`, `reporting`, `done`) and session status. |
| `finish_task(report)` | The worker gives its report to the parent session. |
| `submit_plan(plan)` | The planner gives its implementation plan. The user examines it and sends it to an agent. |
| `orch_run(plan)`, `orch_status`, `orch_stop(mode)`, `orch_cleanup(run)`, `orch_estimate(level, ...)` | Only for orchestrator sessions. See [Orchestrator sessions](#orchestrator-sessions). |

A `target` is a session number (`"2"`), a session id (`"s3"`) or a provider name (`"opencode"`).

Example prompt for Claude Code: "Use list_sessions. Then send the opencode session a task to write tests for `src/parser.rs`."

### Handoff

1. Press `Ctrl+A`, then `h`. A mini-grid shows the tiles as small boxes with the session number and the provider icon. A row of `+ provider` boxes shows below the tiles.
   Select the target with a click, with `Alt+Arrows` (or the plain arrow keys, which move in space), with `1-9`, or with `j` / `k`. Press `Enter` to start and `Esc` to cancel.
   The box of the source session is dim. 2. `agent-swarm` asks the current agent for a summary. The summary has these parts: goal, decisions, files, current state, open tasks and next step.
3. The agent calls `submit_handoff`. If the agent has no MCP, it writes the summary to `.agent-swarm/handoff-<id>.md` in the working folder.
4. `agent-swarm` starts the new provider in the same folder and sends it the summary.
5. The new session appears under the old session in the nav bar, indented with a `└` mark. A handoff of a handoff indents one level more.
6. The old session stays open. Close it with `Ctrl+A x`. A child whose parent closes keeps its place in the nav bar.

If no summary arrives in 5 minutes, the handoff stops.

### Workers

1. Start a worker in one of these two ways:
   - Ask the agent, for example: "Start a worker that writes tests for `src/parser.rs`." The agent calls `start_worker`.
   - Press `Ctrl+A`, then `w`. Select the provider, then type the task.
2. `agent-swarm` starts the worker in the folder of the parent. The worker appears under the parent in the nav bar.
3. `agent-swarm` records `git status --short` and `git diff --stat` before the task.
4. The worker does the task. Then it calls `finish_task`. If the agent has no MCP, it writes the report to `.agent-swarm/worker-<id>.md`.
5. `agent-swarm` records the git snapshot again. It sends a WORKER REPORT prompt with the report and the two snapshots to the parent.
6. The parent examines the changes and gives you a report of the changes.

The parent can use `list_workers` and `read_session_output` to see the progress. If the worker session closes before it gives a report, the parent gets a report that says this. The worker uses the same folder as the parent, so the two agents can change the same files.

### Plan mode

A planner writes a plan. It does not change files. You examine the plan, then send it to an executor: a new session of any provider, or an open session.

Start a plan in one of these three ways:

1. **New planner.** Press `Ctrl+A`, then `P`. Select the provider, then type the task. The planner starts in the folder of the current session, with the `plan_args` of its provider. For Claude Code, `plan_args` starts the native plan mode (`--permission-mode plan`).
2. **Open session.** Press `Ctrl+A`, then `m`. The agent writes a plan from its conversation. If the agent already wrote a plan (for example in the plan mode of its CLI), it gives that plan without changes.
3. **Claude Code approval hook.** Start a normal Claude Code session and switch it to plan mode (`Shift+Tab`). When Claude finishes the plan, `agent-swarm` opens its review before the approval menu of Claude. No key is necessary.

The planner gives the plan with `submit_plan`. If the agent has no MCP, it writes the plan to `.agent-swarm/plan-<id>.md`. The plan file is always in that folder.

**Review.** When a plan is ready, press `Ctrl+A`, then `o`. The review lists:

- `Continue in <CLI>`: only for the approval hook. The CLI shows its own approval menu.
- each open session and each provider: send the plan to it. A new session starts in the folder of the planner and appears under the planner in the nav bar.
- `Open the plan file in the default editor`: edit the plan. Save it, then select the executor. `agent-swarm` reads the file again before it sends the plan.
- `Discard the plan`.

The executor gets an EXECUTE PLAN prompt with the plan. If you send a plan from the approval hook, Claude gets the message that the plan went to a different agent, and it does not implement the plan. `Esc` in the review of the approval hook is the same as `Continue`. The hook waits for 10 minutes at most.

**Without the hook.** If you use the plan mode of a CLI without the hook, do not approve the plan in the CLI. Approval makes the agent implement the plan in the same session. Select the option that keeps the plan mode (in Claude Code, "No, keep planning"), then press `Ctrl+A`, then `m`.

### Orchestrator sessions

An orchestrator session plans the work, and local models write the code. It uses the orchestrator skill (`E:/Projects/orchestrator`, installed with `node install.js`): `scheduler.js` loads the models in llama-server, runs opencode workers in git worktrees, verifies, merges and runs the fix loop.

1. Press `Ctrl+A`, then `n`. Select `◆ Orchestrator session · Claude Code` or `◆ Orchestrator session · GitHub Copilot CLI`. Only providers with `orchestrator = true` show.
2. The session starts with the `orch_args` of its provider. These args block the file edit tools of the CLI. Then the session gets the instructions from `prompt_file` as its first prompt.
3. Give the session a task. The agent reads the repo, divides the work, estimates the budgets (`orch_estimate`) and starts the run (`orch_run`).
4. One read-only tile opens for each task, under the orchestrator session. It shows the live work of the worker: text, tool calls, steps, verify and merge. The tile title shows the task, the job type (`new`, `fix`, `analysis`, `escalate`), the model, the tokens and the state. You cannot type into these tiles.
5. The status bar shows an `ORCH` badge for the orchestrator session and its task tiles, for example `run ra · 2/5 merged · 1 running · Q38-27B`.
6. When the run ends, the session gets a RUN REPORT prompt: the tasks, the final check and the diff stat of `orch/<run>/main`. The task tiles close. The agent reviews the diff and gives you the merge command. Only you merge. Nothing is pushed.

The folder must be a git repo. The run state is in `.orchestrator/` (excluded from git). A new run moves the state of the earlier run to `.orchestrator/runs/<run>/`.

**Stop.** Ask the agent to stop the run (`orch_stop`). If you close the orchestrator session, its run stops too. If you quit with an active run, `agent-swarm` stops the run first and waits up to 30 seconds. The scheduler stops its workers and its llama-server.

Config (`[orchestrator]` table):

```toml
[orchestrator]
scripts = "~/.claude/skills/orchestrator/scripts"
prompt_file = "~/.claude/skills/orchestrator/orchestrator-prompt.md"
node = "node"
port = 8092        # the llama-server port of the runs. Do not use a port of another server.
env = {}           # extra env vars for the scripts

[[provider]]
name = "claude"
orchestrator = true
orch_args = ["--disallowedTools", "Edit,Write,NotebookEdit,Bash(git push:*)"]
```

**Note:** The Copilot flags in the default config (`--deny-tool write`) are not tested. Examine `copilot --help` before you use them.

## Config

The first run writes the default config. To find the file, run `agent-swarm --print-config-path`. On Windows, the path is `%APPDATA%\agent-swarm\config\config.toml`.

```toml
prefix = "ctrl-a"
idle_ms = 1500

[[provider]]
name = "claude"              # the key for the CLI and for MCP targets
label = "Claude Code"
icon = "CC"                  # 1-2 characters for the tile title
color = "#d97757"
command = "claude"           # found on PATH; a .cmd file also works
args = []
env = {}
mcp_config = '{"mcpServers":{"{app}":{"type":"http","url":"{mcp_url}"}}}'
mcp_args = ["--mcp-config", "{mcp_config_file}"]
mcp_env = {}
plan_args = ["--permission-mode", "plan"]  # extra args for a planner session
hook_settings = '...'        # JSON settings with the plan hook (see the default config)
hook_args = ["--settings", "{hook_settings_file}"]
submit = "\\r"               # the bytes that submit a prompt
idle_ms = 0                  # 0 = use the global value
```

Orchestrator fields: `orchestrator = true` adds an orchestrator session of the provider to the "new session" list, and `orch_args` are its extra args. See [Orchestrator sessions](#orchestrator-sessions).

Placeholders: `{app}`, `{session_id}`, `{mcp_url}`, `{mcp_config_file}`, `{hook_settings_file}` and `{exe}` (the path of `agent-swarm`, with `/` as the separator). `agent-swarm` writes the expanded `mcp_config` to `{mcp_config_file}` and the expanded `hook_settings` to `{hook_settings_file}` before it starts the session.

The plan hook is a `PreToolUse` hook on `ExitPlanMode` that runs `"{exe}" --name {app} hook plan`. That command sends the plan to `agent-swarm` and prints the decision of the user. Any CLI with a similar hook can use it.

**Note:** The first run writes the default config. An older config file does not get the new fields `plan_args`, `hook_settings` and `hook_args`. Copy them from the default config: rename your file, start `agent-swarm` once (it writes a new default config), then merge the two files.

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
- An agent gets mouse events only in the focused tile, and only if the agent asks for them. If not, the mouse selects and copies text.
