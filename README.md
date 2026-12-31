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

### Images in chat — privacy and performance

Captured images (desktop screenshots, browser captures, agent-presented images) appear as thumbnails in the flow progress breakdown and, at the model's discretion, in responses. Clicking a thumbnail opens a full-screen viewer with zoom and download controls.

The design is deliberately ephemeral, driven by privacy and performance:

- **No image data in the database.** Chat history stores no image bytes — only references. After an app reload, past images show a placeholder noting they are not stored for privacy and performance reasons.
- **In-memory metadata only.** The app keeps a small metadata record (file path, mime type, timestamp, source) per image — a few hundred bytes each, capped at 50 per chat with oldest-first eviction. Full image bytes are only loaded transiently when a thumbnail is opened, then released.
- **Files live and die with their chat.** Image files are written under the app's data directory in a per-session folder that is deleted when the chat is closed or deleted. A startup sweep removes any folder orphaned by a crash, so no remainders accumulate on the user's system.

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

## Documented fixes

### Production startup shows `500 Internal Error` (2026-12-30)

**Symptoms:** The production AppImage displayed only `500` and `Internal Error`
against the application's background. The window title remained `proverb` instead
of becoming `Proverb v0.1.0`. Development startup worked normally.

**Confirmed cause:** In [vite.config.js](./vite.config.js),
`build.rolldownOptions.output.codeSplitting.groups` configured the `editor` group
with `maxSize: 350_000`. That limit split circularly dependent Tiptap/ProseMirror
modules across chunks. WebKit evaluated the history module before its imported
`PluginKey` constructor was initialized, throwing:

```text
TypeError: undefined is not a constructor (evaluating 'new a(`history`)')
```

SvelteKit caught the module initialization exception and rendered its default
`500 Internal Error` page. This was not an HTTP 500 from a model server or a
conflict with the development server's port.

**Fix:** Removed `maxSize: 350_000` from the `editor` group, keeping its matching
editor dependencies together. The terminal and syntax-highlighting groups remain
separate. Do not reintroduce size-based splitting of this group without verifying
initialization in WebKit.

**Verification:** Reproduced the fallback in WebKit before the change, then verified
the rebuilt AppImage loads the chat interface and saved sessions and updates the
window title. [scripts/production-startup.test.js](./scripts/production-startup.test.js)
imports the built editor history module to catch module initialization failures:

```bash
npm run build
node --test scripts/production-startup.test.js
```

The regression test complements, but does not replace, launching the production
AppImage in WebKit after bundling or editor dependency changes.

### Forwarding failure leaves a duplicate message (2026-12-30)

Forwarding previously inserted the destination message before updating the source
message's forwarding metadata. If the source disappeared, the command reported an
error but left the insertion behind; retrying could duplicate the message. Forwarding
now uses one database transaction and checks that the destination chat exists, so
failed operations leave neither partial messages nor partial forwarding metadata.
A regression test covers missing source/destination and successful forwarding.

### Functional scan follow-ups (2026-12-30)

- Chat deletion now waits for persistence and retains messages if deletion fails;
  concurrent arrivals and tab switches do not remove unrelated messages.
- Sending forwarded content no longer deletes the original before preflight;
  blocked, failed and cancelled dispatches preserve the forwarded message.
- Git unstaging on a repository without its first commit now removes only the
  requested index paths (or all paths when explicitly requested).
- Stalled/partial microphone pipes no longer prevent Unix recording or level
  monitoring from observing Stop. Regression uses a synthetic pipe, not a device.
- Model probes match parsed local endpoint identities instead of routing on port
  substrings anywhere in a URL; custom endpoints retain their configured route.
- Decision routing matches complete labels and leading verdicts: a response such
  as `No: yesterday…` no longer matches Yes through a substring in `yesterday`.
- Coverage command cancellation and dropped parallel futures clean up the Unix
  process group, not just the shell; descendant tests no longer keep running.

### Saved graph corruption and malformed imports (2026-12-30)

