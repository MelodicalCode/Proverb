<script>
    import { state as app } from '$lib/stores/app.svelte.js';
    import { invoke } from '@tauri-apps/api/core';
    import { onMount } from 'svelte';

    let { onSettingsClick, colorScheme = 'tokyo-night', colorSchemes = [], devMode = false, onDevModeToggle = null } = $props();

    // Browser tooling readiness: when incomplete, the center of the status bar
    // shows an amber nudge pointing at Settings → Browser tooling.
    let browserReady = $state(true);
    onMount(async () => {
        try {
            const status = await invoke('browser_readiness');
            browserReady = !!status?.ready;
        } catch (e) {
            // Probe failure shouldn't nag the user; assume ready.
            browserReady = true;
        }
    });
</script>

<div class="status-bar">
    <div class="status-item">
        <span class="label">Status:</span>
        <span class={["status-dot", { "busy": app.processing }]} title={app.processing ? 'Processing' : 'Idle'}></span>
    </div>
    <div style="flex: 1;"></div>
    {#if !browserReady}
        <button class="browser-tooling-nudge" onclick={onSettingsClick}
            title="Open Settings to set up browser tooling">
            ⚠ Browser tooling missing — open Settings to install it
        </button>
    {/if}
    <div style="flex: 1;"></div>
    {#if onDevModeToggle}
    <label class="dev-mode-toggle" title="Dev mode: servers Proverb started keep running when the app exits, so an external dev session can take over">
        <span class={["dev-mode-label", { on: devMode }]}>Dev</span>
        <input
            type="checkbox"
            class="dev-mode-switch"
            checked={devMode}
            onchange={(e) => onDevModeToggle(e.currentTarget.checked)}
        />
    </label>
    {/if}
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
    .browser-tooling-nudge {
        background: transparent;
        border: none;
        color: var(--warning);
        font-size: 12px;
        cursor: pointer;
        padding: 2px 8px;
        border-radius: 4px;
        white-space: nowrap;
    }
    .browser-tooling-nudge:hover {
        background: var(--bg-tertiary);
    }
    .dev-mode-toggle {
        display: flex;
        align-items: center;
        gap: 6px;
        cursor: pointer;
        user-select: none;
    }
    .dev-mode-label {
        color: var(--text-muted);
        font-size: 12px;
    }
    .dev-mode-label.on {
        color: var(--warning);
    }
    .dev-mode-switch {
        appearance: none;
        width: 28px;
        height: 15px;
        border-radius: 8px;
        background: var(--border);
        position: relative;
        cursor: pointer;
        transition: background 0.15s;
        margin: 0;
    }
    .dev-mode-switch::after {
        content: '';
        position: absolute;
        top: 2px;
        left: 2px;
        width: 11px;
        height: 11px;
        border-radius: 50%;
        background: var(--text-muted);
        transition: transform 0.15s, background 0.15s;
    }
    .dev-mode-switch:checked {
        background: var(--warning);
    }
    .dev-mode-switch:checked::after {
        transform: translateX(13px);
        background: var(--bg-secondary);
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
