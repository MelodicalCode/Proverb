<script>
    import { onMount, onDestroy } from 'svelte';
    import { listen } from '@tauri-apps/api/event';
    import StatusBar from '$lib/components/StatusBar.svelte';
    import PerfMonitor from '$lib/components/PerfMonitor.svelte';
    import ChatPanel from '$lib/components/ChatPanel.svelte';
    import TerminalPanel from '$lib/components/TerminalPanel.svelte';
    import ServerPanel from '$lib/components/ServerPanel.svelte';
    import GitPanel from '$lib/components/GitPanel.svelte';
    import AgentCanvas from '$lib/components/AgentCanvas.svelte';
    import { api } from '$lib/api/tauri.js';
    import { state as app } from '$lib/stores/app.svelte.js';

    let sidebarOpen = $state(false);
    let settingsOpen = $state(false);
    let settingsTip = $state(null);
    let tipAnchor = $state(null);
    let perfExpanded = $state(false);
    let canvasOpen = $state(false);
    let inputDevices = $state([]);
    let selectedInputDevice = $state('');
    let defaultServer = $state(null); // server name or null (not set)
    let chatServers = $state([]); // servers usable as chat targets (Whisper excluded)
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
    let toolDefs = $state([]); // [{ name, description, category, dangerous }]
    let disabledTools = $state(new Set()); // tool names globally disabled

    async function loadAgentCanvasSettings() {
        try {
            const s = await api.getAgentCanvasSettings();
            contextCompact = s.context_compact_threshold;
            contextCompactDraft = String(s.context_compact_threshold);
            disabledTools = new Set(s.disabled_tools || []);
        } catch (e) { console.error('Failed to load canvas settings:', e); }
    }

    async function loadToolDefs() {
        try {
            toolDefs = await api.listToolDefinitions();
        } catch (e) { console.error('Failed to load tool definitions:', e); }
    }

    const TOOL_CATEGORIES = ['web', 'terminal', 'filesystem', 'desktop'];

    async function toggleToolAllowed(name) {
        const next = new Set(disabledTools);
        if (next.has(name)) next.delete(name);
        else next.add(name);
        disabledTools = next;
        try {
            const current = await api.getAgentCanvasSettings();
            await api.saveAgentCanvasSettings({
                max_tool_calls_per_node: current.max_tool_calls_per_node,
                context_compact_threshold: current.context_compact_threshold,
                disabled_tools: [...next],
            });
        } catch (e) { console.error('Failed to save tool settings:', e); }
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
    <StatusBar onSettingsClick={() => { settingsOpen = true; loadInputDevices(); loadDefaultServer(); loadAgentCanvasSettings(); loadToolDefs(); }} />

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
                <button class="header-btn" onclick={() => canvasOpen = !canvasOpen} title={canvasOpen ? 'Close agent canvas' : 'Open agent canvas'} class:active={canvasOpen}>⧉</button>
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

    {#if canvasOpen}
    <div class="canvas-overlay" onclick={() => canvasOpen = false} role="presentation">
        <div class="canvas-modal" onclick={(e) => e.stopPropagation()} role="dialog" aria-label="Agent Canvas">
            <AgentCanvas onClose={() => canvasOpen = false} />
        </div>
    </div>
    {/if}

    {#if settingsOpen}
    <div class="settings-overlay" onclick={() => settingsOpen = false}>
        <div class="settings-modal" onclick={(e) => e.stopPropagation()} role="dialog" aria-label="Settings">
            <h4>Settings</h4>
            <div class="settings-section">
                <label
                    class="settings-label tip-target"
                    onmouseenter={(e) => showTip(e, { title: 'Voice Input Device', hint: 'The microphone used for voice input. System Default uses your OS default capture device.' })}
                    onmouseleave={() => settingsTip = null}
                >Voice Input Device</label>
                <select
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
            <div class="settings-section">
                <label
                    class="settings-label tip-target"
                    onmouseenter={(e) => showTip(e, { title: 'Default AI Server', hint: 'Chats left on "Default model" route to this server. If none is set, sending is blocked until you pick one.' })}
                    onmouseleave={() => settingsTip = null}
                >Default AI Server</label>
                <select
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
            <div class="settings-section">
                <label class="settings-label">Chat</label>
                <div class="settings-row">
                    <label
                        class="settings-label tip-target"
                        style="margin: 0;"
                        onmouseenter={(e) => showTip(e, { title: 'Compact context at %', hint: 'When the conversation reaches this percentage of the model\'s context window, older messages are summarized automatically. Default: 85.' })}
                        onmouseleave={() => settingsTip = null}
                    >Compact context at %</label>
                    <input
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
            <div class="settings-section">
                <label class="settings-label">Allowed Tools</label>
                {#each TOOL_CATEGORIES as category}
                    {@const tools = toolDefs.filter(t => t.category === category)}
                    {#if tools.length}
                        <div class="settings-tool-category">{category}</div>
                        {#each tools as tool (tool.name)}
                            <label class="settings-tool-row">
                                <input
                                    type="checkbox"
                                    checked={!disabledTools.has(tool.name)}
                                    onchange={() => toggleToolAllowed(tool.name)}
                                />
                                <span class="settings-tool-name">{tool.name}</span>
                                <span class="settings-tool-hint">
                                    Allowed{#if tool.dangerous} · ⚠ requires approval{/if}
                                </span>
                            </label>
                        {/each}
                    {/if}
                {/each}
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
        position: relative;
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 8px;
        padding: 20px;
        min-width: 360px;
        max-width: 450px;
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
    .settings-label {
        font-size: 12px;
        color: var(--text-muted);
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
        align-items: center;
        justify-content: space-between;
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
    .settings-tool-category {
        font-size: 10px;
        font-weight: 600;
        color: var(--text-muted);
        text-transform: uppercase;
        letter-spacing: 0.5px;
        margin-top: 4px;
    }
    .settings-tool-row {
        display: flex;
        align-items: center;
        gap: 8px;
        font-size: 12px;
        color: var(--text);
        cursor: pointer;
        padding: 2px 0;
    }
    .settings-tool-row input {
        accent-color: var(--accent);
    }
    .settings-tool-name {
        font-family: monospace;
    }
    .settings-tool-hint {
        margin-left: auto;
        font-size: 10px;
        color: var(--text-muted);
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
