# Design: Tool access for regular (non-flow) chat

## Goal

Give casual chat (no flow running) the SAME tool capabilities flow agents have —
run_command, read/write/edit/search files, web_search, fetch_url, screenshot,
browser_check, present_image, export_pdf, get_proverb_state, get_flow_graph,
search_chat_history — with all tool activity, screenshots, and prompt cards
rendered INLINE in the regular chat message list.

## HARD CONSTRAINT: zero regression to the flow pipeline

The flow-progress pipeline (flow_runner step/plan/diagnose runners, flow-progress
panel, node attribution, instruction proposals, coverage gate) is working and
tested. This feature must NOT modify its behavior. Rules:

1. Do NOT change the behavior of `run_flow`, `run_flow_for_chat`, or any
   step/plan/diagnose runner. Refactors that extract shared code are allowed ONLY
   if they are behavior-preserving and the existing 215 tests still pass.
2. Do NOT change the flow-progress panel rendering or the `chat://` event
   semantics that the flow panel consumes.
3. New chat-tool code lives in NEW modules/functions. Prefer addition over
   modification; when a shared helper must be touched, keep its old signature
   working (add a new function instead of changing behavior).
4. Run `cargo test --lib` (baseline 215 passed) and `npm run build` before
   finishing. Any test failure or new svelte-check error beyond the known
   baseline (~720 pre-existing) is a stop-and-fix.

## Current state

- Regular chat path: `send_message` in src-tauri/src/session/mod.rs ~:813.
  When no flow_id: builds history, injects a system message, streams a plain
  completion (body has model/messages/stream only — NO tools array), emits
  `chat://delta/{sid}` and `chat://done/{sid}`. No tool loop exists.
- Flow tool engine (reuse, do not duplicate):
  - `tool_registry()` — src-tauri/src/flow_runner/mod.rs ~:1869 (descriptions,
    schemas, categories, dangerous flags)
  - `enabled_tool_names(node, chat_disabled, has_screenshot)` ~:2218 — per-chat
    disabled tools + dependency gating (`with_dependency_gating` ~:2204 hides
    browser_check/export_pdf when Playwright is missing)
  - `execute_tool(name, args, session_id, images, vision_server, presented)` ~:2536
  - `describe_screenshot` / vision routing, `ImageContext`
  - Blocking prompts: waiter maps + `PromptKind` + `PendingPrompt` +
    `resolve_*` Tauri commands (user confirmation ~:4168, instruction proposals)
  - Dangerous-tool approval: `ToolPermissionMode` (manual/assisted/allow_all) +
    `resolve_tool_approval` ~:1057 — check how the flow path gates dangerous
    calls and reuse the same gating in chat.
- Frontend: ChatPanel.svelte renders flow progress in a dedicated panel; regular
  chat messages render in `.message` bubbles. Image viewer, instruction-proposal
  cards, confirmation cards already exist for flow mode.

## Design

### 1. Backend: chat tool loop (new module)

Create `src-tauri/src/chat_tools/mod.rs` (new file, registered in lib.rs):