Flow-store parse/read errors now stop with an actionable error instead of silently
loading an empty store that could overwrite saved flows. Flow saves write and sync
a complete temporary file before replacement. Imports reject malformed/missing
node or edge arrays instead of discarding invalid fields and importing a partial
pipeline. Regression tests cover malformed files, failed replacement cleanup, and
invalid import fields.

### Microphone phrase detection tuning (2026-12-30)

Recording retains 200ms of pre-roll to preserve soft word beginnings, uses a lower
continuation threshold after speech starts, and waits 500ms of silence before
transcribing (previously 300ms). The initial noise-rejection threshold is unchanged.
Focused speech/transcription tests pass; microphone hardware tuning still needs
listening tests in the user's environment.

## Production bundles

Build installers with `npm run tauri build`. On Linux, AppImage startup registers a
per-user launcher and the bundled icon in the user's applications/icon directories,
so Wayland can resolve the `proverb` application identity. Launching the AppImage from
a new location updates the launcher path. No administrator access is required.

Runtime logs are in `~/.local/share/com.dylan.proverb/logs/proverb.log` on Linux;
early Rust panic reports are in `~/.local/share/proverb/logs/panic-*.log`.

Window dimensions are stored in logical pixels using native resize events and a
final close-time save, then restored on startup. This avoids HiDPI scaling drift
and dropped final resize events. Native Wayland remains enabled: absolute screen
placement is controlled by the compositor, not restored by Proverb. Configure a
desktop window rule if a fixed screen position is required.

### Validation

- `npm run check` checks all application sources and fails on every warning and any new
  error against the explicit `check-baseline.json` type-error backlog. Diagnostic locations
  may move; new messages or additional occurrences still fail. No source checking is disabled.
  Svelte and Rust compiler warnings have been cleared; warnings cannot be added to the baseline.
  Compiler tests check every application component. A narrow preprocessing compatibility step
  migrates SvelteKit 2's generated root declarations without suppressing diagnostics or editing
  generated files. Production builds split editor, terminal and syntax-highlighting dependencies.
  The editor stays in one chunk: size-based splitting of its circular ProseMirror dependencies
  causes a WebKit initialization exception and SvelteKit's `500 Internal Error` fallback.
- `npm run check:strict` shows the full unresolved strict-JavaScript/type-checking backlog.
- `npm run check:baseline` deliberately updates that backlog; review its diff rather than
  using it to hide new regressions. Remove resolved entries as the backlog is reduced.
- `node --test src/lib/*.test.js src/lib/components/*.test.js scripts/*.test.js svelte.config.test.js` runs frontend
  regression tests; `cargo test --lib --manifest-path src-tauri/Cargo.toml` runs backend tests.
- `npm run build` verifies the production bundle, separately from static checking.
  Follow with `node --test scripts/production-startup.test.js` to exercise production
  editor module initialization (the test skips if no build output exists).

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
ownership. Stop cancels an in-flight asynchronous tool and prevents subsequent dispatches;
tools have a ten-minute execution bound (shell commands retain their shorter thirty-second
bound). Model streams have a five-minute complete-event inactivity bound, not a total
generation deadline: raw byte trickles and keepalive comments do not extend it. Incomplete
streams fail rather than forwarding partial output as a completed response. User-prompt
publication errors fail the step instead of parking an invisible wait.

## Review screenshot verification

Review nodes run on the main reasoning server. The compact gear below **Loop / Continue**
defaults to **No screenshot**; opening it changes nothing. Choose **Auto** or a server to
require a fresh capture during each review. The chosen vision server handles only images;
the reviewer receives descriptions and can use `query_screenshot` on the same saved PNG
and resolved model without recapturing. Global, chat, per-node and manual tool denials apply.
The screenshot tool remains available to other work steps; there is no Screenshot canvas node.

