# Proverb

A local-first AI desktop app for running and managing local language models, with chat, voice-to-text, server management, and system monitoring — all on your own hardware.

## What it does

Proverb is a control center for local AI. It manages the lifecycle of local AI servers (start/stop, monitor logs, switch models, download new ones), provides a rich chat interface for talking to your models, and includes voice-to-text so you can dictate prompts with Whisper instead of typing.

## Features

- **Chat** — rich-text WYSIWYG message editor (Tiptap) with a markdown toolbar: bullets, numbered lists, headings, blockquotes, tables, bold/italic, and syntax-highlighted code blocks with language auto-detection
- **Flow progress** — chat flows show recursively nested, collapsible parallel-branch groups, each with per-node running/completed status, outputs, and tool activity. Each shared join runs after its sibling branches finish, outside those branch groups. Decisions select one route; reviews must pass before fanning out; Finish terminates its path. Completion reflects received execution events, not an assumed successful run. Nesting has no fixed depth limit; execution safety/step limits still apply. Concurrent branch approvals, tool-budget prompts, and Plan questions are queued independently so one branch cannot replace another branch's pending request; waiting controls remain visible inside collapsed progress groups. Branch text streams into its own node rather than mixing into the final answer. Failed runs preserve the progress breakdown and close the streaming indicator. Review verdicts accept a leading `PASS`/`FAIL` or an explicit `Verdict: PASS`/`FAIL` heading after the explanation, including Markdown formatting. Quoted/code examples, missing verdicts, and conflicting verdicts do not grant approval. Runs that stop before Finish are labeled as stopped, not complete.
- **Parallel split briefs** — one short, tool-free manager call per parallel split produces an immutable brief shared by all sibling branches. Nested splits append a scoped brief without rewriting the original mission or ancestor briefs. Each node receives its own instructions plus accumulated branch results, including the previous node's output and review feedback. Siblings remain isolated until their join; results merge once and continue downstream with inherited briefs. There are no per-worker/per-branch manager calls or join assessments in parallel traversal. Managers follow the canvas; existing review gates remain authoritative. Split briefs use the flow/default server, while Sub workers honor their node-specific server selection. Briefs appear in Flow progress, not the final chat answer. A split-brief failure stops the run instead of silently skipping briefing.
- **Voice to text** — dictate prompts via a local Whisper server, with client-side voice activity detection, live mic level monitoring, and input device selection
- **Server management** — start/stop/monitor local AI servers (Basalt, Ollama, Whisper) with live log output in each server card
- **Model management** — switch models per server, browse dynamic catalogs (Ollama library, HuggingFace), download with live progress, and edit server configs (e.g. Basalt context size, KV cache, GPU selection)
- **System monitoring** — CPU, memory, GPU, and disk I/O graphs with per-core breakdown
- **Terminal & Git** — integrated terminal panel and git panel for quick repo checks

## Built with

- [Tauri v2](https://tauri.app) (Rust backend)
- [SvelteKit](https://svelte.dev) + Svelte 5 (runes mode)
- [Tiptap](https://tiptap.dev) rich-text editor with highlight.js syntax highlighting
- whisper.cpp server for speech-to-text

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

## Known bugs & gotchas

### Native `<select>` swallows the first canvas gesture after a flow swap

**Symptom:** After switching flows via the dropdown, the first right-drag (pan) or left-drag (lasso) on the canvas does nothing. The second attempt works.

**Root cause:** The flow picker was a native `<select>` element. WebKitGTK's native popup grabs the pointer/focus for its lifetime. After the popup closes, the first subsequent pointer sequence can have its `pointermove`/`pointerup` events routed to the popup's teardown rather than the page. The `pointerdown` fires (so the gesture *starts*), but the drag never accumulates movement (so it dies instantly).

**Fix:** Replaced the native `<select>` with an in-page `<button>` + `.flow-dropdown` div. No native popup means no platform pointer grab, so the first gesture after a swap works normally.

**Diagnostic lesson:** The existing `nudgeLayerRepaint()` comment in `AgentCanvas.svelte` described a similar symptom ("first gesture after the swap appears frozen"), which primed the investigation toward compositor staleness. But the logs showed the gesture *started* — it was truncated, not frozen. When a gesture "doesn't work," check whether it never started vs. started but was cut short; the fix is different for each.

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
