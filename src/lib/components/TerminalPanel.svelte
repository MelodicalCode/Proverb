<script>
    import { onMount, onDestroy } from 'svelte';
    import { Terminal } from '@xterm/xterm';
    import { FitAddon } from '@xterm/addon-fit';
    import { WebLinksAddon } from '@xterm/addon-web-links';
    import '@xterm/xterm/css/xterm.css';
    import { api } from '$lib/api/tauri.js';
    import { listen } from '@tauri-apps/api/event';

    let container = $state(null);
    let termId = $state(null);
    let unlistenOutput = null;
    let unlistenExit = null;
    let fitAddon = null;
    let resizeObserver = null;

    async function open() {
        if (!container) return;
        const term = new Terminal({
            cursorBlink: true,
            fontSize: 13,
            fontFamily: "'JetBrains Mono', 'Fira Code', monospace",
            theme: {
                background: '#1a1b26',
                foreground: '#c0caf5',
                cursor: '#c0caf5',
                selectionBackground: '#33467c',
                black: '#15161e',
                red: '#f7768e',
                green: '#9ece6a',
                yellow: '#e0af68',
                blue: '#7aa2f7',
                magenta: '#bb9af7',
                cyan: '#7dcfff',
                white: '#a9b1d6',
            },
        });
        fitAddon = new FitAddon();
        term.loadAddon(fitAddon);
        term.loadAddon(new WebLinksAddon());
        term.open(container);
        fitAddon.fit();

        const info = await api.spawnTerminal(term.cols, term.rows);
        termId = info.id;

        term.onData((data) => {
            api.writeTerminal(termId, data);
        });

        unlistenOutput = await listen(`terminal://output/${termId}`, (event) => {
            term.write(event.payload);
        });
        unlistenExit = await listen(`terminal://exit/${termId}`, () => {
            term.write('\r\n\x1b[38;5;244m[process exited]\x1b[0m\r\n');
        });

        resizeObserver = new ResizeObserver(() => {
            if (fitAddon) {
                fitAddon.fit();
                api.resizeTerminal(termId, term.cols, term.rows);
            }
        });
        resizeObserver.observe(container);

        term.focus();
    }

    onMount(open);

    onDestroy(async () => {
        if (resizeObserver) resizeObserver.disconnect();
        if (unlistenOutput) unlistenOutput();
        if (unlistenExit) unlistenExit();
        if (termId) {
            try { await api.killTerminal(termId); } catch (e) { /* ignore */ }
        }
    });
</script>

<div class="terminal-container" bind:this={container}></div>

<style>
    .terminal-container {
        width: 100%;
        height: 100%;
        padding: 4px;
    }
</style>