# Session Changelog — 2026-12-31

All changes below are **uncommitted** in the working tree (~3,100 insertions across 17 modified files + new files). This note is a review guide for a cloud-model bug review tomorrow.

---

## 1. Clickable File Paths (ChatPanel.svelte + Tauri config)

**What:** Filesystem paths in chat messages (inline code, fenced code blocks, plain text) are now clickable and open in the system file manager.

**Changes:**
- `src/lib/components/ChatPanel.svelte`
  - `FILE_PATH_RE` (~line 89): regex extended with a `~\/[A-Za-z0-9._\-\/]+` alternative for home-relative paths.
  - `linkifyFilePaths` (~line 91): wraps matches in `<code class="file-path-link">`.
  - `openFilePath` (~lines 127–150): expands `~` via `api.getHomeDir()`; on failure pushes an error-role message bubble ("Could not open folder ...").
  - `onMessagesClick` (~line 152): delegated click handler.
  - marked code renderer (~lines 47–70): **skips hljs highlighting** for unlabeled fenced blocks whose trimmed content matches `FILE_PATH_RE` — hljs `highlightAuto` shatters bare paths into token spans, breaking the linkifier. Plain escaped HTML is emitted instead.
  - CSS (~line 3747): `.file-path-link { cursor: pointer; }` for code/pre contexts (pointer-hand hover).
- `src-tauri/capabilities/default.json`: `opener:allow-open-path` changed to object form with explicit scope: `$HOME/**`, `/tmp/**`, `/usr/**`, `/var/**`, `/etc/**`, `/opt/**`, `/srv/**`.
- `src-tauri/tauri.conf.json`: `plugins.opener.requireLiteralLeadingDot: false` (needed for `**` to match dot-dirs like `.local`).

**Review focus:** regex over-matching (URLs, version strings), `~` expansion edge cases, error-bubble message shape, XSS safety of the plain-HTML code path.

---

## 2. Sudo Password Card (flow_runner + chat_tools + ChatPanel)

**What:** When a `run_command` tool call invokes sudo, the run pauses and shows the user a 🔑 password card. The password goes only to the spawned `sudo -S` child's stdin — never into agent-visible results or logs.

**Changes:**
- `src-tauri/src/flow_runner/mod.rs`
  - `command_needs_sudo` (~line 566): conservative whitespace-token scan.
  - `SUDO_REQUESTS` waiter map + `resolve_sudo_request` Tauri command (~lines 575–620): resolve-once semantics; `None` = rejection.
  - `PromptKind::SudoRequest` + Drop arm.
  - `run_command_with_optional_sudo` (~line 2619): non-sudo path byte-identical to before; sudo path runs `sudo -S -p '' <cmd>` with password piped to stdin, pipe dropped after.
  - `format_command_output` (~line 2670): shared output formatting.
  - `sudo_gate` (~line 2698): emits `chat://sudo-request/{sid}` with the full command (never the password), waits for notify+cancel; BLOCKED on cancel/reject.
  - Gates at 3 dispatch sites: step runner (~4652 pre-change numbering), diagnose runner (~6288), and `chat_sudo_gate` in chat_tools (~260). Plan runner skipped (no run_command there).
  - `execute_tool`'s run_command arm calls `run_command_with_optional_sudo(&cmd, None)`.
- `src-tauri/src/lib.rs`: `resolve_sudo_request` registered (~line 231).
- `src/lib/api/tauri.js`: `resolveSudoRequest` (~line 157).
- `src/lib/components/ChatPanel.svelte`: `sudoRequests` state (~791), listeners in both chat and flow modes (~1886, ~2013), 🔑 card with password input via `bind:this` (`sudoInputEls`) — value read once from the DOM at submit, never stored in reactive state; Enter-to-submit; Approve/Cancel; cleanup wiring. CSS ~4599.
- 5 new tests.

**Review focus:** password leakage paths (logs, events, agent-visible strings), resolve-once race conditions, cancel/reject handling, `sudo -S` stdin pipe lifetime, the DOM-read-at-submit pattern.

**NOT yet manually tested with a real sudo command.**

---

## 3. Loop Prevention System (flow_runner + chat_tools) — the big one

**What:** A multi-layer anti-looping system, gated on the `loop_prevention` setting (Settings, default off). Applies to every flow node type (step/test/review/plan/diagnose) AND regular chat.

### 3a. Existing LoopGuard (extended this session)
- `LoopGuard` (~line 1633, now `pub(crate)`): `observe` fires on 3rd identical call (tool name + args fingerprint); `detect_cycle` fires on 2–5 length cycles × 3 reps; `after_interruption` resets and increments.
- `LOOP_REPEAT_LIMIT = 3`, `LOOP_MAX_INTERRUPTIONS = 3` (raised from 2 this session).

