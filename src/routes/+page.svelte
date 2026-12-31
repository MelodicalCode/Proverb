<script>
    import { onMount, onDestroy } from 'svelte';
    import { listen } from '@tauri-apps/api/event';
    import { getVersion } from '@tauri-apps/api/app';
    import StatusBar from '$lib/components/StatusBar.svelte';
    import PerfMonitor from '$lib/components/PerfMonitor.svelte';
    import ChatPanel from '$lib/components/ChatPanel.svelte';
    import TerminalPanel from '$lib/components/TerminalPanel.svelte';
    import ServerPanel from '$lib/components/ServerPanel.svelte';
    import GitPanel from '$lib/components/GitPanel.svelte';
    import AgentCanvas from '$lib/components/AgentCanvas.svelte';
    import BrowserSetup from '$lib/components/BrowserSetup.svelte';
    import { api } from '$lib/api/tauri.js';
    import { state as app } from '$lib/stores/app.svelte.js';

    let sidebarOpen = $state(false);
    let settingsOpen = $state(false);
    let settingsTip = $state(null);
    let tipAnchor = $state(null);
    let perfExpanded = $state(false);
    let canvasOpen = $state(false);
    /** @type {{ requestClose: () => Promise<void> } | null} */
    let canvas = $state(null);

    function toggleCanvas() {
        if (canvasOpen) void canvas?.requestClose();
        else canvasOpen = true;
    }
    let inputDevices = $state([]);
    let selectedInputDevice = $state('');
    let defaultServer = $state(null); // server name or null (not set)
    let chatServers = $state([]); // servers usable as chat targets (Whisper excluded)
    let micRms = $state(0);
    let micNoise = $state(0);
    let micMonitoring = $state(false);
    let unlistenLevel = null;
    let colorScheme = $state('tokyo-night');
    // User opt-in for plain-text API key storage when the OS keyring is
    // unavailable (see server/mod.rs store_api_key).
    let allowPlaintextKeys = $state(false);
    // Dev mode: leave servers Proverb started running when the app exits,
    // so an external dev session can take over without restarting them.
    let devMode = $state(false);
    let appVersion = $state('');
    app.toggleTerminal = () => { app.terminalOpen = !app.terminalOpen; };

    // ---- Color schemes ----------------------------------------------------
    // Each profile defines the full set of CSS custom properties the app
    // styles consume. Applying one sets them on :root so every component
    // (which all reference var(--…)) re-themes instantly.
    const COLOR_SCHEMES = {
        'tokyo-night': {
            label: 'Tokyo Night',
            vars: {
                '--bg': '#1a1b26', '--bg-secondary': '#16161e', '--bg-tertiary': '#24283b',
                '--text': '#c0caf5', '--text-muted': '#565f89', '--border': '#2a2e3f',
                '--accent': '#7aa2f7', '--success': '#9ece6a', '--warning': '#e0af68', '--error': '#f7768e',
                '--grid': '#22243a',
            },
        },
        'tokyo-day': {
            label: 'Tokyo Day',
            vars: {
                '--bg': '#e1e2e7', '--bg-secondary': '#d5d6db', '--bg-tertiary': '#c8cad1',
                '--text': '#343b58', '--text-muted': '#7982a3', '--border': '#b4b5b9',
                '--accent': '#34548a', '--success': '#385f0d', '--warning': '#8c5c1a', '--error': '#c6436e',
                '--grid': '#d0d1d6',
            },
        },
        'solarized-dark': {
            label: 'Solarized Dark',
            vars: {
                '--bg': '#002b36', '--bg-secondary': '#00212b', '--bg-tertiary': '#073642',
                '--text': '#839496', '--text-muted': '#586e75', '--border': '#204550',
                '--accent': '#268bd2', '--success': '#859900', '--warning': '#b58900', '--error': '#dc322f',
                '--grid': '#04323d',
            },
        },
        'solarized-light': {
            label: 'Solarized Light',
            vars: {
                '--bg': '#fdf6e3', '--bg-secondary': '#eee8d5', '--bg-tertiary': '#e3dcc6',
                '--text': '#657b83', '--text-muted': '#93a1a1', '--border': '#d6cfae',
                '--accent': '#268bd2', '--success': '#859900', '--warning': '#b58900', '--error': '#dc322f',
                '--grid': '#f0e9d4',
            },
        },
        'gray-dark': {
            label: 'Dark',
            vars: {
                // Material Design gray scale: 900 surfaces, 800/700 elevation,
                // gray-400 text, gray-600 muted, gray-700 borders.
                '--bg': '#121212', '--bg-secondary': '#1e1e1e', '--bg-tertiary': '#2c2c2c',
                '--text': '#e0e0e0', '--text-muted': '#9e9e9e', '--border': '#424242',
                '--accent': '#82b1ff', '--success': '#b9f6ca', '--warning': '#ffe57f', '--error': '#ef9a9a',
                '--grid': '#262626',
            },
        },
        'light': {
            label: 'Light',
            vars: {
                '--bg': '#fafafa', '--bg-secondary': '#f0f0f0', '--bg-tertiary': '#e4e4e7',
                '--text': '#18181b', '--text-muted': '#71717a', '--border': '#d4d4d8',
                '--accent': '#2563eb', '--success': '#16a34a', '--warning': '#d97706', '--error': '#dc2626',
                '--grid': '#ececef',
            },
        },
        'minimalist-dark': {
            label: 'Minimalist Dark',
            vars: {
                '--bg': '#161616', '--bg-secondary': '#161616', '--bg-tertiary': '#161616',
                '--text': '#e8e8e8', '--text-muted': '#8a8a8a', '--border': '#333333',
                '--accent': '#e8e8e8', '--success': '#8a8a8a', '--warning': '#8a8a8a', '--error': '#b0b0b0',
                '--grid': '#161616',
                // Button/control borders blend into the surface; only the
                // layout segment lines (tabs, editor, status bar) stay visible.
                '--btn-border': '#161616',
            },
        },
        'minimalist-light': {
            label: 'Minimalist Light',
            vars: {
                '--bg': '#f4f4f4', '--bg-secondary': '#f4f4f4', '--bg-tertiary': '#f4f4f4',
                '--text': '#1a1a1a', '--text-muted': '#7a7a7a', '--border': '#d0d0d0',
                '--accent': '#1a1a1a', '--success': '#7a7a7a', '--warning': '#7a7a7a', '--error': '#565656',
                '--grid': '#f4f4f4',
                '--btn-border': '#f4f4f4',
            },
        },
        // Mirrors the user's VS Code "Default High Contrast" setup: pure black
        // surfaces, #dddddd borders everywhere, and the semantic-token palette
        // from their settings.json (teal variables, blue parameters, yellow
        // methods, green structs, red classes).
        'high-contrast': {
            label: 'High Contrast Dark',
            vars: {
                '--bg': '#000000', '--bg-secondary': '#000000', '--bg-tertiary': '#0f0f0f',
                '--text': '#f0f0f0', '--text-muted': '#9fc8c7', '--border': '#dddddd',
                '--accent': '#9fb6d6', '--success': '#7fbf8a', '--warning': '#d9dea5', '--error': '#e0a3a3',
                // Canvas grid: muted dark gray — the grid is irrelevant for
                // contrast, so it shouldn't compete with the #ddd borders.
                '--grid': '#2a2a2a',
            },
        },
        // Light counterpart of High Contrast: pure white surfaces, near-black
        // borders, and darkened versions of the same semantic-token hues so
        // every color keeps WCAG-level contrast against white.
        'high-contrast-light': {
            label: 'High Contrast Light',
            vars: {
                '--bg': '#ffffff', '--bg-secondary': '#ffffff', '--bg-tertiary': '#f0f0f0',
                '--text': '#000000', '--text-muted': '#2e6b6a', '--border': '#1a1a1a',
                '--accent': '#1f4e79', '--success': '#1e6b3a', '--warning': '#6b6a1e', '--error': '#a33030',
                // Muted light gray grid — same reasoning as High Contrast Dark.
                '--grid': '#d8d8d8',
            },
        },
        // Hue-themed profiles, interleaved dark/light per hue so the
        // picker alternates Red Dark, Red Light, Green Dark, Green Light, ...
        // Dark: neutral surfaces tinted toward the hue, hue as accent.
        // Light: near-white tinted surfaces with darkened accents.
        'red-dark': {
            label: 'Red Dark',
            vars: {
                '--bg': '#1c1214', '--bg-secondary': '#170e10', '--bg-tertiary': '#2a1a1e',
                '--text': '#f0dcdc', '--text-muted': '#8f6a6d', '--border': '#3d262a',
                '--accent': '#f25c63', '--success': '#7fc98a', '--warning': '#e0b45f', '--error': '#ff4d57',
                '--grid': '#241619',
            },
        },
        'red-light': {
            label: 'Red Light',
            vars: {
                '--bg': '#faf0f0', '--bg-secondary': '#f2e4e4', '--bg-tertiary': '#e8d4d4',
                '--text': '#3d1a1e', '--text-muted': '#8f5a60', '--border': '#d4b4b8',
                '--accent': '#c22730', '--success': '#2e7d43', '--warning': '#8c5c1a', '--error': '#c22730',
                '--grid': '#eedcdc',
            },
        },
        'green-dark': {
            label: 'Green Dark',
            vars: {
                '--bg': '#121a14', '--bg-secondary': '#0e1510', '--bg-tertiary': '#1a2a1e',
                '--text': '#dcedde', '--text-muted': '#6d8f74', '--border': '#263d2c',
                '--accent': '#4ade80', '--success': '#4ade80', '--warning': '#e0c95f', '--error': '#f26d6d',
                '--grid': '#16241a',
            },
        },
        'green-light': {
            label: 'Green Light',
            vars: {
                '--bg': '#f0faf2', '--bg-secondary': '#e4f2e7', '--bg-tertiary': '#d4e8d8',
                '--text': '#1a3d22', '--text-muted': '#5a8f66', '--border': '#b4d4bc',
                '--accent': '#1e8e4a', '--success': '#1e8e4a', '--warning': '#8c6a1a', '--error': '#c23a3a',
                '--grid': '#dceddf',
            },
        },
        'blue-dark': {
            label: 'Blue Dark',
            vars: {
                '--bg': '#101623', '--bg-secondary': '#0c111c', '--bg-tertiary': '#182236',
                '--text': '#d8e2f2', '--text-muted': '#68799c', '--border': '#24324d',
                '--accent': '#5b9dff', '--success': '#63c98a', '--warning': '#e0b45f', '--error': '#f26d7d',
                '--grid': '#141d2e',
            },
        },
        'blue-light': {
            label: 'Blue Light',
            vars: {
                '--bg': '#f0f4fa', '--bg-secondary': '#e4eaf4', '--bg-tertiary': '#d4ddec',
                '--text': '#1a2438', '--text-muted': '#5a6f94', '--border': '#b4c4dc',
                '--accent': '#2563c2', '--success': '#2e7d43', '--warning': '#8c5c1a', '--error': '#c23a4a',
                '--grid': '#dce4f0',
            },
        },
        'purple-dark': {
            label: 'Purple Dark',
            vars: {
                '--bg': '#171223', '--bg-secondary': '#120e1c', '--bg-tertiary': '#231a36',
                '--text': '#e4dcf5', '--text-muted': '#82729e', '--border': '#352a4d',
                '--accent': '#b48aff', '--success': '#6ecf92', '--warning': '#e0b45f', '--error': '#f26d8c',
                '--grid': '#1d162e',
            },
        },
        'purple-light': {
            label: 'Purple Light',
            vars: {
                '--bg': '#f5f0fa', '--bg-secondary': '#ece4f4', '--bg-tertiary': '#dfd4ec',
                '--text': '#2c1a3d', '--text-muted': '#7a5a94', '--border': '#c8b4dc',
                '--accent': '#7c3aed', '--success': '#2e7d43', '--warning': '#8c5c1a', '--error': '#c23a5e',
                '--grid': '#e6dcf0',
            },
        },
        'pink-dark': {
            label: 'Pink Dark',
            vars: {
                '--bg': '#1e1219', '--bg-secondary': '#180e14', '--bg-tertiary': '#2d1a25',
                '--text': '#f2dce8', '--text-muted': '#9c6f88', '--border': '#402634',
                '--accent': '#f472b6', '--success': '#6ecf92', '--warning': '#e0b45f', '--error': '#fb5f7a',
                '--grid': '#271620',
            },
        },
        'pink-light': {
            label: 'Pink Light',
            vars: {
                '--bg': '#faf0f5', '--bg-secondary': '#f2e4ec', '--bg-tertiary': '#e8d4e0',
                '--text': '#3d1a2c', '--text-muted': '#945a78', '--border': '#dcb4c8',
                '--accent': '#d43f8d', '--success': '#2e7d43', '--warning': '#8c5c1a', '--error': '#d42a4a',
                '--grid': '#eedce6',
            },
        },
        'yellow-dark': {
            label: 'Yellow Dark',
            vars: {
                '--bg': '#1c1a10', '--bg-secondary': '#17150c', '--bg-tertiary': '#2a2718',
                '--text': '#f0ecd8', '--text-muted': '#8f8a63', '--border': '#3d3924',
                '--accent': '#facc15', '--success': '#8fce6a', '--warning': '#facc15', '--error': '#f26d6d',
                '--grid': '#242114',
            },
        },
        'yellow-light': {
            label: 'Yellow Light',
            vars: {
                '--bg': '#faf8f0', '--bg-secondary': '#f2eee0', '--bg-tertiary': '#e8e2d0',
                '--text': '#3d361a', '--text-muted': '#8f8256', '--border': '#d8ccaa',
                '--accent': '#a3820a', '--success': '#4a7d2a', '--warning': '#a3820a', '--error': '#c23a3a',
                '--grid': '#eee8d8',
            },
        },
        'orange-dark': {
            label: 'Orange Dark',
            vars: {
                '--bg': '#1c1410', '--bg-secondary': '#170f0c', '--bg-tertiary': '#2a1e16',
                '--text': '#f0e2d8', '--text-muted': '#8f7a63', '--border': '#3d2e22',
                '--accent': '#fb923c', '--success': '#8fce6a', '--warning': '#fbbf24', '--error': '#f26d6d',
                '--grid': '#241a13',
            },
        },
        'orange-light': {
            label: 'Orange Light',
            vars: {
                '--bg': '#faf4f0', '--bg-secondary': '#f2eae2', '--bg-tertiary': '#e8dcd0',
                '--text': '#3d281a', '--text-muted': '#94725a', '--border': '#dcc4b0',
                '--accent': '#d96a1a', '--success': '#4a7d2a', '--warning': '#a3720a', '--error': '#c23a3a',
                '--grid': '#eee2d8',
            },
        },
        'dracula': {
            label: 'Dracula',
            vars: {
                '--bg': '#282a36', '--bg-secondary': '#21222c', '--bg-tertiary': '#343746',
                '--text': '#f8f8f2', '--text-muted': '#6272a4', '--border': '#44475a',
                '--accent': '#bd93f9', '--success': '#50fa7b', '--warning': '#f1fa8c', '--error': '#ff5555',
                '--grid': '#313340',
            },
        },
        'nord': {
            label: 'Nord',
            vars: {
                '--bg': '#2e3440', '--bg-secondary': '#272c36', '--bg-tertiary': '#3b4252',
                '--text': '#eceff4', '--text-muted': '#616e88', '--border': '#4c566a',
                '--accent': '#88c0d0', '--success': '#a3be8c', '--warning': '#ebcb8b', '--error': '#bf616a',
                '--grid': '#353b48',
            },
        },
        'gruvbox': {
            label: 'Gruvbox',
            vars: {
                '--bg': '#282828', '--bg-secondary': '#1d2021', '--bg-tertiary': '#3c3836',
                '--text': '#ebdbb2', '--text-muted': '#a89984', '--border': '#504945',
                '--accent': '#83a598', '--success': '#b8bb26', '--warning': '#fabd2f', '--error': '#fb4934',
                '--grid': '#303030',
            },
        },
        'monokai-pro': {
            label: 'Monokai Pro',
            vars: {
                '--bg': '#2d2a2e', '--bg-secondary': '#221f22', '--bg-tertiary': '#403e41',
                '--text': '#fcfcfa', '--text-muted': '#939293', '--border': '#575b61',
                '--accent': '#ffd866', '--success': '#a9dc76', '--warning': '#fc9867', '--error': '#ff6188',
                '--grid': '#363337',
            },
        },
        // High Contrast Dark re-skinned as a classic Fallout-style green
        // phosphor terminal: black surfaces, muted green tokens.
        'h@x0r': {
            label: 'h@x0r',
            vars: {
                '--bg': '#031b02', '--bg-secondary': '#031b02', '--bg-tertiary': '#073605',
                '--text': '#2fd91f', '--text-muted': '#145b11', '--border': '#146c11',
                '--accent': '#2fd91f', '--success': '#2fd91f', '--warning': '#146c11', '--error': '#145b11',
                // Canvas grid: darkest step of the palette.
                '--grid': '#0e4e0b',
            },
        },
        // Minimalist profiles: every surface (backgrounds, bubbles, buttons,
        // round controls) shares one flat color so the UI reads as a single
        // slab; only the thin separation/segmentation lines and text carry
        // any contrast.
   };

   function applyColorScheme(name) {
        const scheme = COLOR_SCHEMES[name] || COLOR_SCHEMES['tokyo-night'];
        const root = document.documentElement;
        // Clear previous scheme's vars first so profiles without an override
        // (e.g. --grid) fall back to the :root default instead of inheriting.
        for (const prop of Object.keys(COLOR_SCHEMES['tokyo-night'].vars).concat(['--grid', '--btn-border'])) {
            root.style.removeProperty(prop);
        }
        for (const [prop, value] of Object.entries(scheme.vars)) {
            root.style.setProperty(prop, value);
        }
        // Let components that hardcode color-scheme (scrollbars, form controls) adapt.
        const lightSchemes = ['light', 'high-contrast-light', 'solarized-light', 'tokyo-day',
            'red-light', 'green-light', 'blue-light', 'purple-light', 'pink-light', 'yellow-light', 'orange-light',
            'minimalist-light'];
        root.style.colorScheme = lightSchemes.includes(name) ? 'light' : 'dark';
        // Expose the scheme name as an attribute so components can scope
        // scheme-specific overrides (e.g. the user chat bubble in high contrast).
        root.dataset.colorScheme = name;
        // Notify the terminal panel so xterm re-themes too.
        app.colorScheme = name;
    }

    async function togglePlaintextKeys(checked) {
        allowPlaintextKeys = checked;
        try {
            const current = await api.getAgentCanvasSettings();
            await api.saveAgentCanvasSettings({
                max_tool_calls_per_node: current.max_tool_calls_per_node,
                context_compact_threshold: current.context_compact_threshold,
                disabled_tools: current.disabled_tools || [],
                color_scheme: current.color_scheme,
                allow_plaintext_keys: checked,
            });
        } catch (e) { console.error('Failed to save key storage setting:', e); }
    }

    async function toggleLoopPrevention(checked) {
        loopPrevention = checked;
        try {
            const current = await api.getAgentCanvasSettings();
            await api.saveAgentCanvasSettings({
                max_tool_calls_per_node: current.max_tool_calls_per_node,
                context_compact_threshold: current.context_compact_threshold,
                disabled_tools: current.disabled_tools || [],
                loop_prevention: checked,
            });
        } catch (e) { console.error('Failed to save loop prevention setting:', e); }
    }

    /** @param {boolean} checked */
    async function toggleDevMode(checked) {
        devMode = checked;
        try {
            const current = await api.getAgentCanvasSettings();
            await api.saveAgentCanvasSettings({
                max_tool_calls_per_node: current.max_tool_calls_per_node,
                context_compact_threshold: current.context_compact_threshold,
                disabled_tools: current.disabled_tools || [],
                dev_mode: checked,
            });
        } catch (e) { console.error('Failed to save dev mode setting:', e); }
    }

    async function selectColorScheme(name) {
        colorScheme = name;
        applyColorScheme(name);
        try {
            const current = await api.getAgentCanvasSettings();
            await api.saveAgentCanvasSettings({
                max_tool_calls_per_node: current.max_tool_calls_per_node,
                context_compact_threshold: current.context_compact_threshold,
                disabled_tools: current.disabled_tools || [],
                color_scheme: name,
            });
        } catch (e) { console.error('Failed to save color scheme:', e); }
    }

    async function loadInputDevices() {
        try {
            inputDevices = await api.listInputDevices();
            const saved = await api.getInputDevice();
            selectedInputDevice = saved || '';
        } catch (e) { console.error('Failed to load input devices:', e); }
    }

    async function loadDefaultServer() {
        try {
            const [servers, saved] = await Promise.all([api.listServers(), api.getDefaultServer()]);
            chatServers = servers.filter(s => s.name !== 'Whisper');
            defaultServer = saved || null;
        } catch (e) { console.error('Failed to load default server:', e); }
    }

    async function selectDefaultServer(name) {
        defaultServer = name;
        try {
            await api.saveDefaultServer(name);
        } catch (e) { console.error('Failed to save default server:', e); }
    }

    // Chat settings (max tool calls per node lives in the chat's ⛏ chip now)
    let contextCompact = $state(85);
    let contextCompactDraft = $state('85');
    let loopPrevention = $state(false); // interrupt nodes that repeat the same tool call

    async function loadAgentCanvasSettings() {
        try {
            const s = await api.getAgentCanvasSettings();
            contextCompact = s.context_compact_threshold;
            contextCompactDraft = String(s.context_compact_threshold);
            colorScheme = s.color_scheme || 'tokyo-night';
            allowPlaintextKeys = !!s.allow_plaintext_keys;
            loopPrevention = !!s.loop_prevention;
            devMode = !!s.dev_mode;
            applyColorScheme(colorScheme);
        } catch (e) { console.error('Failed to load canvas settings:', e); }
    }

    function showTip(e, tip) {
        const rect = e.currentTarget.getBoundingClientRect();
        const modal = e.currentTarget.closest('.settings-modal').getBoundingClientRect();
        settingsTip = tip;
        tipAnchor = {
            left: rect.left - modal.left + rect.width / 2,
            top: rect.top - modal.top - 8
        };
    }

    async function saveContextCompact() {
        const value = parseInt(contextCompactDraft, 10);
        if (!Number.isFinite(value) || value < 1 || value > 100) {
            contextCompactDraft = String(contextCompact);
            return;
        }
        try {
            // Preserve the tool-rounds setting edited from the chat's ⛏ chip.
            const current = await api.getAgentCanvasSettings();
            await api.saveAgentCanvasSettings({
                max_tool_calls_per_node: current.max_tool_calls_per_node,
                context_compact_threshold: value,
                disabled_tools: current.disabled_tools || [],
            });
            contextCompact = value;
            contextCompactDraft = String(value);
        } catch (e) {
            console.error('Failed to save canvas settings:', e);
            contextCompactDraft = String(contextCompact);
        }
    }

    async function selectDevice(id) {
        selectedInputDevice = id;
        try {
            await api.setInputDevice(id);
        } catch (e) { console.error('Failed to save input device:', e); }
        // Restart the monitor so it re-opens on the new default source
        if (micMonitoring) {
            await api.stopInputLevel();
            await api.startInputLevel();
        }
    }

    async function toggleMicMonitor() {
        if (micMonitoring) {
            micMonitoring = false;
            micRms = 0;
            await api.stopInputLevel();
        } else {
            try {
                await api.startInputLevel();
                micMonitoring = true;
            } catch (e) { console.error('Failed to start level monitor:', e); }
        }
    }

    onMount(async () => {
        unlistenLevel = await listen('speech://level', (e) => {
            const p = e.payload || {};
            micRms = p.rms ?? 0;
            micNoise = p.noise ?? 0;
        });
    });

    onDestroy(() => {
        if (unlistenLevel) unlistenLevel();
        api.stopInputLevel();
    });

    onMount(async () => {
        try {
            appVersion = await getVersion();
            const { getCurrentWindow } = await import('@tauri-apps/api/window');
            await getCurrentWindow().setTitle(`Proverb v${appVersion}`);
        } catch (e) { /* keep default title */ }

        // Apply the saved color scheme as early as possible so the app doesn't
        // flash the default palette before the settings modal is opened.
        try {
            const s = await api.getAgentCanvasSettings();
            colorScheme = s.color_scheme || 'tokyo-night';
            applyColorScheme(colorScheme);
        } catch (e) { /* keep default */ }

        try {
            const stats = await api.getSystemStats();
            app.systemStats = stats;
        } catch (e) { console.error(e); }

        try {
            const models = await api.listModels();
            app.models = models;
            const active = await api.getActiveModel();
            if (active) app.activeModel = active.id;
        } catch (e) { console.error(e); }

        try {
            app.servers = await api.listServers();
        } catch (e) { console.error(e); }
    });