**PASS** means verified success, **FAIL** means a work defect (up to three work retries with
feedback retained), and **BLOCKED / INCONCLUSIVE** remains unverified. Quality verification
shortfalls can be explicitly accepted by the operator as an unverified exception; missing
verdicts or captures never automatically approve the work. Tool denials, cancellation,
and execution errors still stop.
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

**Reproduced local vision issue (2026-12-30):** the running Basalt `qwen4`
(Qwen4-35B-A3B-NVFP4) advertised image input, but direct local OpenAI-compatible
requests with deterministic red/blue and solid-red PNGs returned black/white
hallucinations. This bypassed Proverb and screenshot capture entirely; image-first
OpenAI content and Anthropic-style image content both failed. The backend-created
`SVE1` encoder artifacts for these requests contained exclusively NaN float32
embeddings (131,072 values for the red image; 196,608 for the red/blue image).
The artifact names were matched to SHA-256 hashes of the synthetic PNGs, and their
payload lengths matched the documented `n × embedding_dimension` float32 layout.
This confirms an invalid encoder output in that running backend/model configuration;
it does not establish whether the root cause is model-pack weights, an encoder kernel,
or runtime state. `vision: dynamic` and advertised image support do not prove usable
embeddings. No server restart, model change or backend patch was performed. A different
vision model/backend must be independently tested rather than assumed to work.

Proverb's screenshot vision transport uses OpenAI-compatible `/v1/chat/completions`
with base64 PNG `image_url` content, an explicitly resolved model and configured
authentication. Metadata URL normalization avoids duplicate `/v1/v1/models` paths.
Loopback tests verify exact PNG bytes, model/auth and explicit errors for unsupported
responses. This includes Ollama's OpenAI compatibility API, not native Ollama or
Anthropic endpoints. Live Ollama was unavailable for this investigation; the Ollama
resolver currently chooses its first installed model, so verify that model is vision-capable.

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

## Test coverage and explicit requirement exceptions

Delta line coverage compares Git's added/modified source lines against executable
line hit counts from a coverage report. The ratio is covered changed executable
lines divided by all changed executable lines; deleted lines do not count. This
measures execution, not whether assertions are meaningful, and is distinct from
branch coverage. Cobertura (including .NET XPlat/Coverlet output) and LCOV let
projects use ecosystem-specific coverage runners rather than a Proverb-only runner.

The baseline is the repository's HEAD captured before the flow starts; pre-existing
staged/unstaged changes are included, as are subsequent commits and untracked source
files. A repository with an initial commit is required. Coverage runs snapshot source
contents and HEAD, reject changes during measurement, and require fresh reports.
The Test-only `submit_coverage` tool runs the project's coverage command and checks
its exit status before parsing reports. Old generated reports are invalidated;
tracked report paths are protected from deletion. Report outputs must stay inside
the bound repository. Failed commands stop rather than becoming coverage exceptions.
Missing changed-source mappings do not count as covered. Source identification uses
an extension allowlist; unsupported ecosystems require a mapping extension rather
than an invented percentage. No executable changed lines yields N/A, not 100%.

Coverage targets are quality requirements, not a guarantee that any percentage is
attainable. Improvement attempts must be bounded. When a target cannot be met,
the operator can explicitly accept an exception and continue, lower the target,
authorize another bounded attempt batch, or stop. The Test node gets an initial
measurement plus at most three automatic improvement attempts; another batch
requires an explicit grant of one to three attempts. Acceptance does not turn a
failed or unavailable measurement into a passing result; downstream steps must
retain the measured facts and the operator's exception. Execution failures,
cancellation, and tool-permission denials are not quality exceptions. Review and
Diagnose verification shortfalls use the same explicit decision mechanism; a user
exception must remain labeled unverified, never as a reproduced bug or passing review.
Decision cards appear in both chat and canvas runs. Requests are scoped independently
for parallel branches, canceled requests are removed, and acceptance is retained as
an explicit exception in downstream context rather than rewriting the original result.

## Pipeline robustness verification

