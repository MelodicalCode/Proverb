<script>
    import { onMount, onDestroy } from 'svelte';
    import { invoke } from '@tauri-apps/api/core';

    /** @type {null | {node: boolean, npm: boolean, playwright: boolean, chromium: boolean, ready: boolean, installing: boolean, progress: string, installPath: string, instructions: string}} */
    let status = $state(null);
    let error = $state('');
    let busy = $state(false);
    let checking = $state(false);
    let confirming = $state(false);
    /** @type {ReturnType<typeof setInterval> | undefined} */
    let timer;
    let disposed = false;

    async function refresh() {
        if (checking || disposed) return;
        checking = true;
        try {
            status = await invoke('browser_readiness');
        } catch (e) {
            error = String(e);
        } finally {
            checking = false;
        }
    }

    async function setup() {
        if (!confirming || busy) return;
        confirming = false;
        busy = true;
        error = '';

        try {
            status = await invoke('setup_browser_dependencies', { approved: true });
        } catch (e) {
            error = String(e);
        } finally {
            busy = false;
            await refresh();
        }
    }

    async function cancelSetup() {
        try { await invoke('cancel_browser_setup'); }
        catch (e) { error = String(e); }
    }

    onMount(() => {
        void refresh();
        timer = setInterval(() => { if (busy || status?.installing) void refresh(); }, 2000);
    });
    onDestroy(() => { disposed = true; clearInterval(timer); });
</script>

<section aria-label="Browser tooling">
    <h5>Browser tooling</h5>
    <p class="desc">Powers the <code>browser_check</code> agent tool (headless page inspection). Agents can't use it until everything below is ready — the tool is hidden from them otherwise.</p>
    {#if status}
        <ul class="checklist">
            <li class={status.node ? 'ok' : 'bad'}>
                <span class="mark">{status.node ? '✓' : '✗'}</span> Node.js
                {#if !status.node}<span class="hint">— install Node.js LTS from nodejs.org, then restart Proverb</span>{/if}
            </li>
            <li class={status.npm ? 'ok' : 'bad'}>
                <span class="mark">{status.npm ? '✓' : '✗'}</span> npm
                {#if !status.npm}<span class="hint">— comes with Node.js</span>{/if}
            </li>
            <li class={status.playwright ? 'ok' : 'bad'}>
                <span class="mark">{status.playwright ? '✓' : '✗'}</span> Playwright
                {#if !status.playwright}<span class="hint">— installed by the setup button below</span>{/if}
            </li>
            <li class={status.chromium ? 'ok' : 'bad'}>
                <span class="mark">{status.chromium ? '✓' : '✗'}</span> Chromium
                {#if !status.chromium}<span class="hint">— downloaded by the setup button below</span>{/if}
            </li>
        </ul>
        <p class={status.ready ? 'ready' : 'needs-setup'} role="status">
            {status.ready ? '✓ Ready — browser_check is available to agents.' : 'Setup needed — browser_check is disabled until setup completes.'}
        </p>
        <p class="path">Install location: {status.installPath}</p>
        {#if busy || status.installing || status.progress}
            <p role="status">{busy && !status.installing ? 'Starting approved setup…' : status.progress || 'Setup is running…'}</p>
        {/if}
        {#if confirming}
            <div class="confirmation">
                <p>Download Playwright from npm and Chromium from Playwright's CDN into the location above? This uses disk space and network data. No administrator access, global/project packages, or system dependencies will be installed.</p>
                <button onclick={setup} disabled={busy || status.installing}>Approve download and install</button>
                <button onclick={() => confirming = false}>Cancel</button>
            </div>
        {:else}
            <button onclick={() => confirming = true} disabled={busy || status.installing || !status.node || !status.npm}>{status.ready ? 'Repair browser tooling…' : 'Set up browser tooling…'}</button>
        {/if}
    {:else}
        <p role="status">Checking browser tooling (no downloads)…</p>
    {/if}
    {#if busy || status?.installing}<button onclick={cancelSetup}>Cancel setup</button>{/if}
    <button onclick={refresh} disabled={busy || checking}>Refresh status</button>
    {#if error}<p class="error" role="alert">{error}</p>{/if}
</section>

<style>
    section { padding: 12px 0 0; }
    h5 { margin: 0 0 8px; font-size: 13px; }
    p { font-size: 12px; line-height: 1.5; margin: 6px 0; }
    .desc { color: var(--text-muted); }
    .desc code { font-size: 11px; background: var(--bg-tertiary); padding: 1px 4px; border-radius: 3px; }
    .checklist { list-style: none; margin: 8px 0; padding: 0; font-size: 12px; }
    .checklist li { display: flex; align-items: baseline; gap: 6px; padding: 2px 0; }
    .checklist .mark { font-weight: 700; width: 14px; text-align: center; }
    .checklist li.ok .mark { color: var(--success); }
    .checklist li.bad .mark { color: var(--error); }
    .checklist .hint { color: var(--text-muted); font-size: 11px; }
    .ready { color: var(--success); }
    .needs-setup { color: var(--warning); }
    .path, .error { overflow-wrap: anywhere; white-space: pre-wrap; }
    .error { color: var(--error); }
    .confirmation { padding: 8px; border: 1px solid var(--warning); border-radius: 4px; }
    button { margin: 4px 4px 0 0; padding: 5px 8px; border: 1px solid var(--border); border-radius: 4px; color: var(--text); background: var(--bg-tertiary); cursor: pointer; font-size: 12px; }
    button:disabled { opacity: .5; cursor: default; }
</style>
