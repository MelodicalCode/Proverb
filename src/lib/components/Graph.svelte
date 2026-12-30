<script>
    let { title, value = '', value2 = '', subtitle = '', data = [], color = 'var(--accent)', data2 = [], color2 = '', label2 = '', children = undefined } = $props();

    const W = 220;
    const H = 60;
    const MAX_POINTS = 60;

    function buildPath(series) {
        if (series.length < 2) return '';
        const step = W / (MAX_POINTS - 1);
        const offset = MAX_POINTS - series.length;
        let d = '';
        for (let i = 0; i < series.length; i++) {
            const x = (offset + i) * step;
            const y = H - (Math.min(100, Math.max(0, series[i])) / 100) * H;
            d += (i === 0 ? 'M' : 'L') + x.toFixed(1) + ',' + y.toFixed(1);
        }
        return d;
    }

    let path = $derived(buildPath(data));
    let path2 = $derived(buildPath(data2));

    let fillPath = $derived.by(() => {
        if (!path) return '';
        const step = W / (MAX_POINTS - 1);
        const offset = MAX_POINTS - data.length;
        const startX = offset * step;
        return path + `L${(W).toFixed(1)},${H}L${startX.toFixed(1)},${H}Z`;
    });
</script>

<div class="graph">
    <div class="graph-header">
        <span class="graph-title">{title}</span>
        <span class="graph-values">
            {#if value}
                <span class="graph-value" style="color: {color}">{value}</span>
            {/if}
            {#if value2}
                <span class="graph-value" style="color: {color2}">{value2}</span>
            {/if}
        </span>
    </div>
    <div class="graph-subtitle">{subtitle}</div>
    <svg width="100%" height={H} viewBox="0 0 {W} {H}" preserveAspectRatio="none">
        <line x1="0" y1={H / 2} x2={W} y2={H / 2} class="grid-line" />
        <line x1="0" y1={H / 4} x2={W} y2={H / 4} class="grid-line" />
        <line x1="0" y1={H * 0.75} x2={W} y2={H * 0.75} class="grid-line" />
        {#if fillPath}
            <path d={fillPath} fill={color} opacity="0.15" />
        {/if}
        {#if path}
            <path d={path} fill="none" stroke={color} stroke-width="1.5" stroke-linejoin="round" />
        {/if}
        {#if path2}
            <path d={path2} fill="none" stroke={color2} stroke-width="1.5" stroke-linejoin="round" stroke-dasharray="3,2" />
        {/if}
    </svg>
    {#if label2}
        <div class="graph-legend">
            <span class="legend-item"><span class="swatch" style="background: {color}"></span>{title}</span>
            <span class="legend-item"><span class="swatch dashed" style="background: {color2}"></span>{label2}</span>
        </div>
    {/if}
    {@render children?.()}
</div>

<style>
    .graph {
        background: var(--bg-tertiary);
        border-radius: 6px;
        padding: 8px;
        display: flex;
        flex-direction: column;
        gap: 4px;
    }
    .graph-header {
        display: flex;
        justify-content: space-between;
        align-items: baseline;
    }
    .graph-title {
        font-size: 11px;
        font-weight: 600;
        color: var(--text);
    }
    .graph-values {
        display: flex;
        gap: 8px;
    }
    .graph-value {
        font-size: 13px;
        font-weight: 700;
        font-variant-numeric: tabular-nums;
    }
    .graph-subtitle {
        font-size: 10px;
        color: var(--text-muted);
    }
    svg {
        display: block;
    }
    .grid-line {
        stroke: var(--border);
        stroke-width: 0.5;
    }
    .graph-legend {
        display: flex;
        gap: 10px;
        font-size: 9px;
        color: var(--text-muted);
    }
    .legend-item {
        display: flex;
        align-items: center;
        gap: 3px;
    }
    .swatch {
        display: inline-block;
        width: 8px;
        height: 3px;
        border-radius: 1px;
    }
    .swatch.dashed {
        background-image: repeating-linear-gradient(90deg, currentColor 0, currentColor 2px, transparent 2px, transparent 4px);
    }
</style>