Pipeline tests distinguish automatic execution from deliberate operator waits.
A pending confirmation, plan question, tool approval, coverage exception or tool-limit
prompt is not successful completion: it must stay identifiable, independently
resolvable and cancellable. Graph failures and execution errors must surface rather
than silently skip a node or imply that Finish ran. Healthy long-running generation
is distinct from stalled I/O; no test suite proves that arbitrary model behavior or
external services will always succeed.

Execution preflight rejects duplicate/empty identities, dangling edges, ambiguous
routes or fallbacks, unsupported node types, invalid coverage thresholds, and
reachable dead ends. Parallel fallback must stay inside its branch scope. Saved
drafts may remain incomplete, but running them must explain the invalid graph.

Frontend regressions cover approvals arriving immediately at dispatch, concurrent
or orphan approval cards, unmatched tool-limit prompts, Stop during preflight,
failed-stop retry, partial prompt updates and late resolved events. Fallback edges
are not displayed as phantom parallel branches.

The regression suite exercises sequential and nested parallel traversal, decisions,
shared joins, review retries, Test fallback, prompt isolation, cancellation and
persistence failures. Native integration fixtures use isolated application data and
local fake model responses, not external providers. See the integration test modules
for the exact scenarios supported; these checks complement real-provider testing.

The full native fixture runs the real chat entry point through Start → Plan questions
and approval → Diagnose confirmation → Step command tool → Review → Test coverage or
explicit unverified exception → Finish. It checks node events, independently measured
coverage and persisted user/final messages. A combined scenario includes every node type in a single flow: Start → Plan →
Diagnose → Step → Review → Decision YES → parallel Step branches → shared Test join
→ Finish. It asserts that the unselected NO branch never executes, both parallel
branches finish before Test, and Test/Finish execute exactly once. Separate canvas
scenarios verify decision NO routing, nested joins, cancellation and terminal errors.
The executor is not replaced; model responses come from a local deterministic
streaming server. Temporary repositories and app data are isolated and cleaned up.

Rerun the full native pipeline suite on Linux with Rust, GTK/WebKit development
libraries and `xvfb-run` installed (no model server or provider credentials needed):

```bash
npm run test:pipeline
```

This script runs the following test directly; no production build is necessary:

```bash
xvfb-run -a cargo test --manifest-path src-tauri/Cargo.toml --lib pipeline_integration_tests::native_pipeline -- --ignored --exact --nocapture
```

## Feature verification notes (2026-12-30)

The feature audit found and fixed runtime defects, not just presentation issues:

- **Align / Refocus:** fixed original-center drift during alignment, reversed top-edge
  canvas growth, empty-canvas centering, and Test coverage controls wrapping boundary
  values back to the default. Refocus is implemented, not merely planned. The actual
  production browser controls were exercised with a fixture flow and mocked Tauri IPC;
  Align saved the expected positions and Refocus fitted the graph without changing them.
- **Diagnose:** fixed stale final documents, confirmation reset, unverified outcome
  handling, image-context persistence and selected vision routing, screenshot controls,
  tool permission checks and cancellation cleanup. Confirmed bug documents retain
  precedence through downstream workers and joins. Tests exercise branch traversal
  with a mocked executor; a separate native Tauri/local-SSE test now exercises the
  actual confirmation runner (command below). Real vision remains unverified.
  Direct code-writing tools are blocked, but shell commands are not a read-only sandbox.
- **Loop prevention:** reset cycle history after interruption, stop at the second
  detection, bound retained history, and acknowledge skipped calls in interrupted
  multi-tool batches before requesting another model response.
- **Test routing:** fixed replay after defect fallback and parallel validation of
  fallback cycles, plus test-file classification for Java names and `..` paths.
  DEFECT retains bounded fallback; quality/verification exceptions require explicit
  operator decisions rather than fabricated passing results. Coverage is now
  independently measured from Git and LCOV/Cobertura reports (see above), not accepted
  from an agent's percentage claim. Direct write/edit tools use test-path heuristics;
  terminal commands are not sandboxed to test-only writes.
