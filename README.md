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

## Future ideas / open questions

- **Browser-based UI verification (Playwright)** — the review node currently verifies desktop UIs via the screenshot tool (coarse pixel descriptions from a vision model). A future `browser_check` tool would spin up a headless browser, navigate to a URL, and return DOM state plus a screenshot — precise, repeatable verification for web APIs and web UIs. Proverb targets both desktop apps and web development, so a tool that natively covers both is the goal.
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
