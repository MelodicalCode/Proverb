<script>
    import { state } from '$lib/stores/app.svelte.js';
    import { api } from '$lib/api/tauri.js';
    import { onMount } from 'svelte';

    onMount(() => {
        const interval = setInterval(async () => {
            try {
                const stats = await api.getSystemStats();
                state.systemStats = stats;
            } catch (e) { /* ignore */ }
        }, 2000);
        return () => clearInterval(interval);
    });

    function formatBytes(bytes) {
        if (bytes === 0) return '0 B';
        const k = 1024;
        const sizes = ['B', 'KB', 'MB', 'GB', 'TB'];
        const i = Math.floor(Math.log(bytes) / Math.log(k));
        return parseFloat((bytes / Math.pow(k, i)).toFixed(1)) + ' ' + sizes[i];
    }

    function usagePercent(used, total) {
        return total > 0 ? ((used / total) * 100).toFixed(0) : 0;
    }
</script>

<div class="system-monitor">
    <h3>System Monitor</h3>

    <div class="stat-group">
        <div class="stat-label">CPU</div>
        <div class="stat-bar">
            <div class="stat-fill" style="width: {state.systemStats?.cpu_usage || 0}%"></div>
        </div>
        <div class="stat-value">
            {state.systemStats?.cpu_usage.toFixed(0) || 0}% · {state.systemStats?.cpu_cores || 0} cores
        </div>
        <div class="stat-detail">{state.systemStats?.cpu_name || ''}</div>
    </div>

    <div class="stat-group">
        <div class="stat-label">Memory</div>
        <div class="stat-bar">
            <div class="stat-fill" style="width: {state.systemStats ? usagePercent(state.systemStats.memory_used, state.systemStats.memory_total) : 0}%"></div>
        </div>
        <div class="stat-value">
            {state.systemStats ? formatBytes(state.systemStats.memory_used) + ' / ' + formatBytes(state.systemStats.memory_total) : '--'}
        </div>
    </div>

    <div class="stat-group">
        <div class="stat-label">Disk</div>
        <div class="stat-bar">
            <div class="stat-fill" style="width: {state.systemStats ? usagePercent(state.systemStats.disk_used, state.systemStats.disk_total) : 0}%"></div>
        </div>
        <div class="stat-value">
            {state.systemStats ? formatBytes(state.systemStats.disk_used) + ' / ' + formatBytes(state.systemStats.disk_total) : '--'}
        </div>
    </div>

    {#if state.systemStats?.gpu_name}
        <div class="stat-group">
            <div class="stat-label">GPU: {state.systemStats.gpu_name}</div>
            <div class="stat-bar">
                <div class="stat-fill" style="width: {state.systemStats.gpu_usage || 0}%"></div>
            </div>
            <div class="stat-value">
                {state.systemStats.gpu_vram_used ? formatBytes(state.systemStats.gpu_vram_used) + ' / ' + formatBytes(state.systemStats.gpu_vram_total) : '--'}
            </div>
        </div>
    {/if}
</div>

<style>
    .system-monitor {
        padding: 12px;
        display: flex;
        flex-direction: column;
        gap: 16px;
    }
    h3 {
        margin: 0;
        font-size: 14px;
        color: var(--text-muted);
        text-transform: uppercase;
        letter-spacing: 0.5px;
    }
    .stat-group {
        display: flex;
        flex-direction: column;
        gap: 4px;
    }
    .stat-label {
        font-size: 12px;
        font-weight: 600;
        color: var(--text);
    }
    .stat-bar {
        height: 6px;
        background: var(--bg-tertiary);
        border-radius: 3px;
        overflow: hidden;
    }
    .stat-fill {
        height: 100%;
        background: var(--accent);
        border-radius: 3px;
        transition: width 0.5s ease;
    }
    .stat-value {
        font-size: 11px;
        color: var(--text-muted);
    }
    .stat-detail {
        font-size: 10px;
        color: var(--text-muted);
        opacity: 0.7;
    }
</style>