</script>

<div class="app">
    <StatusBar
        onSettingsClick={() => { settingsOpen = true; loadInputDevices(); loadDefaultServer(); loadAgentCanvasSettings(); }}
        colorScheme={colorScheme}
        colorSchemes={Object.entries(COLOR_SCHEMES)}
        devMode={import.meta.env.DEV ? devMode : undefined}
        onDevModeToggle={import.meta.env.DEV ? toggleDevMode : null}
    />

    <div class="main-layout">
        {#if sidebarOpen}
        <div class="sidebar">
            <div class="sidebar-header">
                <span class="sidebar-title">Explorer</span>
                <button class="sidebar-close" onclick={() => sidebarOpen = false} title="Collapse sidebar">✕</button>
            </div>
            <div class="sidebar-scroll">
                <div class="sidebar-section">
                    <ServerPanel />
                </div>
                <div class="sidebar-section">
                    <GitPanel />
                </div>
            </div>
        </div>
        {/if}

        <div class="content">
            <div class="content-header">
                {#if !sidebarOpen}
                    <button class="sidebar-toggle" onclick={() => sidebarOpen = true} title="Expand sidebar">☰</button>
                {/if}
                <span class="content-title">Chat</span>
                <div style="flex: 1;"></div>
                <button class={['header-btn', { active: canvasOpen }]} onclick={toggleCanvas} title={canvasOpen ? 'Close agent canvas' : 'Open agent canvas'}>⧉</button>
                <button class={['header-btn', { active: app.terminalOpen }]} onclick={() => app.terminalOpen = !app.terminalOpen} title={app.terminalOpen ? 'Hide terminal' : 'Show terminal'}>⌘</button>
                <button class="header-btn" onclick={() => perfExpanded = !perfExpanded} title={perfExpanded ? 'Collapse performance monitor' : 'Expand performance monitor'}>{perfExpanded ? '▾' : '▸'}</button>
            </div>
            <div class="panel-content">
                <ChatPanel />
            </div>
            {#if app.terminalOpen}
                <div class="terminal-panel">
                    <div class="terminal-header">
                        <span class="terminal-title">Terminal</span>
                        <button class="terminal-close" onclick={() => app.terminalOpen = false} title="Close terminal">✕</button>
                    </div>
                    <div class="terminal-body">
                        <TerminalPanel />
                    </div>
                </div>
            {/if}
        </div>

        <PerfMonitor expanded={perfExpanded} />
    </div>

    {#if canvasOpen}
    <div class="canvas-overlay" onclick={() => canvas?.requestClose()} role="presentation">
        <div class="canvas-modal" onclick={(e) => e.stopPropagation()} onkeydown={(e) => { e.stopPropagation(); if (e.key === 'Escape') void canvas?.requestClose(); }} role="dialog" aria-modal="true" aria-label="Agent Canvas" tabindex="-1">
            <AgentCanvas bind:this={canvas} onClose={() => canvasOpen = false} />
        </div>
    </div>
    {/if}

    {#if settingsOpen}
    <div class="settings-overlay" onclick={() => settingsOpen = false} role="presentation">
        <div class="settings-modal" onclick={(e) => e.stopPropagation()} onkeydown={(e) => { e.stopPropagation(); if (e.key === 'Escape') settingsOpen = false; }} role="dialog" aria-modal="true" aria-label="Settings" tabindex="-1">
            <h4>Settings</h4>
            <BrowserSetup />
            <div class="settings-divider"></div>
            <div class="settings-section">
                <label for="settings-voice-input"
                    class="settings-label tip-target"
                    onmouseenter={(e) => showTip(e, { title: 'Voice Input Device', hint: 'The microphone used for voice input. System Default uses your OS default capture device.' })}
                    onmouseleave={() => settingsTip = null}
                >Voice Input Device</label>
                <select id="settings-voice-input"
                    class="settings-select"
                    value={selectedInputDevice}
                    onchange={(e) => selectDevice(e.currentTarget.value)}
                >
                    <option value="">System Default</option>
                    {#each inputDevices as device}
                        <option value={device.id}>{device.name}</option>
                    {/each}
                </select>
                <div class="settings-row">
                    <button class="settings-refresh" onclick={loadInputDevices}>Refresh</button>
                    <button class="settings-refresh" onclick={toggleMicMonitor}>
                        {micMonitoring ? 'Stop Test' : 'Test Mic'}
                    </button>
                </div>
                {#if micMonitoring}
                <div class="level-meter">
                    <div class="level-bar" style="width: {Math.min(100, Math.max(0, (micRms - micNoise) / Math.max(micNoise, 0.002) * 50))}%"></div>
                    <span class="level-text">noise {(micNoise * 1000).toFixed(1)} · level {(micRms * 1000).toFixed(1)}</span>
                </div>
                <div class="level-hint">Talk into the mic — the bar bounces with your voice above the noise floor.</div>
                {/if}
            </div>
            <div class="settings-divider"></div>
            <div class="settings-section">
                <label for="settings-default-server"
                    class="settings-label tip-target"
                    onmouseenter={(e) => showTip(e, { title: 'Default AI Server', hint: 'Chats left on "Default model" route to this server. If none is set, sending is blocked until you pick one.' })}
                    onmouseleave={() => settingsTip = null}
                >Default AI Server</label>
                <select id="settings-default-server"
                    class="settings-select"
                    value={defaultServer ?? ''}
                    onchange={(e) => selectDefaultServer(e.currentTarget.value || null)}
                >
                    <option value="">Not set</option>
                    {#each chatServers as server}
                        <option value={server.name}>{server.name}{server.running ? '' : ' (offline)'}</option>
                    {/each}
                </select>
            </div>
            <div class="settings-divider"></div>
            <div class="settings-section">
                <label for="settings-color-scheme"
                    class="settings-label tip-target"
                    onmouseenter={(e) => showTip(e, { title: 'Color Scheme', hint: 'The app-wide color profile. Applies instantly and is remembered across restarts.' })}
                    onmouseleave={() => settingsTip = null}
                >Color Scheme</label>
                <select id="settings-color-scheme"
                    class="settings-select"
                    value={colorScheme}
                    onchange={(e) => selectColorScheme(e.currentTarget.value)}
                >
                    {#each Object.entries(COLOR_SCHEMES) as [key, scheme] (key)}
                        <option value={key}>{scheme.label}</option>
                    {/each}
                </select>
                <div class="scheme-swatches">
                    {#each Object.entries(COLOR_SCHEMES) as [key, scheme] (key)}
                        <button
                            class={['scheme-swatch', { active: colorScheme === key }]}
                            title={scheme.label}
                            onclick={() => selectColorScheme(key)}
                            style="background: {scheme.vars['--bg']}; border-color: {scheme.vars['--border']};"
                        >
                            <span class="swatch-dot" style="background: {scheme.vars['--accent']};"></span>
                            <span class="swatch-dot" style="background: {scheme.vars['--success']};"></span>
                            <span class="swatch-dot" style="background: {scheme.vars['--error']};"></span>
                        </button>
                    {/each}
                </div>
            </div>
            <div class="settings-divider"></div>
            <div class="settings-section">
                <div role="note"
                    class="settings-label tip-target"
                    onmouseenter={(e) => showTip(e, { title: 'API Key Storage', hint: 'Custom server API keys are stored in the OS keyring (GNOME Keyring / KWallet). If no keyring is available, you can opt in to storing them as plain text in the config file instead.' })}
                    onmouseleave={() => settingsTip = null}
                >API Key Storage</div>
                <label class="settings-checkbox-row">
                    <input
                        type="checkbox"
                        class="settings-checkbox"
                        checked={allowPlaintextKeys}
                        onchange={(e) => togglePlaintextKeys(e.currentTarget.checked)}
                    />
                    <span class="settings-checkbox-label">Allow plain-text API keys when the keyring is unavailable</span>
                </label>
            </div>
            <div class="settings-section">
                <div role="note"
                    class="settings-label tip-target"
                    onmouseenter={(e) => showTip(e, { title: 'Loop Prevention', hint: 'Watches every tool call each node makes. When the same call repeats a third time, the node is interrupted and restarted with context telling it where it was looping — so it continues without repeating the cycle. Off by default.' })}
                    onmouseleave={() => settingsTip = null}
                >Loop Prevention</div>
                <label class="settings-checkbox-row">
                    <input
                        type="checkbox"
                        class="settings-checkbox"
                        checked={loopPrevention}
                        onchange={(e) => toggleLoopPrevention(e.currentTarget.checked)}
                    />
                    <span class="settings-checkbox-label">Interrupt agents that repeat the same tool call in a loop</span>
                </label>
            </div>
            {#if import.meta.env.DEV}
            <div class="settings-section">
                <div role="note"
                    class="settings-label tip-target"
                    onmouseenter={(e) => showTip(e, { title: 'Dev Mode', hint: 'When Proverb exits, servers it started (Basalt, Ollama, Whisper) keep running instead of being shut down — so you can switch to an external dev session (e.g. npm run tauri dev) without restarting them. Off by default. Dev-only feature, never present in production builds.' })}
                    onmouseleave={() => settingsTip = null}
                >Dev Mode</div>
                <label class="settings-checkbox-row">
                    <input
                        type="checkbox"
                        class="settings-checkbox"
                        checked={devMode}
                        onchange={(e) => toggleDevMode(e.currentTarget.checked)}
                    />
                    <span class="settings-checkbox-label">Leave servers running when Proverb exits (for dev handoff)</span>
                </label>
            </div>
            {/if}
            <div class="settings-section">
                <div class="settings-label">Chat</div>
                <div class="settings-row">
                    <label for="settings-context-compact"
                        class="settings-label tip-target"
                        style="margin: 0;"
                        onmouseenter={(e) => showTip(e, { title: 'Compact context at %', hint: 'When the conversation reaches this percentage of the model\'s context window, older messages are summarized automatically. Default: 85.' })}
                        onmouseleave={() => settingsTip = null}
                    >Compact context at %</label>
                    <input
                        id="settings-context-compact"
                        class="settings-input"
                        type="number"
                        min="1"
                        max="100"
                        bind:value={contextCompactDraft}
                        onblur={saveContextCompact}
                        onkeydown={(e) => { if (e.key === 'Enter') saveContextCompact(); }}
                    />
                </div>
            </div>
            {#if settingsTip}
            <div class="settings-tip-bubble" style="left: {tipAnchor.left}px; top: {tipAnchor.top}px;">
                <div class="bubble-title">{settingsTip.title}</div>
                <div class="bubble-hint">{settingsTip.hint}</div>
                <div class="bubble-arrow"></div>
            </div>
            {/if}
            <div class="settings-actions">
                <button class="settings-close" onclick={() => settingsOpen = false}>Close</button>
            </div>
        </div>
    </div>
    {/if}
</div>

<style>
    :global(*) {
        box-sizing: border-box;
        margin: 0;
        padding: 0;
    }

    :global(:root) {
        --bg: #1a1b26;
        --bg-secondary: #16161e;
        --bg-tertiary: #24283b;
        --text: #c0caf5;
        --text-muted: #565f89;
        --border: #2a2e3f;
        --accent: #7aa2f7;
        --success: #9ece6a;
        --warning: #e0af68;
        --error: #f7768e;
        /* Button/control border color. Defaults to --border; minimalist
           schemes override it to match the background so controls have no
           visible outline while segment lines (--border) remain. */
        --btn-border: var(--border);
        font-family: 'Inter', -apple-system, BlinkMacSystemFont, sans-serif;
        font-size: 14px;
        color: var(--text);
        background: var(--bg);
    }

    .app {
        display: flex;
        flex-direction: column;
        height: 100vh;
        overflow: hidden;
    }

    .main-layout {
        display: flex;
        flex: 1;
        overflow: hidden;
    }

    .sidebar {
        width: 320px;
        flex-shrink: 0;
        border-right: 1px solid var(--border);
        background: var(--bg-secondary);
        display: flex;
        flex-direction: column;
        overflow: hidden;
    }
    .sidebar-scroll {
        flex: 1;
        overflow-y: auto;
        /* Keep the scrollbar off the right edge so it doesn't crowd the
           dropdowns and rows inside the panel. */
        padding-right: 6px;
    }

    .sidebar-header {
        display: flex;
        justify-content: space-between;
        align-items: center;
        padding: 8px 12px;
        border-bottom: 1px solid var(--border);
    }

    .sidebar-title {
        font-size: 11px;
        font-weight: 600;
        color: var(--text-muted);
        text-transform: uppercase;
        letter-spacing: 0.5px;
    }

    .sidebar-close {
        background: transparent;
        border: none;
        color: var(--text-muted);
        font-size: 13px;
        cursor: pointer;
        padding: 2px 6px;
    }

    .sidebar-close:hover {
        color: var(--text);
    }

    .content-header {
        display: flex;
        align-items: center;
        gap: 8px;
        border-bottom: 1px solid var(--border);
        background: var(--bg-secondary);
        padding: 0 12px;
        min-height: 36px;
        flex-shrink: 0;
    }

    .content-title {
        font-size: 13px;
        color: var(--text);
    }

    .header-btn {
        background: transparent;
        border: none;
        color: var(--text-muted);
        cursor: pointer;
        font-size: 12px;
        padding: 4px 8px;
        border-radius: 4px;
    }

    .header-btn:hover {
        color: var(--text);
        background: var(--bg-tertiary);
    }

    .header-btn.active {
        color: var(--accent);
    }

    .canvas-overlay {
        position: fixed;
        inset: 0;
        background: rgba(0, 0, 0, 0.6);
        display: flex;
        align-items: center;
        justify-content: center;
        z-index: 1000;
    }

    .canvas-modal {
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 8px;
        width: 88vw;
        height: 88vh;
        overflow: hidden;
        display: flex;
        flex-direction: column;
    }

    .terminal-panel {
        height: 260px;
        flex-shrink: 0;
        display: flex;
        flex-direction: column;
        border-top: 1px solid var(--border);
        background: var(--bg);
    }

    .terminal-header {
        display: flex;
        justify-content: space-between;
        align-items: center;
        padding: 4px 12px;
        background: var(--bg-secondary);
        border-bottom: 1px solid var(--border);
    }

    .terminal-title {
        font-size: 11px;
        font-weight: 600;
        color: var(--text-muted);
        text-transform: uppercase;
        letter-spacing: 0.5px;
    }

    .terminal-close {
        background: transparent;
        border: none;
        color: var(--text-muted);
        font-size: 12px;
        cursor: pointer;
        padding: 2px 6px;
    }

    .terminal-close:hover {
        color: var(--text);
    }

    .terminal-body {
        flex: 1;
        overflow: hidden;
    }

    .sidebar-toggle {
        background: transparent;
        border: none;
        color: var(--text-muted);
        cursor: pointer;
        font-size: 14px;
        padding: 8px 6px;
        margin-left: -6px;
    }

    .sidebar-toggle:hover {
        color: var(--text);
    }

    .sidebar-section {
        border-bottom: 1px solid var(--border);
    }

    .content {
        flex: 1;
        display: flex;
        flex-direction: column;
        overflow: hidden;
        padding-left: 4px;
    }

    .panel-content {
        flex: 1;
        overflow: hidden;
    }

    .settings-overlay {
        position: fixed;
        inset: 0;
        background: rgba(0, 0, 0, 0.5);
        display: flex;
        align-items: center;
        justify-content: center;
        z-index: 1000;
    }
    .settings-modal {
        position: relative;
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 8px;
        padding: 20px;
        min-width: 385px;
        max-width: 475px;
        /* Always 20% inset from top and bottom; scroll when content is
           taller than that. */
        max-height: 60vh;
        overflow-y: auto;
    }
    .tip-target {
        cursor: help;
    }
    .settings-tip-bubble {
        position: absolute;
        transform: translate(-50%, -100%);
        width: 240px;
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 6px;
        padding: 8px 10px;
        font-size: 11px;
        line-height: 1.5;
        color: var(--text);
        box-shadow: 0 4px 12px rgba(0, 0, 0, 0.4);
        z-index: 20;
        pointer-events: none;
    }
    .settings-tip-bubble .bubble-title {
        font-weight: 600;
        margin-bottom: 2px;
    }
    .settings-tip-bubble .bubble-hint {
        margin-top: 4px;
        color: var(--text-muted);
        font-size: 10px;
    }
    .settings-tip-bubble .bubble-arrow {
        position: absolute;
        bottom: -5px;
        left: 50%;
        margin-left: -4px;
        width: 8px;
        height: 8px;
        background: var(--bg-secondary);
        border-right: 1px solid var(--border);
        border-bottom: 1px solid var(--border);
        transform: rotate(45deg);
    }
    .settings-modal h4 {
        margin: 0 0 16px 0;
        font-size: 14px;
        color: var(--text);
    }
    .settings-section {
        display: flex;
        flex-direction: column;
        gap: 8px;
        margin-bottom: 16px;
    }
    /* Section separator: a hairline with breathing room above and below so
       adjacent settings groups never run together. */
    .settings-divider {
        border: none;
        border-top: 1px solid var(--border);
        margin: 16px 0;
    }
    .settings-label {
        font-size: 12px;
        color: var(--text-muted);
    }
    .settings-refresh {
        background: var(--bg-tertiary);
        border: 1px solid var(--btn-border);
        color: var(--text);
        padding: 4px 10px;
        border-radius: 4px;
        font-size: 11px;
        cursor: pointer;
        align-self: flex-start;
    }
    .settings-refresh:hover {
        border-color: var(--accent);
    }
    .settings-row {
        display: flex;
        gap: 8px;
        align-items: center;
        justify-content: space-between;
    }
    .settings-checkbox-row {
        display: flex;
        gap: 10px;
        align-items: flex-start;
        cursor: pointer;
        padding: 8px 10px;
        background: var(--bg-tertiary);
        border: 1px solid var(--btn-border);
        border-radius: 6px;
        transition: border-color 0.15s, background 0.15s;
    }
    .settings-checkbox-row:hover {
        border-color: var(--accent);
        background: var(--bg-secondary);
    }
    .settings-checkbox {
        margin-top: 2px;
        width: 16px;
        height: 16px;
        cursor: pointer;
        accent-color: var(--accent);
    }
    .settings-checkbox-label {
        font-size: 12px;
        color: var(--text);
        line-height: 1.4;
        flex: 1;
    }
    .settings-input {
        width: 64px;
        background: var(--bg);
        border: 1px solid var(--border);
        border-radius: 4px;
        color: var(--text);
        font-size: 12px;
        font-family: inherit;
        padding: 4px 6px;
        outline: none;
    }
    .scheme-swatches {
        display: flex;
        gap: 6px;
        flex-wrap: wrap;
        margin-top: 6px;
    }
    .scheme-swatch {
        display: flex;
        align-items: center;
        gap: 3px;
        padding: 5px 7px;
        border: 1px solid var(--border);
        border-radius: 6px;
        cursor: pointer;
    }
    .scheme-swatch.active {
        border-color: var(--accent);
        box-shadow: 0 0 0 1px var(--accent);
    }
    .swatch-dot {
        width: 8px;
        height: 8px;
        border-radius: 50%;
        display: inline-block;
    }
    .settings-select {
        width: 100%;
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
        border-radius: 4px;
        color: var(--text);
        font-size: 12px;
        font-family: inherit;
        padding: 6px 8px;
        outline: none;
        cursor: pointer;
        appearance: none;
        -webkit-appearance: none;
        background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='8' height='5' viewBox='0 0 8 5'%3E%3Cpath d='M0 0l4 5 4-5z' fill='%23565f89'/%3E%3C/svg%3E");
        background-repeat: no-repeat;
        background-position: right 8px center;
        padding-right: 24px;
    }
    .settings-select:focus {
        border-color: var(--accent);
    }
    .settings-select option {
        background: var(--bg-tertiary);
        color: var(--text);
    }
    .settings-input:focus {
        border-color: var(--accent);
    }
    .level-meter {
        position: relative;
        height: 20px;
        background: var(--bg);
        border: 1px solid var(--border);
        border-radius: 4px;
        overflow: hidden;
    }
    .level-bar {
        height: 100%;
        background: var(--success);
        transition: width 0.1s ease;
        min-width: 2px;
    }
    .level-text {
        position: absolute;
        top: 50%;
        right: 8px;
        transform: translateY(-50%);
        font-size: 10px;
        color: var(--text-muted);
    }
    .level-hint {
        font-size: 11px;
        color: var(--text-muted);
        font-style: italic;
    }
    .settings-actions {
        display: flex;
        justify-content: flex-end;
    }
    .settings-close {
        background: var(--accent);
        color: #000;
        border: none;
        padding: 6px 16px;
        border-radius: 4px;
        font-size: 12px;
        cursor: pointer;
        font-weight: 500;
    }
</style>
