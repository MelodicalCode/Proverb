<script>
    import { state } from '$lib/stores/app.svelte.js';

    function formatBytes(bytes) {
        if (bytes === 0) return '0 B';
        const k = 1024;
        const sizes = ['B', 'KB', 'MB', 'GB', 'TB'];
        const i = Math.floor(Math.log(bytes) / Math.log(k));
        return parseFloat((bytes / Math.pow(k, i)).toFixed(1)) + ' ' + sizes[i];
    }
</script>

<div class="status-bar">
    <div class="status-item">
        <span class="label">Model:</span>
        <span class="value">{state.activeModel || 'None'}</span>
    </div>
    <div class="status-item">
        <span class="label">CPU:</span>
        <span class="value">{state.systemStats ? state.systemStats.cpu_usage.toFixed(0) + '%' : '--'}</span>
    </div>
    <div class="status-item">
        <span class="label">RAM:</span>
        <span class="value">{state.systemStats ? formatBytes(state.systemStats.memory_used) + ' / ' + formatBytes(state.systemStats.memory_total) : '--'}</span>
    </div>
    <div class="status-item">
        <span class="label">Disk:</span>
        <span class="value">{state.systemStats ? formatBytes(state.systemStats.disk_used) + ' / ' + formatBytes(state.systemStats.disk_total) : '--'}</span>
    </div>
</div>

<style>
    .status-bar {
        display: flex;
        gap: 16px;
        padding: 4px 12px;
        background: var(--bg-secondary);
        border-bottom: 1px solid var(--border);
        font-size: 12px;
        align-items: center;
    }
    .status-item {
        display: flex;
        gap: 4px;
    }
    .label {
        color: var(--text-muted);
    }
    .value {
        color: var(--text);
        font-weight: 500;
    }
</style>
