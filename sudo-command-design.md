# Design: sudo support for `run_command` (password card, never shown to the agent)

## Goal

Let flow agents run privileged commands via `sudo`. When a command needs sudo, the
backend pauses and shows the user a password card in the chat. The user types the
password; it is delivered ONLY to the spawned `sudo -S` process via stdin. The agent
never sees the password — not in the command, not in tool results, not in any event
payload. This mirrors how VS Code agents handle it (password typed by the user,
injected into the command execution, lived only for that one command).

## Current state (what exists)

- `run_command` executor: src-tauri/src/flow_runner/mod.rs ~:2573 — spawns
  `sh -c <cmd>` with `.output()`, 30s timeout, 8000-char truncation. No stdin.
- The blocking-prompt pattern is already used by `request_user_confirmation` and
  `update_node_instruction`:
  - waiter map + `Arc<PlanApprovalState>` (verdict Mutex + `tokio::sync::Notify`)
  - `PromptKind` enum + `PendingPrompt` RAII guard (mod.rs ~:329-340)
  - backend emits `chat://<kind>/{session_id}` event; frontend renders a card and
    calls a `resolve_*` Tauri command
  - resolve-once semantics (second resolve returns Err)
- Frontend cards live in src/lib/components/ChatPanel.svelte (confirmation card,
  instruction-proposal card ~:2468).

## Design

### 1. Sudo detection (backend)

New pure helper in flow_runner/mod.rs:

```rust
/// True when a shell command invokes sudo (word-boundary match on the token
/// `sudo`, so "sudoers", "mysudo" etc. do not match).
fn command_needs_sudo(cmd: &str) -> bool
```

Match on whitespace-delimited tokens equal to `sudo` (also handle `sudo -u user ...`
and commands where sudo appears after `&&`/`;`/`|` separators — a simple token scan
over the whole string is sufficient; do NOT try to parse shell grammar).

### 2. Waiter + prompt kind (backend)

- Add `PromptKind::SudoRequest` to the enum (~:329) with a `clear_sudo_requests`
  arm in the Drop impl.
- New static map `SUDO_WAITERS: Mutex<Option<HashMap<String, Arc<PlanApprovalState>>>>`
  mirroring the user-confirmation map (~:499-540):
  - `fn set_sudo_request(id: &str) -> Arc<PlanApprovalState>`
  - `pub(crate) fn clear_sudo_requests(id: &str)`
  - `pub async fn resolve_sudo_request(id: String, password: String) -> Result<(), String>`
    — stores the password in the state's answer slot (reuse `PlanApprovalState`'s
    answer/verdict fields as appropriate; the password goes in the answer slot,
    NOT the feedback slot), notifies, resolve-once.
- Register `resolve_sudo_request` in the Tauri command list in src-tauri/src/lib.rs
  (next to `resolve_user_confirmation`).

### 3. Execution path (backend)

In the `run_command` arm of `execute_tool` (~:2573) — note `execute_tool` currently
does not receive session_id-dependent prompt plumbing for this; the sudo pause must
happen where the session id and app handle are available. Preferred approach:
intercept BEFORE calling `execute_tool`, in the tool-dispatch sites (step runner
~:4365 area and plan runner ~:5199 area both call `execute_tool` via
`dispatch_tool`):

1. If `command_needs_sudo(&cmd)`:
   - Generate `request_id`, `set_sudo_request(&request_id)`, create
     `PendingPrompt { id, kind: PromptKind::SudoRequest }`.
   - Emit `chat://sudo-request/{session_id}` with
     `{ request_id, command: cmd }` (the FULL command — the user must approve
     exactly what runs; the command is not secret).
   - `tokio::select!` on the waiter's notify + the run's cancel flag (mirror the
     `request_user_confirmation` block at ~:4168-4190).
   - On cancel/timeout-without-answer: return
     `"BLOCKED: sudo command was not approved by the user."` to the agent.
   - On approval: take the password from the waiter state, then run the command as
     `sudo -S -p '' <cmd>` with the password written to the child's stdin, stdin
     dropped immediately after writing. Use `tokio::process::Command` with
     `.stdin(Stdio::piped())`.
   - Zeroize/drop the password string as soon as it is written (use a small
     wrapper or just `drop` + overwrite attempt; at minimum never log it and never
     include it in any returned string).
   - Return the normal stdout/stderr/exit-code result (same 30s timeout, same
     8000-char truncation).
2. If no sudo: existing path unchanged.

Refactor suggestion: extract the sudo-aware spawn into a helper
`fn run_command_with_optional_sudo(cmd, password: Option<&str>) -> ...` so the
step and plan runners share one code path. Keep the non-sudo path byte-identical
in behavior.

### 4. Frontend card (ChatPanel.svelte)

- Listen for `chat://sudo-request/${s.id}` (next to the instruction-proposal
  listener ~:1816).
- State: `sudoRequests` array of `{ id, command }`.
- Render a card (reuse `.plan-approval-row` / confirmation-card styling) showing:
  - Title: "🔑 sudo permission required"
  - The command in a `<code>` block (full command, wrapped)
  - `<input type="password" autocomplete="off">` for the password
  - Approve / Cancel buttons. Approve disabled while the field is empty.
- On Approve: call `resolveSudoRequest(id, password)` via the api layer, clear the
  card, clear the input. On Cancel: call resolve with an empty/None signal —
  simplest: a second Tauri command or pass `password: null`; backend treats null as
  rejection and returns the BLOCKED string to the agent.
- The password value must NEVER be stored in reactive state that gets rendered or
  logged; read it from the input element at submit time and pass it once.

### 5. Security properties (must hold)

- Password never appears in: agent-visible tool results, `chat://` event payloads,
  persisted messages, logs/eprintln, or the command string the agent constructed.
- Password exists only: in the DOM input (user-typed), in the Tauri command
  argument, in the waiter state, and in the `sudo -S` child's stdin pipe.
- Resolve-once: a second resolve attempt for the same id fails.
- Cancel flag honored: stopping the run while the card is open unblocks the waiter
  and returns BLOCKED to the agent.

### 6. Tests (regression)

Add to the flow_runner test module:
1. `command_needs_sudo_detects_sudo_tokens` — "sudo apt update" true;
   "sudoers", "mysudo", "echo sudo" (token scan: "sudo" alone IS a token in
   `echo sudo` — decide: token equality means `echo sudo` matches; that is
   acceptable/conservative, document it) ; "sudo -u root id" true.
2. `sudo_waiter_resolve_once` — resolve twice, second errors (mirror the
   user-confirmation test at ~:7886).
3. `sudo_password_never_in_result` — run the spawn helper with a fake password
   against a command that echoes its stdin (e.g. `cat`), assert the password does
   not appear in the returned string when sudo is unavailable/fails... simpler:
   unit-test that the helper's result formatting never includes the password
   argument.
4. `run_command_description_mentions_sudo` — the tool description mentions sudo
   and the password card (guards against description drift).

### 7. Out of scope

- "Remember password for this run" caching (can be added later; the design leaves
  room: the waiter map is keyed per request, a run-scoped cache would wrap it).
- Changing the 30s timeout for sudo commands (user confirmed 30s is fine).
- Sudo in regular (non-flow) chat — regular chat has no tool engine yet; that is a
  separate future feature. This design only touches the flow runner's run_command.

## Verification

- `cargo test --lib` from src-tauri/ (baseline: 215 passed).
- `npm run build` from repo root.
- Manual: run a flow whose step executes `sudo -n true` (should work without a
  prompt only if NOPASSWD... actually with this design ANY sudo triggers the card;
  test with a real password on a harmless command like `sudo id`).