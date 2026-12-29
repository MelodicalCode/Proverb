<script>
    import { state as app } from '$lib/stores/app.svelte.js';

    let { onSettingsClick, colorScheme = 'tokyo-night', colorSchemes = [] } = $props();
</script>

<div class="status-bar">
    <div class="status-item">
        <span class="label">Status:</span>
        <span class={["status-dot", { "busy": app.processing }]} title={app.processing ? 'Processing' : 'Idle'}></span>
    </div>
    <div style="flex: 1;"></div>
    <span class="theme-name" title="Color scheme">{colorSchemes.find(([k]) => k === colorScheme)?.[1].label ?? colorScheme}</span>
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
    .status-dot {
        width: 9px;
        height: 9px;
        border-radius: 50%;
        background: var(--success);
        align-self: center;
    }
    .status-dot.busy {
        background: var(--warning);
        animation: status-pulse 1s ease-in-out infinite;
    }
    @keyframes status-pulse {
        0%, 100% { opacity: 1; }
        50% { opacity: 0.35; }
    }
    .theme-name {
        color: var(--text-muted);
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
