<script>
    import { onMount } from 'svelte';
    import StatusBar from '$lib/components/StatusBar.svelte';
    import ChatPanel from '$lib/components/ChatPanel.svelte';
    import SystemMonitor from '$lib/components/SystemMonitor.svelte';
    import ServerPanel from '$lib/components/ServerPanel.svelte';
    import GitPanel from '$lib/components/GitPanel.svelte';
    import { api } from '$lib/api/tauri.js';
    import { state } from '$lib/stores/app.svelte.js';

    onMount(async () => {
        try {
            const stats = await api.getSystemStats();
            state.systemStats = stats;
        } catch (e) { console.error(e); }

        try {
            const models = await api.listModels();
            state.models = models;
        } catch (e) { console.error(e); }

        state.servers = [
            { name: 'Basalt', running: false, url: 'http://127.0.0.1:8080', pid: null, status_message: '' },
            { name: 'Ollama', running: false, url: 'http://127.0.0.1:11434', pid: null, status_message: '' },
        ];
    });
</script>

<div class="app">
    <StatusBar />

    <div class="main-layout">
        <div class="sidebar">
            <div class="sidebar-section">
                <ServerPanel />
            </div>
            <div class="sidebar-section">
                <GitPanel />
            </div>
        </div>

        <div class="content">
            <div class="panel-tabs">
                <button
                    class:active={state.activePanel === 'chat'}
                    onclick={() => state.activePanel = 'chat'}
                >Chat</button>
                <button
                    class:active={state.activePanel === 'monitor'}
                    onclick={() => state.activePanel = 'monitor'}
                >Monitor</button>
            </div>

            <div class="panel-content">
                {#if state.activePanel === 'chat'}
                    <ChatPanel />
                {:else if state.activePanel === 'monitor'}
                    <SystemMonitor />
                {/if}
            </div>
        </div>
    </div>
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
        border-right: 1px solid var(--border);
        overflow-y: auto;
        background: var(--bg-secondary);
    }

    .sidebar-section {
        border-bottom: 1px solid var(--border);
    }

    .content {
        flex: 1;
        display: flex;
        flex-direction: column;
        overflow: hidden;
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
</style>
