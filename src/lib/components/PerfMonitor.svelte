<script>
    import { state as app } from '$lib/stores/app.svelte.js';
    import { api } from '$lib/api/tauri.js';
    import { onDestroy } from 'svelte';
    import Graph from './Graph.svelte';

    const MAX_POINTS = 60;
    const POLL_MS = 1000;

    let { expanded = false } = $props();
    let polling = false;
    let timer = null;

    let cpuHistory = $state([]);
    let memHistory = $state([]);
    let gpuHistory = $state([]);
    let gpuUtilHistory = $state([]);
    let diskIoHistory = $state([]);
    let hasGpu = $state(false);

    function formatBytes(bytes) {
        if (!bytes) return '0 B';
        const k = 1024;
        const sizes = ['B', 'KB', 'MB', 'GB', 'TB'];
        const i = Math.floor(Math.log(bytes) / Math.log(k));
        return parseFloat((bytes / Math.pow(k, i)).toFixed(1)) + ' ' + sizes[i];
    }

    function push(buf, value) {
        const next = [...buf, value];
        if (next.length > MAX_POINTS) next.shift();
        return next;
    }

    async function poll() {
        try {
            const stats = await api.getSystemStats();
            app.systemStats = stats;
            cpuHistory = push(cpuHistory, stats.cpu_usage ?? 0);
            memHistory = push(memHistory, stats.memory_total > 0 ? (stats.memory_used / stats.memory_total) * 100 : 0);
            if (stats.gpu_name) {
                hasGpu = true;
                const vramPct = stats.gpu_vram_total > 0 ? (stats.gpu_vram_used / stats.gpu_vram_total) * 100 : 0;
                gpuHistory = push(gpuHistory, vramPct);
                gpuUtilHistory = push(gpuUtilHistory, stats.gpu_usage ?? 0);
            }
            // Disk I/O: scale MB/s so typical values fit the 0-100 graph range nicely
            const readMb = (stats.disk_read_bytes ?? 0) / (1024 * 1024);
            const writeMb = (stats.disk_write_bytes ?? 0) / (1024 * 1024);
            diskIoHistory = push(diskIoHistory, Math.min(100, readMb + writeMb));
            // TPS: the most recently updated chat's current throughput.
            const latest = app.chatTps.length ? app.chatTps.reduce((a, b) => (a.updatedAt > b.updatedAt ? a : b)) : null;
            tpsHistory = push(tpsHistory, latest?.tokensPerSec ?? 0);
        } catch (e) { /* ignore poll errors */ }
    }

    function startPolling() {
        if (polling) return;
        polling = true;
        poll();
        timer = setInterval(poll, POLL_MS);
    }

    function stopPolling() {
        polling = false;
        if (timer) { clearInterval(timer); timer = null; }
    }

    $effect(() => {
        if (expanded) startPolling(); else stopPolling();
    });

    onDestroy(stopPolling);

    // Tokens/sec card: sample each chat's latest throughput on the same 1s
    // poll so the line graph scrolls like the others.
    let tpsHistory = $state([]);
    let tpsTotalTokens = $derived(app.chatTps.reduce((sum, t) => sum + t.tokens, 0));
    let tpsAvgResponse = $derived.by(() => {
        if (!app.chatTps.length) return '--';
        const avg = app.chatTps.reduce((sum, t) => sum + t.elapsedSecs, 0) / app.chatTps.length;
        return avg.toFixed(1) + 's avg';
    });
    let tpsSubtitle = $derived(
        app.chatTps.length
            ? app.chatTps.map(t => t.title + ' ' + (t.tokensPerSec?.toFixed(1) ?? '?')).join(' · ')
            : 'No responses yet'
    );

    let diskReadText = $derived(app.systemStats ? formatBytes(app.systemStats.disk_read_bytes ?? 0) + '/s' : '--');
    let diskWriteText = $derived(app.systemStats ? formatBytes(app.systemStats.disk_write_bytes ?? 0) + '/s' : '--');
    let memPercent = $derived(app.systemStats && app.systemStats.memory_total > 0 ? ((app.systemStats.memory_used / app.systemStats.memory_total) * 100).toFixed(0) + '%' : '--');
    let gpuVramPercent = $derived(app.systemStats?.gpu_vram_total > 0 ? ((app.systemStats.gpu_vram_used / app.systemStats.gpu_vram_total) * 100).toFixed(0) + '%' : '--');
    let gpuUtilPercent = $derived(app.systemStats?.gpu_usage != null ? app.systemStats.gpu_usage.toFixed(0) + '%' : '--');
