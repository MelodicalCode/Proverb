<script>
    import { state } from '$lib/stores/app.svelte.js';
    import { api } from '$lib/api/tauri.js';

    let starting = $state({});

    async function toggleServer(name) {
        const server = state.servers.find(s => s.name === name);
        if (!server) return;

        starting[name] = true;
        try {
            if (server.running) {
                await api.stopServer(name);
            } else {
                await api.startServer(name);
            }
        } catch (e) {
            console.error('Server toggle failed:', e);
        }
        starting[name] = false;
    }
</script>

<div class="server-panel">
    <h3>Servers</h3>
    {#each state.servers as server}
        <div class="server-item">
            <div class="server-info">
                <span class="server-name">{server.name}</span>
                <span class="server-status {server.running ? 'running' : 'stopped'}">
                    {server.running ? '● Running' : '○ Stopped'}
                </span>
            </div>
            <button
                onclick={() => toggleServer(server.name)}
                disabled={starting[server.name]}
                class={server.running ? 'stop' : 'start'}
            >
                {starting[server.name] ? '...' : server.running ? 'Stop' : 'Start'}
            </button>
        </div>
    {/each}
    {#if state.servers.length === 0}
        <p class="empty">No servers configured</p>
    {/if}
</div>

<style>
    .server-panel {
        padding: 12px;
    }
    h3 {
        margin: 0 0 12px 0;
        font-size: 14px;
        color: var(--text-muted);
        text-transform: uppercase;
        letter-spacing: 0.5px;
    }
    .server-item {
        display: flex;
        justify-content: space-between;
        align-items: center;
        padding: 8px;
        border-radius: 6px;
        background: var(--bg-tertiary);
        margin-bottom: 8px;
    }
    .server-info {
        display: flex;
        flex-direction: column;
        gap: 2px;
    }
    .server-name {
        font-weight: 600;
        font-size: 13px;
    }
    .server-status {
        font-size: 11px;
    }
    .server-status.running { color: var(--success); }
    .server-status.stopped { color: var(--text-muted); }
    button {
        padding: 4px 12px;
        border-radius: 4px;
        border: none;
        cursor: pointer;
        font-size: 12px;
        font-weight: 500;
    }
    button.start { background: var(--success); color: #000; }
    button.stop { background: var(--error); color: #000; }
    button:disabled { opacity: 0.5; cursor: not-allowed; }
    .empty {
        color: var(--text-muted);
        font-size: 12px;
        font-style: italic;
    }
</style>