- `pub async fn run_chat_turn(app, state, session_id, messages, config, cancel,
  permission, disabled_tools) -> Result<String, String>`:
  1. Build the OpenAI-style request with `tools` = the chat-enabled tool
     definitions (name/description/parameters from `tool_registry()`, filtered by
     `enabled_tool_names(None, disabled_tools, has_screenshot)` — pass
     `has_screenshot=false` initially; query_screenshot stays hidden until a
     capture exists in this turn, then include it on subsequent iterations).
  2. Stream the completion. If the response contains `tool_calls`:
     - Emit `chat://tool-activity/{sid}` events (reuse the same event name/payload
       shape the flow path uses for tool activity lines so the frontend can render
       them inline; if the flow path's activity events are flow-panel-only, emit a
       NEW event `chat://chat-tool-activity/{sid}` instead — do not overload flow
       events).
     - Execute each call via `execute_tool` (session_id-aware; screenshots route
       through the existing vision pipeline with the chat's configured server).
     - Dangerous-tool gating: in "manual" mode require approval via the existing
       tool-approval waiter; in "assisted" mode only for destructive calls
       (mirror flow behavior — read how the step runner does it and reuse the
       same helper functions).
     - Append tool results as `role: "tool"` messages and loop (cap iterations at
       a sane limit, e.g. 12, to prevent runaway loops; on cap, append a system
       note and finish).
  3. When the model returns plain content (no tool_calls), emit deltas as today
     and persist the final message.
- `send_message` in session/mod.rs: replace the plain-completion branch with a
  call to `run_chat_turn` when the resolved server supports tool calling. Keep
  the old path as a fallback for servers that error on the tools field (catch the
  error, retry once without tools, log a warning) — this preserves behavior for
  servers that don't support function calling.
- System prompt for chat: extend the existing one to describe the available tools
  and when to use them (mirror the flow runner's tool-usage guidance; keep the
  existing VALIDATE BEFORE FIXING paragraph).
- Cancellation: honor the existing chat cancel flag inside the tool loop
  (`set_chat_cancel_flag` already exists).

### 2. Screenshots and images in chat

- `screenshot`/`browser_check` captures in chat mode: emit the same image events
  the flow path uses for auto-display (`chat://image/...` or whatever the flow
  path emits — reuse, don't duplicate), so thumbnails render inline in the chat
  message list with the existing viewer.
- `present_image` works as-is (it already targets the session's image store).

### 3. Blocking prompts in chat

- `request_user_confirmation` in chat mode: reuse the existing waiter +
  `chat://user-confirmation/{sid}` event + resolve command. The frontend card
  currently renders inside the flow-progress panel — extract the card into a
  reusable snippet/component OR render a second instance inline in the chat list
  when there is no active flow panel. Choose whichever is less invasive; the flow
  panel's rendering must not change.
- `update_node_instruction` / `get_flow_graph` / `get_proverb_state`: these are
  flow/app-inspection tools; include them in chat (they are read-only or
  user-gated) so casual chat can inspect Proverb state. Instruction proposals in
  chat mode: the proposal card can render inline the same way (reuse the
  instruction-proposal card component).

### 4. Frontend (ChatPanel.svelte)

- New state: `chatToolActivity` (list of activity lines for the current turn),
  rendered inline between the user message and the assistant response bubble,
  styled like the flow panel's tool lines (📄 Reading…, 💻 Running…, etc.).
- Listen for the new chat tool-activity event; clear it when `chat://done` fires.
- Inline rendering of: confirmation cards, instruction-proposal cards, image
  thumbnails — reuse existing card markup via snippets where possible.
- Tool permission toggle (manual/assisted/allow_all) already exists in the chat
  toolbar — verify it is wired for non-flow chats (it sets session policy; the
  new loop must read it).

### 5. Tests (regression + new)

Backend (new tests in chat_tools or flow_runner test module):
1. `chat_tool_loop_executes_and_returns` — mock/fake server path is hard; instead
   unit-test the tool-definition builder: `chat_tool_definitions(disabled)`
   returns registry entries with correct filtering (dependency gating hides
   browser_check when tooling missing; disabled tools excluded).
2. `chat_tool_loop_iteration_cap` — the loop cap constant is enforced (test the
   counter logic if extracted as a helper).
3. `existing_flow_tests_unchanged` — the full 215-test suite passes (this IS the
   regression guard; do not weaken any existing test).
4. `chat_system_prompt_mentions_tools` — the chat system prompt includes tool
   guidance.

Frontend: `npm run build` passes; svelte-check error count not worse than
baseline.

### 6. Out of scope

- sudo support (separate design doc: sudo-command-design.md).
- Changing flow-mode behavior in any way.
- Multi-agent/parallel tool calls beyond what the model server natively returns.

## Verification checklist

- [ ] `cargo test --lib` — 215+ passed, 0 failed
- [ ] `npm run build` — success
- [ ] svelte-check count ≤ baseline
- [ ] Manual: casual chat asks "what files are in /tmp?" → agent calls
      list_directory, activity line renders inline, answer uses the result
- [ ] Manual: casual chat asks for a screenshot → thumbnail renders inline,
      viewer works
- [ ] Manual: a flow run still renders exactly as before (no regressions)