# Proverb

A local-first AI desktop app for running and managing local language models, with chat, voice-to-text, server management, and system monitoring — all on your own hardware.

## What it does

Proverb is a control center for local AI. It manages the lifecycle of local AI servers (start/stop, monitor logs, switch models, download new ones), provides a rich chat interface for talking to your models, and includes voice-to-text so you can dictate prompts with Whisper instead of typing.

## Features

- **Chat** — rich-text WYSIWYG message editor (Tiptap) with a markdown toolbar: bullets, numbered lists, headings, blockquotes, tables, bold/italic, and syntax-highlighted code blocks with language auto-detection
- **Flow progress** — chat flows show recursively nested, collapsible parallel-branch groups, each with per-node running/completed status, outputs, and tool activity. Each shared join runs after its sibling branches finish, outside those branch groups. Decisions select one route; reviews must pass before fanning out; Finish terminates its path. Completion reflects received execution events, not an assumed successful run. Nesting has no fixed depth limit; execution safety/step limits still apply. Concurrent branch approvals, tool-budget prompts, and Plan questions are queued independently so one branch cannot replace another branch's pending request; waiting controls remain visible inside collapsed progress groups. Branch text streams into its own node rather than mixing into the final answer. Failed runs preserve the progress breakdown and close the streaming indicator. Review verdicts accept a leading `PASS`/`FAIL` or an explicit `Verdict: PASS`/`FAIL` heading after the explanation, including Markdown formatting. Quoted/code examples, missing verdicts, and conflicting verdicts do not grant approval. Runs that stop before Finish are labeled as stopped, not complete.
- **Iterative design phase** — plan nodes run a stateful design loop instead of a single question round: they probe the request with clarifying questions (grounded in codebase exploration via read-only tools), draft a markdown design document (Mission, Decisions, Scope, Edge cases, Technical context, Open questions), and loop through unbounded revision rounds with freeform feedback until the user explicitly approves — the agent can propose approval but never grants it. The approved document is a persistent artifact injected into every downstream node's context (including parallel branches) for the rest of the flow, and stays visible in the flow progress panel.
- **Parallel split briefs** — one short, tool-free manager call per parallel split produces an immutable brief shared by all sibling branches. Nested splits append a scoped brief without rewriting the original mission or ancestor briefs. Each node receives its own instructions plus accumulated branch results, including the previous node's output and review feedback. Siblings remain isolated until their join; results merge once and continue downstream with inherited briefs. There are no per-worker/per-branch manager calls or join assessments in parallel traversal. Managers follow the canvas; existing review gates remain authoritative. Split briefs use the flow/default server, while Sub workers honor their node-specific server selection. Briefs appear in Flow progress, not the final chat answer. A split-brief failure stops the run instead of silently skipping briefing.
- **Voice to text** — dictate prompts via a local Whisper server, with client-side voice activity detection, live mic level monitoring, and input device selection
- **Server management** — start/stop/monitor local AI servers (Basalt, Ollama, Whisper) with live log output in each server card
- **Model management** — switch models per server, browse dynamic catalogs (Ollama library, HuggingFace), download with live progress, and edit server configs (e.g. Basalt context size, KV cache, GPU selection)
- **System monitoring** — CPU, memory, GPU, and disk I/O graphs with per-core breakdown
- **Terminal & Git** — integrated terminal panel and git panel for quick repo checks
- **Agent file editing** — flow/chat agents can write files and make exact single-occurrence string replacements (`write_file`/`edit_file`), restricted to the home directory and `/tmp`; `read_file` pages large files by line range (`start_line`/`end_line`) with the total line count reported, and falls back to character-based paging (`start_char`/`end_char`) for single lines longer than the per-read limit. `search_files` skims the codebase with regex or literal content search (optional glob filter, skips binaries and build/dependency directories), returning each match with 5 context lines around it (`>` marks the matching line; nearby matches merge into one block). The chat permission toggle has three modes: Manual (every tool call prompts), Assisted (only destructive calls — currently `write_file` over an existing file — prompt, with an ⚠ OVERWRITE summary), and Allow all (nothing prompts; per-tool 🔒 forced-manual always prompts in every mode)

