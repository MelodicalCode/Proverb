<script>
    import { api } from '$lib/api/tauri.js';

    let repoPath = $state('');
    let status = $state(null);
    let commitMessage = $state('');
    let loading = $state(false);

    async function refresh() {
        if (!repoPath) return;
        loading = true;
        try {
            status = await api.gitStatus(repoPath);
        } catch (e) {
            console.error(e);
        }
        loading = false;
    }

    async function stageAll() {
        if (!status) return;
        const files = [...status.modified, ...status.untracked];
        await api.gitStage(repoPath, files);
        await refresh();
    }

    async function commit() {
        if (!commitMessage.trim()) return;
        await api.gitCommit(repoPath, commitMessage);
        commitMessage = '';
        await refresh();
    }
</script>

<div class="git-panel">
    <h3>Source Control</h3>
    <div class="repo-input">
        <input type="text" bind:value={repoPath} placeholder="Repository path..." />
        <button onclick={refresh} disabled={loading}>
            {loading ? '...' : 'Load'}
        </button>
    </div>

    {#if status}
        <div class="git-info">
            <span class="branch">⎇ {status.branch}</span>
        </div>

        {#if status.staged.length > 0}
            <div class="file-group">
                <div class="group-label">Staged ({status.staged.length})</div>
                {#each status.staged as file}
                    <div class="file-item staged">{file}</div>
                {/each}
            </div>
        {/if}

        {#if status.modified.length > 0}
            <div class="file-group">
                <div class="group-label">Modified ({status.modified.length})</div>
                {#each status.modified as file}
                    <div class="file-item modified">{file}</div>
                {/each}
            </div>
        {/if}

        {#if status.untracked.length > 0}
            <div class="file-group">
                <div class="group-label">Untracked ({status.untracked.length})</div>
                {#each status.untracked as file}
                    <div class="file-item untracked">{file}</div>
                {/each}
            </div>
        {/if}

        <div class="commit-area">
            <button onclick={stageAll} class="stage-btn">Stage All</button>
            <input type="text" bind:value={commitMessage} placeholder="Commit message..." />
            <button onclick={commit} class="commit-btn" disabled={!commitMessage.trim()}>
                Commit
            </button>
        </div>
    {/if}
</div>

<style>
    .git-panel {
        padding: 12px;
        display: flex;
        flex-direction: column;
        gap: 8px;
    }
    h3 {
        margin: 0;
        font-size: 14px;
        color: var(--text-muted);
        text-transform: uppercase;
    }
    .repo-input {
        display: flex;
        gap: 6px;
    }
    .repo-input input {
        flex: 1;
        padding: 6px 8px;
        border-radius: 4px;
        border: 1px solid var(--border);
        background: var(--bg);
        color: var(--text);
        font-size: 12px;
    }
    .repo-input button {
        padding: 6px 12px;
        border-radius: 4px;
        border: none;
        background: var(--accent);
        color: white;
        cursor: pointer;
    }
    .git-info {
        font-size: 12px;
        color: var(--text-muted);
    }
    .file-group {
        display: flex;
        flex-direction: column;
        gap: 2px;
    }
    .group-label {
        font-size: 11px;
        font-weight: 600;
        color: var(--text-muted);
    }
    .file-item {
        font-size: 12px;
        padding: 2px 8px;
        border-radius: 3px;
    }
    .file-item.staged { color: var(--success); }
    .file-item.modified { color: var(--warning); }
    .file-item.untracked { color: var(--text-muted); }
    .commit-area {
        display: flex;
        gap: 6px;
        margin-top: 8px;
    }
    .commit-area input {
        flex: 1;
        padding: 6px 8px;
        border-radius: 4px;
        border: 1px solid var(--border);
        background: var(--bg);
        color: var(--text);
        font-size: 12px;
    }
    .stage-btn, .commit-btn {
        padding: 6px 10px;
        border-radius: 4px;
        border: none;
        cursor: pointer;
        font-size: 11px;
    }
    .stage-btn { background: var(--bg-tertiary); color: var(--text); }
    .commit-btn { background: var(--accent); color: white; }
    .commit-btn:disabled { opacity: 0.5; cursor: not-allowed; }
</style>
