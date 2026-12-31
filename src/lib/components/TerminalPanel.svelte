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
        'h@x0r': {
            background: '#031b02', foreground: '#2fd91f', cursor: '#2fd91f', selectionBackground: '#145b11',
            black: '#031b02', red: '#145b11', green: '#2fd91f', yellow: '#146c11',
            blue: '#2fd91f', magenta: '#146c11', cyan: '#145b11', white: '#2fd91f',
        },
        'red-dark': {
            background: '#1c1214', foreground: '#f0dcdc', cursor: '#f25c63', selectionBackground: '#4d262c',
            black: '#170e10', red: '#ff4d57', green: '#7fc98a', yellow: '#e0b45f',
            blue: '#f25c63', magenta: '#e07a9c', cyan: '#e08a7a', white: '#f0dcdc',
        },
        'green-dark': {
            background: '#121a14', foreground: '#dcedde', cursor: '#4ade80', selectionBackground: '#22402c',
            black: '#0e1510', red: '#f26d6d', green: '#4ade80', yellow: '#e0c95f',
            blue: '#4ade80', magenta: '#8adcb0', cyan: '#5fd6b0', white: '#dcedde',
        },
        'blue-dark': {
            background: '#101623', foreground: '#d8e2f2', cursor: '#5b9dff', selectionBackground: '#243a5e',
            black: '#0c111c', red: '#f26d7d', green: '#63c98a', yellow: '#e0b45f',
            blue: '#5b9dff', magenta: '#8f9dff', cyan: '#5bc8f2', white: '#d8e2f2',
        },
        'purple-dark': {
            background: '#171223', foreground: '#e4dcf5', cursor: '#b48aff', selectionBackground: '#3a2c5e',
            black: '#120e1c', red: '#f26d8c', green: '#6ecf92', yellow: '#e0b45f',
            blue: '#b48aff', magenta: '#d98aff', cyan: '#8ab4f2', white: '#e4dcf5',
        },
        'pink-dark': {
            background: '#1e1219', foreground: '#f2dce8', cursor: '#f472b6', selectionBackground: '#4d2640',
            black: '#180e14', red: '#fb5f7a', green: '#6ecf92', yellow: '#e0b45f',
            blue: '#f472b6', magenta: '#f472d0', cyan: '#e08ab4', white: '#f2dce8',
        },
        'yellow-dark': {
            background: '#1c1a10', foreground: '#f0ecd8', cursor: '#facc15', selectionBackground: '#4d4522',
            black: '#17150c', red: '#f26d6d', green: '#8fce6a', yellow: '#facc15',
            blue: '#facc15', magenta: '#f2b45f', cyan: '#e0d06a', white: '#f0ecd8',
        },
        'orange-dark': {
            background: '#1c1410', foreground: '#f0e2d8', cursor: '#fb923c', selectionBackground: '#4d3222',
            black: '#170f0c', red: '#f26d6d', green: '#8fce6a', yellow: '#fbbf24',
            blue: '#fb923c', magenta: '#f28a8a', cyan: '#f2b45f', white: '#f0e2d8',
        },
        'red-light': {
            background: '#faf0f0', foreground: '#3d1a1e', cursor: '#c22730', selectionBackground: '#e8c4c8',
            black: '#2a1214', red: '#c22730', green: '#2e7d43', yellow: '#8c5c1a',
            blue: '#c22730', magenta: '#a33a5e', cyan: '#a35a4a', white: '#5a3a3e',
        },
        'green-light': {
            background: '#f0faf2', foreground: '#1a3d22', cursor: '#1e8e4a', selectionBackground: '#c4e4cc',
            black: '#122a16', red: '#c23a3a', green: '#1e8e4a', yellow: '#8c6a1a',
            blue: '#1e8e4a', magenta: '#2a8e66', cyan: '#1a8e70', white: '#3a5e42',
        },
        'blue-light': {
            background: '#f0f4fa', foreground: '#1a2438', cursor: '#2563c2', selectionBackground: '#c4d4ec',
            black: '#141c2a', red: '#c23a4a', green: '#2e7d43', yellow: '#8c5c1a',
            blue: '#2563c2', magenta: '#5a5ac2', cyan: '#2a7aa3', white: '#3e4e6a',
        },
        'purple-light': {
            background: '#f5f0fa', foreground: '#2c1a3d', cursor: '#7c3aed', selectionBackground: '#d8c8ec',
            black: '#1e122a', red: '#c23a5e', green: '#2e7d43', yellow: '#8c5c1a',
            blue: '#7c3aed', magenta: '#a33ac2', cyan: '#5a6ac2', white: '#4e3e6a',
        },
        'pink-light': {
            background: '#faf0f5', foreground: '#3d1a2c', cursor: '#d43f8d', selectionBackground: '#ecc8dc',
            black: '#2a121e', red: '#d42a4a', green: '#2e7d43', yellow: '#8c5c1a',
            blue: '#d43f8d', magenta: '#c23aa3', cyan: '#a35a82', white: '#6a3e56',
        },
        'yellow-light': {
            background: '#faf8f0', foreground: '#3d361a', cursor: '#a3820a', selectionBackground: '#e8e0c0',
            black: '#2a2612', red: '#c23a3a', green: '#4a7d2a', yellow: '#a3820a',
            blue: '#a3820a', magenta: '#a36a2a', cyan: '#8a7d2a', white: '#6a5e3a',
        },
        'orange-light': {
            background: '#faf4f0', foreground: '#3d281a', cursor: '#d96a1a', selectionBackground: '#ecd4c0',
            black: '#2a1c12', red: '#c23a3a', green: '#4a7d2a', yellow: '#a3720a',
            blue: '#d96a1a', magenta: '#c25a5a', cyan: '#a37a3a', white: '#6a523e',
        },
        'minimalist-dark': {
            background: '#161616', foreground: '#e8e8e8', cursor: '#e8e8e8', selectionBackground: '#333333',
            black: '#161616', red: '#b0b0b0', green: '#8a8a8a', yellow: '#8a8a8a',
            blue: '#e8e8e8', magenta: '#8a8a8a', cyan: '#8a8a8a', white: '#e8e8e8',
        },
        'minimalist-light': {
            background: '#f4f4f4', foreground: '#1a1a1a', cursor: '#1a1a1a', selectionBackground: '#d0d0d0',
            black: '#1a1a1a', red: '#565656', green: '#7a7a7a', yellow: '#7a7a7a',
            blue: '#1a1a1a', magenta: '#7a7a7a', cyan: '#7a7a7a', white: '#1a1a1a',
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