- **Server installation/updates:** corrected Basalt build workflow/cwd and
  fast-forward updates, serialized competing operations, fixed update-cache/error
  handling and concurrent output draining. Whisper installation resumes existing
  checkouts and validates atomic model downloads from the correct VAD source.
- **Custom speech-to-text:** corrected API-key persistence/redaction and reuse when
  fetching models, URL normalization, authenticated WAV requests, explicit response
  errors and microphone readiness without local Whisper. Custom endpoint failures
  do not silently send audio to a different endpoint; local mode is selected explicitly.
- **Browser checks:** the helper script is embedded for runtime availability outside
  the source checkout. Actions, navigation, process limits, result JSON and screenshot
  files are validated. Local Chromium fixtures exercise actual browser interactions.
  Node.js remains a prerequisite. Settings now provides download-free readiness
  checks and explicit approval before user-local Playwright/Chromium setup; it never
  installs silently or requests administrator access. Missing Node/npm or system
  browser libraries produce manual instructions. `PROVERB_NODE_MODULES` can select
  an existing Playwright installation instead of the managed user-local copy.

The native Diagnose integration test uses a real Tauri application handle and the
actual Diagnose runner against a local fake OpenAI streaming endpoint. It verifies
fragmented tool arguments, confirmation events and command resolution, accepted
output, rejection, cancellation and prompt cleanup in isolated app-data directories:

```bash
xvfb-run -a cargo test --manifest-path src-tauri/Cargo.toml --lib diagnose_integration_tests::native_diagnose_confirmation_and_streaming -- --ignored --exact --nocapture
```

Mocked IPC and loopback service tests do not prove compatibility with every external
provider, successful installation on a clean machine, or image understanding by a
real vision backend. Those require separately configured live environments.

## Near-term priorities (sooner than later)

