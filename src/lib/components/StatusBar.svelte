<script>
    import { state as app } from '$lib/stores/app.svelte.js';

    let { onSettingsClick } = $props();
</script>

<div class="status-bar">
    <div class="status-item">
        <span class="label">Model:</span>
        <span class="value">{app.activeModel || 'None'}</span>
    </div>
    <div style="flex: 1;"></div>
    <button class="settings-btn" onclick={onSettingsClick} title="Settings">⚙</button>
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
    .settings-btn {
        background: transparent;
        border: none;
        color: var(--text-muted);
        font-size: 14px;
        cursor: pointer;
        padding: 2px 6px;
        border-radius: 4px;
    }
    .settings-btn:hover {
        color: var(--text);
        background: var(--bg-tertiary);
    }
</style>
