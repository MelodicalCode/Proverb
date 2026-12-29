<script>
    import { onMount, onDestroy } from 'svelte';
    import { Terminal } from '@xterm/xterm';
    import { FitAddon } from '@xterm/addon-fit';
    import { WebLinksAddon } from '@xterm/addon-web-links';
    import '@xterm/xterm/css/xterm.css';
    import { api } from '$lib/api/tauri.js';
    import { listen } from '@tauri-apps/api/event';
    import { state as app } from '$lib/stores/app.svelte.js';

    let container = $state(null);
    let termId = $state(null);
    let unlistenOutput = null;
    let unlistenExit = null;
    let fitAddon = null;
    let resizeObserver = null;
    let term = null;

    // xterm themes per color scheme profile (xterm can't read CSS variables).
    const TERM_THEMES = {
        'tokyo-night': {
            background: '#1a1b26', foreground: '#c0caf5', cursor: '#c0caf5', selectionBackground: '#33467c',
            black: '#15161e', red: '#f7768e', green: '#9ece6a', yellow: '#e0af68',
            blue: '#7aa2f7', magenta: '#bb9af7', cyan: '#7dcfff', white: '#a9b1d6',
        },
        'tokyo-day': {
            background: '#e1e2e7', foreground: '#343b58', cursor: '#343b58', selectionBackground: '#b7c1dd',
            black: '#0f0f14', red: '#c6436e', green: '#385f0d', yellow: '#8c5c1a',
            blue: '#34548a', magenta: '#5a3e8a', cyan: '#0f657d', white: '#565f89',
        },
        'dracula': {
            background: '#282a36', foreground: '#f8f8f2', cursor: '#f8f8f2', selectionBackground: '#44475a',
            black: '#21222c', red: '#ff5555', green: '#50fa7b', yellow: '#f1fa8c',
            blue: '#bd93f9', magenta: '#ff79c6', cyan: '#8be9fd', white: '#f8f8f2',
        },
        'nord': {
            background: '#2e3440', foreground: '#eceff4', cursor: '#eceff4', selectionBackground: '#4c566a',
            black: '#3b4252', red: '#bf616a', green: '#a3be8c', yellow: '#ebcb8b',
            blue: '#81a1c1', magenta: '#b48ead', cyan: '#88c0d0', white: '#e5e9f0',
        },
        'gruvbox': {
            background: '#282828', foreground: '#ebdbb2', cursor: '#ebdbb2', selectionBackground: '#504945',
            black: '#3c3836', red: '#fb4934', green: '#b8bb26', yellow: '#fabd2f',
            blue: '#83a598', magenta: '#d3869b', cyan: '#8ec07c', white: '#a89984',
        },
        'monokai-pro': {
            background: '#2d2a2e', foreground: '#fcfcfa', cursor: '#fcfcfa', selectionBackground: '#575b61',
            black: '#403e41', red: '#ff6188', green: '#a9dc76', yellow: '#ffd866',
            blue: '#fc9867', magenta: '#ab9df2', cyan: '#78dce8', white: '#c1c0c0',
        },
        'solarized-dark': {
            background: '#002b36', foreground: '#839496', cursor: '#839496', selectionBackground: '#073642',
            black: '#073642', red: '#dc322f', green: '#859900', yellow: '#b58900',
            blue: '#268bd2', magenta: '#6c71c4', cyan: '#2aa198', white: '#eee8d5',
        },
        'solarized-light': {
            background: '#fdf6e3', foreground: '#657b83', cursor: '#586e75', selectionBackground: '#eee8d5',
            black: '#073642', red: '#dc322f', green: '#859900', yellow: '#b58900',
            blue: '#268bd2', magenta: '#6c71c4', cyan: '#2aa198', white: '#eee8d5',
        },
        'gray-dark': {
            background: '#121212', foreground: '#e0e0e0', cursor: '#e0e0e0', selectionBackground: '#3949ab',
            black: '#212121', red: '#ef9a9a', green: '#b9f6ca', yellow: '#ffe57f',
            blue: '#82b1ff', magenta: '#ce93d8', cyan: '#80deea', white: '#9e9e9e',
        },
        'light': {
            background: '#fafafa', foreground: '#18181b', cursor: '#18181b', selectionBackground: '#d4d4d8',
            black: '#27272a', red: '#dc2626', green: '#16a34a', yellow: '#d97706',
            blue: '#2563eb', magenta: '#9333ea', cyan: '#0891b2', white: '#71717a',
        },
        'high-contrast': {
            background: '#000000', foreground: '#f0f0f0', cursor: '#dddddd', selectionBackground: '#3a3a3a',
            black: '#1a1a1a', red: '#e0a3a3', green: '#7fbf8a', yellow: '#d9dea5',
            blue: '#9fb6d6', magenta: '#cc8c8c', cyan: '#9fc8c7', white: '#f0f0f0',
        },
        'high-contrast-light': {
            background: '#ffffff', foreground: '#000000', cursor: '#1a1a1a', selectionBackground: '#c8c8c8',
            black: '#1a1a1a', red: '#a33030', green: '#1e6b3a', yellow: '#6b6a1e',
            blue: '#1f4e79', magenta: '#7a3030', cyan: '#2e6b6a', white: '#f0f0f0',
        },
    };

    async function open() {
        if (!container) return;
        term = new Terminal({
            cursorBlink: true,
            fontSize: 13,
            fontFamily: "'JetBrains Mono', 'Fira Code', monospace",
            theme: TERM_THEMES[app.colorScheme] || TERM_THEMES['tokyo-night'],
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

    // Re-theme the terminal when the color scheme changes in Settings.
    $effect(() => {
        const scheme = app.colorScheme;
        if (term) term.options.theme = TERM_THEMES[scheme] || TERM_THEMES['tokyo-night'];
    });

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