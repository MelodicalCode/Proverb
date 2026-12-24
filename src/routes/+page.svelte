<script>
    import { onMount, onDestroy } from 'svelte';
    import { listen } from '@tauri-apps/api/event';
    import StatusBar from '$lib/components/StatusBar.svelte';
    import PerfMonitor from '$lib/components/PerfMonitor.svelte';
    import ChatPanel from '$lib/components/ChatPanel.svelte';
    import TerminalPanel from '$lib/components/TerminalPanel.svelte';
    import ServerPanel from '$lib/components/ServerPanel.svelte';
    import GitPanel from '$lib/components/GitPanel.svelte';
    import { api } from '$lib/api/tauri.js';
    import { state as app } from '$lib/stores/app.svelte.js';

    let sidebarOpen = $state(true);
    let settingsOpen = $state(false);
    let perfExpanded = $state(false);
    let inputDevices = $state([]);
    let selectedInputDevice = $state('');
    let micRms = $state(0);
    let micNoise = $state(0);
    let micMonitoring = $state(false);
    let unlistenLevel = null;
    app.toggleTerminal = () => { app.terminalOpen = !app.terminalOpen; };

    async function loadInputDevices() {
        try {
            inputDevices = await api.listInputDevices();
            const saved = await api.getInputDevice();
            selectedInputDevice = saved || '';
        } catch (e) { console.error('Failed to load input devices:', e); }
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
    <StatusBar onSettingsClick={() => { settingsOpen = true; loadInputDevices(); }} />

    <div class="main-layout">
        {#if sidebarOpen}
        <div class="sidebar">
            <div class="sidebar-header">
                <span class="sidebar-title">Explorer</span>
                <button class="sidebar-close" onclick={() => sidebarOpen = false} title="Collapse sidebar">✕</button>
            </div>
            <div class="sidebar-section">
                <ServerPanel />
            </div>
            <div class="sidebar-section">
                <GitPanel />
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
                <button class="header-btn" onclick={() => app.terminalOpen = !app.terminalOpen} title={app.terminalOpen ? 'Hide terminal' : 'Show terminal'} class:active={app.terminalOpen}>⌘</button>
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

    {#if settingsOpen}
    <div class="settings-overlay" onclick={() => settingsOpen = false}>
        <div class="settings-modal" onclick={(e) => e.stopPropagation()} role="dialog" aria-label="Settings">
            <h4>Settings</h4>
            <div class="settings-section">
                <label class="settings-label">Voice Input Device</label>
                <div class="device-list">
                    {#each [{ id: '', name: 'System Default' }, ...inputDevices] as device}
                        <button
                            class="device-option"
                            class:active={selectedInputDevice === device.id}
                            onclick={() => selectDevice(device.id)}
                        >
                            <span class="device-radio">{selectedInputDevice === device.id ? '◉' : '○'}</span>
                            {device.name}
                        </button>
                    {/each}
                </div>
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
        width: 280px;
        flex-shrink: 0;
        border-right: 1px solid var(--border);
        overflow-y: auto;
        background: var(--bg-secondary);
        display: flex;
        flex-direction: column;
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

    .header-spacer {
        flex: 1;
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

    .panel-tabs {
        display: flex;
        gap: 0;
        border-bottom: 1px solid var(--border);
        background: var(--bg-secondary);
    }

    .panel-tabs button {
        padding: 8px 16px;
        border: none;
        background: transparent;
        color: var(--text-muted);
        cursor: pointer;
        font-size: 13px;
        border-bottom: 2px solid transparent;
    }

    .panel-tabs button.active {
        color: var(--text);
        border-bottom-color: var(--accent);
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
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 8px;
        padding: 20px;
        min-width: 360px;
        max-width: 450px;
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
    .settings-label {
        font-size: 12px;
        color: var(--text-muted);
    }
    .device-list {
        display: flex;
        flex-direction: column;
        gap: 4px;
    }
    .device-option {
        display: flex;
        align-items: center;
        gap: 8px;
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
        border-radius: 4px;
        color: var(--text);
        padding: 6px 10px;
        font-size: 13px;
        font-family: inherit;
        cursor: pointer;
        text-align: left;
        width: 100%;
    }
    .device-option:hover {
        border-color: var(--accent);
    }
    .device-option.active {
        border-color: var(--accent);
        background: color-mix(in srgb, var(--accent) 12%, var(--bg-tertiary));
    }
    .device-radio {
        color: var(--accent);
        font-size: 12px;
    }
    .settings-refresh {
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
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
