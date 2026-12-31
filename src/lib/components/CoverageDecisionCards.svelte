<script>
    /** @type {{requests?: import('$lib/coverageDecisions.js').CoverageRequest[], accepted?: import('$lib/coverageDecisions.js').CoverageRequest[], onDecision: import('$lib/coverageDecisions.js').Decide}} */
    let { requests = [], accepted = [], onDecision } = $props();
    /** @type {Record<string, number>} */
    let targets = $state({});
    /** @type {Record<string, number>} */
    let attempts = $state({});
</script>

<div class="decision-cards" aria-live="polite">
    {#each accepted as request (request.request_id)}
        <p class="exception" role="status">⚠ {request.node_label || 'Verification'}: accepted unverified — explicit exception, not a pass.</p>
    {/each}
    {#each requests as request (request.request_id)}
        <section class="decision-card" aria-label={`${request.node_label || 'Verification'} decision`}>
            <h4>{request.node_label || 'Verification'} — decision required</h4>
            <p>{request.reason}</p>
            <p>{request.attempts ?? 3} bounded attempt(s) used. Automatic retries have paused.</p>
            {#if request.measurement}
                <p>Changed-line coverage:
                    <strong>{typeof request.measurement.percentage === 'number' ? `${request.measurement.percentage.toFixed(1)}%` : 'unavailable'}</strong>
                    ({request.measurement.covered}/{request.measurement.total} measured lines; {request.measurement.changed_lines} changed lines)
                </p>
                {#if request.measurement.baseline_commit}<p class="baseline">Baseline: {request.measurement.baseline_commit}</p>{/if}
                {#if request.measurement.uncovered?.length}
                    <details>
                        <summary>Uncovered changed lines</summary>
                        <ul>{#each request.measurement.uncovered as file}<li><code>{file.path}</code>: {file.lines.join(', ')}</li>{/each}</ul>
                    </details>
                {/if}
            {:else}
                <p>Verification measurement unavailable. No passing result has been established.</p>
            {/if}
            {#if Number.isFinite(request.threshold)}<p>Coverage target: {request.threshold}%{request.original_threshold != null ? ` (original ${request.original_threshold}%)` : ''}</p>{/if}
            <p class="exception">Accepting continues with an explicit unverified exception, not a pass. Execution failures, cancellation and tool denials cannot be overridden here.</p>
            <fieldset disabled={request.busy}>
                <div class="actions">
                    <button onclick={() => onDecision(request, 'accept')}>Continue unverified</button>
                    <button onclick={() => onDecision(request, 'stop')}>Stop</button>
                </div>
                {#if (request.kind || 'coverage') === 'coverage' && typeof request.threshold === 'number' && Number.isFinite(request.threshold) && request.threshold > 0}
                    <label>Lower coverage target (%)
                        <input type="number" min="0" max={request.threshold} step="any" bind:value={targets[request.request_id]} placeholder="New target" />
                    </label>
                    <button onclick={() => onDecision(request, 'lower_threshold', targets[request.request_id])}>Use lower target</button>
                {/if}
                {#if request.can_retry !== false}
                    <label>Extra attempts (1–3)
                        <input type="number" min="1" max="3" step="1" value={attempts[request.request_id] ?? 1} oninput={e => attempts[request.request_id] = e.currentTarget.valueAsNumber} />
                    </label>
                    <button onclick={() => onDecision(request, 'retry', null, attempts[request.request_id] ?? 1)}>Grant bounded retry</button>
                {/if}
            </fieldset>
            {#if request.busy}<p role="status">Submitting decision…</p>{/if}
            {#if request.error}<p class="error" role="alert">{request.error} The decision remains pending; try again.</p>{/if}
        </section>
    {/each}
</div>

<style>
    .decision-cards { display: grid; gap: 10px; }
    .decision-card { border: 1px solid var(--warning); border-radius: 8px; padding: 12px; background: var(--bg-secondary); color: var(--text); font-size: 13px; overflow-wrap: anywhere; }
    h4 { margin: 0 0 8px; }
    p { margin: 8px 0; }
    .exception { color: var(--warning); font-size: 13px; }
    .error { color: var(--error); }
    .baseline { font-family: monospace; }
    fieldset { border: 0; padding: 0; margin: 0; min-width: 0; }
    label { display: flex; align-items: center; gap: 8px; margin: 8px 0; flex-wrap: wrap; }
    input { width: 90px; }
    button, input { background: var(--bg-tertiary); color: var(--text); border: 1px solid var(--border); border-radius: 4px; padding: 6px 8px; }
    button { cursor: pointer; }
    button:hover { border-color: var(--warning); }
    button:disabled { opacity: .6; cursor: wait; }
    .actions { display: flex; gap: 8px; flex-wrap: wrap; }
    details { margin: 8px 0; }
    summary { cursor: pointer; }
</style>
