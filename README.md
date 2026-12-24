# Proverb

A local-first AI desktop app for running and managing local language models, with chat, voice-to-text, server management, and system monitoring — all on your own hardware.

## What it does

Proverb is a control center for local AI. It manages the lifecycle of local AI servers (start/stop, monitor logs, switch models, download new ones), provides a rich chat interface for talking to your models, and includes voice-to-text so you can dictate prompts with Whisper instead of typing.

## Features

- **Chat** — rich-text WYSIWYG message editor (Tiptap) with a markdown toolbar: bullets, numbered lists, headings, blockquotes, tables, bold/italic, and syntax-highlighted code blocks with language auto-detection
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
