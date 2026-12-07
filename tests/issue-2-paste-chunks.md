# Issue 2 — Fix split Ctrl+V pastes on Windows · Manual Test Plan

> **Prerequisites**
> - Windows machine with the Rust toolchain.
> - Windows Terminal installed, with a Git Bash tab (`bash.exe` profile). The paste split only happens there.
> - The `claude` CLI (Claude Code) is installed and on `PATH`.
> - Run the app inside the Git Bash tab, not in a plain PowerShell tab.

---

## Setup

```powershell
cd E:\Projects\agent-swarm
cargo build --release
```

To run the app for the tests below:

```powershell
cargo run --release -- claude
```

Wait until the Claude Code session starts and shows its prompt.

To make a long text to paste, open any text file with many lines, for example:

```powershell
# about 200 lines
powershell -command "1..200 | ForEach-Object { \"line $_\" }" | clip
```

The text is now on the clipboard.

---

## Test 1 — Ctrl+V paste of about 200 lines (happy path)

| Step | Action | Expected |
|------|--------|----------|
| 1 | Put about 200 lines on the clipboard (see Setup). | Clipboard holds the text. |
| 2 | In the running Claude Code session, press `Ctrl+V`. | The paste is inserted. |
| 3 | Look at the chip in the Claude Code input. | One chip: `[Pasted text #1 +N lines]`. |

**Verify:** There is exactly one chip. There is no second `[Pasted text]` chip and no loose text after it. `N` is about 200.

---

## Test 2 — Right-click paste (same text)

| Step | Action | Expected |
|------|--------|----------|
| 1 | With the same 200-line text on the clipboard, right-click in the Claude Code session. | The paste is inserted. |
| 2 | Look at the chip. | One chip: `[Pasted text #1 +N lines]`. |

**Verify:** The result matches Test 1. One chip, no split, no loose text.

---

## Test 3 — Usual typing keeps its response time

| Step | Action | Expected |
|------|--------|----------|
| 1 | Type a normal short sentence, a few words, in the Claude Code session. | Each key appears as you type. |
| 2 | Press `Enter`. | The prompt is sent. |

**Verify:** The keys respond as fast as before. There is no new pause between keys. The chunk wait only adds delay to a run of 8 or more plain characters.

---

## Test 4 — Regression: a paste longer than 8192 characters no longer splits

| Step | Action | Expected |
|------|--------|----------|
| 1 | Put text longer than 8192 characters on the clipboard, for example about 2000 lines. | Clipboard holds the text. |
| 2 | Press `Ctrl+V` in the Claude Code session. | The paste is inserted. |
| 3 | Look at the chip. | One chip: `[Pasted text #1 +N lines]`. |

**Verify:** One chip. Before this fix, a paste over 8192 characters was cut at the 8192-event cap and arrived as two pastes.

To make about 2000 lines:

```powershell
powershell -command "1..2000 | ForEach-Object { \"line $_\" }" | clip
```

---

## Test 5 — Regression: a short string under 8 characters is not a paste

| Step | Action | Expected |
|------|--------|----------|
| 1 | Type a short word of fewer than 8 characters, for example `hi`. | The keys are sent as keys. |
| 2 | Look at the Claude Code input. | The text appears as typed keys, not as a `[Pasted text]` chip. |

**Verify:** No paste chip. Only a run of 8 or more plain characters in one batch becomes a paste.

---

## Test 6 — Regression: the automated gates still pass

| Step | Action | Expected |
|------|--------|----------|
| 1 | `cargo test` | `test result: ok. 43 passed; 0 failed`. |
| 2 | `cargo clippy --all-targets` | No warnings. |

**Verify:** The five new `paste_tail` tests pass and no other test regressed.

---

## Diagnostic — if the split stays

If Test 1 or Test 4 still shows a split:

1. In `src/app.rs`, change `PASTE_GAP` from 50 ms to 100 ms.
2. Rebuild and rerun Test 1.
3. Examine the log at `%TEMP%\agent-swarm\agent-swarm.log`.
4. Add a `tracing::debug!` of the batch size in the read loop in `run` if the log does not show the split point.

---

## Checklist (acceptance criteria from the issue)

- [ ] `cargo test` and `cargo clippy --all-targets` pass.
- [ ] `cargo run --release -- claude` runs in Windows Terminal (Git Bash tab).
- [ ] Copy a text of approx. 200 lines, press `Ctrl+V`, and expect one `[Pasted text #1 +N lines]` chip.
- [ ] Paste the same text again with right-click, and expect the same result.
- [ ] Type usual text and press Enter, and expect no change in the response time of keys.
- [ ] If the split stays, set `PASTE_GAP` to 100 ms and examine `%TEMP%\agent-swarm\agent-swarm.log` with a `tracing::debug!` of the batch size.

### Code changes (from the issue)

- [ ] `PASTE_GAP` (50 ms) and `PASTE_MAX_WAIT` (2 s) added next to `PASTE_RUN_MIN`.
- [ ] `paste_tail` counts the plain char events at the end of the batch; it skips key `Release` events and does not count them.
- [ ] The read loop in `run` waits for the next chunk and the 8192 cap is removed.
- [ ] The run scan in `handle_batch` skips key `Release` events; `plain_char` is unchanged.
- [ ] The doc comment of `handle_batch` tells about the chunk wait (STE).
- [ ] Unit tests for `paste_tail`: empty batch, typed chars < 8, a run that ends with Enter, a run with a `Release` event inside, a run that ends with a non-char key (result 0).
