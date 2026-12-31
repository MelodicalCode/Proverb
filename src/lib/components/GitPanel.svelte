<script>
    import { api } from '$lib/api/tauri.js';
    import { state as app } from '$lib/stores/app.svelte.js';
    import { onMount, onDestroy } from 'svelte';
    import { on } from 'svelte/events';

    // Local repos live under ~/Repos; resolved at runtime from the home dir.
    let reposDir = $state('');

    onMount(async () => {
        try { reposDir = (await api.getHomeDir()) + '/Repos'; } catch { reposDir = ''; }
        await loadLocalRepoNames();
    });

    /** @param {HTMLElement} node */
    function stopClickPropagation(node) {
        // Run delegated child handlers before stopping the popup's click.
        return on(node, 'click', event => event.stopPropagation());
    }

    // GitHub repos
    const GITHUB_USER = 'MelodicalCode';
    let ghRepos = $state([]);
    let ghLoading = $state(false);
    let ghError = $state('');
    let ghLoaded = $state(false);
    let ghOpen = $state(false);
    let scCollapsed = $state(false);
    let localRepoNames = $state([]);
    // GitHub may return a different casing than the local dir (e.g. "Proverb" vs "proverb"),
    // so map GitHub names to actual local dirs case-insensitively.
    function findLocalDir(name) {
        const lower = name.toLowerCase();
        return localRepoNames.find(n => n.toLowerCase() === lower) || null;
    }
    let repoSearch = $state('');
    let cloningRepo = $state('');

    // Commit history tree
    let historyCommits = $state([]);
    let historyLoading = $state(false);
    let historyError = $state('');
    let historyLoadedFor = $state('');
    let expandedCommit = $state('');

    // Working tree diff (uncommitted changes)
    let fileDiffs = $state([]);
    let diffLoading = $state(false);
    let diffError = $state('');
    let diffOpen = $state(true);
    let historyOpen = $state(true);
    let expandedDiffFile = $state('');

    // Git operations toolbar (above Changes): branch picker, fetch/pull/stash/etc.
    let gitOpsOpen = $state(false);       // dropdown open state
    let gitOpsBusy = $state('');          // name of the running operation, if any
    let gitOpsMessage = $state('');       // transient status line under the toolbar
    let panelBranches = $state([]);       // local branches for the picker

    async function loadPanelBranches() {
        if (!app.selectedRepo) return;
        try { panelBranches = await api.gitFetchBranches(app.selectedRepo.path); }
        catch { panelBranches = []; }
    }

    function toggleGitOps() {
        gitOpsOpen = !gitOpsOpen;
        if (gitOpsOpen) loadPanelBranches();
    }

    // Run a named git operation, then refresh everything the result could affect.
    async function runGitOp(name, fn) {
        if (!app.selectedRepo || gitOpsBusy) return;
        gitOpsBusy = name;
        gitOpsMessage = '';
        try {
            const msg = await fn();
            gitOpsMessage = typeof msg === 'string' && msg ? msg : `${name} done`;
            loadDiff();
            refreshUnpushed();
            refreshBranch();
            loadHistory(app.selectedRepo.path);
        } catch (e) {
            const msg = String(e);
            // A pull that hit conflicts comes back as "CONFLICTS:file1,file2:..." — open the resolver.
            if (msg.startsWith('CONFLICTS:') && name.startsWith('pull')) {
                gitOpsMessage = 'Merge conflict — opening resolver';
                await openConflictResolver();
            } else {
                gitOpsMessage = msg;
            }
        }
        gitOpsBusy = '';
    }

    async function checkoutPanelBranch(branch) {
        gitOpsOpen = false;
        await runGitOp('checkout', async () => {
            if (!app.selectedRepo || branch === activeBranchForPanel) return 'Already on ' + branch;
            await api.gitCheckout(app.selectedRepo.path, branch);
            return 'Switched to ' + branch;
        });
    }

    // Create-and-checkout a new branch, optionally based on another local branch.
    let newBranchMode = $state(false);
    let newBranchName = $state('');
    let newBranchBase = $state('');

    async function createPanelBranch() {
        const name = newBranchName.trim();
        if (!name) return;
        newBranchMode = false;
        await runGitOp('create branch', async () => {
            if (!app.selectedRepo) return '';
            // Empty base means branch off the current HEAD (git default behavior)
            const base = newBranchBase || null;
            await api.gitCreateBranch(app.selectedRepo.path, name, base);
            newBranchName = '';
            newBranchBase = '';
            return `Created and switched to ${name}` + (base ? ` (from ${base})` : '');
        });
    }

    async function fetchRemote() {
        await runGitOp('fetch', async () => {
            if (!app.selectedRepo) return '';
            // Fetch prunes and updates remote-tracking refs; count what's new after.
            await api.gitFetchBranches(app.selectedRepo.path);
            const ahead = await api.gitUnpushedCount(app.selectedRepo.path).catch(() => 0);
            return `Fetched from origin — ${ahead} local commit${ahead === 1 ? '' : 's'} not pushed`;
        });
    }

    // Full refresh: fetch remote refs AND rescan the working tree (status + diff),
    // plus branch label, unpushed count, and history. One button, everything current.
    async function fullRefresh() {
        await runGitOp('refresh', async () => {
            if (!app.selectedRepo) return '';
            const path = app.selectedRepo.path;
            await api.gitFetchBranches(path); // fetch --all --prune + branch list
            loadDiff();                        // git status + working diff rescan
            refreshUnpushed();
            refreshBranch();
            loadHistory(path);
            return 'Fetched and rescanned';
        });
    }

    async function stashChanges() {
        await runGitOp('stash', async () => {
            if (!app.selectedRepo) return '';
            const res = await api.gitStash(app.selectedRepo.path, []);
            return typeof res === 'string' && res ? res : 'Working tree stashed';
        });
    }

    async function applyLatestStash() {
        await runGitOp('stash pop', async () => {
            if (!app.selectedRepo) return '';
            const res = await api.gitStashPop(app.selectedRepo.path);
            return typeof res === 'string' && res ? res : 'Latest stash applied';
        });
    }

    async function undoLastCommit() {
        // Soft reset: keeps the changes from the last commit staged in the working tree.
        await runGitOp('undo commit', async () => {
            if (!app.selectedRepo) return '';
            const res = await api.gitUndoCommit(app.selectedRepo.path);
            return typeof res === 'string' && res ? res : 'Last commit undone (changes kept)';
        });
    }

    async function amendCommit() {
        // Fold staged changes into the previous commit, keeping its message.
        await runGitOp('amend', async () => {
            if (!app.selectedRepo) return '';
            const res = await api.gitAmend(app.selectedRepo.path);
            return typeof res === 'string' && res ? res : 'Staged changes amended into last commit';
        });
    }

    // Pull-from modal: pick an origin branch (VS Code style) or pull the tracked upstream.
    let pullModalOpen = $state(false);
    let remoteBranchesForPull = $state([]);

    async function openPullModal() {
        if (!app.selectedRepo) return;
        try {
            const all = await api.gitListRemoteBranches(app.selectedRepo.path);
            remoteBranchesForPull = all.filter(b => b.startsWith('origin/')).map(b => b.slice('origin/'.length));
        } catch { remoteBranchesForPull = []; }
        pullModalOpen = true;
    }

    // Pull mode toggle: rebase (default) or merge. Merge is what you want when
    // pulling e.g. origin/develop into a feature branch to resolve conflicts
    // before opening a PR — history stays intact with one merge commit.
    let pullMergeMode = $state(false);

    async function pullFromBranch(branch, merge = pullMergeMode) {
        pullModalOpen = false;
        await runGitOp(`pull ${branch}`, async () => {
            if (!app.selectedRepo) return '';
            const res = await api.gitPullRebase(app.selectedRepo.path, branch, merge);
            return typeof res === 'string' && res ? res : `Pulled origin/${branch} with ${merge ? 'merge' : 'rebase'}`;
        });
    }

    async function pullTrackedUpstream() {
        pullModalOpen = false;
        await runGitOp('pull', async () => {
            if (!app.selectedRepo) return '';
            const res = await api.gitPullRebase(app.selectedRepo.path, null, pullMergeMode);
            return typeof res === 'string' && res ? res : `Pulled with ${pullMergeMode ? 'merge' : 'rebase'}`;
        });
    }

    // ---- Conflict resolution modal ----
    let conflictOpen = $state(false);
    let conflictFiles = $state([]);       // [{ file, resolved }]
    let activeConflictFile = $state('');  // currently open conflicted file
    let conflictOurs = $state('');        // ours (HEAD) content for the active file
    let conflictTheirs = $state('');      // theirs (incoming) content
    let conflictMerged = $state('');      // editable merged result
    let conflictLoading = $state(false);

    async function openConflictResolver() {
        if (!app.selectedRepo) return;
        try {
            const files = await api.gitConflictedFiles(app.selectedRepo.path);
            if (files.length === 0) { gitOpsMessage = 'No conflicts to resolve'; return; }
            conflictFiles = files.map(f => ({ file: f, resolved: false }));
            activeConflictFile = '';
            conflictOpen = true;
        } catch (e) { gitOpsMessage = String(e); }
    }

    async function openConflictFile(file) {
        if (!app.selectedRepo || !file) return;
        activeConflictFile = file;
        conflictLoading = true;
        try {
            const [ours, theirs] = await Promise.all([
                api.gitConflictSide(app.selectedRepo.path, file, 'ours'),
                api.gitConflictSide(app.selectedRepo.path, file, 'theirs'),
            ]);
            conflictOurs = ours;
            conflictTheirs = theirs;
            // Start the merged buffer from "theirs" so edits build on incoming changes
            conflictMerged = theirs;
        } catch (e) { gitOpsMessage = String(e); }
        conflictLoading = false;
    }

    async function saveConflictResolution() {
        if (!app.selectedRepo || !activeConflictFile) return;
        try {
            await api.gitResolveFile(app.selectedRepo.path, activeConflictFile, conflictMerged);
            conflictFiles = conflictFiles.map(cf => cf.file === activeConflictFile ? { ...cf, resolved: true } : cf);
        } catch (e) { gitOpsMessage = String(e); }
    }

    async function finishConflictResolution() {
        if (!app.selectedRepo) return;
        const unresolved = conflictFiles.filter(cf => !cf.resolved).length;
        if (unresolved > 0) { gitOpsMessage = `${unresolved} file${unresolved === 1 ? '' : 's'} still unresolved`; return; }
        try {
            await api.gitContinueMerge(app.selectedRepo.path);
            conflictOpen = false;
            gitOpsMessage = 'Conflicts resolved — merge completed';
            loadDiff(); refreshUnpushed(); refreshBranch(); loadHistory(app.selectedRepo.path);
        } catch (e) {
            const msg = String(e);
            if (msg.startsWith('CONFLICTS:')) {
                // More conflicts surfaced after continuing — reload the list
                await openConflictResolver();
                gitOpsMessage = 'New conflicts appeared — resolve them';
            } else {
                gitOpsMessage = msg;
            }
        }
    }

    async function abortConflictResolution() {
        if (!app.selectedRepo) return;
        try {
            await api.gitAbortMerge(app.selectedRepo.path);
            conflictOpen = false;
            gitOpsMessage = 'Merge aborted — back to pre-pull state';
            loadDiff(); refreshUnpushed(); refreshBranch(); loadHistory(app.selectedRepo.path);
        } catch (e) { gitOpsMessage = String(e); }
    }

    function closeConflictModal() { conflictOpen = false; }

    $effect(() => {
        const sel = app.selectedRepo;
        if (sel?.path && sel.path !== historyLoadedFor) {
            historyLoadedFor = sel.path;
            // Auto-open the section and highlight the repo in the list
            ghOpen = true;
            // Derive the search text from the path so it matches GitHub's casing in the list
            const dirName = sel.path.split('/').pop();
            repoSearch = localRepoNames.find(n => n.toLowerCase() === (dirName || '').toLowerCase()) || dirName || sel.name;
            if (!ghLoaded && !ghLoading) loadGithubRepos();
            loadHistory(sel.path);
            loadDiff();
            refreshBranch(); // picks up branch swaps; the effect below re-checks pushes per branch
        }
    });

    // Poll the current branch cheaply so checkouts done elsewhere (chat panel, CLI)
    // also flip the Commit/Push button correctly.
    let branchPollTimer = null;
    onMount(() => {
        refreshBranch();
        branchPollTimer = setInterval(refreshBranch, 5000);
    });
    onDestroy(() => { if (branchPollTimer) clearInterval(branchPollTimer); });

    // Staged files (from git status) and the unstaged diff list derived from it
    let stagedFiles = $state([]);
    let staging = $state(false);

    async function loadDiff() {
        if (!app.selectedRepo) return;
        // Background refresh: keep the current list visible so staging/unstaging
        // doesn't blank the panel and flash "Loading changes...". Only show the
        // loading state on the first load (when there is nothing to display yet).
        const isFirstLoad = fileDiffs.length === 0 && stagedFiles.length === 0;
        if (isFirstLoad) diffLoading = true;
        diffError = '';
        try {
            const [diffs, status] = await Promise.all([
                api.gitWorkingDiff(app.selectedRepo.path),
                api.gitStatus(app.selectedRepo.path),
            ]);
            stagedFiles = status.staged;
            // The working diff includes staged changes; hide files that are fully staged
            fileDiffs = diffs.filter(d => !status.staged.includes(d.file));
        } catch (e) {
            diffError = String(e);
        }
        diffLoading = false;
        refreshUnpushed(); // keep Commit/Push button in sync with every changes refresh
    }

    // Re-check unpushed commits when the branch or repo changes (branch swaps,
    // checkouts from chat, etc.) so a branch full of local-only commits shows Push.
    let unpushedKey = $state('');
    $effect(() => {
        const sel = app.selectedRepo;
        if (!sel?.path) return;
        const key = sel.path + '|' + (activeBranchForPanel || '');
        if (key === unpushedKey) return;
        unpushedKey = key;
        refreshUnpushed();
    });

    // Current branch of the selected repo, tracked so branch swaps re-check pushes.
    let activeBranchForPanel = $state('');
    async function refreshBranch() {
        if (!app.selectedRepo) { activeBranchForPanel = ''; return; }
        try { activeBranchForPanel = await api.gitCurrentBranch(app.selectedRepo.path); }
        catch { activeBranchForPanel = ''; }
    }

    let unstagedDiffs = $derived(fileDiffs);

    async function stageFile(file) {
        if (!app.selectedRepo || staging) return;
        staging = true;
        try {
            await api.gitStage(app.selectedRepo.path, [file]);
            await loadDiff();
        } catch (e) { diffError = String(e); }
        staging = false;
    }

    async function stageAll() {
        if (!app.selectedRepo || staging) return;
        staging = true;
        try {
            await api.gitStage(app.selectedRepo.path, []);
            await loadDiff();
        } catch (e) { diffError = String(e); }
        staging = false;
    }

    async function unstageFile(file) {
        if (!app.selectedRepo || staging) return;
        staging = true;
        try {
            await api.gitUnstage(app.selectedRepo.path, [file]);
            await loadDiff();
        } catch (e) { diffError = String(e); }
        staging = false;
    }

    async function unstageAll() {
        if (!app.selectedRepo || staging) return;
        staging = true;
        try {
            await api.gitUnstage(app.selectedRepo.path, []);
            await loadDiff();
        } catch (e) { diffError = String(e); }
        staging = false;
    }

    // Commit bubble: validate, stage everything, commit with the typed message
    let commitBubbleOpen = $state(false);
    let commitMessage = $state('');
    let commitError = $state('');
    let committing = $state(false);

    // Unpushed commits on the current branch — drives Commit vs Push button.
    // Staging new files flips it back to Commit; pushing clears it again.
    let unpushedCount = $state(0);
    let pushing = $state(false);

    async function refreshUnpushed() {
        if (!app.selectedRepo) { unpushedCount = 0; return; }
        try { unpushedCount = await api.gitUnpushedCount(app.selectedRepo.path); }
        catch { unpushedCount = 0; }
    }

    async function pushBranch() {
        if (!app.selectedRepo || pushing) return;
        pushing = true;
        diffError = '';
        try {
            await api.gitPush(app.selectedRepo.path);
            await refreshUnpushed();
        } catch (e) { diffError = String(e); }
        pushing = false;
    }

    function openCommitBubble() {
        commitError = '';
        commitBubbleOpen = true;
    }

    function closeCommitBubble() {
        commitBubbleOpen = false;
        commitMessage = '';
        commitError = '';
    }

    async function sendCommit() {
        if (!app.selectedRepo) return;
        const msg = commitMessage.trim();
        // Validate: message present and there is something staged to commit
        if (!msg) { commitError = 'Enter a commit message'; return; }
        if (stagedFiles.length === 0) { commitError = 'Nothing staged — stage files first'; return; }
        committing = true;
        commitError = '';
        try {
            await api.gitCommit(app.selectedRepo.path, msg);
            closeCommitBubble();
            loadDiff();
            refreshUnpushed(); // new commit exists — button flips to Push if nothing staged remains
            loadHistory(app.selectedRepo.path);
        } catch (e) {
            commitError = String(e);
        }
        committing = false;
    }

    async function loadHistory(repoPath) {
        historyLoading = true;
        historyError = '';
        historyCommits = [];
        expandedCommit = '';
        try {
            historyCommits = await api.gitGraphLog(repoPath, 60);
        } catch (e) {
            historyError = String(e);
        }
        historyLoading = false;
    }

    function formatCommitTime(unix) {
        const d = new Date(parseInt(unix, 10) * 1000);
        const diff = Date.now() - d.getTime();
        const mins = Math.floor(diff / 60000);
        if (mins < 1) return 'just now';
        if (mins < 60) return mins + 'm ago';
        const hours = Math.floor(mins / 60);
        if (hours < 24) return hours + 'h ago';
        const days = Math.floor(hours / 24);
        if (days < 30) return days + 'd ago';
        return d.toLocaleDateString();
    }

    // Search matches on words, so "modern bible" finds "ModernBible" (camelCase split)
    let filteredRepos = $derived.by(() => {
        const q = repoSearch.trim().toLowerCase();
        if (!q) return ghRepos;
        const terms = q.split(/\s+/);
        return ghRepos.filter(r => {
            const name = r.name.toLowerCase();
            // Also test a camelCase/snake_case-split version of the name
            const words = r.name.replace(/([a-z0-9])([A-Z])/g, '$1 $2').replace(/[_\-.]/g, ' ').toLowerCase();
            return terms.every(t => name.includes(t) || words.includes(t));
        });
    });

    async function cloneRepo(repo) {
        const dest = reposDir + '/' + repo.name;
        cloningRepo = repo.name;
        try {
            await api.gitCloneRepo(repo.ssh_url, dest);
            localRepoNames = [...localRepoNames, repo.name];
            app.selectedRepo = { name: repo.name, path: dest };
        } catch (e) {
            alert('Clone failed: ' + e);
        }
        cloningRepo = '';
    }

    async function loadLocalRepoNames() {
        try {
            const dirs = await api.listSubdirectories(reposDir);
            localRepoNames = dirs.map(d => d.split('/').pop());
        } catch { localRepoNames = []; }
    }

    async function loadGithubRepos() {
        ghLoading = true;
        ghError = '';
        try {
            ghRepos = await api.listGithubRepos(GITHUB_USER);
            ghLoaded = true;
        } catch (e) {
            ghError = String(e);
        }
        ghLoading = false;
    }

    function timeAgo(iso) {
        if (!iso) return '?';
        const diff = Date.now() - new Date(iso).getTime();
        const days = Math.floor(diff / 86400000);
        if (days < 1) return 'today';
        if (days === 1) return 'yesterday';
        if (days < 30) return days + 'd ago';
        const months = Math.floor(days / 30);
        if (months < 12) return months + 'mo ago';
        return Math.floor(months / 12) + 'y ago';
    }