## Built with

- [Tauri v2](https://tauri.app) (Rust backend)
- [SvelteKit](https://svelte.dev) + Svelte 5 (runes mode)
- [Tiptap](https://tiptap.dev) rich-text editor with highlight.js syntax highlighting
- whisper.cpp server for speech-to-text

## Development startup

Run `npm run tauri dev` (the desktop `start-proverb.sh` launcher uses the same command).
Normal startup preserves Vite's caches and refuses an occupied port rather than killing
another process. Use `npm run dev:clean` to force dependency re-optimization when needed,
with the existing dev server stopped first.

Development component styles are injected alongside their JavaScript. This avoids a
WebKit restart/cache ordering issue where separate Svelte style requests can arrive before
the compiler's CSS cache exists and receive component source instead of CSS. Production
builds still extract CSS assets. Run `node --test svelte.config.test.js` to check the dev
style-loading behavior.

### Validation

- `npm run check` checks all application sources and fails on every warning and any new
  error against the explicit `check-baseline.json` type-error backlog. Diagnostic locations
  may move; new messages or additional occurrences still fail. No source checking is disabled.
  Svelte and Rust compiler warnings have been cleared; warnings cannot be added to the baseline.
  Compiler tests check every application component. A narrow preprocessing compatibility step
  migrates SvelteKit 2's generated root declarations without suppressing diagnostics or editing
  generated files. Production builds split editor, terminal and syntax-highlighting dependencies
  into bounded chunks rather than raising the bundle-warning limit.
- `npm run check:strict` shows the full unresolved strict-JavaScript/type-checking backlog.
- `npm run check:baseline` deliberately updates that backlog; review its diff rather than
  using it to hide new regressions. Remove resolved entries as the backlog is reduced.
- `node --test src/lib/*.test.js src/lib/components/*.test.js scripts/*.test.js svelte.config.test.js` runs frontend
  regression tests; `cargo test --lib --manifest-path src-tauri/Cargo.toml` runs backend tests.
- `npm run build` verifies the production bundle, separately from static checking.

Pasted URLs are sent as prompt text, not fetched automatically. Request URL fetching
through the agent's tools so that tool availability and manual-approval settings apply.
Tool filters and forced-manual overrides belong to each chat and are restored before
execution. Switching away from an active chat cancels its current run before detaching
its approval controls; reopen the chat to view its persisted partial response.

### Parallel flow constraints

Parallel branches must have a guaranteed shared join: every decision route inside a
branch must reach that join, and sibling branch regions must not overlap before it.
Unstructured partial merges are rejected before execution rather than running shared
steps twice. Represent partial convergence with nested splits/joins. A failed branch
ends the run and cancels sibling waits; a failing Review at a join retries the completed
parallel region. Runs of the same saved flow in different chats have separate cancellation
ownership. Stop prevents subsequent tool dispatches; a tool already executing is allowed
to finish rather than being forcibly interrupted.

## Review screenshot verification

Review nodes run on the main reasoning server. The compact gear below **Loop / Continue**
defaults to **No screenshot**; opening it changes nothing. Choose **Auto** or a server to
require a fresh capture during each review. The chosen vision server handles only images;
the reviewer receives descriptions and can use `query_screenshot` on the same saved PNG
and resolved model without recapturing. Global, chat, per-node and manual tool denials apply.
The screenshot tool remains available to other work steps; there is no Screenshot canvas node.

**PASS** means verified success, **FAIL** means a work defect (up to three work retries with
feedback retained), and **BLOCKED / INCONCLUSIVE** stops unverified. Missing/invalid verdicts,
missing required captures, unavailable vision and denied verification never approve the work.
At the review tool limit, one final tools-disabled turn assesses the collected results; insufficient
or contradictory evidence must produce BLOCKED rather than further tool calls. A visually blank screenshot is not automatically an infrastructure
failure. Review completes its tool rounds before routing.

Images use original PNG bytes. Capability checks match the selected model's metadata and
include configured authentication. Explicit choices never silently switch models or servers.
Auto tries the selected reasoning endpoint, then conservative vision candidates on local
Basalt/Ollama backends, including fallback after unavailability or image rejection. It does not
upload to an unrelated remote Custom server. Selecting a remote server explicitly (or as the
reasoning endpoint in Auto) authorizes image delivery there, subject to tool permissions.
Same-image queries stay pinned to the resolved backend/model. Bounded backend diagnostic logs
separate raw vision descriptions from review output; they include capture path, dimensions,
bytes, server and model, never image base64 or API keys. Descriptions may contain screen text.

Simple legacy Screenshot → Review chains migrate on load, preserving incoming connectivity,
vision selection and instructions; original node/edge data is retained on the review for recovery.
Ambiguous branches, conflicting settings or other complex graphs are rejected with an explanation
and left unchanged on disk; manually simplify the saved graph or restore an exported copy before
reloading. Capture files live in Proverb's app-data screenshots directory; chat captures are
removed when that session is deleted.

**Known issue:** The Qwen4-35B-A3B-NVFP4 Basalt pack's vision encoder produces NaN embeddings
regardless of input image, causing hallucinated descriptions. This is a Basalt-level issue with
the model pack's vision/mmproj section, not a Proverb bug. Workarounds: use a different vision-capable
model (Ollama with llava/moondream), or wait for a fixed Basalt pack release.

## Design philosophy: the verification-first agent core

This section records the intent behind the agent system's design so future
contributors (and future agent sessions) can understand *why* the architecture
looks the way it does before changing it. Proverb is not an IDE — it has no
code editor and none is planned. It is **agent-first**: everything is built
around structuring AI agents around flows, isolation, and verification.

### Core principles

1. **Verify before fixing — never speculate.** When a user reports a problem,
   the agent must first *reproduce and validate* it against the application's
   actual state, confirm what it observed ("yes, I see exactly what you're
   describing; here is the evidence"), and only then propose and implement a
   fix. Speculative changes based on an under-described report are the root
   cause of fix loops: each guess changes behavior, the user re-reports, the
   next guess is made blind. Evidence first, every time.

2. **The flow graph is durable memory; the conversation is ephemeral.**
   Context windows reset, sessions get compacted, and long chats accumulate
   noise that degrades reasoning. Anything worth remembering must be written
   back into the flow graph — node instructions, design documents, flow
   structure — where it survives every reset. A problem fixed once should be
   fixed *forever*: bake the fix's knowledge into the instruction set of the
   node that owns that responsibility, so no future run re-learns it.

3. **Isolation is a feature, not a limitation.** Each spawned agent knows
   only its mission and its instruction set, in an isolated context. It must
   not inherit the gigantic conversational context of the main chat — that
   context is exactly what causes deviation from instructions and colliding
   decisions. Isolation keeps agents on mission.

4. **Segmented flows per mission — never a universal flow.** A bug-fix flow,
   a feature-development flow, and a research flow have colliding philosophies
   and decision patterns; forcing one flow to serve all of them guarantees
   collisions. Users create and switch between purpose-built flows (e.g. swap
   to the Bug Fix flow when reporting a bug), and each flow follows a fixed,
   designated path. Consistency comes from segmentation.

5. **The Plan node is the contract generator.** A user's one-sentence prompt
   is rarely a specification. The plan node's job is to gather additional
   information and turn it into a full contract (the design document) that
   every downstream node executes against. The design document is the
   intentional mission of the flow — downstream nodes should never have to
   re-derive intent.

6. **The bug design document gate.** For bug work, the same approval gate
   philosophy as the design document applies: before any fix is attempted, a
   *bug design document* (Reported / Observed / Evidence / Root cause /
   Proposed fix) is produced from an actual reproduction, and the user
   confirms both sides understand the problem. When the problem is fully
   understood, the fix lands correctly the first time.

7. **Document precedence: one source of truth at a time.** The flow's
   authoritative document depends on the flow's structure:
   - **No Diagnose node** → the plan's design document is the single source
     of truth for mission and design; every downstream node points to it.
   - **Diagnose node present** → the bug design document is the source of
     truth for everything *downstream of Diagnose*. Downstream nodes check
     the Diagnose document first; they may reference the plan for background
     context, but the Diagnose document carries the verified answers
     (reproduction, root cause). Authority migrates as the investigation
     deepens — the two documents never collide or overrule each other.

8. **Uncertainty bubbles up, never down.** Any node in any flow can raise a
   `request_user_confirmation` approval to the Flow progress panel and block
   until the user responds — reproducing a bug, confirming a root cause,
   clarifying an ambiguous instruction. A degree of uncertainty presented to
   the user is always preferred over an agent deciding what it thinks should
   happen. This is the enforcement mechanism for principle 1: "state the
   evidence" means "wait for the human to agree."

### The Bug Fix flow (planned)

A dedicated flow template, separate from feature development:

**Start → Plan → Diagnose → Step → Review → Test → Finish**

- **Plan** turns the user's bug report into a full contract. Plan proposes,
  Diagnose proves: the contract is what Diagnose verifies against reality.
- **Diagnose** (new node type) replicates the exact problem from the plan's
  contract, using real evidence — app state inspection, running the project,
  reading code — and produces the bug design document. It does not fix
  anything. Before the flow proceeds, it raises a `request_user_confirmation`
  approval ("is this the problem you're seeing?") and blocks until the user
  confirms or redirects with feedback. Its reproduction becomes the test the
  Review node reuses. From Diagnose onward, its document is the source of
  truth (principle 7).
- **Step** implements the fix against the diagnosed root cause.
- **Review** attempts to *replicate the original problem* against the fixed
  code. If it cannot replicate, the fix is verified and the flow passes; if
  it can, the review fails and feedback loops back.
- **Test** writes regression tests around the reproduction and tops up
  coverage of the new code to the configured threshold.
- **Finish** reports the completed bug fix.

A Diagnose node does not require a Finish node to exist — flows can be
mid-construction, and alignment/verification logic must work on partial
graphs.

### State inspection tools (Phase 1 — implemented)

Agents cannot verify what they cannot observe. Two read-only tools were added
so agents can inspect Proverb's own internals instead of guessing:

- **`get_proverb_state`** — Proverb's *own* runtime state (the app itself,
  never the project being worked on): saved flows, active flow, running
  flows, configured model servers. The name is deliberately explicit: state
  of the *target* project comes from `read_file`/`list_directory`/
  `search_files`/`run_command`, not this tool.
- **`get_flow_graph`** — the structured graph of a flow: every node (id,
  type, label, position, instruction preview, type-specific options) and
  every edge (from/to, labels, fallback/parallel flags). This is how an
  agent verifies claims about canvas structure (alignment, connections,
  routing) against ground truth.

Both live in the flow-runner tool registry (`src-tauri/src/flow_runner/mod.rs`),
category `app`, non-dangerous, enabled by default. Note: chat sessions live
in the SQLite store behind Tauri managed state, which the tool engine cannot
reach, so session data is not (yet) part of `get_proverb_state`.

### Ground-truth debugging

When debugging canvas/flow behavior, read the persisted state
(`~/.local/share/proverb/agent_flows.json` for flows, `sessions.db` for chat)
and simulate the algorithm against it rather than guessing from the user's
description. The persisted files are the ground truth; the user's report is
the symptom.

### Roadmap (phases)

1. **State inspection tools** — done (`get_proverb_state`, `get_flow_graph`).
2. **Validate-then-fix doctrine** — done. Hardcoded into the chat system
   prompt (`src-tauri/src/session/mod.rs`) and the flow node prompts
   (`VALIDATE_THEN_FIX_DOCTRINE` in `src-tauri/src/flow_runner/mod.rs`,
   applied to step and review nodes; deliberately not to decision/finish/
   start nodes, whose jobs are routing and formatting).
3. **Diagnose node + Bug Fix flow template** — done. New `diagnose` node
   type (palette, shape, prompt, runner), the Bug Fix template (flow picker
   → "＋ Bug Fix template": Start→Plan→Diagnose→Step→Review→Test→Finish with
   fallback edges back to Fix), the general `request_user_confirmation` tool
   (any node, any flow — blocks until the user confirms or redirects with
   feedback), and the document-precedence rules (principle 7): the confirmed
   bug document is injected downstream as the authoritative source of truth.
   An unconfirmed diagnosis stops the flow unverified (REPRODUCED /
   NOT_REPRODUCED marker required).
4. **`update_node_instruction` tool** — done. Lets an agent propose adding a
   learned fix to a specific node's instruction set in the current flow,
   always asking the user first. This is the mechanism that makes fixes
   permanent (principle 2). The proposal BLOCKS until the user decides:
   approve (optionally adding their own text alongside), or reject. The
   mutation is strictly APPEND-ONLY — the existing instruction is never
   modified, replaced, or removed; the addition is joined with a blank line.
   Wired into both the step-node and diagnose-node tool loops, with a
   learning note in step prompts and an approval card in the chat panel.
5. **Screenshot/UI verification and reproduction harness** — done.
   Screenshot verification is no longer review-only: step nodes get the same
   per-node ⚙ toggle (with vision-server choice) and a `SCREENSHOT_VERIFY_NOTE`
   in their prompt — after UI-affecting changes, the step captures and
   visually verifies its own work before reporting done, catching defects at
   the source instead of bouncing them through a review FAIL loop. Review
   nodes keep their existing verdict-gated verification (BLOCKED, never PASS,
   when capture is unavailable). Diagnose nodes now also support screenshot
   verification: when the node has screenshot enabled, it can capture and
   visually verify UI-related bugs before producing the bug design document.
   Vision-capability awareness: `get_proverb_state` includes a live per-server
   vision report (running model + whether it can process images), so agents
   check before routing screenshot work and never send images to a text-only
   model; screenshot prompts instruct agents to report BLOCKED vision honestly
   instead of retrying or guessing.

## Near-term priorities (sooner than later)

- **Loop prevention (repeated tool-call detection)** — done (opt-in). A Settings toggle ("Interrupt agents that repeat the same tool call in a loop", off by default) enables a per-node monitor that sits above the tool engine: every executed call is fingerprinted (tool name + arguments, key-order-insensitive) and each running node/flow gets its own independent history, so one node's repetition can never trip another's. Two detection modes: (1) **exact repetition** — on the third identical call the node is interrupted; (2) **cycle detection** — if the agent cycles through a repeating pattern of 2–5 different calls (e.g. A→B→C→A→B→C) three full times, it is interrupted even though no single call repeats consecutively. The user sees a warning line in the chat, and the node restarts with a notice describing exactly which call or cycle it was looping on and how to continue differently. A second identical loop stops the node unverified instead of restarting it again. Wired into the step/review/test tool loop, the plan node's exploration rounds, and the diagnose node's tool loop.
- **One-click server installation** — done. Each internal server card detects whether its backend is installed locally (Basalt: repo + built binary; Ollama: `ollama` on PATH; Whisper: whisper.cpp build + default model files). A missing backend shows "Not installed" with an Install button instead of Start. Install runs in-app with live progress on the card: Basalt is git-cloned and built with the CMake release workflow; Ollama runs the official install script; whisper.cpp is cloned, compiled, and its default model + VAD model are downloaded from HuggingFace. After install the card flips to Start like any other server. (Model selection/download after install still goes through the existing model modal.)
- **External/custom voice-to-text route** — done. The Whisper server card's "Switch model" modal now includes a "Use custom speech-to-text endpoint" section. When enabled, the user can configure an OpenAI-compatible STT endpoint (provider dropdown, name, URL, API key, model) with the same UI as custom servers. The speech-to-text backend checks this config on each transcription: if set, it sends audio to the custom endpoint's `/audio/transcriptions` with the configured model and API key; otherwise it falls back to the local Whisper server. This lets users trade local-first for better transcription quality (e.g. OpenRouter's Whisper, cloud STT services) without running Whisper locally.
- **Server update check & pull** — done for Basalt. The server card detects when Basalt has newer upstream commits (compares local HEAD to `origin/main` after fetching) and shows an "↑ Update" badge with the commit count. The Update button runs `git pull` + `cmake --build` with live progress on the card, then the server can be restarted. Ollama and Whisper are not checked for updates (Ollama uses a system package manager; Whisper is built from source but not tracked for updates). Motivating incident (2026-12-30): Basalt's checkout was 9 days / ~1,600 commits stale, missing the vision fix for oversized Qwen images — screenshot verification silently hallucinated with no indication the backend was outdated. The same build machinery serves both install and update.

## Future ideas / open questions

- **Session persistence / crash recovery** — if the app or a session dies unexpectedly, conversation state and in-flight work should survive. Sessions already persist to SQLite (`sessions.db`), but running flows, pending confirmations, and unsaved canvas drafts do not. Plan: checkpoint in-flight flow runs (node position, accumulated documents, pending prompts) so a restart can resume or at least surface what was interrupted.
- **Per-chat status indicators + dashboard** — each chat tab gets a status dot: 🟡 yellow = actively working (a process/run is ongoing), 🟢 green = idle and ready for the next prompt. Later this evolves into an interactive dashboard: a new button to the LEFT of the agent-canvas icon in the top bar. The animation concept: pulling the tabs out so they transform into cards, each card tinted entirely by its status color, so an operator can monitor 5–50 concurrent chats at a glance — which are working, which are idle, which are waiting for input. When the dashboard lands, the global status indicator in the top-left becomes irrelevant and should be REMOVED — status becomes per-tab, because each tab is its own isolated, independent agent environment. (Recorded 2026-12-30; specifics TBD before implementation.)
- **Version number display** — show the app's version somewhere visible: either in the application window title or centered at the top of the UI. Ties the running build to a release so it's always clear which version is live. (Recorded 2026-12-30.)
- **Browser-based UI verification (Playwright)** — the `browser_check` tool spins up a headless browser, navigates to a URL, performs actions (click/type/wait/press), extracts DOM state, captures screenshots, and collects console errors. Screenshots route through the vision model for analysis. Uses the project's existing Playwright install. **Requires Chromium browser**: run `npx playwright install chromium` once after installing dependencies. Precise, repeatable verification for web APIs and web UIs.
- **Embedded semantic search index** — `search_files` is regex/literal only, so agents must guess the right vocabulary. A local embedding index would let them search by concept instead. Plan: (1) chunk repo files into overlapping ~50-line windows with file/line metadata, skipping binaries and build dirs; (2) run a small local embedding server alongside Basalt/Ollama/Whisper in the existing server-management UI (local-first, no cloud embeddings); (3) embed chunks into a SQLite table (rusqlite is already a dependency) with per-chunk content hashes — brute-force cosine similarity in Rust is fine at this scale, no ANN library needed; (4) update incrementally by re-embedding only chunks whose hash changed, with a full-rebuild option; (5) expose a `semantic_search` tool that embeds the query, ranks chunks, and returns top-K as `file:line-range: snippet` under the same path guard and result caps as `search_files`. Open risks: first-run embedding-model download size/latency, and index staleness on fast-moving repos.

## Platform

Currently intended for **Linux** (developed and tested on Linux with PipeWire audio and ALSA capture). Windows/macOS support would require adjustments to the audio capture and server process handling.

## Running locally

```bash
npm install
npx tauri dev
```

For a production build:

```bash
npx tauri build
```
