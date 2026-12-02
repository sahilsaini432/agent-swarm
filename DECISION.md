## Issue #2 — Fix split Ctrl+V pastes on Windows
_Branch: issue-2 · 2026-12-02_

**Decisions**
- **Chunk wait:** the read loop in `run` waits up to `PASTE_GAP` (50 ms) for the next chunk when the batch tail is a run of 8+ plain keys; the total wait is capped by `PASTE_MAX_WAIT` (2 s) — a paste arrives in chunks with a gap, so one batch holds the whole paste · `src/app.rs`
- **`paste_tail`:** new fn; it counts the plain char events at the end of the batch; it skips key `Release` events and does not count them · `src/app.rs`
- **Run scan:** the run scan in `handle_batch` also skips key `Release` events, so a release record does not break a paste run; `plain_char` stays unchanged · `src/app.rs`
- **Run length:** the run length still uses `end - i`; a skipped `Release` event counts in the length but not in the text — the issue prescribes skipping in the scan, not a new count · `src/app.rs`
- **8192 cap removed:** `PASTE_MAX_WAIT` is now the bound on batch growth — a long paste no longer splits · `src/app.rs`

**During implementation**
- **Test Release events:** crossterm 0.29 has no `with_kind` method; the test helper builds `KeyEvent` from its public fields, with `state: KeyEventState::NONE` · `src/app.rs` `mod tests`

**Out of scope**
- `on_paste` and `input::paste_bytes` stay unchanged — the fix is at the batch boundary only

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