</script>

<div class="git-panel">
    <button type="button" class="panel-header" aria-expanded={!scCollapsed} onclick={() => { scCollapsed = !scCollapsed; }}>
        <h3>Source Control</h3>
        <span class="panel-arrow">{scCollapsed ? '▸' : '▾'}</span>
    </button>
    {#if !scCollapsed}

    <div class="gh-section">
        <button class="gh-toggle" onclick={() => { ghOpen = !ghOpen; if (ghOpen && !ghLoaded && !ghLoading) loadGithubRepos(); }}>
            {ghLoading ? 'Loading repos...' : ghOpen ? '▾ GitHub Repositories' : '▸ GitHub Repositories'}
        </button>
        {#if ghOpen}
            <input type="text" class="gh-search" aria-label="Search repositories" bind:value={repoSearch} placeholder="Search repositories..." />
            {#if ghError}
                <div class="gh-error">{ghError}</div>
            {:else}
                <div class="gh-list">
                    {#each filteredRepos as repo}
                        {const localDir = $derived(findLocalDir(repo.name))}
                        {const localPath = $derived(reposDir + '/' + (localDir || repo.name))}
                        <button type="button" class={['gh-repo selectable', { active: app.selectedRepo?.path === localPath }]}
                            onclick={() => {
                                if (localDir) {
                                    app.selectedRepo = { name: localDir, path: localPath };
                                } else if (cloningRepo !== repo.name) {
                                    cloneRepo(repo);
                                }
                            }}
                            title={localDir ? 'Swap to this repo in chat' : cloningRepo === repo.name ? 'Cloning...' : 'Click to clone'}>
                            <div class="gh-repo-header">
                                <span class="gh-repo-name">{repo.name}</span>
                                <span class={['gh-badge', { 'public': !repo.private, 'private': repo.private }]}>{repo.private ? 'private' : 'public'}</span>
                                {#if cloningRepo === repo.name}
                                    <span class="gh-cloning">cloning...</span>
                                {:else if localDir}
                                    <span class="gh-clone-hint">swap</span>
                                {/if}
                                <span class="gh-repo-time">{timeAgo(repo.updated_at)}</span>
                            </div>
                            {#if repo.description}
                                <div class="gh-repo-desc">{repo.description}</div>
                            {/if}
                            <div class="gh-repo-meta">
                                {#if repo.language}<span class="gh-lang">{repo.language}</span>{/if}
                                <span class="gh-ssh" title={repo.ssh_url}>{repo.ssh_url}</span>
                            </div>
                        </button>
                    {/each}
                    {#if filteredRepos.length === 0}
                        <div class="gh-error">No repositories match "{repoSearch}"</div>
                    {/if}
                </div>
            {/if}
        {/if}
    </div>

    {#if app.selectedRepo}
        <div class="gitops-bar">
            <button class="gitops-main" onclick={(e) => { e.stopPropagation(); toggleGitOps(); }} title="Branch and git operations" disabled={!!gitOpsBusy}>
                <span class="gitops-branch-icon">⎇</span>
                <span class="gitops-branch-name">{activeBranchForPanel || '...'}</span>
                <span class="chip-arrow">{gitOpsOpen ? '▴' : '▾'}</span>
            </button>
            <button class="gitops-refresh" onclick={(e) => { e.stopPropagation(); fullRefresh(); }} title="Fetch from origin and rescan working tree" disabled={!!gitOpsBusy}>
                {gitOpsBusy === 'refresh' ? '…' : '⟳'}
            </button>
            {#if gitOpsBusy}
                <span class="gitops-busy">{gitOpsBusy}…</span>
            {:else if gitOpsMessage}
                <span class="gitops-msg" title={gitOpsMessage}>{gitOpsMessage.length > 28 ? gitOpsMessage.slice(0, 28) + '…' : gitOpsMessage}</span>
            {/if}
            {#if gitOpsOpen}
                <div class="gitops-dropdown" {@attach stopClickPropagation}>
                    <div class="gitops-section-label">Branches</div>
                    {#each panelBranches as branch}
                        {const isCurrent = $derived(branch === activeBranchForPanel)}
                        <button class={['gitops-item', { 'active': isCurrent }]} onclick={() => checkoutPanelBranch(branch)} disabled={!!gitOpsBusy}>
                            {isCurrent ? '● ' : ''}{branch}
                        </button>
                    {/each}
                    {#if panelBranches.length === 0}
                        <div class="gitops-empty">No local branches</div>
                    {/if}
                    {#if newBranchMode}
                        <div class="new-branch-box" {@attach stopClickPropagation}>
                            <input type="text" class="new-branch-input" aria-label="New branch name" placeholder="New branch name — type to create from scratch"
                                bind:value={newBranchName}
                                onkeydown={(e) => { if (e.key === 'Enter') createPanelBranch(); if (e.key === 'Escape') newBranchMode = false; }} />
                            <select class="new-branch-base" aria-label="Base branch" bind:value={newBranchBase}>
                                <option value="">From: current ({activeBranchForPanel || '?'})</option>
                                {#each panelBranches as b}
                                    <option value={b}>{b}</option>
                                {/each}
                            </select>
                            <div class="new-branch-actions">
                                <button class="gitops-item sub" onclick={() => { newBranchMode = false; }} disabled={!!gitOpsBusy}>Cancel</button>
                                <button class="commit-btn" style="font-size: 10px; padding: 2px 8px;" onclick={createPanelBranch} disabled={!newBranchName.trim() || !!gitOpsBusy}>Create</button>
                            </div>
                        </div>
                    {:else}
                        <button class="gitops-item create" onclick={() => { newBranchMode = true; newBranchName = ''; newBranchBase = ''; }} disabled={!!gitOpsBusy}>＋ New branch from…</button>
                    {/if}
                    <div class="gitops-divider"></div>
                    <div class="gitops-section-label">Operations</div>
                    <button class="gitops-item" onclick={fetchRemote} disabled={!!gitOpsBusy}>⇅ Fetch from origin</button>
                    <button class="gitops-item" onclick={openPullModal} disabled={!!gitOpsBusy}>⤓ Pull from…</button>
                    <div class="gitops-divider"></div>
                    <div class="gitops-section-label">Stash</div>
                    <button class="gitops-item" onclick={stashChanges} disabled={!!gitOpsBusy}>▤ Stash all changes</button>
                    <button class="gitops-item" onclick={applyLatestStash} disabled={!!gitOpsBusy}>▥ Apply latest stash</button>
                    <div class="gitops-divider"></div>
                    <div class="gitops-section-label">History</div>
                    <button class="gitops-item" onclick={undoLastCommit} disabled={!!gitOpsBusy}>↺ Undo last commit (keep changes)</button>
                    <button class="gitops-item" onclick={amendCommit} disabled={!!gitOpsBusy}>✎ Amend staged into last commit</button>
                </div>
            {/if}
        </div>
        <div class="diff-section">
            <div class="section-header composite-row">
                <button type="button" class="row-toggle" aria-label="Changes" aria-expanded={diffOpen} onclick={() => { diffOpen = !diffOpen; }}></button>
                <span class="gh-label">{diffLoading ? '...' : '∓ Changes'}</span>
                <div class="section-header-right">
                    {#if !diffLoading && (stagedFiles.length > 0 || fileDiffs.length > 0)}
                        <button class="commit-btn" onclick={(e) => { e.stopPropagation(); openCommitBubble(); }} title="Commit staged changes" disabled={committing}>
                            {committing ? '...' : 'Commit'}
                        </button>
                    {/if}
                    {#if !diffLoading && unpushedCount > 0}
                        <button class="commit-btn push" onclick={(e) => { e.stopPropagation(); pushBranch(); }} title={`Push ${unpushedCount} commit${unpushedCount === 1 ? '' : 's'} to origin`} disabled={pushing}>
                            {pushing ? '...' : `↑ Push${unpushedCount > 0 ? ' ' + unpushedCount : ''}`}
                        </button>
                    {/if}
                    <span class="panel-arrow">{diffOpen ? '▾' : '▸'}</span>
                </div>
            </div>
            {#if commitBubbleOpen}
                <div class="commit-bubble" {@attach stopClickPropagation}>
                    <textarea aria-label="Commit message" bind:value={commitMessage} rows="3"
                        placeholder="Commit message..."
                        onkeydown={(e) => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) sendCommit(); }}></textarea>
                    {#if commitError}
                        <div class="commit-error">{commitError}</div>
                    {/if}
                    <div class="commit-bubble-actions">
                        <button class="commit-cancel" onclick={closeCommitBubble}>Cancel</button>
                        <button class="commit-send" onclick={sendCommit} disabled={!commitMessage.trim() || committing}>
                            {committing ? 'Sending...' : 'Send'}
                        </button>
                    </div>
                </div>
            {/if}
            {#if diffOpen}
                {#if diffLoading}
                    <div class="gh-error">Loading changes...</div>
                {:else if diffError}
                    <div class="gh-error">{diffError}</div>
                {:else if fileDiffs.length === 0 && stagedFiles.length === 0}
                    <div class="diff-clean">No uncommitted changes</div>
                {:else}
                    {#if stagedFiles.length > 0}
                        <div class="stage-group">
                            <div class="stage-group-header">
                                <span class="stage-group-title">Staged</span>
                                <span class="diff-count">{stagedFiles.length}</span>
                                <button class="stage-btn unstage" onclick={(e) => { e.stopPropagation(); unstageAll(); }} title="Unstage all">−</button>
                            </div>
                            {#each stagedFiles as file}
                                <div class="diff-file staged">
                                    <div class="diff-file-header">
                                        <span class="diff-file-name">{file.split('/').pop()}</span>
                                        <span class="diff-file-path">{file.includes('/') ? file.slice(0, file.lastIndexOf('/')) : ''}</span>
                                        <button class="stage-btn unstage" onclick={() => unstageFile(file)} title="Unstage this file">−</button>
                                    </div>
                                </div>
                            {/each}
                        </div>
                    {/if}
                    {#if unstagedDiffs.length > 0}
                        <div class="stage-group">
                            <div class="stage-group-header">
                                <span class="stage-group-title">Changes</span>
                                <span class="diff-count">{unstagedDiffs.length}</span>
                                <button class="stage-btn stage" onclick={(e) => { e.stopPropagation(); stageAll(); }} title="Stage all files" disabled={staging}>
                                    {staging ? '...' : '+'}
                                </button>
                            </div>
                            <div class="diff-list">
                                {#each unstagedDiffs as fd}
                                    <div class="diff-file">
                                        <div class="diff-file-header composite-row">
                                            <button type="button" class="row-toggle" aria-label={`Changes in ${fd.file}`} aria-expanded={expandedDiffFile === fd.file} onclick={() => { expandedDiffFile = expandedDiffFile === fd.file ? '' : fd.file; }}></button>
                                            <span class="diff-file-name">{fd.file.split('/').pop()}</span>
                                            <span class="diff-file-path">{fd.file.includes('/') ? fd.file.slice(0, fd.file.lastIndexOf('/')) : ''}</span>
                                            <span class="diff-stat add">+{fd.added}</span>
                                            <span class="diff-stat del">−{fd.removed}</span>
                                            <button class="stage-btn stage" onclick={(e) => { e.stopPropagation(); stageFile(fd.file); }} title="Stage this file" disabled={staging}>+</button>
                                        </div>
                                        {#if expandedDiffFile === fd.file}
                                            <div class="diff-hunks">
                                                {#each fd.hunks as hunk}
                                                    <div class="diff-hunk-header">@@ {hunk.header || `line ${hunk.new_start}`} @@</div>
                                                    {#each hunk.lines as line}
                                                        <div class="diff-line {line.kind === '+' ? 'add' : line.kind === '-' ? 'del' : 'ctx'}">{line.content || ' '}</div>
                                                    {/each}
                                                {/each}
                                            </div>
                                        {/if}
                                    </div>
                                {/each}
                            </div>
                        </div>
                    {:else if stagedFiles.length === 0}
                        <div class="diff-clean">No uncommitted changes</div>
                    {/if}
                {/if}
            {/if}
        </div>

        <div class="history-section">
            <button type="button" class="section-header" aria-expanded={historyOpen} onclick={() => { historyOpen = !historyOpen; }}>
                <span class="gh-label">⟳ History</span>
                <span class="panel-arrow">{historyOpen ? '▾' : '▸'}</span>
            </button>
            {#if !historyOpen}{:else if historyLoading}
                <div class="gh-error">Loading history...</div>
            {:else if historyError}
                <div class="gh-error">{historyError}</div>
            {:else if historyCommits.length === 0}
                <div class="gh-error">No commits found</div>
            {:else}
                <div class="history-list">
                    {#each historyCommits as commit, i}
                        {const isHead = $derived(commit.refs.some(r => r === 'HEAD'))}
                        <div class={['history-row', { 'expanded': expandedCommit === commit.hash }]}>
                            <div class="history-graph" aria-hidden="true">
                                <span class={['graph-line top', { 'hidden': i === 0 }]}></span>
                                <span class={['graph-node', { 'merge': commit.is_merge, 'head': isHead }]}></span>
                                <span class={['graph-line bottom', { 'hidden': i === historyCommits.length - 1 }]}></span>
                            </div>
                            <button type="button" class="history-body" aria-expanded={expandedCommit === commit.hash} onclick={() => { expandedCommit = expandedCommit === commit.hash ? '' : commit.hash; }}>
                                <div class="history-msg-row">
                                    <span class={['history-msg', { 'merge-msg': commit.is_merge }]}>{commit.message}</span>
                                    {#each commit.refs as ref}
                                        <span class={['ref-badge', { 'head-ref': ref === 'HEAD', 'remote': ref.startsWith('origin/') }]}>{ref}</span>
                                    {/each}
                                </div>
                                <div class="history-meta">
                                    <span class="history-hash">{commit.short_hash}</span>
                                    <span class="history-author">{commit.author}</span>
                                    <span class="history-time">{formatCommitTime(commit.timestamp)}</span>
                                    {#if commit.is_merge}<span class="merge-badge">merge</span>{/if}
                                </div>
                                {#if expandedCommit === commit.hash}
                                    <div class="history-detail">
                                        <div><span class="detail-key">full hash</span> {commit.hash}</div>
                                        <div><span class="detail-key">parents</span> {commit.parents.length ? commit.parents.map(p => p.slice(0, 7)).join(', ') : 'none (root)'}</div>
                                        <div><span class="detail-key">date</span> {new Date(parseInt(commit.timestamp, 10) * 1000).toLocaleString()}</div>
                                    </div>
                                {/if}
                            </button>
                        </div>
                    {/each}
                </div>
            {/if}
        </div>
    {/if}
    {/if}

    {#if pullModalOpen}
        <div class="modal-backdrop">
            <button type="button" class="modal-dismiss" aria-label="Close pull from branch" onclick={() => { pullModalOpen = false; }}></button>
            <div class="pull-modal" role="dialog" tabindex="-1" aria-label="Pull from branch" onclick={(e) => e.stopPropagation()} onkeydown={(e) => { if (e.key === 'Escape') { e.stopPropagation(); pullModalOpen = false; } }}>
                <div class="modal-title">Pull from branch</div>
                <label class="pull-mode-toggle" title="Rebase replays your commits on top; merge creates one merge commit — better for resolving conflicts before a PR">
                    <input type="checkbox" bind:checked={pullMergeMode} />
                    Merge mode {pullMergeMode ? '(merge)' : '(rebase)'}
                </label>
                <button class="gitops-item modal-item" onclick={pullTrackedUpstream}>⤓ Pull tracked upstream ({activeBranchForPanel || '?'})</button>
                <div class="gitops-section-label">Remote branches</div>
                {#each remoteBranchesForPull as branch}
                    <button class="gitops-item modal-item" onclick={() => pullFromBranch(branch)}>
                        ⤓ origin/{branch}{branch === activeBranchForPanel ? ' (current)' : ''} → into {activeBranchForPanel || '?'}
                    </button>
                {/each}
                {#if remoteBranchesForPull.length === 0}
                    <div class="gitops-empty">No remote branches — fetch first</div>
                {/if}
                <div class="modal-actions">
                    <button class="commit-cancel" onclick={() => { pullModalOpen = false; }}>Cancel</button>
                </div>
            </div>
        </div>
    {/if}

    {#if conflictOpen}
        <div class="modal-backdrop">
            <button type="button" class="modal-dismiss" aria-label="Close resolve merge conflicts" onclick={closeConflictModal}></button>
            <div class="conflict-modal" role="dialog" tabindex="-1" aria-label="Resolve merge conflicts" onclick={(e) => e.stopPropagation()} onkeydown={(e) => { if (e.key === 'Escape') { e.stopPropagation(); closeConflictModal(); } }}>
                <div class="modal-title">Resolve merge conflicts</div>
                <div class="conflict-layout">
                    <div class="conflict-file-list">
                        {#each conflictFiles as cf}
                            <button class={['gitops-item', { 'active': cf.file === activeConflictFile, 'resolved': cf.resolved }]} onclick={() => openConflictFile(cf.file)}>
                                {cf.resolved ? '✓ ' : ''}{cf.file.split('/').pop()}
                                <span class="conflict-file-dir">{cf.file.includes('/') ? cf.file.slice(0, cf.file.lastIndexOf('/')) : ''}</span>
                            </button>
                        {/each}
                    </div>
                    <div class="conflict-editor">
                        {#if !activeConflictFile}
                            <div class="gitops-empty">Select a file on the left to resolve it</div>
                        {:else if conflictLoading}
                            <div class="gh-error">Loading…</div>
                        {:else}
                            <div class="conflict-file-name">{activeConflictFile}</div>
                            <div class="conflict-sides">
                                <div class="conflict-side">
                                    <div class="conflict-side-label ours">Ours ({activeBranchForPanel || 'HEAD'})</div>
                                    <pre class="conflict-pre">{conflictOurs}</pre>
                                </div>
                                <div class="conflict-side">
                                    <div class="conflict-side-label theirs">Theirs (incoming)</div>
                                    <pre class="conflict-pre">{conflictTheirs}</pre>
                                </div>
                            </div>
                            <label for="git-conflict-merged" class="conflict-merged-label">Merged result — edit to fix syntax, or combine both sides:</label>
                            <textarea id="git-conflict-merged" class="conflict-merged" bind:value={conflictMerged} spellcheck="false"></textarea>
                        {/if}
                    </div>
                </div>
                <div class="modal-actions">
                    <button class="commit-cancel" onclick={abortConflictResolution}>Abort merge</button>
                    <span class="conflict-progress">{conflictFiles.filter(cf => cf.resolved).length}/{conflictFiles.length} resolved</span>
                    {#if activeConflictFile}
                        <button class="commit-btn" onclick={saveConflictResolution}>Save & stage file</button>
                    {/if}
                    <button class="commit-send" onclick={finishConflictResolution} disabled={conflictFiles.some(cf => !cf.resolved)}>Complete merge</button>
                </div>
            </div>
        </div>
    {/if}
</div>

<style>
    button.panel-header, button.section-header, button.history-body {
        border: 0;
        background: transparent;
        color: inherit;
        font: inherit;
        text-align: left;
    }
    button.panel-header, button.section-header { width: 100%; padding: 0; }
    button.gh-repo { width: 100%; text-align: left; font: inherit; color: inherit; }
    .composite-row { position: relative; }
    .row-toggle {
        position: absolute;
        inset: 0;
        width: 100%;
        padding: 0;
        border: 0;
        background: transparent;
        cursor: pointer;
    }
    .composite-row > span, .section-header-right { pointer-events: none; }
    .section-header-right, .composite-row > .stage-btn { position: relative; }
    .section-header-right button { pointer-events: auto; }
    button.modal-dismiss {
        position: absolute;
        inset: 0;
        width: 100%;
        height: 100%;
        padding: 0;
        border: 0;
        border-radius: 0;
        background: transparent;
        cursor: default;
    }
    .pull-modal, .conflict-modal { position: relative; }

    .git-panel {
        padding: 12px;
        display: flex;
        flex-direction: column;
        gap: 8px;
    }

    /* Git operations bar above Changes */
    .gitops-bar {
        position: relative;
        display: flex;
        align-items: center;
        gap: 6px;
    }
    .gitops-main {
        display: flex;
        align-items: center;
        gap: 5px;
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
        border-radius: 6px;
        color: var(--text);
        font-size: 12px;
        padding: 4px 8px;
        cursor: pointer;
        max-width: 70%;
    }
    .gitops-main:hover { border-color: var(--accent); }
    .gitops-refresh {
        display: flex;
        align-items: center;
        justify-content: center;
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
        border-radius: 6px;
        color: var(--text); /* brighter than muted so it doesn't read as disabled */
        font-size: 12px;
        padding: 4px 8px; /* same as .gitops-main */
        cursor: pointer;
        flex-shrink: 0;
    }
    .gitops-refresh:hover { border-color: var(--accent); color: var(--accent); }
    .gitops-refresh:disabled { opacity: 0.6; cursor: default; }
    .gitops-main:disabled { opacity: 0.6; cursor: default; }
    .gitops-branch-icon { color: var(--accent); font-size: 12px; flex-shrink: 0; }
    .gitops-branch-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
    .gitops-busy, .gitops-msg {
        font-size: 10px;
        color: var(--text-muted);
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }
    .gitops-dropdown {
        position: absolute;
        top: calc(100% + 4px);
        left: 0;
        z-index: 30;
        min-width: 220px;
        max-height: 380px;
        overflow-y: auto;
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 6px;
        padding: 4px;
        display: flex;
        flex-direction: column;
        gap: 1px;
        box-shadow: 0 6px 18px rgba(0, 0, 0, 0.35);
    }
    .gitops-section-label {
        font-size: 9px;
        text-transform: uppercase;
        letter-spacing: 0.6px;
        color: var(--text-muted);
        padding: 5px 8px 2px;
    }
    .gitops-item {
        background: transparent;
        border: none;
        border-radius: 4px;
        color: var(--text);
        font-size: 12px;
        text-align: left;
        padding: 5px 8px;
        cursor: pointer;
        white-space: nowrap;
        overflow: hidden;
        text-overflow: ellipsis;
    }
    .gitops-item:hover { background: var(--bg-tertiary); }
    .gitops-item.active { color: var(--accent); }
    .gitops-item:disabled { opacity: 0.5; cursor: default; }
    .gitops-empty { font-size: 11px; color: var(--text-muted); padding: 4px 8px; }
    .gitops-item.create { color: var(--accent); }
    .new-branch-box {
        display: flex;
        flex-direction: column;
        gap: 5px;
        padding: 6px 8px;
        border: 1px solid var(--border);
        border-radius: 6px;
        background: var(--bg-tertiary);
        margin: 2px 0;
    }
    .new-branch-input, .new-branch-base {
        background: var(--bg);
        border: 1px solid var(--border);
        border-radius: 4px;
        color: var(--text);
        font-size: 12px;
        padding: 4px 6px;
        width: 100%;
    }
    .new-branch-input:focus, .new-branch-base:focus { outline: none; border-color: var(--accent); }
    /* Match the app's select styling (ServerPanel config rows): custom arrow, dark scheme */
    .new-branch-base {
        background-color: var(--bg-tertiary);
        font-family: inherit;
        color-scheme: dark;
        box-sizing: border-box;
        appearance: none;
        -webkit-appearance: none;
        background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='10' height='6'%3E%3Cpath d='M0 0l5 6 5-6z' fill='%23999'/%3E%3C/svg%3E");
        background-repeat: no-repeat;
        background-position: right 8px center;
        padding-right: 24px;
        cursor: pointer;
    }
    .new-branch-actions { display: flex; justify-content: space-between; align-items: center; gap: 6px; }
    .gitops-divider { height: 1px; background: var(--border); margin: 3px 4px; }

    /* Modals (pull picker + conflict resolver) */
    .modal-backdrop {
        position: fixed;
        inset: 0;
        background: rgba(0, 0, 0, 0.55);
        display: flex;
        align-items: center;
        justify-content: center;
        z-index: 100;
    }
    .pull-modal {
        width: min(420px, 80vw);
        max-height: 70vh;
        overflow-y: auto;
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 8px;
        padding: 12px;
        display: flex;
        flex-direction: column;
        gap: 4px;
    }
    .modal-title { font-size: 13px; font-weight: 600; color: var(--text); margin-bottom: 6px; }
    .gitops-item.modal-item { white-space: normal; text-align: left; }
    .modal-actions {
        display: flex;
        justify-content: flex-end;
        align-items: center;
        gap: 8px;
        margin-top: 10px;
    }

    /* Conflict resolver: ~80% of the viewport, scales with screen size */
    .conflict-modal {
        width: 80vw;
        height: 80vh;
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 8px;
        padding: 12px;
        display: flex;
        flex-direction: column;
        gap: 8px;
    }
    .conflict-layout { flex: 1; display: flex; gap: 8px; min-height: 0; }
    .conflict-file-list {
        width: 200px;
        flex-shrink: 0;
        overflow-y: auto;
        border-right: 1px solid var(--border);
        padding-right: 6px;
        display: flex;
        flex-direction: column;
        gap: 1px;
    }
    .conflict-file-list .gitops-item { white-space: normal; }
    .conflict-file-dir { display: block; font-size: 9.5px; color: var(--text-muted); overflow: hidden; text-overflow: ellipsis; }
    .gitops-item.resolved { color: var(--success); }
    .conflict-editor { flex: 1; display: flex; flex-direction: column; gap: 6px; min-width: 0; min-height: 0; }
    .conflict-file-name { font-size: 12px; color: var(--accent); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
    .conflict-sides { flex: 1.2; display: flex; gap: 6px; min-height: 0; }
    .conflict-side { flex: 1; display: flex; flex-direction: column; gap: 3px; min-width: 0; min-height: 0; }
    .conflict-side-label { font-size: 10px; text-transform: uppercase; letter-spacing: 0.5px; padding: 2px 4px; border-radius: 4px; }
    .conflict-side-label.ours { color: var(--accent); background: color-mix(in srgb, var(--accent) 12%, transparent); }
    .conflict-side-label.theirs { color: var(--success); background: color-mix(in srgb, var(--success) 12%, transparent); }
    .conflict-pre {
        flex: 1;
        margin: 0;
        overflow: auto;
        background: var(--bg);
        border: 1px solid var(--border);
        border-radius: 4px;
        padding: 6px;
        font-size: 11px;
        color: var(--text-muted);
        white-space: pre-wrap;
        word-break: break-word;
    }
    .conflict-merged-label { font-size: 10.5px; color: var(--text-muted); }
    .conflict-merged {
        flex: 1;
        min-height: 80px;
        background: var(--bg);
        border: 1px solid var(--border);
        border-radius: 4px;
        color: var(--text);
        font-family: inherit;
        font-size: 12px;
        padding: 6px;
        resize: none;
    }
    .conflict-merged:focus { outline: none; border-color: var(--accent); }
    .conflict-progress { font-size: 11px; color: var(--text-muted); margin-right: auto; }
    .gitops-item.sub { padding-left: 18px; font-size: 11.5px; color: var(--text-muted); }
    .gitops-item.sub:hover { color: var(--text); }
    .pull-mode-toggle {
        display: flex;
        align-items: center;
        gap: 6px;
        font-size: 10.5px;
        color: var(--text-muted);
        padding: 4px 8px 2px;
        cursor: pointer;
        user-select: none;
    }
    .pull-mode-toggle input { accent-color: var(--accent); cursor: pointer; }
    h3 {
        margin: 0;
        font-size: 14px;
        color: var(--text-muted);
        text-transform: uppercase;
    }
    .panel-header {
        cursor: pointer;
        user-select: none;
        display: flex;
        align-items: center;
        justify-content: space-between;
    }
    .panel-header:hover h3 { color: var(--text); }
    .panel-arrow { color: var(--text-muted); font-size: 12px; }
    .section-header {
        display: flex;
        align-items: center;
        justify-content: space-between;
        cursor: pointer;
        user-select: none;
    }
    .section-header-right {
        display: flex;
        align-items: center;
        gap: 8px;
    }
    .commit-btn {
        background: var(--accent);
        color: #fff;
        border: none;
        border-radius: 4px;
        font-size: 11px;
        padding: 3px 10px;
        cursor: pointer;
    }
    .commit-btn:hover { filter: brightness(1.1); }
    .commit-btn.push { background: var(--success, #2ea043); }
    .commit-btn:disabled { opacity: 0.6; cursor: default; }
    .commit-bubble {
        border: 1px solid var(--border);
        border-radius: 6px;
        background: var(--bg-tertiary);
        padding: 8px;
        display: flex;
        flex-direction: column;
        gap: 6px;
    }
    .commit-bubble textarea {
        background: var(--bg);
        border: 1px solid var(--border);
        border-radius: 4px;
        color: var(--text);
        font-family: inherit;
        font-size: 12px;
        padding: 6px;
        resize: vertical;
    }
    .commit-bubble textarea:focus { outline: none; border-color: var(--accent); }
    .commit-error { color: var(--error, #f7768e); font-size: 11px; }
    .commit-bubble-actions {
        display: flex;
        justify-content: flex-end;
        gap: 6px;
    }
    .commit-cancel {
        background: transparent;
        border: 1px solid var(--border);
        color: var(--text-muted);
        border-radius: 4px;
        font-size: 11px;
        padding: 3px 10px;
        cursor: pointer;
    }
    .commit-cancel:hover { color: var(--text); }
    .commit-send {
        background: var(--success, #9ece6a);
        color: #000;
        border: none;
        border-radius: 4px;
        font-size: 11px;
        font-weight: 600;
        padding: 3px 12px;
        cursor: pointer;
    }
    .commit-send:hover { filter: brightness(1.1); }
    .commit-send:disabled { opacity: 0.5; cursor: default; }
    .stage-group {
        display: flex;
        flex-direction: column;
        gap: 4px;
    }
    .stage-group-header {
        display: flex;
        align-items: center;
        gap: 6px;
        padding: 2px 2px;
        padding-right: 14px; /* clearance from the list scrollbar */
    }
    .stage-group-title {
        font-size: 11px;
        text-transform: uppercase;
        letter-spacing: 0.5px;
        color: var(--text-muted);
        flex: 1;
    }
    .stage-btn {
        background: transparent;
        border: 1px solid var(--border);
        border-radius: 4px;
        width: 20px;
        height: 20px;
        line-height: 1;
        font-size: 13px;
        cursor: pointer;
        display: flex;
        align-items: center;
        justify-content: center;
        padding: 0;
        opacity: 0.75;
    }
    .stage-btn:hover { opacity: 1; }
    .stage-btn:disabled { opacity: 0.4; cursor: default; }
    .stage-btn.stage { color: var(--success, #9ece6a); border-color: var(--success, #9ece6a); }
    .stage-btn.unstage { color: var(--error, #f7768e); border-color: var(--error, #f7768e); }
    .diff-file-header .stage-btn { margin-left: 4px; flex-shrink: 0; }
    .diff-file.staged .diff-file-name { color: var(--success, #9ece6a); }
    .gh-section {
        display: flex;
        flex-direction: column;
        gap: 6px;
    }
    .gh-toggle {
        background: transparent;
        border: none;
        color: var(--text);
        font-size: 12px;
        font-weight: 600;
        cursor: pointer;
        padding: 4px 0;
        text-align: left;
    }
    .gh-toggle:hover { color: var(--accent); }
    .section-header .gh-label { font-size: 12px; font-weight: 600; padding: 4px 0; }
    .section-header:hover .gh-label { color: var(--accent); }
    .gh-error {
        font-size: 11px;
        color: var(--error, #f7768e);
    }
    .gh-search {
        background: var(--bg);
        border: 1px solid var(--border);
        border-radius: 4px;
        color: var(--text);
        font-size: 12px;
        padding: 5px 8px;
        width: 100%;
        box-sizing: border-box;
    }
    .gh-search:focus { outline: none; border-color: var(--accent); }
    .gh-cloning {
        font-size: 9px;
        color: var(--warning, #e0af68);
    }
    .gh-clone-hint {
        font-size: 9px;
        color: var(--text-muted);
        border: 1px solid var(--border);
        border-radius: 8px;
        padding: 1px 5px;
    }
    .gh-list {
        display: flex;
        flex-direction: column;
        gap: 6px;
        max-height: 300px;
        overflow-y: auto;
    }
    .gh-repo {
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
        border-radius: 4px;
        padding: 6px 8px;
        display: flex;
        flex-direction: column;
        gap: 3px;
    }
    .gh-repo.selectable { cursor: pointer; }
    .gh-repo.selectable:hover { border-color: var(--accent); }
    .gh-repo.active {
        border-color: var(--accent);
        background: color-mix(in srgb, var(--accent) 12%, var(--bg-tertiary));
    }
    .gh-repo-header {
        display: flex;
        align-items: center;
        gap: 6px;
    }
    .gh-repo-name {
        font-size: 12px;
        font-weight: 600;
        color: var(--text);
    }
    .gh-badge {
        font-size: 9px;
        padding: 1px 5px;
        border-radius: 8px;
        border: 1px solid var(--border);
        color: var(--text-muted);
    }
    /* Visibility badges: green for public, darker blue (app accent) for private */
    .gh-badge.public {
        color: var(--success);
        border-color: color-mix(in srgb, var(--success) 45%, transparent);
        background: color-mix(in srgb, var(--success) 12%, transparent);
    }
    .gh-badge.private {
        color: var(--accent);
        border-color: color-mix(in srgb, var(--accent) 45%, transparent);
        background: color-mix(in srgb, var(--accent) 14%, transparent);
    }
    .gh-repo-time {
        margin-left: auto;
        font-size: 10px;
        color: var(--text-muted);
    }
    .gh-repo-desc {
        font-size: 11px;
        color: var(--text-muted);
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }
    .gh-repo-meta {
        display: flex;
        align-items: center;
        gap: 6px;
        font-size: 10px;
    }
    .gh-lang {
        color: var(--accent);
    }
    .gh-ssh {
        color: var(--text-muted);
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        font-family: monospace;
    }

    /* History tree */
    .diff-section {
        display: flex;
        flex-direction: column;
        gap: 4px;
    }
    .diff-count {
        color: var(--text-muted);
        font-size: 11px;
        margin-left: 6px;
    }
    .diff-clean {
        color: var(--success, #9ece6a);
        font-size: 12px;
        padding: 4px 8px;
    }
    .diff-list {
        display: flex;
        flex-direction: column;
        gap: 4px;
        max-height: 400px;
        overflow-y: auto;
    }
    .diff-file {
        border: 1px solid var(--border);
        border-radius: 4px;
        overflow: hidden;
    }
    .diff-file-header {
        display: flex;
        align-items: center;
        gap: 6px;
        padding: 5px 8px;
        padding-right: 14px; /* extra clearance so the scrollbar doesn't overlap stage buttons */
        background: var(--bg-tertiary);
        cursor: pointer;
        font-size: 12px;
    }
    .diff-file-header:hover { background: var(--bg-secondary); }
    .diff-file-name { color: var(--text); font-weight: 600; }
    .diff-file-path {
        color: var(--text-muted);
        font-size: 10px;
        flex: 1;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        min-width: 0;
    }
    .diff-stat { font-size: 11px; font-weight: 600; }
    .diff-stat.add { color: var(--success, #9ece6a); }
    .diff-stat.del { color: var(--error, #f7768e); }
    .diff-hunks {
        font-family: monospace;
        font-size: 11px;
        overflow-x: auto;
    }
    .diff-hunk-header {
        color: var(--text-muted);
        background: var(--bg-secondary);
        padding: 2px 8px;
        border-top: 1px solid var(--border);
    }
    .diff-line {
        padding: 0 8px;
        white-space: pre;
        line-height: 1.5;
    }
    .diff-line.add {
        color: var(--success, #9ece6a);
        background: color-mix(in srgb, var(--success, #9ece6a) 12%, transparent);
    }
    .diff-line.del {
        color: var(--error, #f7768e);
        background: color-mix(in srgb, var(--error, #f7768e) 12%, transparent);
    }
    .diff-line.ctx { color: var(--text-muted); }
    .history-section {
        display: flex;
        flex-direction: column;
        gap: 6px;
    }
    .history-list {
        display: flex;
        flex-direction: column;
        max-height: 420px;
        overflow-y: auto;
        border: 1px solid var(--border);
        border-radius: 6px;
        background: var(--bg-tertiary);
    }
    .history-row {
        display: flex;
        align-items: stretch;
        min-height: 34px;
    }
    .history-row:hover { background: color-mix(in srgb, var(--accent) 6%, transparent); }
    .history-row.expanded { background: color-mix(in srgb, var(--accent) 10%, transparent); }
    .history-graph {
        width: 22px;
        flex-shrink: 0;
        display: flex;
        flex-direction: column;
        align-items: center;
        position: relative;
    }
    .graph-line {
        width: 2px;
        flex: 1;
        background: var(--border);
    }
    .graph-line.hidden { visibility: hidden; }
    .graph-node {
        width: 8px;
        height: 8px;
        border-radius: 50%;
        background: var(--text-muted);
        flex-shrink: 0;
        margin: 2px 0;
        z-index: 1;
    }
    .graph-node.merge {
        background: var(--warning, #e0af68);
        box-shadow: 0 0 0 2px color-mix(in srgb, var(--warning, #e0af68) 30%, transparent);
    }
    .graph-node.head {
        background: var(--success);
        box-shadow: 0 0 0 2px color-mix(in srgb, var(--success) 30%, transparent);
    }
    .history-body {
        flex: 1;
        min-width: 0;
        padding: 4px 8px 4px 2px;
        cursor: pointer;
        display: flex;
        flex-direction: column;
        gap: 2px;
    }
    .history-msg-row {
        display: flex;
        align-items: center;
        gap: 5px;
        min-width: 0;
    }
    .history-msg {
        font-size: 12px;
        color: var(--text);
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        min-width: 0;
    }
    .history-msg.merge-msg { font-weight: 600; }
    .ref-badge {
        font-size: 9px;
        padding: 1px 6px;
        border-radius: 8px;
        background: var(--bg);
        border: 1px solid var(--border);
        color: var(--text-muted);
        flex-shrink: 0;
        font-family: monospace;
    }
    .ref-badge.head-ref {
        color: var(--success);
        border-color: var(--success);
    }
    .ref-badge.remote { color: var(--accent); border-color: var(--accent); }
    .history-meta {
        display: flex;
        align-items: center;
        gap: 8px;
        font-size: 10px;
        color: var(--text-muted);
    }
    .history-hash {
        font-family: monospace;
        color: var(--accent);
    }
    .merge-badge {
        font-size: 9px;
        padding: 0 5px;
        border-radius: 6px;
        background: color-mix(in srgb, var(--warning, #e0af68) 20%, transparent);
        color: var(--warning, #e0af68);
    }
    .history-detail {
        margin-top: 4px;
        padding: 6px 8px;
        background: var(--bg);
        border: 1px solid var(--border);
        border-radius: 4px;
        font-size: 10px;
        color: var(--text-muted);
        display: flex;
        flex-direction: column;
        gap: 2px;
        font-family: monospace;
        word-break: break-all;
    }
    .detail-key {
        color: var(--text);
        margin-right: 4px;
    }
</style>