</script>

<aside class="perf-panel" class:hidden={!expanded}>
    <div class="graphs">
            <Graph title="CPU" value={(app.systemStats?.cpu_usage?.toFixed(0) ?? 0) + '%'} subtitle={(app.systemStats?.cpu_cores ?? 0) + ' cores'} data={cpuHistory} color="var(--accent)">
                <div class="core-grid">
                    {#each app.systemStats?.cpu_per_core ?? [] as usage, i}
                        <div class="core" title={'Core ' + i + ': ' + usage.toFixed(0) + '%'}>
                            <div class="core-fill" style="height: {Math.min(100, usage)}%"></div>
                            <span class="core-label">{i}</span>
                        </div>
                    {/each}
                </div>
            </Graph>
            <Graph title="Memory" value={memPercent} subtitle={app.systemStats ? formatBytes(app.systemStats.memory_used) + ' / ' + formatBytes(app.systemStats.memory_total) : '--'} data={memHistory} color="var(--success)" />
            {#if hasGpu}
                <Graph title="GPU" value={gpuVramPercent} value2={gpuUtilPercent} subtitle={(app.systemStats?.gpu_name ?? '') + (app.systemStats?.gpu_vram_total ? ' · ' + formatBytes(app.systemStats.gpu_vram_used) + ' / ' + formatBytes(app.systemStats.gpu_vram_total) : '')} data={gpuHistory} color="var(--error)" data2={gpuUtilHistory} color2="var(--warning)" label2="Util" />
            {/if}
            <Graph title="Disk I/O" value="" subtitle={'R ' + diskReadText + ' · W ' + diskWriteText} data={diskIoHistory} color="var(--warning)" />
            <Graph title="Tokens | Tokens/sec" value={tpsTotalTokens ? tpsTotalTokens.toLocaleString() : '0'} value2={app.chatTps.length ? (app.chatTps.reduce((a, b) => (a.updatedAt > b.updatedAt ? a : b)).tokensPerSec?.toFixed(1) ?? '0') : '0'} subtitle={tpsSubtitle} data={tpsHistory} color="var(--accent)" label2={'Total tokens · ' + tpsAvgResponse} />
    </div>
</aside>


<style>
    .perf-panel {
        display: flex;
        flex-direction: column;
        width: 300px;
        flex-shrink: 0;
        overflow-y: auto;
        background: var(--bg-secondary);
        border-left: 1px solid var(--border);
    }
    .perf-panel.hidden {
        display: none;
    }
    .panel-header {
        display: flex;
        justify-content: space-between;
        align-items: center;
        padding: 8px 12px;
        border-bottom: 1px solid var(--border);
    }
    .panel-title {
        font-size: 12px;
        font-weight: 600;
        color: var(--text);
        text-transform: uppercase;
        letter-spacing: 0.5px;
    }
    .graphs {
        display: flex;
        flex-direction: column;
        gap: 10px;
        padding: 10px 12px;
    }
    .core-grid {
        display: flex;
        gap: 3px;
        margin-top: 6px;
        height: 34px;
        align-items: flex-end;
    }
    .core {
        flex: 1;
        height: 100%;
        background: var(--bg);
        border-radius: 2px;
        position: relative;
        display: flex;
        align-items: flex-end;
        overflow: hidden;
    }
    .core-fill {
        width: 100%;
        background: var(--accent);
        opacity: 0.8;
        border-radius: 2px;
        transition: height 0.3s ease;
    }
    .core-label {
        position: absolute;
        bottom: 0;
        left: 0;
        right: 0;
        text-align: center;
        font-size: 8px;
        color: var(--text-muted);
        line-height: 1;
        padding-bottom: 1px;
    }
</style>
