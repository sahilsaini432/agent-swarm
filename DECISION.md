## Issue #1 — Replace popups with inline input
_Branch: why-popup · 2026-12-01_

**Decisions**
- **Text editing:** new `TextInput` type with byte cursor, `wrap` and `view` — one type for sidebar, status bar and prompt bar · `src/textinput.rs`
- **Modes:** add `Rename`, `Prompt` and `Pick`. `Palette` keeps only the provider lists and the plan review · `src/app.rs`
- **Pick keys:** `session:<id>` for sessions, provider name for new handoff targets — same key scheme as the old palette, so `Manager` calls do not change · `src/app.rs`
- **Pick hit areas:** sidebar draw saves `pick_hits` (rect, item index). Mouse in Pick mode uses only these and ignores all other clicks, so `m.selected` cannot change during a pick · `src/ui/sidebar.rs`
- **Prompt bar:** drawn over the bottom of the pane, top border only, hint on its last row · `src/ui/prompt.rs`
- **Cursor:** drawn as a reversed cell. The agent cursor is hidden in Rename and Prompt modes · `src/ui/pane.rs`
- **Confirm:** message moves to the status bar. Key logic is unchanged · `src/ui/status.rs`
- **Paste:** the paste-run detection in `handle_batch` also runs in Rename and Prompt modes · `src/app.rs`

**During implementation**
- **Status badge for tasks:** `WORKER` and `PLAN` badges for the task prompts — the issue lists badges only for the other modes · `src/ui/status.rs`

- **Unit tests kept:** the `textinput` tests stay in the repo — the issue lists them as part of the design · `src/textinput.rs`

**Out of scope**
- Help, plan review and provider lists stay popups (as the issue says).