- **Loop prevention (repeated tool-call detection)** — done (opt-in). A Settings toggle ("Interrupt agents that repeat the same tool call in a loop", off by default) enables a per-node monitor that sits above the tool engine: every executed call is fingerprinted (tool name + arguments, key-order-insensitive) and each running node/flow gets its own independent history, so one node's repetition can never trip another's. Two detection modes: (1) **exact repetition** — on the third identical call the node is interrupted; (2) **cycle detection** — if the agent cycles through a repeating pattern of 2–5 different calls (e.g. A→B→C→A→B→C) three full times, it is interrupted even though no single call repeats consecutively. The user sees a warning line in the chat, and the node restarts with a notice describing exactly which call or cycle it was looping on and how to continue differently. A second loop detection in the same node stops it unverified instead of restarting it again. Detection history resets after the first interruption, and any remaining calls in an interrupted batch receive explicit skipped responses so the next model request remains protocol-valid. Wired into the step/review/test tool loop, the plan node's exploration rounds, and the diagnose node's tool loop. Ordinary no-flow chat currently makes no tool calls and therefore does not use this guard.
- **One-click server installation** — done. Each internal server card detects whether its backend is installed locally (Basalt: repo + built binary; Ollama: `ollama` on PATH; Whisper: whisper.cpp build + default model files). A missing backend shows "Not installed" with an Install button instead of Start. Install runs in-app with live progress on the card: Basalt is git-cloned and built with the CMake release workflow; Ollama runs the official install script; whisper.cpp is cloned, compiled, and its default model + VAD model are downloaded from HuggingFace. After install the card flips to Start like any other server. (Model selection/download after install still goes through the existing model modal.)
- **External/custom voice-to-text route** — done. The Whisper server card's "Switch model" modal now includes a "Use custom speech-to-text endpoint" section. When enabled, the user can configure an OpenAI-compatible STT endpoint (provider dropdown, name, URL, API key, model) with the same UI as custom servers. The speech-to-text backend checks this config on each transcription: if set, it sends audio to the custom endpoint's `/audio/transcriptions` with the configured model and API key; otherwise it falls back to the local Whisper server. This lets users trade local-first for better transcription quality (e.g. OpenRouter's Whisper, cloud STT services) without running Whisper locally.
- **Server update check & pull** — done for Basalt. The server card detects when Basalt has newer upstream commits (compares local HEAD to `origin/main` after fetching) and shows an "↑ Update" badge with the commit count. The Update button runs `git pull` + `cmake --build` with live progress on the card, then the server can be restarted. Ollama and Whisper are not checked for updates (Ollama uses a system package manager; Whisper is built from source but not tracked for updates). Motivating incident (2026-12-30): Basalt's checkout was 9 days / ~1,600 commits stale, missing the vision fix for oversized Qwen images — screenshot verification silently hallucinated with no indication the backend was outdated. The same build machinery serves both install and update.

## Future ideas / open questions

- **Session persistence / crash recovery** — if the app or a session dies unexpectedly, conversation state and in-flight work should survive. Sessions already persist to SQLite (`sessions.db`), but running flows, pending confirmations, and unsaved canvas drafts do not. Plan: checkpoint in-flight flow runs (node position, accumulated documents, pending prompts) so a restart can resume or at least surface what was interrupted.
- **Per-chat status indicators + dashboard** — each chat tab gets a status dot: 🟡 yellow = actively working (a process/run is ongoing), 🟢 green = idle and ready for the next prompt. Later this evolves into an interactive dashboard: a new button to the LEFT of the agent-canvas icon in the top bar. The animation concept: pulling the tabs out so they transform into cards, each card tinted entirely by its status color, so an operator can monitor 5–50 concurrent chats at a glance — which are working, which are idle, which are waiting for input. When the dashboard lands, the global status indicator in the top-left becomes irrelevant and should be REMOVED — status becomes per-tab, because each tab is its own isolated, independent agent environment. (Recorded 2026-12-30; specifics TBD before implementation.)
- **Version number display** — show the app's version somewhere visible: either in the application window title or centered at the top of the UI. Ties the running build to a release so it's always clear which version is live. (Recorded 2026-12-30.)
- **Browser-based UI verification (Playwright)** — implemented. The `browser_check` tool launches a headless browser, navigates, performs actions, extracts DOM state, captures screenshots, and collects errors. Settings → Browser tooling checks readiness without downloads and offers explicitly approved user-local Playwright/Chromium setup. Existing configured installations are also supported. Node.js and any missing operating-system browser libraries still need manual installation; no administrator installation is attempted.
- **Embedded semantic search index** — `search_files` is regex/literal only, so agents must guess the right vocabulary. A local embedding index would let them search by concept instead. Plan: (1) chunk repo files into overlapping ~50-line windows with file/line metadata, skipping binaries and build dirs; (2) run a small local embedding server alongside Basalt/Ollama/Whisper in the existing server-management UI (local-first, no cloud embeddings); (3) embed chunks into a SQLite table (rusqlite is already a dependency) with per-chunk content hashes — brute-force cosine similarity in Rust is fine at this scale, no ANN library needed; (4) update incrementally by re-embedding only chunks whose hash changed, with a full-rebuild option; (5) expose a `semantic_search` tool that embeds the query, ranks chunks, and returns top-K as `file:line-range: snippet` under the same path guard and result caps as `search_files`. Open risks: first-run embedding-model download size/latency, and index staleness on fast-moving repos.
- **GitHub Copilot integration** — two researched paths (2026-12-31) for using a Copilot subscription (including enterprise seats with pooled AI credits) inside Proverb:
  - **Option A: `copilot-api` proxy (pragmatic, fits existing architecture).** [ericc-ch/copilot-api](https://github.com/ericc-ch/copilot-api) is a reverse-engineered local proxy that exposes a GitHub Copilot subscription as an OpenAI-compatible API (`/v1/chat/completions`, `/v1/models`, `/v1/embeddings`, plus Anthropic-compatible `/v1/messages`). It explicitly supports individual, business, and enterprise Copilot plans — enterprise seats contribute pooled AI credits that the proxy draws from. Run `npx copilot-api@latest start` (authenticates via GitHub device flow or `GH_TOKEN`), then add `http://localhost:4141` as a custom server in Proverb's server panel. No Proverb code changes needed — the existing OpenAI-compatible client handles everything. Caveats: reverse-engineered (not official GitHub API, could break, arguably against Copilot ToS for non-editor use); third-party Node process between Proverb and GitHub (prompts flow through it locally); enterprise admin policies could restrict API-style usage; model selection limited to what the enterprise's Copilot model policies allow.
  - **Option B: Microsoft Copilot SDK (official, deeper integration).** [github/copilot-sdk](https://github.com/github/copilot-sdk) (public preview, transitioning to the Microsoft org) exposes the same agent runtime behind Copilot CLI programmatically. SDKs exist for Rust (`cargo add copilot-sdk`), TypeScript, Python, Go, .NET, and Java. Auth supports GitHub signed-in user (device flow, stored credentials), OAuth app, environment tokens (`COPILOT_GITHUB_TOKEN`, `GH_TOKEN`), and BYOK. Billing draws from the user's Copilot subscription allowance (same as Copilot CLI). However: the SDK is a JSON-RPC agent runtime (in-memory C ABI, spawned child process, or standalone TCP server), NOT an HTTP endpoint — it would not plug into Proverb's server panel without building a whole new provider integration. It also brings its own agent layer (planning, tool invocation, file edits) that would overlap heavily with Proverb's flow runner, tool dispatch, and loop prevention. Would be a "Copilot" provider type in the server panel that routes through the SDK instead of the OpenAI-compatible client. More work, more official, more fragile to API changes.
  - **Recommendation:** Option A for immediate use (zero code changes, works today); Option B if a first-class Copilot provider with official support is wanted later.
- **External Kanban board integration per chat tab** — the ability for a specific chat tab to connect to an external Kanban board (GitHub Projects, Azure DevOps, Trello, or similar) so it can pick up tasks from the board and move cards as it works — e.g. a card moves to "In Progress" when the tab starts on it and to "Done" (or a review column) when the work finishes. High-level shape: a per-tab board connection config (provider, board/project, column mapping), a task-pickup mechanism (manual assign or auto-pull from a backlog column), and card-state updates driven by the tab's activity (flow node start/finish, chat task completion).   - **Potential follow-up: in-app board view** — render the connected board inside Proverb as a live replica of the external board (columns of cards), reusing the existing canvas/node infrastructure rather than reinventing the wheel — it would essentially be the canvas with cards instead of nodes. Precedent: VS Code's Agents window has a canvas mode that can view an active Kanban board, though that appears to be purely integrated with its own provider and doesn't reach out to external boards. More research needed on whether the canvas can be extended for external board data or if a separate view is warranted. (Recorded 2026-12-31; idea only, research later.)
  - Would tie into the per-tab status indicators idea — the board becomes the shared source of truth while each tab is an isolated worker. (Recorded 2026-12-31; details TBD.)
- **MCP (Model Context Protocol) server support** — Proverb's AI agents currently have no MCP client integration. Adding one would let agents discover and call tools exposed by external MCP servers (filesystem, databases, browser automation, etc.) alongside Proverb's built-in tools. Plan sketch: (1) MCP client in the Rust backend (stdio or SSE transport) that connects to user-configured MCP servers; (2) tool discovery — list each server's tools and merge them into the per-node/per-chat tool set alongside the built-in registry; (3) tool dispatch — route MCP tool calls through the client, feed results back as normal tool responses; (4) server management UI — add/edit/remove MCP server configs (command, args, env) in Settings or the server panel; (5) permission gating — MCP tools go through the same approve/deny flow as built-in tools. Open questions: transport preference (stdio vs SSE vs streamable HTTP), tool-name collision handling, per-node vs global server assignment, and whether to support MCP resources/prompts beyond tools.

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