### 3b. Hard tool-call cap (new)
- `NODE_TOOL_CALL_CAP = 50` (~line 1655): per-node (and per-chat-turn) total tool-call cap when loop prevention is on.
- Hitting the cap does **not** stop the run: a redirect notice is injected (`tool_call_cap_notice`, ~line 1850) and the counter resets, giving the node a fresh chance.
- Chat: `CHAT_TOOL_CALL_CAP = 50` in `src-tauri/src/chat_tools/mod.rs` (~line 36) with `call_cap_reached`; the per-call increment moved to the top of the tool loop (~line 605).

### 3c. Degenerate text detection (new)
- `DegenerateTextGuard` (~line 1740): fed each streamed content fragment; fires when the same short fragment (≤ `DEGENERATE_MAX_FRAGMENT_LEN = 40` chars, trimmed + lowercased) arrives `DEGENERATE_FRAGMENT_LIMIT = 6` times in a row. Long/empty fragments reset the streak.
- Wired into the delta-accumulation loops of: step runner (~4304), diagnose runner (~6184), finish step (~4966), chat_tools (~497). On fire: interrupt the round, inject `degenerate_text_notice` (~line 1862), reset guard, complete the interrupted tool batch.

### 3d. Kill-and-respawn escalation (new)
- After `LOOP_MAX_INTERRUPTIONS` (3) redirect attempts, the looping agent is killed: conversation reset to a snapshot (`initial_messages`, taken at node start — includes test-node repo binding), round counters/budgets/guards reset, and a fresh agent spawns seeded with `respawn_notice` (~line 1873).
- `extract_last_progress` (~line 1900): before discarding, scans the conversation backwards for the last substantive (non-empty, non-degenerate) assistant message, truncated to ~2000 chars keeping the tail. `is_degenerate_tail` (~line 1930) detects word-run (≥4) and 2-word-phrase (≥3) repetition in the last 200 chars.
- The respawn brief explicitly states the fresh agent has **full tool access** — the only prohibition is calling the same tool with the same arguments repeatedly or cycling the same sequence. Wording tests lock this in.
- Wired at all 6 flow-runner sites (step ×2, plan ×2, diagnose ×2) + 2 chat_tools sites.

### 3e. Chat loop prevention (new this session)
- `src-tauri/src/chat_tools/mod.rs`: `loop_prevention` setting check (~418), LoopGuard instance, `loop_notice` injection at loop head (~433), observe/detect_cycle after each executed call with "🔁 Loop detected" activity lines, cap + respawn as above.

**Review focus:**
- Snapshot correctness: `initial_messages` cloned at the right point in each runner (step runner re-clones after test-node repo binding).
- Counter resets on respawn: `round`, `max_tool_rounds`, `total_calls`, `confirmed` (diagnose), `budget` (plan), both guards.
- `complete_interrupted_tool_batch` called exactly once per interruption path (double-call safety verified by test).
- Degenerate guard fragment semantics: streaming fragments are small; the 6× limit on ≤40-char fragments should not fire on normal prose — but review the normalization (trim + lowercase) and the "long fragment resets streak" behavior.
- `is_degenerate_tail` false positives on legitimate text (e.g., "the the" in quoted material).
- Plan runner uses `*messages = initial_messages.clone()` (borrowed slice) vs runners owning `messages` — verify no stale-borrow issues.
- The old `CHAT_TOOL_CALL_CAP` block (~line 566) and the new per-call `NODE_TOOL_CALL_CAP` block (~line 605) coexist — check they don't double-count or conflict.

---

## 4. Tests

- **257 passing** (baseline was 220 before this session; +5 sudo, +2 chat loop, +7 degenerate/cap, +23 progress-extraction/edge-case/respawn).
- 40 tests in `flow_runner::loop_prevention_tests` covering: repeat detection, cycle detection, degenerate text (including single-char, empty, alternating, case-mixing), progress extraction (degenerate-tail skip, truncation, char-boundary safety), respawn brief wording, interruption escalation, empty-message edge cases.
- Run: `cd src-tauri && cargo test`. Frontend: `npm run build` from repo root.

---

## 5. Other Files Touched (context for reviewer)

- `src-tauri/src/session/mod.rs`, `src-tauri/src/tools/*`, `src/lib/components/AgentCanvas.svelte`, `BrowserSetup.svelte`, `ServerPanel.svelte`, `StatusBar.svelte`, `src/routes/+page.svelte`, `README.md` — earlier-session changes (browser setup, screenshot, PDF export, image store) also uncommitted in the same tree.
- New untracked files: `src-tauri/src/chat_tools/`, `src-tauri/src/tools/image_store.rs`, `src-tauri/src/tools/pdf.rs`, `scripts/pdf-export.mjs`.
- `sudo-command-design.md` and `chat-tools-design.md` are completed design docs, safe to delete.

---

## 6. Known Gaps / Not Yet Done

- Sudo flow not manually tested with a real command.
- Loop prevention not manually tested end-to-end (unit-tested only).
- A strict A→B→A→B alternation with *different* args never fires (by design — fingerprint includes args); same-args alternation fires cycle detection after 3 reps.
- `full_response_so_far` in the step runner (~line 4153) appears never written to — possibly dead code, predates this session.