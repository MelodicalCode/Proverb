<script>
    import { state as app } from '$lib/stores/app.svelte.js';
    import { api } from '$lib/api/tauri.js';
    import { buildFlowProgress, updateFlowStep, parallelBranches, flowOutcomeLabel } from '$lib/flowProgress.js';
    import { updatePendingPrompts, removePendingPrompt } from '$lib/flowPrompts.js';
    import { onMount, onDestroy } from 'svelte';
    import { listen } from '@tauri-apps/api/event';
    import { save as saveFileDialog } from '@tauri-apps/plugin-dialog';
    import { marked } from 'marked';
    import DOMPurify from 'dompurify';
    import { openPath } from '@tauri-apps/plugin-opener';
    import hljs from 'highlight.js/lib/common';
    import csharp from 'highlight.js/lib/languages/csharp';
    import python from 'highlight.js/lib/languages/python';
    import javascript from 'highlight.js/lib/languages/javascript';
    import typescript from 'highlight.js/lib/languages/typescript';
    import rust from 'highlight.js/lib/languages/rust';
    import cpp from 'highlight.js/lib/languages/cpp';
    import json from 'highlight.js/lib/languages/json';
    import bash from 'highlight.js/lib/languages/bash';
    import sql from 'highlight.js/lib/languages/sql';
    import html from 'highlight.js/lib/languages/xml';
    import css from 'highlight.js/lib/languages/css';
    import markdown from 'highlight.js/lib/languages/markdown';
    import yaml from 'highlight.js/lib/languages/yaml';
    import ChatEditor from './ChatEditor.svelte';
    import CoverageDecisionCards from './CoverageDecisionCards.svelte';
    import { createCoverageDecisions } from '$lib/coverageDecisions.js';

    hljs.registerLanguage('csharp', csharp);
    hljs.registerLanguage('python', python);
    hljs.registerLanguage('javascript', javascript);
    hljs.registerLanguage('typescript', typescript);
    hljs.registerLanguage('rust', rust);
    hljs.registerLanguage('cpp', cpp);
    hljs.registerLanguage('json', json);
    hljs.registerLanguage('bash', bash);
    hljs.registerLanguage('sql', sql);
    hljs.registerLanguage('html', html);
    hljs.registerLanguage('css', css);
    hljs.registerLanguage('markdown', markdown);
    hljs.registerLanguage('yaml', yaml);

    marked.setOptions({ breaks: true });
    // marked v5+ ignores the `highlight` option, so highlight via a custom
    // renderer instead.
    marked.use({
        renderer: {
            code({ text, lang }) {
                // Skip syntax highlighting for plain/unlabeled blocks that are
                // just a filesystem path: hljs would shatter the path into
                // token spans, breaking file-path linkification.
                if (!lang && FILE_PATH_RE.test(text.trim())) {
                    FILE_PATH_RE.lastIndex = 0;
                    return `<pre><code>${text.replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]))}</code></pre>`;
                }
                if (lang && hljs.getLanguage(lang)) {
                    try {
                        return `<pre><code class="hljs language-${lang}">${hljs.highlight(text, { language: lang }).value}</code></pre>`;
                    } catch {
                        /* fall through to auto-detect */
                    }
                }
                return `<pre><code class="hljs">${hljs.highlightAuto(text).value}</code></pre>`;
            },
        },
    });

    // Rendered-markdown cache: re-parsing + re-highlighting every message on
    // every reactive update (e.g. each streaming delta) froze the UI on large
    // responses. Cache by content so completed messages render once.
    const markdownCache = new Map();
    function renderMarkdown(text) {
        const cached = markdownCache.get(text);
        if (cached !== undefined) return cached;
        const html = DOMPurify.sanitize(marked.parse(text));
        // Keep the cache bounded so long sessions don't grow it unboundedly.
        if (markdownCache.size > 200) markdownCache.clear();
        markdownCache.set(text, html);
        return html;
    }

    /**
     * File-path clickability: after markdown renders, wrap absolute filesystem
     * paths in clickable elements so the user can open the path's parent folder
     * in the system file manager. Inline code and code blocks are included too
     * (agents usually put paths in inline code); only real links are skipped.
     */
    const FILE_PATH_RE = /(?<!["'=\w/~.])(~\/[A-Za-z0-9._\-\/]+|\/(?:home|usr|tmp|var|etc|opt|srv)\/[A-Za-z0-9._\-\/]+|[A-Za-z]:\\(?:[^\s<>"'`|]+\\)+[A-Za-z0-9._\-]+)/g;

    function linkifyFilePaths(root) {
        if (!root) return;
        const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
        const targets = [];
        while (walker.nextNode()) {
            const node = walker.currentNode;
            // Skip text inside real links; code blocks/inline code ARE scanned.
            const parent = node.parentElement;
            if (!parent || parent.closest('a')) continue;
            if (FILE_PATH_RE.test(node.textContent)) {
                FILE_PATH_RE.lastIndex = 0;
                targets.push(node);
            }
        }
        for (const node of targets) {
            const frag = document.createDocumentFragment();
            let last = 0;
            const text = node.textContent;
            FILE_PATH_RE.lastIndex = 0;
            let m;
            while ((m = FILE_PATH_RE.exec(text)) !== null) {
                if (m.index > last) frag.appendChild(document.createTextNode(text.slice(last, m.index)));
                const el = document.createElement('span');
                el.className = 'file-path-link';
                el.textContent = m[0];
                el.title = 'Click to open the containing folder';
                el.dataset.filePath = m[0];
                frag.appendChild(el);
                last = m.index + m[0].length;
            }
            if (last < text.length) frag.appendChild(document.createTextNode(text.slice(last)));
            node.replaceWith(frag);
        }
    }

    /** Open a path's parent directory in the system file manager. */
    async function openFilePath(path) {
        if (!path) return;
        // Expand a leading ~ to the user's home directory.
        if (path.startsWith('~')) {
            try {
                const home = await api.getHomeDir();
                path = home + path.slice(1);
            } catch (e) {
                console.error('Failed to resolve home directory:', e);
                messages = [...messages, { role: 'error', content: `Could not resolve "~" in path: ${path}`, timestamp: Date.now() }];
                return;
            }
        }
        // Open the containing folder, never the file itself.
        const parent = path.replace(/[\\/][^\\/]*$/, '') || '.';
        try {
            await openPath(parent);
        } catch (e) {
            console.error('Failed to open folder:', e);
            messages = [...messages, { role: 'error', content: `Could not open folder "${parent}": ${e}`, timestamp: Date.now() }];
        }
    }

    /** Delegated click handler: file-path links inside rendered markdown. */
    function onMessagesClick(e) {
        const el = e.target.closest?.('.file-path-link');
        if (el?.dataset.filePath) {
            e.preventDefault();
            e.stopPropagation();
            openFilePath(el.dataset.filePath);
        }
    }


    let input = $state('');
    /** @type {import('@tiptap/core').Editor | null} */
    let tiptapEditor = $state(null);
    let showLangPicker = $state(false);

    // Repo/branch context for the chat — local repos under ~/Repos.
    // Resolved at runtime from the home directory (see loadReposForChat).
    let reposDir = $state('');
    let localRepos = $state([]); // { name, path }
    let activeRepo = $state(null); // { name, path }
    let branches = $state([]);
    let activeBranch = $state('');
    let repoPickerOpen = $state(false);
    let branchPickerOpen = $state(false);
    let repoBranchLoading = $state(false);
    let newBranchMode = $state(false);
    let newBranchName = $state('');
    let newBranchBase = $state(''); // base branch for the new branch (VS Code style)
    let showRemoteList = $state(false);
    let remoteBranches = $state([]);

    // Per-chat AI server selection: which server this chat's messages point at.
    // null = use the persisted default server from Settings. Whisper is excluded
    // (speech-to-text only).
    let chatServers = $state([]); // [{ name, running }]
    let activeServer = $state(null); // server name or null
    let serverPickerOpen = $state(false);
    let defaultServer = $state(null); // persisted default server (Settings modal), null = not set

    // Per-chat flow selection: when set, messages route through the flow
    // execution engine instead of a direct AI call. null = direct AI call.
    let chatFlows = $state([]); // [{ id, name, valid }]
    let activeFlow = $state(null); // flow id or null
    let flowPickerOpen = $state(false);

    // Static flow validation mirroring the canvas "Test" check (AgentCanvas
    // validateFlow). Only flows that pass are selectable in chat — a flow
    // selected here is expected to be proven.
    function flowIsValid(data) {
        const nodes = data?.nodes || [];
        const edges = data?.edges || [];
        if (nodes.length === 0) return false;
        const start = nodes.find(n => n.type === 'input');
        const finish = nodes.find(n => n.type === 'output');
        if (!start || !finish) return false;
        const outgoing = new Map(nodes.map(n => [n.id, []]));
        for (const ed of edges) {
            if (outgoing.has(ed.from)) outgoing.get(ed.from).push(ed);
        }
        if (outgoing.get(start.id).length === 0) return false;
        // Reachability from Start.
        const reachable = new Set([start.id]);
        const queue = [start.id];
        while (queue.length > 0) {
            const id = queue.shift();
            for (const ed of outgoing.get(id)) {
                if (!reachable.has(ed.to) && nodes.some(n => n.id === ed.to)) {
                    reachable.add(ed.to);
                    queue.push(ed.to);
                }
            }
        }
        for (const n of nodes) if (!reachable.has(n.id)) return false;
        // All terminal nodes must be the same node (paths end at a common node).
        const terminals = nodes.filter(n => outgoing.get(n.id).length === 0);
        if (terminals.length > 1) return false;
        // Decisions need yes/no branching.
        for (const n of nodes) {
            if (n.type === 'decision' && outgoing.get(n.id).length < 2) return false;
        }
        // Parallel fan-out convergence: every node with 2+ outgoing edges
        // fans out in parallel, so all branches must rejoin at a common node.
        const reachableFrom = (startId) => {
            const seen = new Set([startId]);
            const queue = [startId];
            while (queue.length > 0) {
                const id = queue.shift();
                for (const ed of outgoing.get(id) || []) {
                    if (!seen.has(ed.to) && nodes.some(n => n.id === ed.to)) {
                        seen.add(ed.to);
                        queue.push(ed.to);
                    }
                }
            }
            return seen;
        };
        for (const n of nodes) {
            const outs = outgoing.get(n.id);
            if (outs.length < 2) continue;
            const branchSets = outs.map(ed => reachableFrom(ed.to));
            const common = branchSets.reduce((acc, set) => new Set([...acc].filter(id => set.has(id))));
            if (common.size === 0) return false;
        }
        return true;
    }

    async function loadChatFlows() {
        const tabId = activeTabId;
        const selectedFlow = activeFlow;
        try {
            const list = await api.listFlows();
            // Validate each flow so unproven ones aren't selectable.
            const checked = await Promise.all(list.map(async (f) => {
                let valid = false;
                try {
                    valid = flowIsValid(await api.loadFlow(f.id));
                } catch (e) { valid = false; }
                return { ...f, valid };
            }));
            chatFlows = checked;
            // If the current chat's flow became invalid (edited in the canvas),
            // reset it to no flow so a broken flow can't be run by accident.
            if (!dispatching && tabId === activeTabId && selectedFlow === activeFlow && activeFlow && !checked.some(f => f.id === activeFlow && f.valid)) {
                activeFlow = null;
                updateSessionMetadata({ flow: null });
                if (session) api.setSessionFlow(session.id, null).catch(e => console.error(e));
            }
        } catch (e) { console.error('Failed to load flows:', e); }
    }

    // Load the selected flow's node list so the progress panel can show every
    // node (including pending ones like Finish) from the start of a run.
    // Nodes are ordered by graph traversal from the Start node (following
    // edges), not by canvas position or save order, so the progress list
    // matches the order the flow actually visits them.
    async function loadFlowNodeList(flowId) {
        if (!flowId) { flowNodeList = []; return; }
        try {
            const data = await api.loadFlow(flowId);
            flowNodeList = buildFlowProgress(data);
        } catch (e) {
            console.error('Failed to load flow nodes:', e);
            flowNodeList = [];
        }
    }

    // Refresh the flow list each time the picker opens so new flows appear
    function toggleFlowPicker() {
        flowPickerOpen = !flowPickerOpen;
        repoPickerOpen = false;
        branchPickerOpen = false;
        serverPickerOpen = false;
        toolPickerOpen = false;
        chatToolPickerOpen = false;
        if (flowPickerOpen) loadChatFlows();
    }

    // Tool-rounds picker: choosing a value persists it to the app settings
    // (the flow runner reads max_tool_calls_per_node at each step). 0 means
    // unlimited. The user can still extend mid-run from the limit prompt.
    function toggleToolPicker() {
        toolPickerOpen = !toolPickerOpen;
        repoPickerOpen = false;
        branchPickerOpen = false;
        serverPickerOpen = false;
        flowPickerOpen = false;
        chatToolPickerOpen = false;
    }

    // Per-chat tool selector: narrows which tools this chat may use, on top
    // of the global settings allow-list and per-node selection. Changes push
    // to the backend immediately (also applies mid-run at the next step).
    function toggleChatToolPicker() {
        chatToolPickerOpen = !chatToolPickerOpen;
        repoPickerOpen = false;
        branchPickerOpen = false;
        serverPickerOpen = false;
        flowPickerOpen = false;
        toolPickerOpen = false;
        // Refresh dependency availability each time the picker opens so the
        // ⛔ flags match the current browser-tooling state (the backend's
        // browser_tooling_ready check is the single source of truth).
        if (chatToolPickerOpen) {
            api.listToolDefinitions()
                .then(defs => { chatToolDefs = defs || []; })
                .catch(e => console.error('Failed to refresh tool definitions:', e));
        }
    }

    /** @param {Record<string, unknown>} patch */
    function updateSessionMetadata(patch) {
        if (!session) return;
        const current = session;
        const updated = { ...current, ...patch };
        session = updated;
        Object.assign(app, { activeSession: updated });
        chatTabs = chatTabs.map(tab => tab.id === current.id ? { ...tab, ...patch } : tab);
    }

    function toggleChatTool(name) {
        if (dispatching || tabLoading) return;
        const next = new Set(chatDisabledTools);
        if (next.has(name)) next.delete(name);
        else next.add(name);
        chatDisabledTools = next;
        updateSessionMetadata({ disabled_tools: [...next] });
        if (session) {
            api.setChatDisabledTools(session.id, [...next]).catch(e => console.error(e));
            // Persist per-session so the toolbar reflects the real filter
            // after tab switches and app restarts.
            api.setSessionDisabledTools(session.id, [...next]).catch(e => console.error(e));
        }
    }

    // Force manual approval for a single tool: it always prompts, even when
    // the chat is in allow-all mode. Only meaningful for enabled tools.
    function toggleChatToolForced(name) {
        if (dispatching || tabLoading) return;
        const next = new Set(chatForcedManualTools);
        if (next.has(name)) next.delete(name);
        else next.add(name);
        chatForcedManualTools = next;
        updateSessionMetadata({ forced_manual_tools: [...next] });
        if (session) {
            api.setChatForcedManualTools(session.id, [...next]).catch(e => console.error(e));
            api.setSessionForcedManualTools(session.id, [...next]).catch(e => console.error(e));
        }
    }

    function chatToolsLabel() {
        // Tools with missing dependencies are not usable, so they don't count
        // toward the enabled total.
        const usable = chatToolDefs.filter(t => t.available !== false);
        const total = usable.length;
        const enabled = usable.filter(t => !chatDisabledTools.has(t.name)).length;
        if (chatDisabledTools.size === 0) return 'Allowed tools';
        return `${enabled}/${total} tools`;
    }

    // Tool-conflict warning: before sending, check whether the active flow's
    // nodes need tools that this chat (or the global settings) has disabled.
    // Filter chain: global Allowed Tools ∩ chat 🧰 selector ∩ node selection.
    let toolConflict = $state(null); // { tools: [{name, nodes: [labels]}] } or null
    // The message content the user already acknowledged a conflict for;
    // only that exact message skips the check (resends of other prompts
    // are still validated).
    let toolConflictAcked = $state('');

    /** @param {string | null} flowId @param {Set<string>} disabledTools */
    async function findToolConflicts(flowId, disabledTools) {
        if (!flowId) return null;
        try {
            const data = await api.loadFlow(flowId);
            const nodes = data.nodes || [];
            const settings = await api.getAgentCanvasSettings();
            const globalDisabled = new Set(settings.disabled_tools || []);
            const conflicts = new Map(); // tool name -> [node labels]
            for (const n of nodes) {
                if (!n.tools || !Array.isArray(n.tools)) continue; // no selection = all allowed
                for (const tool of n.tools) {
                    if (globalDisabled.has(tool) || disabledTools.has(tool)) {
                        if (!conflicts.has(tool)) conflicts.set(tool, []);
                        conflicts.get(tool).push(n.label);
                    }
                }
            }
            if (conflicts.size === 0) return null;
            return {
                tools: [...conflicts.entries()].map(([name, nodeLabels]) => ({ name, nodes: nodeLabels })),
            };
        } catch (e) {
            console.error('Tool conflict check failed:', e);
            return null;
        }
    }

    async function selectToolRounds(value) {
        toolPickerOpen = false;
        if (value === maxToolCalls) return;
        try {
            const s = await api.getAgentCanvasSettings();
            await api.saveAgentCanvasSettings({
                max_tool_calls_per_node: value === 0 ? 1000 : value,
                context_compact_threshold: s.context_compact_threshold,
            });
            maxToolCalls = value;
        } catch (e) { console.error('Failed to save tool rounds:', e); }
    }

    function toolRoundsLabel() {
        // 0 (unlimited) is normalized to 0 on load; the chip shows ∞ for it.
        if (maxToolCalls === 0) return '∞';
        return String(maxToolCalls);
    }

    function selectChatFlow(flow) {
        if (dispatching || tabLoading) return;
        activeFlow = flow ? flow.id : null;
        flowPickerOpen = false;
        updateSessionMetadata({ flow: activeFlow });
        if (session) api.setSessionFlow(session.id, activeFlow).catch(e => console.error(e));
    }

    function activeFlowName() {
        if (!activeFlow) return null;
        return chatFlows.find(f => f.id === activeFlow)?.name || activeFlow;
    }

    const INTERNAL_SERVERS = ['Basalt', 'Ollama', 'Whisper'];
    // Custom servers are user-defined; their ids are UUIDs, not in this list.
    const isCustomServer = (name) => !INTERNAL_SERVERS.includes(name);

    // Custom server display names keyed by id (the server list carries ids).
    let customNames = $state({});
    // Currently selected model per server, keyed by server name/id.
    let serverModels = $state({});

    async function loadChatServers() {
        try {
            const servers = await api.listServers();
            chatServers = servers.filter(s => s.name !== 'Whisper');
        } catch (e) { console.error('Failed to load servers:', e); }
        try {
            defaultServer = await api.getDefaultServer();
        } catch (e) { console.error('Failed to load default server:', e); }
        try {
            const customs = await api.getCustomServerConfig();
            customNames = Object.fromEntries(customs.map(c => [c.id, c.name]));
        } catch (e) { /* ignore */ }
        // Fetch the selected model for each server (best-effort; some servers
        // don't report one, in which case the name shows without a model).
        const models = {};
        await Promise.all(chatServers.map(async (s) => {
            try {
                const m = await api.getServerModel(s.name);
                if (m) models[s.name] = m;
            } catch (e) { /* no model reported */ }
        }));
        serverModels = models;
    }

    function serverDisplayName(server) {
        return customNames[server.name] || server.name;
    }

    // "Basalt:qwen4" / "OpenRouter:openai/gpt-6.1-sol" — model appended when known.
    function serverLabel(server) {
        const name = serverDisplayName(server);
        const model = serverModels[server.name];
        return model ? `${name}:${model}` : name;
    }

    // Split the server list into internal/external sections for the dropdown.
    const internalServers = $derived(chatServers.filter(s => INTERNAL_SERVERS.includes(s.name)));
    const externalServers = $derived(chatServers.filter(s => isCustomServer(s.name)));

    // Refresh the server list each time the picker opens so running state stays current
    function toggleServerPicker() {
        serverPickerOpen = !serverPickerOpen;
        repoPickerOpen = false;
        branchPickerOpen = false;
        flowPickerOpen = false;
        toolPickerOpen = false;
        chatToolPickerOpen = false;
        if (serverPickerOpen) loadChatServers();
    }

    async function selectChatServer(name) {
        if (dispatching || tabLoading) return;
        activeServer = name;
        serverPickerOpen = false;
        updateSessionMetadata({ server: name });
        if (session) api.setSessionServer(session.id, name).catch(e => console.error(e));
    }

    async function loadReposForChat() {
        try {
            if (!reposDir) reposDir = (await api.getHomeDir()) + '/Repos';
            const dirs = await api.listSubdirectories(reposDir);
            const repos = [];
            const seen = new Set();
            for (const dir of dirs) {
                try {
                    const branch = await api.gitCurrentBranch(dir);
                    const name = dir.split('/').pop();
                    // Dedupe exact names only — case matters ("Proverb" vs "proverb")
                    if (seen.has(name)) continue;
                    seen.add(name);
                    repos.push({ name, path: dir, branch });
                } catch { /* not a git repo */ }
            }
            localRepos = repos;
        } catch (e) { console.error('Failed to load repos:', e); }
    }

    async function selectRepo(repo, token = repoApplyToken) {
        activeRepo = repo;
        repoPickerOpen = false;
        branches = [];
        activeBranch = repo.branch || '';
        newBranchMode = false;
        repoBranchLoading = true;
        try {
            const [br, cur] = await Promise.all([
                api.gitFetchBranches(repo.path),
                api.gitCurrentBranch(repo.path),
            ]);
            // A newer application started while we were loading — drop ours
            if (token !== undefined && token !== repoApplyToken) return;
            branches = br;
            activeBranch = cur;
        } catch (e) {
            console.error('Failed to load branches:', e);
        }
        if (token !== undefined && token !== repoApplyToken) return;
        repoBranchLoading = false;
    }

    async function selectBranch(branch) {
        if (!activeRepo) { branchPickerOpen = false; return; }
        // Remote branch (origin/foo): check out locally tracking it
        const localName = branch.includes('/') ? branch.split('/').slice(1).join('/') : branch;
        if (branch === activeBranch || localName === activeBranch) { branchPickerOpen = false; return; }
        try {
            await api.gitCheckout(activeRepo.path, localName);
            activeBranch = localName;
            if (session) api.setSessionRepo(session.id, activeRepo.name, activeRepo.path, activeBranch).catch(e => console.error(e));
        } catch (e) {
            alert('Checkout failed: ' + e);
        }
        branchPickerOpen = false;
    }

    async function deleteBranch(branch) {
        if (!activeRepo) return;
        const isRemote = branch.startsWith('origin/');
        const name = isRemote ? branch.split('/').slice(1).join('/') : branch;
        const ok = confirm(`Delete ${isRemote ? 'remote' : 'local'} branch "${branch}"?`);
        if (!ok) return;
        try {
            await api.gitDeleteBranch(activeRepo.path, name, !isRemote, isRemote);
            // Refresh and remove the deleted branch from the UI immediately
            branches = await api.gitFetchBranches(activeRepo.path);
            branches = branches.filter(b => b !== branch);
        } catch (e) {
            alert('Branch delete failed: ' + e);
        }
    }

    // Pull a remote-only branch down to a local tracking branch
    async function pullBranchDown(branch) {
        if (!activeRepo) return;
        const name = branch.split('/').slice(1).join('/');
        try {
            await api.gitCheckout(activeRepo.path, name);
            activeBranch = name;
            branches = await api.gitFetchBranches(activeRepo.path);
            if (session) api.setSessionRepo(session.id, activeRepo.name, activeRepo.path, activeBranch).catch(e => console.error(e));
        } catch (e) {
            alert('Could not pull branch down: ' + e);
        }
        branchPickerOpen = false;
    }

    async function createBranch() {
        const name = newBranchName.trim();
        if (!activeRepo || !name) return;
        try {
            // Base the new branch on the selected base (or current HEAD if none)
            await api.gitCreateBranch(activeRepo.path, name, newBranchBase || null);
            activeBranch = name;
            branches = await api.gitFetchBranches(activeRepo.path);
            if (session) api.setSessionRepo(session.id, activeRepo.name, activeRepo.path, activeBranch).catch(e => console.error(e));
        } catch (e) {
            alert('Branch creation failed: ' + e);
        }
        newBranchMode = false;
        newBranchName = '';
        newBranchBase = '';
        branchPickerOpen = false;
    }

    // Open the new-branch form; base defaults to the current branch
    function startNewBranch() {
        newBranchBase = activeBranch || '';
        newBranchMode = true;
    }

    // Load remote branches when the user wants to base a new branch on one
    async function toggleRemoteList() {
        showRemoteList = !showRemoteList;
        if (showRemoteList && activeRepo && remoteBranches.length === 0) {
            try { remoteBranches = await api.gitListRemoteBranches(activeRepo.path); } catch { remoteBranches = []; }
        }
    }
    const codeLanguages = [
        'plaintext', 'csharp', 'python', 'javascript', 'typescript', 'rust',
        'cpp', 'json', 'bash', 'sql', 'html', 'css', 'markdown', 'yaml'
    ];

    function insertMd(type) {
        if (!tiptapEditor) return;
        tiptapEditor.commands.focus();
        switch (type) {
            case 'bullet':
                tiptapEditor.chain().focus().insertContent('\n- ').run();
                break;
            case 'numbered':
                tiptapEditor.chain().focus().insertContent('\n1. ').run();
                break;
            case 'bold':
                tiptapEditor.chain().focus().toggleBold().run();
                break;
            case 'italic':
                tiptapEditor.chain().focus().toggleItalic().run();
                break;
            case 'code':
                tiptapEditor.chain().focus().toggleCode().run();
                break;
            case 'codeblock':
                tiptapEditor.chain().focus().insertContent({ type: 'codeBlock', attrs: { language: null } }).run();
                break;
            case 'heading':
                tiptapEditor.chain().focus().toggleHeading({ level: 2 }).run();
                break;
            case 'quote':
                tiptapEditor.chain().focus().toggleBlockquote().run();
                break;
            case 'hr':
                tiptapEditor.chain().focus().setHorizontalRule().run();
                break;
        }
    }

    /** @type {{ id?: number, role: string, content: string, timestamp?: number, forwardedFrom?: string | null, forwarded?: boolean, forwardedCount?: number, forwardedTo?: string[], imageIds?: string[], hadImages?: boolean }[]} */
    let messages = $state([]);
    /** Image ids captured during the current run, attached to the final
     *  response bubble so the finished reply can carry the screenshots. */
    /** @type {string[]} */
    let runImageIds = $state([]);
    let sending = $state(false);
    let streamingContent = $state('');
    /** @type {HTMLElement | null} */
    let messagesEl = $state(null);
    let unlistenDelta = null;
    let unlistenDone = null;
    // Pending streaming flush timer (throttled delta rendering).
    let deltaFlushTimer = null;
    // Buffered delta text not yet flushed into streamingContent.
    let pendingDelta = '';
    let unlistenStats = null;
    let unlistenStepStart = null;
    let unlistenStepDone = null;
    let unlistenError = null;
    let unlistenNarration = null;
    let unlistenToolLimit = null;
    let unlistenToolApproval = null;
    let unlistenPlanQuestions = null;
    /** @type {(() => void) | null} */
    let unlistenPlanDocument = null;
    /** @type {(() => void) | null} */
    let unlistenPlanApproval = null;
    /** @type {(() => void) | null} */
    let unlistenPlanFeedback = null;
    /** @type {(() => void) | null} */
    let unlistenUserConfirmation = null;
    /** @type {(() => void) | null} */
    let unlistenInstructionProposal = null;
    /** @type {(() => void) | null} */
    let unlistenSudoRequest = null;
    // Regular-chat (non-flow) tool activity: inline lines rendered between
    // the user message and the assistant response bubble, plus inline image
    // thumbnails captured by chat tools during the current turn.
    /** @type {{ message: string }[]} */
    let chatToolActivity = $state([]);
    /** @type {string[]} */
    let chatToolImages = $state([]);
    /** @type {(() => void) | null} */
    let unlistenChatToolActivity = null;
    /** @type {(() => void) | null} */
    let unlistenChatToolImage = null;
    // Flow-mode progress: [{ node_id, node_label, node_type, status: 'pending'|'running'|'done' }]
    let flowSteps = $state([]);
    // Flow manager narration lines shown alongside the progress list. Image
    // entries (kind: 'image') carry image_id and interleave with text lines
    // so a capture's thumbnail renders right under the tool call that took it.
    /** @type {{ message: string, node_id: string | null, kind?: string, image_id?: string, seq?: number }[]} */
    let flowNarration = $state([]);
    // True once the flow run finishes successfully (green completion dot).
    let flowComplete = $state(false);
    let flowOutcome = $state('');
    // Tool-limit prompt: { node_label, limit } while a step awaits a choice.
    let toolLimitPrompts = $state([]);
    /** @type {import('$lib/coverageDecisions.js').CoverageRequest[]} */
    let coverageRequests = $state([]);
    /** @type {import('$lib/coverageDecisions.js').CoverageRequest[]} */
    let coverageAccepted = $state([]);
    /** @type {ReturnType<typeof createCoverageDecisions> | null} */
    let coverageDecisions = null;
    /** @type {import('$lib/coverageDecisions.js').Decide} */
    async function decideCoverage(...args) { await coverageDecisions?.decide(...args); }
    // Tool permission mode: 'manual' asks approve/deny for every tool call,
    // 'assisted' asks only for destructive calls (e.g. overwriting an existing
    // file), 'allow_all' lets the agent run tools without prompting.
    let toolPermission = $state('manual');
    // Pending tool-approval request: { id, name, args, node_label } or null.
    let toolApprovals = $state([]);
    let toolApproval = $derived(toolApprovals[0] || null);
    // Pending plan-node questions: { id, node_id, node_label, questions } or null.
    let planQuestionRequests = $state([]);
    let planQuestions = $derived(planQuestionRequests[0] || null);
    // Per-question selections for the plan card, keyed by question index.
    let planAnswers = $state({});
    // Iterative design phase state: latest document per plan node
    // ({ node_id, node_label, document, round, state }), pending approval
    // request ({ id, node_id, node_label, document, message }), pending
    // feedback request ({ id, node_id, node_label, round }), and the set of
    // nodes whose design has been approved.
    /** @type {{node_id: string, node_label?: string, document?: string, round?: number, state?: string}[]} */
    let planDocuments = $state([]);
    /** @type {{id: string, node_id: string, node_label?: string, document?: string, message?: string}[]} */
    let planApprovalRequests = $state([]);
    // User-confirmation requests raised by ANY node via the
    // request_user_confirmation tool: the flow blocks until the user
    // confirms or redirects with feedback.
    /** @type {{id: string, node_id: string, node_label?: string, message?: string}[]} */
    let userConfirmationRequests = $state([]);
    /** @type {Record<string, string>} */
    let userConfirmationDrafts = $state({});
    // Instruction-append proposals raised by a node via the
    // update_node_instruction tool: the flow blocks until the user approves
    // (optionally adding their own text) or rejects. Append-only.
    /** @type {{id: string, node_id: string, node_label?: string, target_node_id?: string, target_node_label?: string, addition?: string, reason?: string}[]} */
    let instructionProposals = $state([]);
    /** @type {Record<string, string>} */
    let instructionProposalDrafts = $state({});
    // Sudo password requests raised by the run_command sudo gate: the run
    // blocks until the user types the password (sent once to the backend,
    // never stored in reactive state) or cancels.
    /** @type {{id: string, node_id?: string, node_label?: string, command?: string}[]} */
    let sudoRequests = $state([]);
    // Direct DOM references to the password inputs: the password is read from
    // the element at submit time and passed once — never held in reactive
    // state, so it can never be rendered into a log or persisted message.
    /** @type {Record<string, HTMLInputElement | undefined>} */
    let sudoInputEls = {};
    /** @type {{id: string, node_id: string, node_label?: string, round?: number}[]} */
    let planFeedbackRequests = $state([]);
    let approvedPlanNodes = $state(new Set());
    // Freeform feedback drafts keyed by feedback request id.
    /** @type {Record<string, string>} */
    let planFeedbackDrafts = $state({});
    // Rejection feedback drafts keyed by approval request id.
    /** @type {Record<string, string>} */
    let planRejectDrafts = $state({});
    // Collapsed state for the design document panel, keyed by node id.
    /** @type {Record<string, boolean>} */
    let planDocCollapsed = $state({});
    // Nodes whose document was wiped while the agent revises after feedback:
    // show a status line instead of the stale document until the next
    // plan-document event re-renders it.
    /** @type {Set<string>} */
    let planRevisingNodes = $state(new Set());
    // Completed flow panels collapse; the user can expand to review the steps.
    let flowProgressExpanded = $state(false);
    // Per-section collapse state for the flow progress panel.
    /** @type {Record<string, boolean>} */
    let collapsedSections = $state({});
    // The flow's full node list (label + type), used to render pending nodes.
    let flowNodeList = $state([]);
    let maxToolCalls = $state(6);
    // Tool-rounds picker in the chat context bar (next to the flow selector).
    let toolPickerOpen = $state(false);
    const TOOL_ROUND_OPTIONS = [5, 10, 15, 25, 50, 75, 100, 0]; // 0 = unlimited
    // Per-chat tool filter: which tools this chat is allowed to use. Empty
    // set = all tools allowed (still filtered by global settings + node
    // selection). The picker sits next to the Manual/Allow-all toggle.
    let chatToolPickerOpen = $state(false);
    let chatDisabledTools = $state(new Set());
    // Tools forced to always ask for approval (per-tool 🔒), regardless of
    // the Manual/Allow-all toggle.
    let chatForcedManualTools = $state(new Set());
    let chatToolDefs = $state([]);
    /** @type {{id: string, title?: string, updated_at?: string, server?: string | null, flow?: string | null, disabled_tools?: string[], forced_manual_tools?: string[], repo?: {name: string, path: string, branch?: string}} | null} */
    let session = $state(null);
    // Chat tabs: every session is a tab; switching tabs preserves each chat
    let chatTabs = $state([]); // [{ id, title, updated_at }]
    let chatTabsEl = $state(null);

    // Scroll the tab bar horizontally with the mouse wheel while hovering it
    function tabsWheel(e) {
        if (!chatTabsEl) return;
        const dx = Math.abs(e.deltaY) > Math.abs(e.deltaX) ? e.deltaY : e.deltaX;
        if (chatTabsEl.scrollWidth > chatTabsEl.clientWidth) {
            e.preventDefault();
            chatTabsEl.scrollLeft += dx;
        }
    }
    let activeTabId = $state('');
    let renamingTabId = $state('');
    let renameValue = $state('');

    function startRename(tab) {
        renamingTabId = tab.id;
        renameValue = tab.title || '';
    }

    async function commitRename() {
        if (!renamingTabId) return;
        const title = renameValue.trim() || 'Chat';
        const id = renamingTabId;
        renamingTabId = '';
        chatTabs = chatTabs.map(t => t.id === id ? { ...t, title } : t);
        if (session?.id === id) session = { ...session, title };
        try {
            await api.renameSession(id, title);
        } catch (e) { console.error(e); }
    }
    let liveStats = $state(null);

    // Feed the performance monitor's TPS card: one entry per chat, capped at
    // 5 with the least-recently-updated chat evicted.
    function recordChatTps(stats) {
        if (!stats || !session) return;
        const entry = {
            id: session.id,
            title: session.title || 'Chat',
            tokens: stats.tokens ?? 0,
            tokensPerSec: stats.tokens_per_sec ?? 0,
            elapsedSecs: stats.elapsed_secs ?? 0,
            updatedAt: Date.now(),
        };
        const rest = app.chatTps.filter(t => t.id !== entry.id);
        app.chatTps = [...rest, entry].slice(-5);
    }
    // Context-window usage for the active session: { used_tokens,
    // context_window, fraction }. fraction drives the ring indicator.
    let contextUsage = $state(null);
    // Hover state for the context ring's popup bubble.
    let contextRingHover = $state(false);
    let contextRingFocused = $state(false);

    async function refreshContextUsage() {
        const tabId = activeTabId;
        if (!session) { contextUsage = null; return; }
        try {
            const usage = await api.getSessionContextUsage(session.id, activeServer);
            if (tabId === activeTabId) contextUsage = usage;
        } catch (e) {
            if (tabId === activeTabId) contextUsage = null;
        }
    }
    // Wall-clock start of the current flow run (for live stats approximation).
    let flowRunStart = $state(null);
    let lastResponseStats = $state(null);
    let recording = $state(false);
    let whisperRunning = $state(false);
    let whisperPoll = null;
    // Spin only while Whisper is actively starting; once start finishes,
    // keep spinning until the poll confirms it's running and the button enables.
    let whisperStarting = $state(false);
    $effect(() => {
        if (app.serverStarting?.Whisper === true) {
            whisperStarting = true;
        } else if (whisperStarting && whisperRunning) {
            whisperStarting = false;
        }
    });

    // Make file paths in rendered markdown clickable (open parent folder).
    // Runs after every messages/streaming update; linkifyFilePaths skips
    // nodes it already processed (they become <code> elements, not text).
    $effect(() => {
        // Touch reactive deps so the effect re-runs when content changes.
        void messages;
        void streamingContent;
        void flowSteps;
        void flowNarration;
        if (messagesEl) linkifyFilePaths(messagesEl);
    });

    async function checkWhisper() {
        try {
            const endpoint = await api.getSttEndpoint();
            if (endpoint) { whisperRunning = true; return; }
            const servers = await api.listServers();
            whisperRunning = servers.some(s => s.name === 'Whisper' && s.running);
        } catch { whisperRunning = false; }
    }
    let unlistenChunk = null;
    let unlistenSpeechText = null;
    let unlistenSpeechError = null;
    let unlistenSpeechStatus = null;
    let unlistenSpeechLevel = null;
    let recordRms = $state(0);

    async function toggleRecording() {
        if (recording) {
            recording = false;
            await api.stopRecording();
            return;
        }
        try {
            await api.startRecording();
            recording = true;
        } catch (e) {
            alert('Could not start recording: ' + e);
        }
    }

    let speechStatus = $state('');

    // Mirror repo selection from the Explorer's source control panel.
    // If the repo isn't in the local list yet (e.g. just cloned), reload the list first.
    // Guard against concurrent reloads so the list never gets duplicate entries.
    let reposLoading = false;
    // Track the last selection we applied so we don't fight the user's own choice
    let appliedRepoKey = '';
    // Monotonic token: only the newest repo application may write UI state.
    // Prevents slow async work from an old tab switch clobbering a newer one.
    let repoApplyToken = 0;

    // Apply a repo to the chat context (repo/branch pickers, source control).
    // Does NOT persist — persistence is the caller's job.
    async function applyRepoSelection(repo) {
        // Note: caller (applyTabContext / mirror effect) owns token bumping
        const token = repoApplyToken;
        // Prefer exact path match (immune to casing differences like "Proverb" vs "proverb"),
        // then exact name, then case-insensitive name as a last resort.
        let match = localRepos.find(r => r.path === repo.path);
        if (!match) match = localRepos.find(r => r.name === repo.name);
        if (match) {
            await selectRepo(match, token);
        } else if (!reposLoading) {
            reposLoading = true;
            await loadReposForChat();
            reposLoading = false;
            if (token !== repoApplyToken) return;
            const lower = (repo.name || '').toLowerCase();
            const fresh = localRepos.find(r => r.path === repo.path)
                || localRepos.find(r => r.name === repo.name)
                || localRepos.find(r => r.name.toLowerCase() === lower);
            await selectRepo(fresh || repo, token);
        }
    }

    // Single entry point for repo changes coming from the shared selection
    // (GitPanel dropdown or clone). Tab switches apply their repo directly
    // in switchTab; user picks persist directly in the picker handler.
    $effect(() => {
        const sel = app.selectedRepo;
        if (!sel) return;
        const selKey = sel.name + '|' + (sel.path || '');
        if (selKey === appliedRepoKey) return;
        // Match names case-sensitively: "Proverb" and "proverb" are different repos
        const same = activeRepo && activeRepo.name === sel.name;
        if (same) return;
        appliedRepoKey = selKey;
        repoApplyToken++; // invalidate any in-flight application
        applyRepoSelection(sel);
    });

    // Persist a user repo pick to the tab that was active when they picked it.
    // Captures the session and branch at click time so a fast tab switch
    // mid-load can't make the save land on the wrong tab or branch.
    function persistUserRepoPick(repo) {
        if (!session) return;
        const sessionId = session.id;
        const branchAtPick = activeBranch || null;
        api.setSessionRepo(sessionId, repo.name, repo.path, branchAtPick).catch(e => console.error(e));
    }

    onMount(async () => {
        loadReposForChat();
        // Load the tool registry for the per-chat tool selector.
        api.listToolDefinitions()
            .then(defs => { chatToolDefs = defs || []; })
            .catch(e => console.error('Failed to load tool definitions:', e));
        unlistenChunk = await listen('speech://chunk', () => {});
        unlistenSpeechText = await listen('speech://text', (e) => {
            const text = (e.payload || '').trim();
            speechStatus = '';
            if (!text) return;
            if (tiptapEditor) {
                tiptapEditor.commands.insertContent(text + ' ');
                input = tiptapEditor.getText();
            }
        });
        unlistenSpeechStatus = await listen('speech://status', (e) => {
            speechStatus = e.payload || '';
        });
        unlistenSpeechError = await listen('speech://error', (e) => {
            console.error('speech error:', e.payload);
            speechStatus = '⚠ ' + (e.payload || 'Speech error');
            // Clear the error message after a few seconds
            setTimeout(() => { if (speechStatus.startsWith('⚠')) speechStatus = ''; }, 4000);
        });
        unlistenSpeechLevel = await listen('speech://level', (e) => {
            const p = e.payload || {};
            recordRms = p.rms ?? 0;
        });
    });


    async function ensureSession() {
        if (session) return session;
        session = await api.createSession('New Chat');
        Object.assign(app, { activeSession: session });
        activeTabId = session.id;
        chatTabs = [...chatTabs, { id: session.id, title: session.title, updated_at: session.updated_at }];
        // New chats start with no repo context of their own
        return session;
    }

    async function loadTabs() {
        const token = tabLoadToken;
        const currentSession = session;
        try {
            const tabs = await api.listSessions();
            if (token !== tabLoadToken) return;
            chatTabs = tabs;
            if (session && session !== currentSession) {
                updateSessionMetadata({
                    server: session.server,
                    flow: session.flow,
                    disabled_tools: session.disabled_tools,
                    forced_manual_tools: session.forced_manual_tools,
                });
            }
        } catch (e) { console.error(e); }
    }

    let tabLoadToken = 0;
    let tabLoading = $state(false);
    /** @typedef {{flowId: string | null, server: string | null, permission: string, disabledTools: Set<string>, cancelled: boolean, started: boolean, sessionId: string | null, completion: Promise<boolean | undefined> | null, tabId: string}} ChatRun */
    /** @type {ChatRun | null} */
    let activeDispatch = null;
    // Session id of the tab whose chat is actively streaming/working, or ''
    // when idle. Drives the per-tab status dot in the tab bar.
    let busyTabId = $state('');

    // Keep listeners attached until cancellation has unwound the old dispatch,
    // including approval waits and listener setup that has not sent yet.
    async function cancelActiveDispatch() {
        const run = activeDispatch;
        if (!run) return;
        run.cancelled = true;
        try {
            if (run.started) await api.stopChat(run.sessionId);
            await run.completion;
        } catch (e) {
            if (activeDispatch === run) run.cancelled = false;
            throw e;
        }
    }

    function resetTabView() {
        cleanupListeners();
        streamingContent = '';
        input = '';
        tiptapEditor?.commands.clearContent();
        lastResponseStats = null;
        liveStats = null;
        contextUsage = null;
        toolConflict = null;
        pendingConflictContent = null;
        pendingConflictDraft = null;
        toolConflictAcked = '';
        planAnswers = {};
        // A forward picker belongs to the tab it was opened in.
        forwardingMsg = null;
        forwardTargetId = '';
    }

    async function switchTab(tab) {
        if (tab.id === activeTabId && !tabLoading) return;
        const token = ++tabLoadToken;
        tabLoading = true;
        try {
            await cancelActiveDispatch();
            if (token !== tabLoadToken) return;
            const history = await api.getSessionMessages(tab.id);
            if (token !== tabLoadToken) return;
            resetTabView();
            // Prefer local metadata: a caller may hold an older tab object.
            tab = chatTabs.find(t => t.id === tab.id) || tab;
            session = tab;
            activeTabId = tab.id;
            app.activeSession = tab;
            messages = history.map(m => ({
                id: m.id, role: m.role, content: m.content, timestamp: m.timestamp || Date.now(),
                forwardedFrom: m.forwarded_from || null, forwarded: !!m.forwarded,
                forwardedCount: m.forwarded_count || 0,
                forwardedTo: m.forwarded_to ? JSON.parse(m.forwarded_to) : [],
                // Persisted flag: this message had images during its run. The
                // image data is never stored, so the UI shows a "not stored"
                // tag instead of the thumbnails.
                hadImages: !!m.had_images,
            }));
            activeServer = tab.server || null;
            activeFlow = tab.flow || null;
            chatDisabledTools = new Set(tab.disabled_tools || []);
            chatForcedManualTools = new Set(tab.forced_manual_tools || []);
            if (activeFlow) loadChatFlows();
            scrollToBottom();
            applyTabContext(tab);
            refreshContextUsage();
        } catch (e) { console.error(e); }
        finally { if (token === tabLoadToken) tabLoading = false; }
    }

    async function closeTab(tabId) {
        if (activeTabId === tabId) {
            const next = chatTabs.find(t => t.id !== tabId);
            if (next) await switchTab(next);
            else await newChat();
            // A failed cancellation must leave the active run reachable.
            if (activeTabId === tabId) return;
        }
        api.closeSession(tabId).catch(e => console.error(e));
        chatTabs = chatTabs.filter(t => t.id !== tabId);
        if (busyTabId === tabId) busyTabId = '';
    }

    // True while the user is in the bottom ~15% of the chat. Streaming only
    // auto-scrolls when this holds, so scrolling up to read earlier messages
    // isn't fought by incoming deltas.
    let pinnedToBottom = $state(true);

    function onMessagesScroll() {
        if (!messagesEl) return;
        const distance = messagesEl.scrollHeight - messagesEl.scrollTop - messagesEl.clientHeight;
        pinnedToBottom = distance < messagesEl.clientHeight * 0.15;
    }

    function scrollToBottom() {
        if (!pinnedToBottom) return;
        requestAnimationFrame(() => {
            if (messagesEl) messagesEl.scrollTop = messagesEl.scrollHeight;
        });
    }

    // Smooth-scroll the chat all the way down (the "Scroll to bottom" bubble).
    function smoothScrollToBottom() {
        if (!messagesEl) return;
        messagesEl.scrollTo({ top: messagesEl.scrollHeight, behavior: 'smooth' });
    }

    function htmlToMarkdown(html) {
        if (!html) return '';
        let md = html;
        // Convert HTML elements back to markdown
        md = md.replace(/<h1>(.*?)<\/h1>/gi, '# $1\n');
        md = md.replace(/<h2>(.*?)<\/h2>/gi, '## $1\n');
        md = md.replace(/<h3>(.*?)<\/h3>/gi, '### $1\n');
        md = md.replace(/<strong>(.*?)<\/strong>/gi, '**$1**');
        md = md.replace(/<b>(.*?)<\/b>/gi, '**$1**');
        md = md.replace(/<em>(.*?)<\/em>/gi, '_$1_');
        md = md.replace(/<i>(.*?)<\/i>/gi, '_$1_');
        md = md.replace(/<code>(.*?)<\/code>/gi, '`$1`');
        md = md.replace(/<pre><code>(.*?)<\/code><\/pre>/gis, '```\n$1\n```\n');
        md = md.replace(/<blockquote>(.*?)<\/blockquote>/gis, '> $1\n');
        md = md.replace(/<hr\s*\/?>/gi, '---\n');
        md = md.replace(/<li>(.*?)<\/li>/gi, '- $1\n');
        md = md.replace(/<ul>|<\/ul>|<ol>|<\/ol>/gi, '');
        md = md.replace(/<p>(.*?)<\/p>/gi, '$1\n');
        md = md.replace(/<br\s*\/?>/gi, '\n');
        md = md.replace(/<div>(.*?)<\/div>/gi, '$1\n');
        // Table conversion
        md = md.replace(/<table>(.*?)<\/table>/gis, (match, content) => {
            let table = '';
            const rows = content.match(/<tr>(.*?)<\/tr>/gi) || [];
            rows.forEach((row, i) => {
                const cells = row.match(/<t[hd][^>]*>(.*?)<\/t[hd]>/gi) || [];
                const cellTexts = cells.map(c => c.replace(/<[^>]+>/g, '').trim());
                table += '| ' + cellTexts.join(' | ') + ' |\n';
                if (i === 0) table += '| ' + cellTexts.map(() => '---').join(' | ') + ' |\n';
            });
            return table;
        });
        // Strip remaining HTML tags
        md = md.replace(/<[^>]+>/g, '');
        // Decode HTML entities
        md = md.replace(/&amp;/g, '&').replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&#39;/g, "'");
        // Clean up excessive newlines
        md = md.replace(/\n{3,}/g, '\n\n');
        return md.trim();
    }

    // Pre-send gating: verify the target server (per-chat pick, or the settings
    // default when this chat is on "Default model") is actually reachable.
    // Returns null when the send may proceed, or a user-facing block message.
    /** @param {string | null} target */
    async function checkServerReady(target) {
        if (!target) {
            return 'No default AI server selected — choose one in Settings';
        }
        try {
            await api.checkServerAvailable(target);
            return null;
        } catch (e) {
            return String(e);
        }
    }

    // Synchronous re-entrancy guard: `sending` is only set inside
    // dispatchMessage after an await, so two rapid Enter presses could both
    // pass the guard and double-send. This flag is set before any await.
    let dispatching = $state(false);

    async function send() {
        // Get markdown from tiptap editor
        if (tiptapEditor) {
            input = htmlToMarkdown(tiptapEditor.getHTML());
        }
        if (!input.trim() || sending || dispatching || tabLoading) return;
        const content = input.trim();
        const draft = tiptapEditor ? tiptapEditor.getHTML() : input;
        await dispatchMessage(content, draft);
    }

    /** @param {string | null} draft */
    function consumeDraft(draft) {
        if (draft === null) return;
        const current = tiptapEditor ? tiptapEditor.getHTML() : input;
        if (current !== draft) return;
        input = '';
        tiptapEditor?.commands.clearContent();
    }

    async function acceptToolConflict() {
        if (!toolConflict || dispatching || tabLoading) return;
        const content = pendingConflictContent;
        const draft = pendingConflictDraft;
        toolConflictAcked = content || '';
        toolConflict = null;
        pendingConflictContent = null;
        pendingConflictDraft = null;
        if (content) await dispatchMessage(content, draft);
    }

    function cancelToolConflict() {
        toolConflict = null;
        pendingConflictContent = null;
        pendingConflictDraft = null;
    }

    /** @type {string | null} */
    let pendingConflictContent = $state(null);
    /** @type {string | null} */
    let pendingConflictDraft = null;

    // Resend a previously sent user prompt (hover ↻ button on a bubble).
    async function resendMessage(content) {
        if (!content || sending || dispatching || tabLoading) return;
        await dispatchMessage(content);
    }

    // ---- Chat images -----------------------------------------------------
    // Ephemeral, in-memory images captured/presented by agents during this
    // app run. Never persisted: after a reload the store is empty and any
    // message that referenced images shows a "not stored" placeholder.
    // Keyed by image id → { meta, dataUrl (lazy), visionSkipped }.
    /** @typedef {{ id: string, path: string, mime: string, createdAt: number, source: string, caption?: string }} ChatImageMeta */
    /** @type {Map<string, { meta: ChatImageMeta, dataUrl: string | null, visionSkipped: boolean, naturalWidth?: number, naturalHeight?: number }>} */
    let chatImages = $state(new Map());
    /** Image currently open in the full-size viewer (null = closed). */
    let imageViewer = $state(/** @type {{ id: string, caption: string | null } | null} */ (null));
    /** Zoom factor for the image viewer (1 = fit to screen). */
    let imageZoom = $state(1);
    /**
     * Base scale that makes the image fit the viewer body at zoom 1.
     * 1 means the image is shown at its natural pixel size (which can
     * overflow the screen); this is the ratio of the body's visible area
     * to the image's natural size, so the image fits on open and the user
     * can zoom in/out from there.
     */
    let viewerFitScale = $state(1);

    /** @param {string} id */
    async function loadImageDataUrl(id) {
        const entry = chatImages.get(id);
        if (!entry || entry.dataUrl || !session) return;
        try {
            const url = await api.readSessionImage(session.id, id);
            // Decode the image to capture its natural dimensions so the
            // viewer sizer can scale it correctly at any zoom level.
            const img = new Image();
            img.onload = () => {
                const current = chatImages.get(id);
                if (current) {
                    chatImages.set(id, { ...current, dataUrl: url, naturalWidth: img.naturalWidth, naturalHeight: img.naturalHeight });
                    // If this image is the one open in the viewer, fit it to screen.
                    if (imageViewer?.id === id) {
                        requestAnimationFrame(computeViewerFitScale);
                    }
                }
            };
            img.src = url;
        } catch (e) {
            console.error('Failed to load image:', e);
        }
    }

    /** @param {string} id @param {string | null} caption */
    function openImageViewer(id, caption = null) {
        imageViewer = { id, caption };
        imageZoom = 1;
        viewerFitScale = 1;
        viewerFitAttempts = 0;
        loadImageDataUrl(id);
        // The modal mounts after this click; measure once it is laid out.
        requestAnimationFrame(computeViewerFitScale);
    }

    function closeImageViewer() {
        imageViewer = null;
        imageZoom = 1;
        viewerFitScale = 1;
        viewerFitAttempts = 0;
    }

    /**
     * Compute the fit-to-screen scale for the currently open image: the
     * ratio of the viewer body's visible area to the image's natural size.
     * Retries across frames until the modal is laid out (clientWidth/Height
     * are 0 while the overlay is still mounting), then gives up.
     */
    let viewerFitAttempts = 0;
    function computeViewerFitScale() {
        if (!imageViewer) return;
        const entry = chatImages.get(imageViewer.id);
        if (!entry?.naturalWidth || !entry?.naturalHeight) return;
        if (!viewerBody || !viewerBody.clientWidth || !viewerBody.clientHeight) {
            if (viewerFitAttempts++ < 30) requestAnimationFrame(computeViewerFitScale);
            return;
        }
        viewerFitAttempts = 0;
        const availW = viewerBody.clientWidth;
        const availH = viewerBody.clientHeight;
        const scale = Math.min(availW / entry.naturalWidth, availH / entry.naturalHeight, 1);
        viewerFitScale = scale > 0 ? scale : 1;
    }

    /**
     * Image viewer interactions:
     *  - Scroll wheel: zoom in/out around the cursor (Ctrl-free, direct).
     *  - Left mouse button held + drag: pan the zoomed image by moving the
     *    body's scroll position, like grabbing and pulling it around.
     *
     * The image is wrapped in a sizer div whose dimensions are the scaled
     * image size, so the body's native overflow scrolling works at any zoom
     * level (a CSS transform alone would not create scrollable overflow).
     */
    let viewerPanning = $state(false);
    let viewerPanX = 0;
    let viewerPanY = 0;
    /** @type {HTMLElement | null} */
    let viewerBody = $state(null);

    /** @param {MouseEvent} e */
    function onViewerMouseDown(e) {
        if (e.button !== 0) return;
        viewerPanning = true;
        viewerPanX = e.clientX;
        viewerPanY = e.clientY;
        e.preventDefault(); // no text/image drag ghost
    }

    /** @param {MouseEvent} e */
    function onViewerMouseMove(e) {
        if (!viewerPanning || !viewerBody) return;
        const dx = e.clientX - viewerPanX;
        const dy = e.clientY - viewerPanY;
        viewerPanX = e.clientX;
        viewerPanY = e.clientY;
        viewerBody.scrollLeft += -dx;
        viewerBody.scrollTop += -dy;
    }

    /** @param {MouseEvent} e */
    function onViewerMouseUp(e) {
        if (e.button === 0) viewerPanning = false;
    }

    /**
     * Wheel zoom: scale the image around the cursor position. The zoom
     * factor is adjusted so the point under the cursor stays fixed while
     * the image scales.
     */
    /** @param {WheelEvent} e */
    function onViewerWheel(e) {
        if (!viewerBody) return;
        e.preventDefault();
        const rect = viewerBody.getBoundingClientRect();
        // Cursor position relative to the body's top-left.
        const cx = e.clientX - rect.left + viewerBody.scrollLeft;
        const cy = e.clientY - rect.top + viewerBody.scrollTop;
        // Fraction of the way through the current scrollable content.
        const fx = viewerBody.scrollWidth > 0 ? cx / viewerBody.scrollWidth : 0.5;
        const fy = viewerBody.scrollHeight > 0 ? cy / viewerBody.scrollHeight : 0.5;
        const oldZoom = imageZoom;
        const factor = e.deltaY < 0 ? 1.15 : 1 / 1.15;
        const newZoom = Math.min(8, Math.max(0.25, oldZoom * factor));
        if (newZoom === oldZoom) return;
        imageZoom = newZoom;
        // Keep the cursor point stable: after the scale change, scroll so
        // the same content fraction sits under the cursor.
        requestAnimationFrame(() => {
            if (!viewerBody) return;
            viewerBody.scrollLeft = fx * viewerBody.scrollWidth - (e.clientX - rect.left);
            viewerBody.scrollTop = fy * viewerBody.scrollHeight - (e.clientY - rect.top);
        });
    }

    /** Download the viewed image via the OS save dialog. */
    async function downloadViewerImage() {
        if (!imageViewer || !session) return;
        const entry = chatImages.get(imageViewer.id);
        if (!entry?.dataUrl) return;
        try {
            const ext = entry.meta.mime === 'image/jpeg' ? 'jpg' : entry.meta.mime.split('/')[1] || 'png';
            const path = await saveFileDialog({
                defaultPath: `proverb-image-${imageViewer.id.slice(0, 8)}.${ext}`,
                filters: [{ name: 'Image', extensions: [ext] }],
                title: 'Download Image',
            });
            if (!path) return;
            await api.writeImageFile(path, entry.dataUrl.split(',')[1]);
        } catch (e) {
            console.error('Image download failed:', e);
        }
    }

    // ---- PDF export ------------------------------------------------------
    // Preview renders the message's Markdown into a styled HTML document and
    // shows it in a modal; Download runs the same document through headless
    // Chromium (the browser tooling stack) and saves it via the OS dialog.
    let pdfBusy = $state(false);
    /** @type {string | null} */
    let pdfPreviewHtml = $state(null);
    /** Which message's export menu is open (null = closed). */
    let pdfMenuFor = $state(/** @type {any} */ (null));

    /** @param {any} msg */
    function togglePdfMenu(msg) {
        pdfMenuFor = pdfMenuFor === msg ? null : msg;
    }

    /** @param {{ role: string, content: string }} msg */
    function messageToPdfHtml(msg) {
        const title = (session?.title || 'Chat response').replace(/[<>&]/g, '');
        return `<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<title>${title}</title>
<style>
    body { font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, sans-serif;
           font-size: 11pt; line-height: 1.6; color: #1a1a1a; margin: 0;
           /* Match the PDF export margins (~10% of an A4 page) so the preview
              looks like the printed result. */
           padding: 21mm 21mm 30mm; }
    h1 { font-size: 18pt; margin: 0.5em 0 0.3em; }
    h2 { font-size: 14pt; margin: 0.8em 0 0.3em; }
    h3 { font-size: 12pt; margin: 0.6em 0 0.2em; }
    p { margin: 0.4em 0; }
    ul, ol { margin: 0.4em 0; padding-left: 1.5em; }
    li { margin: 0.2em 0; }
    code { font-family: 'JetBrains Mono', 'Fira Code', monospace; font-size: 9pt;
           background: #f4f4f4; padding: 1px 4px; border-radius: 3px; }
    pre { background: #f4f4f4; padding: 10px 12px; border-radius: 6px; overflow-x: auto;
           font-size: 9pt; line-height: 1.4; }
    pre code { background: none; padding: 0; }
    blockquote { border-left: 3px solid #ccc; margin: 0.6em 0; padding: 0.2em 1em; color: #444; }
    table { border-collapse: collapse; margin: 0.6em 0; }
    th, td { border: 1px solid #ccc; padding: 4px 8px; font-size: 10pt; }
    hr { border: none; border-top: 1px solid #ccc; margin: 1em 0; }
    a { color: #1a1a1a; }
</style>
</head>
<body>
${renderMarkdown(msg.content)}
</body>
</html>`;
    }

    /** Preview the message as a PDF-styled document in a modal. */
    /** @param {{ role: string, content: string }} msg */
    function previewPdf(msg) {
        pdfPreviewHtml = messageToPdfHtml(msg);
    }

    function closePdfPreview() {
        pdfPreviewHtml = null;
    }

    /** Download the message as a PDF via the OS save dialog. */
    /** @param {{ role: string, content: string }} msg */
    async function downloadPdf(msg) {
        if (pdfBusy) return;
        pdfBusy = true;
        try {
            const title = (session?.title || 'chat-response').replace(/[^\w\- ]+/g, '_').slice(0, 60);
            const path = await saveFileDialog({
                defaultPath: `${title}.pdf`,
                filters: [{ name: 'PDF', extensions: ['pdf'] }],
                title: 'Download PDF',
            });
            if (!path) return;
            await api.exportMessagePdf(messageToPdfHtml(msg), path);
        } catch (e) {
            console.error('PDF download failed:', e);
            messages = [...messages, { role: 'error', content: `PDF export failed: ${e}`, timestamp: Date.now() }];
            scrollToBottom();
        } finally {
            pdfBusy = false;
        }
    }

    // Delete a message bubble from the chat (and from persisted history).
    async function deleteMessage(msg) {
        if (!messages.includes(msg)) return false;
        const sessionId = session?.id;
        try {
            if (sessionId && msg.timestamp) await api.deleteMessage(sessionId, msg.timestamp);
            if (session?.id === sessionId) messages = messages.filter(m => m !== msg);
            return true;
        } catch (e) {
            console.error('deleteMessage failed:', e);
            return false;
        }
    }

    // Forward a message (user prompt or agent response) into another chat.
    // The target is picked from a dropdown of the other open tabs; choosing
    // "New chat" creates a fresh session first.
    /** @type {{ id?: number, role: string, content: string, index: number } | null} */
    let forwardingMsg = $state(null); // the message being forwarded, or null
    let forwardTargetId = $state(''); // selected target tab id ('' = not chosen)

    /** @param {{ id?: number, role: string, content: string }} msg */
    function startForward(msg) {
        forwardingMsg = { ...msg, index: messages.indexOf(msg) };
        forwardTargetId = '';
        // The picker renders inside the message bubble; make sure it is
        // visible even when the user has scrolled up.
        requestAnimationFrame(() => {
            if (!messagesEl) return;
            const picker = messagesEl.querySelector('.forward-picker');
            picker?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
        });
    }

    function cancelForward() {
        forwardingMsg = null;
        forwardTargetId = '';
    }

    async function confirmForward() {
        const msg = forwardingMsg;
        if (!msg || !forwardTargetId || !session) return;
        const targetId = forwardTargetId;
        // Provenance label: the source chat's title (or "New chat" when the
        // target is fresh, in which case the source is still this chat).
        const sourceTitle = session.title || 'Chat';
        // Persisted row id of the source message, so the backend can flag it
        // as forwarded in the originating chat.
        const sourceId = typeof msg.id === 'number' ? msg.id : null;
        cancelForward();
        try {
            let targetTitle;
            if (targetId === '__new__') {
                const created = await api.createSession('Forwarded chat');
                chatTabs = [...chatTabs, created];
                targetTitle = created.title || 'Forwarded chat';
                await api.forwardMessage(created.id, msg.role, msg.content, sourceTitle, sourceId, targetTitle);
            } else {
                const target = chatTabs.find(t => t.id === targetId);
                targetTitle = target?.title || 'Chat';
                await api.forwardMessage(targetId, msg.role, msg.content, sourceTitle, sourceId, targetTitle);
                // Keep the tab list fresh so titles/updated_at stay current.
                chatTabs = await api.listSessions();
            }
            // Mark the source message locally so its forwarded icon and
            // tooltip show immediately without a reload.
            if (sourceId !== null) {
                messages = messages.map(m => {
                    if (m.id !== sourceId) return m;
                    const to = [...(m.forwardedTo || []), targetTitle];
                    return { ...m, forwarded: true, forwardedCount: to.length, forwardedTo: to };
                });
            }
        } catch (e) {
            console.error('forwardMessage failed:', e);
        }
    }

    // Send a forwarded message to the target chat's agent: dispatches its
    // content as a new prompt in that chat (switching to it first).
    /** @param {{ role: string, content: string, forwardedFrom?: string | null, timestamp?: number }} msg */
    async function sendForwardedToAgent(msg) {
        if (!msg.forwardedFrom || sending || dispatching || tabLoading) return;
        const target = chatTabs.find(t => t.id === activeTabId);
        if (!target) return;
        // Preserve the original if preflight, conflict approval or the send fails.
        const sessionId = session?.id;
        const sent = await dispatchMessage(msg.content);
        if (sent && session?.id === sessionId) await deleteMessage(msg);
    }

    // Stop whatever the AI is currently doing for this chat: an in-flight
    // flow run or a direct streaming response.
    async function stopChat() {
        try { await cancelActiveDispatch(); }
        catch (e) {
            console.error('stopChat failed:', e);
            messages = [...messages, { role: 'error', content: `Failed to stop: ${e}. Try Stop again.`, timestamp: Date.now() }];
            scrollToBottom();
        }
    }

    /** @param {string} content @param {string | null} draft */
    function dispatchMessage(content, draft = null) {
        if (dispatching || tabLoading) return;
        dispatching = true;
        /** @type {ChatRun} */
        const run = {
            flowId: activeFlow,
            server: activeServer || defaultServer,
            permission: toolPermission,
            disabledTools: new Set(chatDisabledTools),
            cancelled: false,
            started: false,
            sessionId: null,
            completion: null,
            tabId: activeTabId,
        };
        activeDispatch = run;
        busyTabId = activeTabId;
        run.completion = Promise.resolve().then(() => executeDispatch(content, draft, run)).finally(() => {
            if (activeDispatch === run) {
                activeDispatch = null;
                dispatching = false;
                sending = false;
                app.processing = false;
            }
            if (busyTabId === run.tabId) busyTabId = '';
        });
        return run.completion;
    }

    /**
     * @param {string} content
     * @param {string | null} draft
     * @param {ChatRun} run
     */
    async function executeDispatch(content, draft, run) {
        try {
            // A new message starts a fresh run: clear the previous flow panel.
            cleanupListeners();
            flowRunStart = null;

            // Block the send (without consuming the draft) if the target server
            // isn't up — show an inline notice in the chat instead.
            const blocked = await checkServerReady(run.server);
            if (run.cancelled) return;
            if (blocked) {
                messages = [...messages, { role: 'error', content: blocked, timestamp: Date.now() }];
                scrollToBottom();
                return;
            }

            // Warn before sending if the flow's nodes need tools this chat has
            // disabled — unless the user already acknowledged the conflict for
            // this exact message (resends of other prompts are re-checked).
            if (toolConflictAcked !== content) {
                const conflict = await findToolConflicts(run.flowId, run.disabledTools);
                if (run.cancelled) return;
                if (conflict) {
                    toolConflict = conflict;
                    pendingConflictContent = content;
                    pendingConflictDraft = draft;
                    scrollToBottom();
                    return;
                }
            }
            toolConflict = null;
            toolConflictAcked = '';
            pendingConflictContent = null;
            pendingConflictDraft = null;
            consumeDraft(draft);

            sending = true;
            app.processing = true;
            messages = [...messages, { role: 'user', content, timestamp: Date.now() }];
            scrollToBottom();

            const s = await ensureSession();
            if (!s) return;
            run.sessionId = s.id;
            if (run.cancelled) return;
            streamingContent = '';

            // Streaming is throttled: re-parsing + re-highlighting the whole
            // response on every delta froze the UI on large outputs. Buffer
            // deltas and flush at most every ~120ms.
            pendingDelta = '';
            const flushDelta = () => {
                deltaFlushTimer = null;
                if (!pendingDelta) return;
                streamingContent += pendingDelta;
                pendingDelta = '';
                scrollToBottom();
            };
            unlistenDelta = await listen(`chat://delta/${s.id}`, (event) => {
                if (run.flowId && event.payload.node_id) {
                    const p = event.payload;
                    flowSteps = flowSteps.map(step => step.node_id === p.node_id
                        ? { ...step, response: (step.response || '') + p.content } : step);
                    scrollToBottom();
                    return;
                }
                pendingDelta += event.payload.content;
                // Flow runs don't emit live stats; approximate them from the
                // streamed output so the timer/tok/s footer stays alive.
                if (run.flowId) {
                    if (!flowRunStart) flowRunStart = Date.now();
                    const secs = (Date.now() - flowRunStart) / 1000;
                    const tokens = Math.floor(streamingContent.length / 4);
                    liveStats = {
                        tokens,
                        tokens_per_sec: secs > 0 ? tokens / secs : 0,
                        elapsed_secs: secs,
                    };
                }
                if (!deltaFlushTimer) deltaFlushTimer = setTimeout(flushDelta, 120);
            });
            unlistenStats = await listen(`chat://stats/${s.id}`, (event) => {
                liveStats = event.payload;
            });
            unlistenDone = await listen(`chat://done/${s.id}`, (event) => {
                // Flush any buffered deltas before committing the message.
                if (deltaFlushTimer) { clearTimeout(deltaFlushTimer); deltaFlushTimer = null; }
                const streamed = streamingContent + pendingDelta;
                pendingDelta = '';
                streamingContent = '';
                // Prefer the backend's final response: some replies (e.g. a
                // BLOCKED review verdict) are composed without streaming, so
                // relying on streamed deltas alone would drop them. Fall back
                // to the streamed text when the payload carries no response.
                const finalContent = event.payload?.response || streamed;
                if (finalContent) {
                    // Attach the run's captured images to the final response
                    // bubble so the finished reply can carry the screenshots.
                    messages = [...messages, {
                        role: 'assistant',
                        content: finalContent,
                        timestamp: Date.now(),
                        imageIds: runImageIds.length ? [...runImageIds] : undefined,
                        // Persisted flag for reloaded chats: the backend stamps
                        // had_images on the stored message when a run captured
                        // images, so the tag survives even after the data is gone.
                        hadImages: runImageIds.length > 0,
                    }];
                    runImageIds = [];
                }
                // A user-initiated stop: show the stopped marker in the chat.
                if (event.payload?.stopped) {
                    messages = [...messages, { role: 'assistant', content: '*Stopped by user.*', timestamp: Date.now() }];
                }
                lastResponseStats = event.payload;
                liveStats = null;
                recordChatTps(event.payload);
                // The turn is over: clear the inline chat tool activity.
                chatToolActivity = [];
                chatToolImages = [];
                // Mark the flow as complete (the panel stays visible, collapsed,
                // above the response) and detach the run listeners without
                // clearing the panel state.
                if (run.flowId) {
                    flowComplete = true;
                    flowOutcome = flowOutcomeLabel(flowSteps, event.payload?.stopped);
                    if (coverageAccepted.length && flowOutcome === 'Flow complete') flowOutcome = 'Flow finished with unverified exceptions — not a pass';
                    if (flowOutcome !== 'Flow complete') flowProgressExpanded = true;
                }
                detachRunListeners();
                // Refresh tab titles/order (session updated_at changed)
                loadTabs();
                // Context usage grew with the new messages.
                refreshContextUsage();
            });
            // Manual tool approvals and errors also occur without a flow.
            unlistenToolApproval = await listen(`chat://tool-approval/${s.id}`, (event) => {
                toolApprovals = updatePendingPrompts(toolApprovals, event.payload);
                scrollToBottom();
            });
            // Regular-chat tool loop: inline activity lines and image
            // thumbnails (new channels — the flow panel's narration events
            // are untouched).
            unlistenChatToolActivity = await listen(`chat://chat-tool-activity/${s.id}`, (event) => {
                chatToolActivity = [...chatToolActivity, { message: event.payload?.message || '' }];
                scrollToBottom();
            });
            unlistenChatToolImage = await listen(`chat://chat-tool-image/${s.id}`, (event) => {
                const meta = event.payload?.image;
                if (!meta?.id) return;
                chatImages = new Map(chatImages);
                chatImages.set(meta.id, { meta, dataUrl: null, visionSkipped: !!event.payload?.vision_skipped });
                loadImageDataUrl(meta.id);
                runImageIds = [...runImageIds, meta.id];
                chatToolImages = [...chatToolImages, meta.id];
                scrollToBottom();
            });
            // Blocking prompts the chat tool loop can raise without a flow:
            // user confirmations and instruction proposals reuse the flow
            // events + resolve commands; the cards render inline below.
            unlistenUserConfirmation = await listen(`chat://user-confirmation/${s.id}`, (event) => {
                const p = event.payload || {};
                if (p.resolved) {
                    userConfirmationRequests = userConfirmationRequests.filter(r => r.id !== p.id);
                    return;
                }
                userConfirmationRequests = updatePendingPrompts(userConfirmationRequests, p);
                scrollToBottom();
            });
            unlistenInstructionProposal = await listen(`chat://instruction-proposal/${s.id}`, (event) => {
                const p = event.payload || {};
                if (p.resolved) {
                    instructionProposals = instructionProposals.filter(r => r.id !== p.id);
                    return;
                }
                instructionProposals = updatePendingPrompts(instructionProposals, p);
                scrollToBottom();
            });
            unlistenSudoRequest = await listen(`chat://sudo-request/${s.id}`, (event) => {
                const p = event.payload || {};
                if (p.resolved) {
                    sudoRequests = sudoRequests.filter(r => r.id !== p.id);
                    return;
                }
                sudoRequests = updatePendingPrompts(sudoRequests, p);
                scrollToBottom();
            });
            unlistenError = await listen(`chat://error/${s.id}`, (event) => {
                messages = [...messages, { role: 'error', content: event.payload?.message || 'Chat error', timestamp: Date.now() }];
                if (run.flowId) finishFlowError();
            });
            if (run.flowId) {
                coverageDecisions = createCoverageDecisions({
                    listen, resolve: api.resolveCoverageDecision, flowId: run.flowId, sessionId: s.id,
                    onChange: ({ requests, accepted }) => {
                        coverageRequests = requests;
                        coverageAccepted = accepted;
                        scrollToBottom();
                    },
                });
                await coverageDecisions.start();
                // Flow mode: load the full node list so pending nodes (e.g.
                // Finish) show from the start, then track progress + errors.
                await loadFlowNodeList(run.flowId);
                api.getAgentCanvasSettings()
                    .then(s => { if (s?.max_tool_calls_per_node) maxToolCalls = s.max_tool_calls_per_node >= 1000 ? 0 : s.max_tool_calls_per_node; })
                    .catch(e => console.error(e));
                flowSteps = flowNodeList.map(n => ({
                    node_id: n.id,
                    node_label: n.label,
                    node_type: n.type,
                    agent: n.agent,
                    status: 'pending',
                    parallel_group: n.parallel_group,
                    parallel_branch: n.parallel_branch,
                }));
                collapsedSections = {};
                unlistenStepStart = await listen(`chat://step-start/${s.id}`, (event) => {
                    const p = event.payload || {};
                    flowSteps = updateFlowStep(flowSteps, p, 'running');
                    scrollToBottom();
                });
                unlistenStepDone = await listen(`chat://step-done/${s.id}`, (event) => {
                    const p = event.payload || {};
                    flowSteps = updateFlowStep(flowSteps, p, 'done');
                });
                unlistenNarration = await listen(`chat://narration/${s.id}`, (event) => {
                    const p = event.payload || {};
                    if (p.kind === 'image' && p.image?.id) {
                        // Inline image entry: register in the ephemeral store
                        // and interleave into the narration stream so the
                        // thumbnail renders right under the tool-call line
                        // that produced it. Also tracked for the final
                        // response bubble (images the flow captured can be
                        // shown with the finished reply).
                        const meta = p.image;
                        chatImages = new Map(chatImages);
                        chatImages.set(meta.id, { meta, dataUrl: null, visionSkipped: !!p.vision_skipped });
                        loadImageDataUrl(meta.id);
                        runImageIds = [...runImageIds, meta.id];
                        flowNarration = [...flowNarration, {
                            message: '',
                            node_id: p.node_id || null,
                            kind: 'image',
                            image_id: meta.id,
                            seq: typeof p.seq === 'number' ? p.seq : flowNarration.length,
                        }];
                    } else {
                        flowNarration = [...flowNarration, {
                            message: p.message || '',
                            node_id: p.node_id || null,
                            kind: p.kind || 'narration',
                        }];
                    }
                    scrollToBottom();
                });
                unlistenToolLimit = await listen(`chat://tool-limit/${s.id}`, (event) => {
                    toolLimitPrompts = updatePendingPrompts(toolLimitPrompts, event.payload);
                    scrollToBottom();
                });
                unlistenPlanQuestions = await listen(`chat://plan-questions/${s.id}`, (event) => {
                    planQuestionRequests = updatePendingPrompts(planQuestionRequests, event.payload);
                    scrollToBottom();
                });
                // Design document updates: replace the node's entry so the
                // latest revision is the one shown.
                unlistenPlanDocument = await listen(`chat://plan-document/${s.id}`, (event) => {
                    const p = event.payload || {};
                    if (!p.node_id) return;
                    // A fresh document ends the "revising" status display.
                    planRevisingNodes = new Set([...planRevisingNodes].filter(id => id !== p.node_id));
                    planDocuments = [...planDocuments.filter(d => d.node_id !== p.node_id), p];
                });
                unlistenPlanApproval = await listen(`chat://plan-approval/${s.id}`, (event) => {
                    const p = event.payload || {};
                    if (p.resolved) {
                        planApprovalRequests = planApprovalRequests.filter(r => r.id !== p.id);
                        if (p.approved && p.node_id) approvedPlanNodes = new Set([...approvedPlanNodes, p.node_id]);
                        return;
                    }
                    planApprovalRequests = updatePendingPrompts(planApprovalRequests, p);
                    scrollToBottom();
                });
                unlistenPlanFeedback = await listen(`chat://plan-feedback/${s.id}`, (event) => {
                    planFeedbackRequests = updatePendingPrompts(planFeedbackRequests, event.payload);
                    scrollToBottom();
                });
                unlistenUserConfirmation = await listen(`chat://user-confirmation/${s.id}`, (event) => {
                    const p = event.payload || {};
                    if (p.resolved) {
                        userConfirmationRequests = userConfirmationRequests.filter(r => r.id !== p.id);
                        return;
                    }
                    userConfirmationRequests = updatePendingPrompts(userConfirmationRequests, p);
                    scrollToBottom();
                });
                unlistenInstructionProposal = await listen(`chat://instruction-proposal/${s.id}`, (event) => {
                    const p = event.payload || {};
                    if (p.resolved) {
                        instructionProposals = instructionProposals.filter(r => r.id !== p.id);
                        return;
                    }
                    instructionProposals = updatePendingPrompts(instructionProposals, p);
                    scrollToBottom();
                });
                unlistenSudoRequest = await listen(`chat://sudo-request/${s.id}`, (event) => {
                    const p = event.payload || {};
                    if (p.resolved) {
                        sudoRequests = sudoRequests.filter(r => r.id !== p.id);
                        return;
                    }
                    sudoRequests = updatePendingPrompts(sudoRequests, p);
                    scrollToBottom();
                });
            }

            if (run.cancelled) return;
            run.started = true;
            // The bridge accepts nullable server/flow IDs; its untyped defaults
            // otherwise infer null-only arguments under checkJs.
            const sendMessage = /** @type {(id: string, content: string, server: string | null, flow: string | null, permission: string) => Promise<unknown>} */ (api.sendMessage);
            await sendMessage(s.id, content, run.server, run.flowId, run.permission);
            return !run.cancelled;
        } catch (e) {
            // A user-initiated stop is expected — no error bubble for it.
            const msg = String(e);
            if (!msg.includes('Stopped by user') && !msg.includes('Flow was stopped') && !messages.some(m => m.role === 'error' && m.content === msg)) {
                messages = [...messages, { role: 'error', content: msg, timestamp: Date.now() }];
            }
            if (run.flowId) finishFlowError();
            else cleanupListeners();
        }
        finally {
            detachRunListeners();
            scrollToBottom();
        }
    }

    function finishFlowError() {
        pendingDelta = '';
        streamingContent = '';
        detachRunListeners();
        toolLimitPrompts = [];
        flowComplete = true;
        flowOutcome = 'Flow stopped before Finish';
        flowProgressExpanded = true;
        sending = false;
        app.processing = false;
    }

    // Detach event listeners without touching the flow panel state, so a
    // completed flow's panel stays visible (collapsed) above the response.
    function detachRunListeners() {
        coverageDecisions?.dispose();
        coverageDecisions = null;
        coverageRequests = [];
        if (deltaFlushTimer) { clearTimeout(deltaFlushTimer); deltaFlushTimer = null; }
        if (pendingDelta) { streamingContent += pendingDelta; pendingDelta = ''; }
        if (unlistenDelta) { unlistenDelta(); unlistenDelta = null; }
        if (unlistenDone) { unlistenDone(); unlistenDone = null; }
        if (unlistenStats) { unlistenStats(); unlistenStats = null; }
        if (unlistenStepStart) { unlistenStepStart(); unlistenStepStart = null; }
        if (unlistenStepDone) { unlistenStepDone(); unlistenStepDone = null; }
        if (unlistenError) { unlistenError(); unlistenError = null; }
        if (unlistenNarration) { unlistenNarration(); unlistenNarration = null; }
        if (unlistenToolLimit) { unlistenToolLimit(); unlistenToolLimit = null; }
        if (unlistenToolApproval) { unlistenToolApproval(); unlistenToolApproval = null; }
        if (unlistenPlanQuestions) { unlistenPlanQuestions(); unlistenPlanQuestions = null; }
        if (unlistenPlanDocument) { unlistenPlanDocument(); unlistenPlanDocument = null; }
        if (unlistenPlanApproval) { unlistenPlanApproval(); unlistenPlanApproval = null; }
        if (unlistenPlanFeedback) { unlistenPlanFeedback(); unlistenPlanFeedback = null; }
        if (unlistenUserConfirmation) { unlistenUserConfirmation(); unlistenUserConfirmation = null; }
        if (unlistenInstructionProposal) { unlistenInstructionProposal(); unlistenInstructionProposal = null; }
        if (unlistenSudoRequest) { unlistenSudoRequest(); unlistenSudoRequest = null; }
        if (unlistenChatToolActivity) { unlistenChatToolActivity(); unlistenChatToolActivity = null; }
        if (unlistenChatToolImage) { unlistenChatToolImage(); unlistenChatToolImage = null; }
        toolApprovals = [];
        toolLimitPrompts = [];
        planQuestionRequests = [];
        planApprovalRequests = [];
        planFeedbackRequests = [];
        userConfirmationRequests = [];
        instructionProposals = [];
        sudoRequests = [];
    }

    function cleanupListeners() {
        detachRunListeners();
        coverageAccepted = [];
        flowSteps = [];
        flowNarration = [];
        flowComplete = false;
        flowOutcome = '';
        toolLimitPrompts = [];
        flowProgressExpanded = false;
        collapsedSections = {};
        flowNodeList = [];
        planDocuments = [];
        approvedPlanNodes = new Set();
        planFeedbackDrafts = {};
        planRejectDrafts = {};
        planDocCollapsed = {};
        planRevisingNodes = new Set();
        // Images are ephemeral per session: drop the in-memory references so
        // switching tabs does not leak another chat's thumbnails.
        chatImages = new Map();
        runImageIds = [];
        imageViewer = null;
        chatToolActivity = [];
        chatToolImages = [];
    }

    function branchNeedsInput(branch) {
        const pending = [...toolLimitPrompts, ...toolApprovals, ...planQuestionRequests, ...planApprovalRequests, ...planFeedbackRequests, ...userConfirmationRequests, ...instructionProposals, ...sudoRequests];
        const ids = new Set(branch.steps.map(step => step.node_id));
        let previousSize;
        do {
            previousSize = ids.size;
            for (const step of flowSteps) {
                if (ids.has(step.parallel_group)) ids.add(step.node_id);
            }
        } while (ids.size !== previousSize);
        return pending.some(prompt => ids.has(prompt.node_id));
    }

    // Resolve the tool-limit prompt: extend by another batch or end the step.
    async function resolveToolLimit(extend, req) {
        if (!session || !activeDispatch?.flowId || activeDispatch.cancelled) return;
        const run = activeDispatch;
        const flowId = run.flowId;
        try {
            await api.resolveToolLimitPrompt(flowId, extend, req.id);
            if (activeDispatch === run) toolLimitPrompts = removePendingPrompt(toolLimitPrompts, req);
        } catch (e) { console.error('Failed to resolve tool limit:', e); }
    }

    // Approve or deny a pending tool call (manual permission mode).
    async function resolveToolApproval(approve, req = toolApproval) {
        if (!session || !req || activeDispatch?.cancelled) return;
        const run = activeDispatch;
        try {
            await api.resolveToolApproval(req.id, approve);
            if (activeDispatch === run) toolApprovals = removePendingPrompt(toolApprovals, req);
        } catch (e) { console.error('Failed to resolve tool approval:', e); }
    }

    // Send the user's answers to a pending plan-node question set.
    async function resolvePlanQuestions(answer) {
        if (!session || !planQuestions) return;
        const req = planQuestions;
        const run = activeDispatch;
        if (run?.cancelled) return;
        try {
            await api.resolvePlanQuestions(req.id, answer);
            if (activeDispatch === run) {
                planQuestionRequests = removePendingPrompt(planQuestionRequests, req);
                planAnswers = {};
            }
        } catch (e) { console.error('Failed to resolve plan questions:', e); }
    }

    // Prefill the custom-answer bar with the recommended option when a
    // question card first appears, so the user can submit without clicking
    // the option that is already suggested.
    $effect(() => {
        const req = planQuestions;
        if (!req) return;
        /** @type {Record<string, string>} */
        const updates = {};
        let changed = false;
        req.questions.forEach((/** @type {{recommended?: number, options?: string[]}} */ q, /** @type {number} */ i) => {
            const key = `${req.id}:${i}`;
            const current = /** @type {Record<string, string>} */ (planAnswers)[key];
            if (!current?.trim() && q.recommended != null && q.options?.[q.recommended]) {
                updates[key] = q.options[q.recommended];
                changed = true;
            }
        });
        if (changed) planAnswers = { ...planAnswers, ...updates };
    });

    // Selecting an option only fills its answer bar; the round advances when
    // the user explicitly presses Submit answers.
    /** @param {number} index @param {string} option */
    function selectPlanOption(index, option) {
        if (!planQuestions) return;
        planAnswers = { ...planAnswers, [`${planQuestions.id}:${index}`]: option };
    }

    // Build the full answer set from the current per-question selections.
    // Only submits once every question has an answer; partial selections
    // are held until the user fills in the rest.
    function submitPlanAnswers() {
        if (!planQuestions) return;
        const allAnswered = planQuestions.questions.every((/** @type {unknown} */ _, /** @type {number} */ i) => planAnswers[`${planQuestions.id}:${i}`]?.trim());
        if (!allAnswered) return;
        const answer = planQuestions.questions
            .map((/** @type {{question: string}} */ q, /** @type {number} */ i) => `Q: ${q.question} A: ${planAnswers[`${planQuestions.id}:${i}`]}`)
            .join('\n');
        resolvePlanQuestions(answer);
    }

    // Submit freeform feedback for a pending plan revision round.
    /** @param {{id: string, node_id: string}} req */
    async function submitPlanFeedback(req) {
        if (!session || !req || activeDispatch?.cancelled) return;
        const feedback = (planFeedbackDrafts[req.id] || '').trim();
        if (!feedback) return;
        const run = activeDispatch;
        try {
            await api.resolvePlanFeedback(req.id, feedback);
            if (activeDispatch === run) {
                planFeedbackRequests = removePendingPrompt(planFeedbackRequests, req);
                planFeedbackDrafts = { ...planFeedbackDrafts, [req.id]: '' };
                // Wipe the current document: the agent is revising, and the
                // stale revision must not stay on screen.
                planDocuments = planDocuments.filter(d => d.node_id !== req.node_id);
                planRevisingNodes = new Set([...planRevisingNodes, req.node_id]);
            }
        } catch (e) { console.error('Failed to resolve plan feedback:', e); }
    }

    // Approve or reject a pending plan design approval. Rejection may carry
    // optional feedback, which sends the node back to revising.
    /** @param {boolean} approved @param {{id: string, node_id: string}} req */
    async function resolvePlanDesign(approved, req) {
        if (!session || !req || activeDispatch?.cancelled) return;
        const run = activeDispatch;
        const feedback = approved ? null : (planRejectDrafts[req.id] || '').trim() || null;
        try {
            await api.resolvePlanApproval(req.id, approved, feedback);
            if (activeDispatch === run) {
                planApprovalRequests = removePendingPrompt(planApprovalRequests, req);
                if (approved) {
                    approvedPlanNodes = new Set([...approvedPlanNodes, req.node_id]);
                } else {
                    // Send-feedback verdict: wipe the stale document and show
                    // the revising status until the next revision arrives.
                    planDocuments = planDocuments.filter(d => d.node_id !== req.node_id);
                    planRevisingNodes = new Set([...planRevisingNodes, req.node_id]);
                }
            }
        } catch (e) { console.error('Failed to resolve plan approval:', e); }
    }

    // Answer a pending user-confirmation request raised by any node. The
    // user confirms (the node proceeds) or redirects with feedback (the node
    // re-evaluates). Never automatic.
    /** @param {boolean} approved @param {{id: string, node_id: string}} req */
    async function resolveUserConfirmation(approved, req) {
        if (!session || !req || activeDispatch?.cancelled) return;
        const run = activeDispatch;
        const feedback = approved ? null : (userConfirmationDrafts[req.id] || '').trim() || null;
        try {
            await api.resolveUserConfirmation(req.id, approved, feedback);
            if (activeDispatch === run) {
                userConfirmationRequests = removePendingPrompt(userConfirmationRequests, req);
            }
        } catch (e) { console.error('Failed to resolve user confirmation:', e); }
    }

    // Answer a pending instruction-append proposal. On approval the user's
    // draft text (if any) is sent alongside as an ADDITION — the backend
    // appends both to the node's instruction set; it never overwrites.
    /** @param {boolean} approved @param {{id: string, node_id: string}} req */
    async function resolveInstructionProposal(approved, req) {
        if (!session || !req || activeDispatch?.cancelled) return;
        const run = activeDispatch;
        const feedback = (instructionProposalDrafts[req.id] || '').trim() || null;
        try {
            await api.resolveInstructionProposal(req.id, approved, feedback);
            if (activeDispatch === run) {
                instructionProposals = removePendingPrompt(instructionProposals, req);
            }
        } catch (e) { console.error('Failed to resolve instruction proposal:', e); }
    }

    // Answer a pending sudo password request. On approve, the password is
    // read from the input element ONCE and passed to the backend (delivered
    // only to the spawned `sudo -S` child's stdin); the input is cleared
    // immediately. On cancel, null is sent and the backend reports BLOCKED
    // to the agent. The password is never stored in reactive state.
    /** @param {boolean} approved @param {{id: string}} req @param {HTMLButtonElement} [button] */
    async function resolveSudoRequest(approved, req, button) {
        if (!session || !req || activeDispatch?.cancelled) return;
        const run = activeDispatch;
        const input = sudoInputEls[req.id];
        const password = approved ? (input?.value || '') : '';
        if (approved && !password) return;
        if (input) input.value = '';
        try {
            await api.resolveSudoRequest(req.id, approved ? password : null);
            if (activeDispatch === run) {
                sudoRequests = removePendingPrompt(sudoRequests, req);
            }
        } catch (e) { console.error('Failed to resolve sudo request:', e); }
        if (button) button.blur();
    }

    // The latest design document for a flow-progress node, if any.
    /** @param {string} nodeId */
    function planDocumentFor(nodeId) {
        return planDocuments.find(d => d.node_id === nodeId) || null;
    }


    function formatStats(stats) {
        if (!stats) return '';
        const tps = stats.tokens_per_sec?.toFixed(1) ?? '?';
        const secs = stats.elapsed_secs?.toFixed(1) ?? '?';
        // Internal servers don't report usage, so their counts are estimated.
        const est = stats.estimated ? ' (estimated)' : '';
        return `${stats.tokens ?? 0} tokens${est} · ${tps} tok/s · ${secs}s`;
    }

    async function newChat() {
        const token = ++tabLoadToken;
        tabLoading = true;
        try {
            await cancelActiveDispatch();
            if (token !== tabLoadToken) return;
            const created = await api.createSession('New Chat');
            chatTabs = [...chatTabs, created];
            if (token !== tabLoadToken) return;
            resetTabView();
            session = created;
            app.activeSession = created;
            activeTabId = created.id;
            activeServer = null;
            activeFlow = null;
            chatDisabledTools = new Set();
            chatForcedManualTools = new Set();
            messages = [];
            applyTabContext(created);
            scrollToBottom();
        } catch (e) { console.error(e); }
        finally { if (token === tabLoadToken) tabLoading = false; }
    }

    // Apply a tab's saved repo + branch context directly (no shared-state
    // round-trip, so a tab switch can never race with a user pick).
    async function applyTabContext(tab) {
        const token = ++repoApplyToken; // invalidate any in-flight application
        if (tab.repo) {
            await applyRepoSelection(tab.repo);
            if (token !== repoApplyToken) return; // a newer switch took over
            if (tab.repo.branch) activeBranch = tab.repo.branch;
            app.selectedRepo = { name: tab.repo.name, path: tab.repo.path };
            appliedRepoKey = tab.repo.name + '|' + (tab.repo.path || '');
        } else {
            activeRepo = null;
            branches = [];
            activeBranch = '';
            app.selectedRepo = null;
            appliedRepoKey = '';
        }
    }

    onMount(async () => {
        checkWhisper();
        whisperPoll = setInterval(checkWhisper, 5000);
        loadChatServers();
        api.getAgentCanvasSettings()
            .then(s => { if (s?.max_tool_calls_per_node) maxToolCalls = s.max_tool_calls_per_node >= 1000 ? 0 : s.max_tool_calls_per_node; })
            .catch(e => console.error(e));
        // Load the flow list so a restored session's flow id resolves to its name.
        loadChatFlows();
        try {
            // Restore exactly the tabs that were open when the app last closed
            const sessions = await api.listSessions();
            if (tabLoadToken !== 0 || activeDispatch) return;
            chatTabs = sessions;
            if (sessions.length > 0) {
                await switchTab(sessions[0]);
            }
        } catch (e) { console.error(e); }
    });

    onDestroy(() => {
        if (whisperPoll) clearInterval(whisperPoll);
        ++tabLoadToken;
        cancelActiveDispatch().then(cleanupListeners).catch(e => console.error(e));
        unlistenChunk?.();
        unlistenSpeechText?.();
        unlistenSpeechError?.();
        unlistenSpeechStatus?.();
        unlistenSpeechLevel?.();
    });
</script>

<svelte:window
    onclick={() => { pdfMenuFor = null; }}
    onkeydown={(e) => { if (e.key === 'Escape') { pdfMenuFor = null; if (pdfPreviewHtml) closePdfPreview(); if (imageViewer) closeImageViewer(); } }}
/>

<div class="chat-panel">
    <div class="chat-header">
        <div class="chat-tabs" bind:this={chatTabsEl} onwheel={tabsWheel}>
            {#each chatTabs as tab}
                <div class={["chat-tab", { "active": tab.id === activeTabId }]}>
                    <span
                        class={["tab-status-dot", { busy: tab.id === busyTabId }]}
                        title={tab.id === busyTabId ? 'Working…' : 'Idle'}
                    ></span>
                    {#if renamingTabId === tab.id}
                        <input type="text" class="tab-rename" bind:value={renameValue}
                            onkeydown={(e) => { if (e.key === 'Enter') commitRename(); if (e.key === 'Escape') renamingTabId = ''; }}
                            onblur={commitRename}
                            {@attach (element) => { element.focus(); }} />
                    {:else}
                        <button class="tab-label"
                            onclick={() => switchTab(tab)}
                            ondblclick={() => startRename(tab)}
                            oncontextmenu={(e) => { e.preventDefault(); startRename(tab); }}
                            title={tab.title + ' (double-click or right-click to rename)'}>
                            {tab.title || 'Chat'}
                        </button>
                    {/if}
                    <button class="tab-close" onclick={(e) => { e.stopPropagation(); closeTab(tab.id); }} title="Close tab">×</button>
                </div>
            {/each}
        </div>
        <button class="new-chat" onclick={newChat} title="Start a new chat">+ New Chat</button>
    </div>
    <div class="messages" bind:this={messagesEl} onscroll={onMessagesScroll} onclick={onMessagesClick}>
        {#each messages as msg, i}
            <div class="message {msg.role}">
                {#if msg.forwarded}
                    <span
                        class="was-forwarded-icon"
                        title={(msg.forwardedCount || 0) > 1
                            ? `Forwarded to ${msg.forwardedCount} chats: ${(msg.forwardedTo || []).join(', ')}`
                            : `Forwarded to: ${(msg.forwardedTo || []).join(', ') || 'another chat'}`}
                    >»</span>
                {/if}
                {#if msg.forwardedFrom}
                    <div class="forwarded-tag">From "{msg.forwardedFrom}"</div>
                {/if}
                {#if msg.role === 'assistant'}
                    <div class="content markdown">{@html renderMarkdown(msg.content)}</div>
                    {#if msg.imageIds?.length || msg.hadImages}
                        <div class="chat-image-strip">
                            {#if !msg.imageIds?.length && msg.hadImages}
                                <div class="chat-image-gone" title="Images are not shown after a restart for privacy and performance — only the last 50 per chat are kept, cleared when the chat is closed or deleted.">
                                    🖼 Images are not shown after a restart for privacy and performance — only the last 50 per chat are kept, cleared when the chat is closed or deleted.
                                </div>
                            {/if}
                            {#each msg.imageIds || [] as imageId (imageId)}
                                {@const entry = chatImages.get(imageId)}
                                {#if entry?.dataUrl}
                                    <button
                                        class="chat-image-thumb"
                                        title="View image full-size"
                                        onclick={() => openImageViewer(imageId)}
                                    >
                                        <img src={entry.dataUrl} alt="" loading="lazy" />
                                    </button>
                                {:else if entry}
                                    <div class="chat-image-thumb chat-image-loading">🖼</div>
                                {:else}
                                    <div class="chat-image-gone" title="Images are not shown after a restart for privacy and performance — only the last 50 per chat are kept, cleared when the chat is closed or deleted.">
                                        🖼 Images are not shown after a restart for privacy and performance — only the last 50 per chat are kept, cleared when the chat is closed or deleted.
                                    </div>
                                {/if}
                            {/each}
                            {#if msg.imageIds?.some(id => chatImages.get(id)?.visionSkipped)}
                                <div class="chat-image-vision-note">
                                    ⚠ Image shown, but the current model can't view images — it was not sent to the model.
                                </div>
                            {/if}
                        </div>
                    {/if}
                {:else}
                    <div class="content">{msg.content}</div>
                {/if}
                {#if msg.forwardedFrom}
                    <button
                        class="send-to-agent-btn"
                        title="Send this forwarded message to the agent"
                        disabled={sending || dispatching}
                        onclick={() => sendForwardedToAgent(msg)}
                    >▶ Send to agent</button>
                {/if}
                {#if msg.role === 'user' || msg.role === 'assistant'}
                    <button
                        class="delete-btn"
                        title="Delete this message"
                        disabled={sending}
                        onclick={() => deleteMessage(msg)}
                    >🗑</button>
                    <button
                        class="forward-btn"
                        title="Forward this message to another chat"
                        disabled={sending}
                        onclick={() => startForward(msg)}
                    >{msg.role === 'user' ? '⮐' : '⮑'}</button>
                    {#if msg.role === 'user'}
                        <button
                            class="resend-btn"
                            title="Resend this prompt"
                            disabled={sending}
                            onclick={() => resendMessage(msg.content)}
                        >↻</button>
                    {/if}
                {/if}
                {#if msg.role === 'assistant'}
                    <button
                        class="export-pdf-btn"
                        title="Export this response as a PDF"
                        disabled={pdfBusy}
                        onclick={(e) => { e.stopPropagation(); togglePdfMenu(msg); }}
                    >⬇</button>
                    {#if pdfMenuFor === msg}
                        <div class="pdf-menu" role="menu" tabindex="-1" onclick={(e) => e.stopPropagation()}
                            onkeydown={(e) => e.stopPropagation()}>
                            <button type="button" role="menuitem" class="pdf-menu-item" onclick={() => { pdfMenuFor = null; previewPdf(msg); }}>👁 Preview PDF</button>
                            <button type="button" role="menuitem" class="pdf-menu-item" onclick={() => { pdfMenuFor = null; downloadPdf(msg); }}>⬇ Download PDF</button>
                        </div>
                    {/if}
                {/if}
                {#if forwardingMsg?.index === i}
                    <div class="forward-picker">
                        <span class="forward-picker-label">Forward to:</span>
                        <select bind:value={forwardTargetId}>
                            <option value="">Choose a chat…</option>
                            <option value="__new__">New chat</option>
                            {#each chatTabs.filter(t => t.id !== activeTabId) as tab (tab.id)}
                                <option value={tab.id}>{tab.title || 'Chat'}</option>
                            {/each}
                        </select>
                        <button
                            class="forward-picker-go"
                            disabled={!forwardTargetId}
                            onclick={confirmForward}
                        >Forward</button>
                        <button class="forward-picker-cancel" onclick={cancelForward}>✕</button>
                    </div>
                {/if}
            </div>
        {/each}
        <CoverageDecisionCards requests={coverageRequests} accepted={coverageAccepted}
            onDecision={decideCoverage} />
        {#if flowSteps.length || flowNarration.length || toolLimitPrompts.length || planQuestionRequests.length || planApprovalRequests.length || planFeedbackRequests.length || userConfirmationRequests.length || instructionProposals.length || sudoRequests.length}
            <div class={["flow-progress", { "collapsed": flowComplete && !flowProgressExpanded }]}>
                <button
                    class={["flow-progress-title", { "clickable": flowComplete }]}
                    onclick={() => { if (flowComplete) flowProgressExpanded = !flowProgressExpanded; }}
                >
                    ⧉ {flowComplete ? 'Flow results' : 'Flow progress'}
                    {#if flowComplete}
                        <span class="flow-progress-toggle">{flowProgressExpanded ? '▾' : '▸'}</span>
                    {/if}
                </button>
                {#if !flowComplete || flowProgressExpanded}
                    {#snippet progressNode(st)}
                        {const narrationForStep = $derived(flowNarration.filter(l => l.node_id === st.node_id))}

                        <div class="flow-section">
                            <button
                                class="flow-section-header"
                                onclick={() => { collapsedSections[st.node_id] = !collapsedSections[st.node_id]; }}
                            >
                                {#if st.status === 'done'}<span class="flow-step-check">●</span>
                                {:else if st.status === 'running'}<span class="flow-step-spinner">◌</span>
                                {:else}<span class="flow-step-pending">○</span>{/if}
                                <span class="flow-step-label">{st.node_label}</span>
                                <span class="flow-step-type">{st.node_type}</span>
                                {#if st.agent === 'subagent'}
                                    <span class="flow-step-subagent">🤖 subagent · ⛏ {maxToolCalls} tool rounds</span>
                                {/if}
                                <span class="flow-section-toggle">{collapsedSections[st.node_id] ? '▸' : '▾'}</span>
                            </button>
                            {#if !collapsedSections[st.node_id] || toolLimitPrompts.some(p => p.node_id === st.node_id) || toolApprovals.some(p => p.node_id === st.node_id) || planQuestions?.node_id === st.node_id || planApprovalRequests.some(p => p.node_id === st.node_id) || planFeedbackRequests.some(p => p.node_id === st.node_id) || userConfirmationRequests.some(p => p.node_id === st.node_id) || instructionProposals.some(p => p.node_id === st.node_id) || sudoRequests.some(p => p.node_id === st.node_id) || parallelBranches(flowSteps, st.node_id).some(branchNeedsInput)}
                                {#if st.response}
                                    <div class="flow-step-response markdown">{@html renderMarkdown(st.response)}</div>
                                {/if}
                                {#each narrationForStep as line, li}
                                    {#if line.kind === 'image' && line.image_id}
                                        {@const imageId = line.image_id}
                                        {@const entry = chatImages.get(imageId)}
                                        {#if entry?.dataUrl}
                                            <div class="chat-image-strip flow-inline-image">
                                                <button
                                                    class="chat-image-thumb"
                                                    title="View image full-size"
                                                    onclick={() => openImageViewer(imageId)}
                                                >
                                                    <img src={entry.dataUrl} alt="" loading="lazy" />
                                                </button>
                                                {#if entry.visionSkipped}
                                                    <div class="chat-image-vision-note">
                                                        ⚠ Image shown, but the current model can't view images — it was not sent to the model.
                                                    </div>
                                                {/if}
                                            </div>
                                        {/if}
                                    {:else}
                                    <div class={line.kind === 'brief' ? 'flow-brief-card' : line.kind === 'loop-warning' ? 'flow-loop-warning' : 'flow-narration'}>
                                        {#if line.kind === 'brief'}
                                            {@html renderMarkdown(line.message.replace(/^(Worker brief|Split brief) for "[^"]*": /, ''))}
                                        {:else}
                                            {@html renderMarkdown(line.message)}
                                        {/if}
                                        {#if li === narrationForStep.length - 1 && st.status === 'running'}<span class="flow-narration-dots" aria-hidden="true"></span>{/if}
                                    </div>
                                    {/if}
                                {/each}
                                {#each toolLimitPrompts.filter(prompt => prompt.node_id === st.node_id) as toolLimitPrompt (toolLimitPrompt.id || toolLimitPrompt.node_id)}
                                    <div class="tool-limit-prompt">
                                        <div class="tool-limit-text">
                                            Step "{toolLimitPrompt.node_label}" hit its tool-call limit
                                            ({toolLimitPrompt.limit} rounds). Extend or end the step?
                                            <span class="tool-limit-hint">(This can be adjusted via the settings gear in the top right.)</span>
                                        </div>
                                        <div class="tool-limit-buttons">
                                            <button class="tool-limit-btn" onclick={() => resolveToolLimit(false, toolLimitPrompt)}>End step</button>
                                            <button class="tool-limit-btn tool-limit-extend" onclick={() => resolveToolLimit(true, toolLimitPrompt)}>+ Extend {toolLimitPrompt.limit}</button>
                                        </div>
                                    </div>
                                {/each}
                                {#each toolApprovals.filter(prompt => prompt.node_id === st.node_id) as toolApproval (toolApproval.id)}
                                    <div class="tool-approval-prompt">
                                        <div class="tool-approval-text">
                                            <strong>{st.node_label}</strong> wants to {toolApproval.summary || toolApproval.name}
                                        </div>
                                        <div class="tool-limit-buttons">
                                            <button class="tool-limit-btn" onclick={() => resolveToolApproval(false, toolApproval)}>Deny</button>
                                            <button class="tool-limit-btn tool-limit-extend" onclick={() => resolveToolApproval(true, toolApproval)}>Approve</button>
                                        </div>
                                    </div>
                                {/each}
                                {#if planQuestions && planQuestions.node_id === st.node_id}
                                    <div class="plan-questions-card">
                                        <div class="plan-questions-header">📋 {planQuestions.node_label} — the agent has questions</div>
                                        {#each planQuestions.questions as q, i}
                                            <div class="plan-question-text">{q.question}</div>
                                            <div class="plan-options">
                                                {#each q.options || [] as option, oi}
                                                    <button
                                                        class={["plan-option-btn", { "plan-option-selected": planAnswers[`${planQuestions.id}:${i}`] === option }]}
                                                        onclick={() => selectPlanOption(i, option)}
                                                    >{option}{#if q.recommended === oi}<span class="plan-recommended-badge">recommended</span>{/if}</button>
                                                {/each}
                                            </div>
                                            <input
                                                class="plan-custom-input"
                                                placeholder="Or type a custom answer..."
                                                value={planAnswers[`${planQuestions.id}:${i}`] || ''}
                                                oninput={(e) => { planAnswers = { ...planAnswers, [`${planQuestions.id}:${i}`]: e.currentTarget.value }; }}
                                                onkeydown={(e) => { if (e.key === 'Enter' && planAnswers[`${planQuestions.id}:${i}`]?.trim()) submitPlanAnswers(); }}
                                            />
                                        {/each}
                                        <div class="plan-submit-row">
                                            <button
                                                class="plan-submit-btn"
                                                disabled={!planQuestions.questions.every((_, i) => planAnswers[`${planQuestions.id}:${i}`]?.trim())}
                                                onclick={submitPlanAnswers}
                                            >Submit answers</button>
                                        </div>
                                    </div>
                                {/if}
                                {@render planDesignPanel(st.node_id)}
                                {@render userConfirmationPanel(st.node_id)}
                                {@render instructionProposalPanel(st.node_id)}
                                {@render sudoRequestPanel(st.node_id)}
                                {@render progressBranches(st.node_id)}
                            {/if}
                        </div>
                    {/snippet}
                    {#snippet userConfirmationPanel(/** @type {string} */ nodeId)}
                        {const confirmation = $derived(userConfirmationRequests.find(r => r.node_id === nodeId) || null)}
                        {#if confirmation}
                            <div class="plan-approval-row user-confirmation-row">
                                <div class="plan-approval-message">🙋 {confirmation.node_label || 'Agent'} needs your confirmation: {confirmation.message || 'The agent needs you to confirm what it observed.'}</div>
                                <textarea
                                    class="plan-feedback-input"
                                    placeholder="Optional correction or redirect..."
                                    rows="2"
                                    value={userConfirmationDrafts[confirmation.id] || ''}
                                    oninput={(e) => { userConfirmationDrafts = { ...userConfirmationDrafts, [confirmation.id]: e.currentTarget.value }; }}
                                ></textarea>
                                <div class="plan-approval-buttons">
                                    <button class="plan-submit-btn" onclick={() => resolveUserConfirmation(true, confirmation)}>Yes, that's it</button>
                                    <button class="plan-submit-btn plan-reject-btn" onclick={() => resolveUserConfirmation(false, confirmation)}>Not quite — feedback</button>
                                </div>
                            </div>
                        {/if}
                    {/snippet}
                    {#snippet sudoRequestPanel(/** @type {string} */ nodeId)}
                        {const sudo = $derived(sudoRequests.find(r => (r.node_id || '') === nodeId) || null)}
                        {#if sudo}
                            <div class="plan-approval-row sudo-request-row">
                                <div class="plan-approval-message">🔑 sudo permission required</div>
                                <code class="sudo-command">{sudo.command || '(no command)'}</code>
                                <div class="sudo-hint">Type your password to run this command once with sudo. It is sent only to the command — never shown to the agent or stored.</div>
                                <input
                                    type="password"
                                    class="plan-feedback-input sudo-password-input"
                                    placeholder="Password..."
                                    autocomplete="off"
                                    bind:this={sudoInputEls[sudo.id]}
                                    onkeydown={(e) => { if (e.key === 'Enter' && (sudoInputEls[sudo.id]?.value || '')) resolveSudoRequest(true, sudo); }}
                                />
                                <div class="plan-approval-buttons">
                                    <button class="plan-submit-btn" onclick={(e) => resolveSudoRequest(true, sudo, e.currentTarget)}>Approve</button>
                                    <button class="plan-submit-btn plan-reject-btn" onclick={() => resolveSudoRequest(false, sudo)}>Cancel</button>
                                </div>
                            </div>
                        {/if}
                    {/snippet}
                    {#snippet instructionProposalPanel(/** @type {string} */ nodeId)}
                        {const proposal = $derived(instructionProposals.find(r => r.node_id === nodeId) || null)}
                        {#if proposal}
                            <div class="plan-approval-row instruction-proposal-row">
                                <div class="plan-approval-message">📌 {proposal.node_label || 'Agent'} wants to append a lesson to the instruction set{proposal.target_node_id && proposal.target_node_id !== proposal.node_id ? ` of node "${proposal.target_node_label || proposal.target_node_id}"` : ''}:</div>
                                <div class="instruction-proposal-addition">{proposal.addition || '(no text)'}</div>
                                {#if proposal.reason}
                                    <div class="instruction-proposal-reason">Why: {proposal.reason}</div>
                                {/if}
                                <textarea
                                    class="plan-feedback-input"
                                    placeholder="Optional: add your own text to append alongside this..."
                                    rows="2"
                                    value={instructionProposalDrafts[proposal.id] || ''}
                                    oninput={(e) => { instructionProposalDrafts = { ...instructionProposalDrafts, [proposal.id]: e.currentTarget.value }; }}
                                ></textarea>
                                <div class="plan-approval-buttons">
                                    <button class="plan-submit-btn" onclick={() => resolveInstructionProposal(true, proposal)}>Approve — append it</button>
                                    <button class="plan-submit-btn plan-reject-btn" onclick={() => resolveInstructionProposal(false, proposal)}>Reject</button>
                                </div>
                            </div>
                        {/if}
                    {/snippet}
                    {#snippet planDesignPanel(/** @type {string} */ nodeId)}
                        {const doc = $derived(planDocumentFor(nodeId))}
                        {const approval = $derived(planApprovalRequests.find(r => r.node_id === nodeId) || null)}
                        {const feedback = $derived(planFeedbackRequests.find(r => r.node_id === nodeId) || null)}
                        {const approved = $derived(approvedPlanNodes.has(nodeId))}
                        {const revising = $derived(planRevisingNodes.has(nodeId))}
                        {const label = $derived(doc?.node_label || approval?.node_label || feedback?.node_label || 'Design')}
                        {#if doc || approval || feedback || approved || revising}
                            <div class="plan-document-card">
                                <button
                                    class="plan-document-header"
                                    onclick={() => { planDocCollapsed = { ...planDocCollapsed, [nodeId]: !planDocCollapsed[nodeId] }; }}
                                >
                                    📐 {label} — design document
                                    {#if approved}<span class="plan-approved-badge">Design approved</span>{/if}
                                    <span class="plan-section-toggle">{planDocCollapsed[nodeId] ? '▸' : '▾'}</span>
                                </button>
                                {#if !planDocCollapsed[nodeId]}
                                    {#if revising && !doc}
                                        <div class="plan-revising-status">◌ Taking feedback and improving the design…</div>
                                    {:else if doc}
                                        <div class="plan-document-round">Round {doc.round} · {doc.state === 'awaiting_approval' ? 'awaiting approval' : doc.state}</div>
                                        <div class="plan-document-body markdown">{@html renderMarkdown(doc.document || '')}</div>
                                    {/if}
                                    {#if feedback && !approval}
                                        <div class="plan-feedback-row">
                                            <textarea
                                                class="plan-feedback-input"
                                                placeholder="Feedback for the next revision..."
                                                rows="3"
                                                value={planFeedbackDrafts[feedback.id] || ''}
                                                oninput={(e) => { planFeedbackDrafts = { ...planFeedbackDrafts, [feedback.id]: e.currentTarget.value }; }}
                                            ></textarea>
                                            <button
                                                class="plan-submit-btn"
                                                disabled={!(planFeedbackDrafts[feedback.id] || '').trim()}
                                                onclick={() => submitPlanFeedback(feedback)}
                                            >Send feedback</button>
                                        </div>
                                    {/if}
                                    {#if approval}
                                        <div class="plan-approval-row">
                                            <div class="plan-approval-message">{approval.message || 'The agent proposes the design is complete — approve it, or send feedback for another revision.'}</div>
                                            <textarea
                                                class="plan-feedback-input"
                                                placeholder="Optional feedback for the next revision..."
                                                rows="2"
                                                value={planRejectDrafts[approval.id] || ''}
                                                oninput={(e) => { planRejectDrafts = { ...planRejectDrafts, [approval.id]: e.currentTarget.value }; }}
                                            ></textarea>
                                            <div class="plan-approval-buttons">
                                                <button class="plan-submit-btn" onclick={() => resolvePlanDesign(true, approval)}>Approve</button>
                                                <button class="plan-submit-btn plan-reject-btn" onclick={() => resolvePlanDesign(false, approval)}>Send feedback</button>
                                            </div>
                                        </div>
                                    {/if}
                                {/if}
                            </div>
                        {/if}
                    {/snippet}
                    {#snippet progressBranches(parentId)}
                        {const branches = $derived(parallelBranches(flowSteps, parentId))}
                        {#if branches.length}
                            <div class="flow-parallel-group">
                                <div class="flow-parallel-header">⫸ {branches.length} parallel branches</div>
                                {#each branches as branch, branchIndex (branch.id)}
                                    {const key = $derived(`branch:${parentId}:${branch.id}`)}
                                    <div class="flow-parallel-branch">
                                        <button class="flow-section-header" onclick={() => { collapsedSections[key] = !collapsedSections[key]; }}>
                                            {#if branch.status === 'done'}<span class="flow-step-check">●</span>
                                            {:else if branch.status === 'running'}<span class="flow-step-spinner">◌</span>
                                            {:else}<span class="flow-step-pending">○</span>{/if}
                                            <span class="flow-step-label">Parallel group {branchIndex + 1}</span>
                                            <span class="flow-section-toggle">{collapsedSections[key] ? '▸' : '▾'}</span>
                                        </button>
                                        {#if !collapsedSections[key] || branchNeedsInput(branch)}
                                            <div class="flow-parallel-branch-content">
                                                {#each branch.steps as child (child.node_id)}
                                                    {@render progressNode(child)}
                                                {/each}
                                            </div>
                                        {/if}
                                    </div>
                                {/each}
                            </div>
                        {/if}
                    {/snippet}
                    {#each flowSteps.filter(st => !st.parallel_group) as st (st.node_id)}
                        {@render progressNode(st)}
                    {/each}
                    {#if planQuestions && !flowSteps.some(st => st.node_id === planQuestions.node_id)}
                        <div class="plan-questions-card">
                            <div class="plan-questions-header">📋 {planQuestions.node_label} — the agent has questions</div>
                            {#each planQuestions.questions as q, i}
                                <div class="plan-question-text">{q.question}</div>
                                <div class="plan-options">
                                    {#each q.options || [] as option, oi}
                                        <button
                                            class={["plan-option-btn", { "plan-option-selected": planAnswers[`${planQuestions.id}:${i}`] === option }]}
                                            onclick={() => selectPlanOption(i, option)}
                                        >{option}{#if q.recommended === oi}<span class="plan-recommended-badge">recommended</span>{/if}</button>
                                    {/each}
                                </div>
                                <input
                                    class="plan-custom-input"
                                    placeholder="Or type a custom answer..."
                                    value={planAnswers[`${planQuestions.id}:${i}`] || ''}
                                    oninput={(e) => { planAnswers = { ...planAnswers, [`${planQuestions.id}:${i}`]: e.currentTarget.value }; }}
                                    onkeydown={(e) => { if (e.key === 'Enter' && planAnswers[`${planQuestions.id}:${i}`]?.trim()) submitPlanAnswers(); }}
                                />
                            {/each}
                            <div class="plan-submit-row">
                                <button
                                    class="plan-submit-btn"
                                    disabled={!planQuestions.questions.every((_, i) => planAnswers[`${planQuestions.id}:${i}`]?.trim())}
                                    onclick={submitPlanAnswers}
                                >Submit answers</button>
                            </div>
                        </div>
                    {/if}
                    {#if planApprovalRequests.some(r => !flowSteps.some(st => st.node_id === r.node_id)) || planFeedbackRequests.some(r => !flowSteps.some(st => st.node_id === r.node_id)) || planDocuments.some(d => !flowSteps.some(st => st.node_id === d.node_id)) || [...planRevisingNodes].some(id => !flowSteps.some(st => st.node_id === id)) || userConfirmationRequests.some(r => !flowSteps.some(st => st.node_id === r.node_id)) || instructionProposals.some(r => !flowSteps.some(st => st.node_id === r.node_id)) || sudoRequests.some(r => !flowSteps.some(st => st.node_id === r.node_id))}
                        {#each planDocuments.filter(d => !flowSteps.some(st => st.node_id === d.node_id)) as doc (doc.node_id)}
                            {@render planDesignPanel(doc.node_id)}
                        {/each}
                        {#each [...planRevisingNodes].filter(id => !flowSteps.some(st => st.node_id === id) && !planDocuments.some(d => d.node_id === id)) as nodeId (nodeId)}
                            {@render planDesignPanel(nodeId)}
                        {/each}
                        {#each planApprovalRequests.filter(r => !flowSteps.some(st => st.node_id === r.node_id)) as approval (approval.id)}
                            {@render planDesignPanel(approval.node_id)}
                        {/each}
                        {#each planFeedbackRequests.filter(r => !flowSteps.some(st => st.node_id === r.node_id)) as feedback (feedback.id)}
                            {@render planDesignPanel(feedback.node_id)}
                        {/each}
                        {#each userConfirmationRequests.filter(r => !flowSteps.some(st => st.node_id === r.node_id)) as confirmation (confirmation.id)}
                            {@render userConfirmationPanel(confirmation.node_id)}
                        {/each}
                        {#each instructionProposals.filter(r => !flowSteps.some(st => st.node_id === r.node_id)) as proposal (proposal.id)}
                            {@render instructionProposalPanel(proposal.node_id)}
                        {/each}
                        {#each sudoRequests.filter(r => !flowSteps.some(st => st.node_id === r.node_id)) as sudo (sudo.id)}
                            {@render sudoRequestPanel(sudo.node_id || '')}
                        {/each}
                    {/if}
                    {#each toolLimitPrompts.filter(prompt => !flowSteps.some(st => st.node_id === prompt.node_id)) as prompt (prompt.id || prompt.node_id)}
                        <div class="tool-limit-prompt">
                            <div class="tool-limit-text">{prompt.node_label || 'Step'} hit its tool-call limit ({prompt.limit} rounds).</div>
                            <div class="tool-limit-buttons">
                                <button class="tool-limit-btn" onclick={() => resolveToolLimit(false, prompt)}>End step</button>
                                <button class="tool-limit-btn tool-limit-extend" onclick={() => resolveToolLimit(true, prompt)}>+ Extend {prompt.limit}</button>
                            </div>
                        </div>
                    {/each}
                    {#each toolApprovals.filter(prompt => !flowSteps.some(st => st.node_id === prompt.node_id)) as toolApproval (toolApproval.id)}
                        <div class="tool-approval-prompt">
                            <div class="tool-approval-text">
                                <strong>{toolApproval.node_label || 'The agent'}</strong> wants to {toolApproval.summary || toolApproval.name}
                            </div>
                            <div class="tool-limit-buttons">
                                <button class="tool-limit-btn" onclick={() => resolveToolApproval(false, toolApproval)}>Deny</button>
                                <button class="tool-limit-btn tool-limit-extend" onclick={() => resolveToolApproval(true, toolApproval)}>Approve</button>
                            </div>
                        </div>
                    {/each}
                    {const orphanNarration = $derived(flowNarration.filter(l => !l.node_id || !flowSteps.some(st => st.node_id === l.node_id)))}
                    {#each orphanNarration as line, li}
                        <div class={line.kind === 'brief' ? 'flow-brief-card' : line.kind === 'loop-warning' ? 'flow-loop-warning' : 'flow-narration'}>
                            {#if line.kind === 'brief'}
                                {@html renderMarkdown(line.message.replace(/^(Worker brief|Split brief) for "[^"]*": /, ''))}
                            {:else}
                                {@html renderMarkdown(line.message)}
                            {/if}
                            {#if li === orphanNarration.length - 1}<span class="flow-narration-dots" aria-hidden="true"></span>{/if}
                        </div>
                    {/each}
                    {#if flowComplete}
                        <div class="flow-complete">{flowOutcome === 'Flow complete' ? '●' : '⚠'} {flowOutcome}</div>
                    {/if}
                {/if}
            </div>
        {/if}
        {#if chatToolActivity.length}
            <!-- Regular-chat tool activity: shown while the turn runs; the
                 finished reply's image strip carries the thumbnails. -->
            <div class="chat-tool-activity">
                {#each chatToolActivity as line, li (li)}
                    <div class="chat-tool-activity-line">{line.message}</div>
                {/each}
            </div>
        {/if}
        {#if streamingContent}
            <div class="message assistant">
                <div class="content markdown">{@html renderMarkdown(streamingContent)}<span class="cursor">▊</span></div>
            </div>
        {:else if sending && !flowSteps.length}
            <div class="message assistant">
                <div class="content thinking">Thinking...</div>
            </div>
        {/if}
        {#if !flowSteps.length && !flowNarration.length && !toolLimitPrompts.length && !planQuestionRequests.length && !planApprovalRequests.length && !planFeedbackRequests.length}
            {#each userConfirmationRequests.filter(r => !r.node_id) as confirmation (confirmation.id)}
                {@render userConfirmationPanel(confirmation.node_id)}
            {/each}
            {#each instructionProposals.filter(r => !r.node_id) as proposal (proposal.id)}
                {@render instructionProposalPanel(proposal.node_id)}
            {/each}
            {#each toolApprovals as toolApproval (toolApproval.id)}
            <div class="tool-approval-prompt">
                <div class="tool-approval-text">
                    <strong>The agent</strong> wants to {toolApproval.summary || toolApproval.name}
                </div>
                <div class="tool-limit-buttons">
                    <button class="tool-limit-btn" onclick={() => resolveToolApproval(false, toolApproval)}>Deny</button>
                    <button class="tool-limit-btn tool-limit-extend" onclick={() => resolveToolApproval(true, toolApproval)}>Approve</button>
                </div>
            </div>
            {/each}
        {/if}
        {#if toolConflict}
            <div class="tool-conflict-prompt">
                <div class="tool-conflict-text">
                    ⚠ This flow needs tools that are turned off for this chat:
                    {#each toolConflict.tools as t}
                        <div class="tool-conflict-row">
                            <strong>{t.name}</strong>
                            {#if t.nodes.length}<span class="tool-conflict-nodes">needed by {t.nodes.join(', ')}</span>{/if}
                            <span class="tool-conflict-where">{chatDisabledTools.has(t.name) ? 'disabled in this chat' : 'disabled in global settings'}</span>
                        </div>
                    {/each}
                    <div class="tool-conflict-hint">The agent won't be able to use them — results may not happen as expected. Enable them via the 🧰 selector or Settings → Allowed Tools, or send anyway.</div>
                </div>
                <div class="tool-limit-buttons">
                    <button class="tool-limit-btn" onclick={cancelToolConflict}>Cancel</button>
                    <button class="tool-limit-btn tool-conflict-accept" onclick={acceptToolConflict}>I understand, send</button>
                </div>
            </div>
        {/if}
        {#if !pinnedToBottom}
            <button class="scroll-to-bottom" onclick={smoothScrollToBottom} title="Scroll to bottom">
                ↓ Scroll to bottom
            </button>
        {/if}
    </div>
    {#if sending && liveStats}
        <div class="stats-bar live">{formatStats(liveStats)}</div>
    {:else if lastResponseStats}
        <div class="stats-bar">{formatStats(lastResponseStats)}</div>
    {/if}
    <div class="repo-context-bar">
        <div class="repo-picker-wrap">
            <button class="repo-chip" onclick={() => { repoPickerOpen = !repoPickerOpen; branchPickerOpen = false; flowPickerOpen = false; toolPickerOpen = false; chatToolPickerOpen = false; }} title="Switch repository">
                {activeRepo ? '⌂ ' + activeRepo.name : '⌂ Select repository'} <span class="chip-arrow">▾</span>
            </button>
            {#if repoPickerOpen}
                <div class="repo-dropdown">
                    {#each localRepos as repo}
                        <button class={["repo-option", { "active": activeRepo?.name === repo.name }]}
                            onclick={() => { selectRepo(repo); persistUserRepoPick(repo); }}>
                            {repo.name}
                        </button>
                    {/each}
                    {#if localRepos.length === 0}
                        <div class="repo-option empty">No local repos found</div>
                    {/if}
                </div>
            {/if}
        </div>
        {#if activeRepo}
            <div class="branch-picker-wrap">
                <button class="repo-chip branch" onclick={() => { branchPickerOpen = !branchPickerOpen; repoPickerOpen = false; flowPickerOpen = false; toolPickerOpen = false; chatToolPickerOpen = false; if (!branchPickerOpen) { newBranchMode = false; newBranchName = ''; newBranchBase = ''; showRemoteList = false; } }} title="Switch branch" disabled={repoBranchLoading}>
                    {repoBranchLoading ? '...' : '⎇ ' + (activeBranch || '?')} <span class="chip-arrow">▾</span>
                </button>
                {#if branchPickerOpen}
                    <div class="repo-dropdown">
                        <div class="branch-list-label">Local branches</div>
                        {#each branches as branch}
                            {const isCurrent = $derived(branch === activeBranch)}
                            <div class={["branch-row", { "active": isCurrent }]}>
                                <button class={["repo-option branch-select", { "active": isCurrent }]}
                                    onclick={() => selectBranch(branch)}
                                    title={isCurrent ? 'Current branch' : 'Checkout ' + branch}>
                                    {branch}
                                </button>
                                {#if !isCurrent}
                                    <button class="branch-delete" title="Delete branch"
                                        onclick={(e) => { e.stopPropagation(); deleteBranch(branch); }}>
                                        🗑
                                    </button>
                                {/if}
                            </div>
                        {/each}
                        {#if branches.length === 0}
                            <div class="repo-option empty">No local branches</div>
                        {/if}
                        {#if newBranchMode}
                            <div class="new-branch-row">
                                <input type="text" bind:value={newBranchName} placeholder="new-branch-name"
                                    onkeydown={(e) => { if (e.key === 'Enter') createBranch(); if (e.key === 'Escape') { newBranchMode = false; newBranchName = ''; } }}
                                    {@attach (element) => { element.focus(); }} />
                                <button class="repo-option create" onclick={createBranch} disabled={!newBranchName.trim()}>Create</button>
                            </div>
                            <button class="branch-base-toggle" onclick={toggleRemoteList}>
                                {showRemoteList ? '▾' : '▸'} Base: {newBranchBase || activeBranch || 'HEAD'}
                            </button>
                            {#if showRemoteList}
                                <div class="branch-base-list">
                                    <button class={["repo-option base-option", { "active": newBranchBase === activeBranch }]}
                                        onclick={() => { newBranchBase = activeBranch; showRemoteList = false; }}>
                                        {activeBranch || 'HEAD'} (current)
                                    </button>
                                    {#each branches as b}
                                        {#if b !== activeBranch}
                                            <button class={["repo-option base-option", { "active": newBranchBase === b }]}
                                                onclick={() => { newBranchBase = b; showRemoteList = false; }}>
                                                {b}
                                            </button>
                                        {/if}
                                    {/each}
                                    {#each remoteBranches as rb}
                                        <button class={["repo-option base-option remote", { "active": newBranchBase === rb }]}
                                            onclick={() => { newBranchBase = rb; showRemoteList = false; }}
                                            title="Create from remote branch">
                                            {rb}
                                        </button>
                                    {/each}
                                </div>
                            {/if}
                        {:else}
                            <button class="repo-option create" onclick={startNewBranch}>+ New branch...</button>
                        {/if}
                    </div>
                {/if}
            </div>
        {/if}
        <div class="server-picker-wrap">
            <button disabled={dispatching || tabLoading} class="repo-chip server" onclick={toggleServerPicker} title="Choose which AI server this chat talks to">
                {activeServer ? '✦ ' + (customNames[activeServer] || activeServer) : '✦ ' + (defaultServer ? 'Default: ' + defaultServer : 'Default: not set')} <span class="chip-arrow">▾</span>
            </button>
            {#if serverPickerOpen}
                <div class="repo-dropdown">
                    <button class={["repo-option", { "active": activeServer === null }]}
                        onclick={() => selectChatServer(null)}
                        title={defaultServer ? 'Route to the default server set in Settings' : 'No default server set — pick one in Settings'}>
                        {defaultServer ? 'Default: ' + defaultServer : 'Default: not set'}
                    </button>
                    <div class="repo-section-label">Internal</div>
                    {#each internalServers as server}
                        <button class={["repo-option", { "active": activeServer === server.name }]}
                            onclick={() => selectChatServer(server.name)}
                            title={server.running ? serverLabel(server) + ' is running' : serverLabel(server) + ' is not running'}>
                            {serverLabel(server)}{#if !server.running} <span class="server-offline">●</span>{/if}
                        </button>
                    {/each}
                    <div class="repo-section-label">External</div>
                    {#each externalServers as server}
                        <button class={["repo-option", { "active": activeServer === server.name }]}
                            onclick={() => selectChatServer(server.name)}
                            title={server.running ? serverLabel(server) + ' is running' : serverLabel(server) + ' is not running'}>
                            {serverLabel(server)}{#if !server.running} <span class="server-offline">●</span>{/if}
                        </button>
                    {/each}
                    {#if chatServers.length === 0}
                        <div class="repo-option empty">No servers found</div>
                    {/if}
                </div>
            {/if}
        </div>
        <div class="flow-picker-wrap">
            <button disabled={dispatching || tabLoading} class="repo-chip flow" onclick={toggleFlowPicker} title="Route this chat's messages through a flow">
                {activeFlow ? '⧉ ' + (activeFlowName() || 'Flow') : '⧉ No flow'} <span class="chip-arrow">▾</span>
            </button>
            {#if flowPickerOpen}
                <div class="repo-dropdown">
                    <button class={["repo-option", { "active": activeFlow === null }]}
                        onclick={() => selectChatFlow(null)}
                        title="Send messages directly to the AI server">
                        No flow
                    </button>
                    {#each chatFlows.filter(f => f.valid) as flow}
                        <button class={["repo-option", { "active": activeFlow === flow.id }]}
                            onclick={() => selectChatFlow(flow)}
                            title={'Route messages through the "' + flow.name + '" flow'}>
                            {flow.name}
                        </button>
                    {/each}
                    {#if chatFlows.length === 0}
                        <div class="repo-option empty">No flows found</div>
                    {:else if !chatFlows.some(f => f.valid)}
                        <div class="repo-option empty">No validated flows — run Test in the canvas first</div>
                    {/if}
                </div>
            {/if}
        </div>
        <div class="tool-picker-wrap">
            <button class="repo-chip tools" onclick={toggleToolPicker} title="Max tool-call rounds per flow node (you can still extend mid-run)">
                ⛏ {toolRoundsLabel()} <span class="chip-arrow">▾</span>
            </button>
            {#if toolPickerOpen}
                <div class="repo-dropdown">
                    {#each TOOL_ROUND_OPTIONS as opt}
                        <button class={["repo-option", { "active": maxToolCalls === opt }]}
                            onclick={() => selectToolRounds(opt)}
                            title={opt === 0 ? 'No per-node tool-call limit' : 'Up to ' + opt + ' tool rounds per node'}>
                            {opt === 0 ? '∞ Unlimited' : opt + ' rounds'}
                        </button>
                    {/each}
                </div>
            {/if}
        </div>
    </div>
    <div class="input-area">
        <div class="editor-toolbar">
            <button class="toolbar-btn" title="Bullet list" onclick={() => insertMd('bullet')}>&#x2022;</button>
            <button class="toolbar-btn" title="Numbered list" onclick={() => insertMd('numbered')}>1.</button>
            <button class="toolbar-btn" title="Bold" onclick={() => insertMd('bold')}><b>B</b></button>
            <button class="toolbar-btn" title="Italic" onclick={() => insertMd('italic')}><i>I</i></button>
            <button class="toolbar-btn" title="Inline code" onclick={() => insertMd('code')}>&lt;/&gt;</button>
            <div style="position: relative;">
                <button class="toolbar-btn" title="Code block" onclick={() => showLangPicker = !showLangPicker}>{`{ }`}</button>
                {#if showLangPicker}
                    <div class="lang-picker">
                        {#each codeLanguages as lang}
                            <button class="lang-option" onclick={() => {
                                tiptapEditor?.chain().focus().insertContent({ type: 'codeBlock', attrs: { language: lang === 'plaintext' ? null : lang } }).run();
                                showLangPicker = false;
                            }}>{lang}</button>
                        {/each}
                    </div>
                {/if}
            </div>
            <button class="toolbar-btn" title="Table" onclick={() => tiptapEditor?.chain().focus().insertTable({ rows: 3, cols: 3, withHeaderRow: true }).run()}>⊞</button>
            <button class="toolbar-btn" title="Heading" onclick={() => insertMd('heading')}>H</button>
            <button class="toolbar-btn" title="Blockquote" onclick={() => insertMd('quote')}>"</button>
            <button class="toolbar-btn" title="Horizontal rule" onclick={() => insertMd('hr')}>―</button>
            <span class="toolbar-sep"></span>
            <button
                disabled={dispatching || tabLoading}
                class={["toolbar-btn perm-btn", {
                    "perm-manual": toolPermission === 'manual',
                    "perm-assisted": toolPermission === 'assisted',
                    "perm-allow": toolPermission === 'allow_all',
                }]}
                title={toolPermission === 'manual'
                    ? 'Tool calls: manual — every tool call asks for approval. Click for assisted.'
                    : toolPermission === 'assisted'
                        ? 'Tool calls: assisted — only destructive calls (e.g. overwriting an existing file) ask for approval. Click to allow all.'
                        : 'Tool calls: allow all — the agent runs tools without asking. Click to require manual approval.'}
                onclick={() => {
                    const next = toolPermission === 'manual' ? 'assisted'
                        : toolPermission === 'assisted' ? 'allow_all'
                        : 'manual';
                    toolPermission = next;
                }}
            >{toolPermission === 'manual' ? '🔒 Manual' : toolPermission === 'assisted' ? '🛡 Assisted' : '🔓 Allow all'}</button>
            <div class="chat-tool-picker-wrap">
                <button
                    class={["toolbar-btn", { "chat-tools-filtered": chatDisabledTools.size > 0 }]}
                    onclick={toggleChatToolPicker}
                    title="Tools available to this chat — narrows the global allow-list and per-node selections"
                >🧰 {chatToolsLabel()} <span class="chip-arrow">▾</span></button>
                {#if chatToolPickerOpen}
                    <div class="chat-tool-dropdown">
                        {#each chatToolDefs as tool (tool.name)}
                            {const enabled = $derived(!chatDisabledTools.has(tool.name) && tool.available !== false)}
                            <label class={['chat-tool-option', { 'chat-tool-unavailable': tool.available === false }]}>
                                <input
                                    type="checkbox"
                                    disabled={dispatching || tabLoading || tool.available === false}
                                    checked={enabled}
                                    onchange={() => toggleChatTool(tool.name)}
                                />
                                <span class="chat-tool-name">{tool.name}</span>
                                {#if tool.available === false}
                                    <span class="chat-tool-warn" title="Dependencies missing — set up Browser tooling in Settings to enable this tool">⛔</span>
                                {/if}
                                {#if tool.dangerous}<span class="chat-tool-warn" title="Dangerous tool — prompts for approval in manual permission mode, unless forced to manual with 🔒">⚠</span>{/if}
                                {#if enabled}
                                    <button
                                        type="button"
                                        disabled={dispatching || tabLoading}
                                        class={["chat-tool-force", { "active": chatForcedManualTools.has(tool.name) }]}
                                        title={chatForcedManualTools.has(tool.name)
                                            ? 'Force manual approval ON — this tool always asks before running, even in allow-all mode. Click to remove.'
                                            : 'Force manual approval — this tool always asks before running, even in allow-all mode.'}
                                        onclick={(e) => { e.preventDefault(); toggleChatToolForced(tool.name); }}
                                    >🔒</button>
                                {/if}
                            </label>
                        {/each}
                        {#if chatToolDefs.length === 0}
                            <div class="repo-option empty">No tools available</div>
                        {/if}
                    </div>
                {/if}
            </div>
            {#if contextUsage && contextUsage.context_window > 0}
                {const frac = $derived(contextUsage.fraction)}
                {const pct = $derived(Math.round(frac * 100))}
                {const ringColor = $derived(frac >= 0.85 ? 'var(--error)' : frac >= 0.6 ? 'var(--warning)' : 'var(--accent)')}
                <div
                    class={["context-ring", { "compacting": frac >= 0.85 }]}
                    role="button"
                    tabindex="0"
                    aria-label={`Context window: ${pct}% used`}
                    aria-expanded={contextRingHover || contextRingFocused}
                    onmouseenter={() => contextRingHover = true}
                    onmouseleave={() => contextRingHover = false}
                    onfocus={() => contextRingFocused = true}
                    onblur={() => contextRingFocused = false}
                    onclick={() => contextRingFocused = !contextRingFocused}
                    onkeydown={(e) => {
                        if (e.key === 'Enter' || e.key === ' ') {
                            e.preventDefault();
                            contextRingFocused = !contextRingFocused;
                        } else if (e.key === 'Escape') {
                            contextRingHover = false;
                            contextRingFocused = false;
                        }
                    }}
                >
                    <svg width="25" height="25" viewBox="0 0 26 26">
                        <circle cx="13" cy="13" r="10" fill="none" stroke="var(--bg-tertiary)" stroke-width="3" />
                        <circle
                            cx="13" cy="13" r="10" fill="none"
                            stroke={ringColor}
                            stroke-width="3"
                            stroke-linecap="round"
                            stroke-dasharray="{Math.round(frac * 62.8)} 62.8"
                            transform="rotate(-90 13 13)"
                        />
                    </svg>
                    <span class="context-ring-label">{pct}%</span>
                    {#if contextRingHover || contextRingFocused}
                        <div class="context-ring-bubble">
                            <div class="bubble-title">Context window</div>
                            <div>~{contextUsage.used_tokens.toLocaleString()} / {contextUsage.context_window.toLocaleString()} tokens ({pct}%)</div>
                            <div class="bubble-hint">Older messages are summarized automatically when this reaches the threshold set in Settings.</div>
                            <div class="bubble-arrow"></div>
                        </div>
                    {/if}
                </div>
            {/if}
        </div>
        <div class="editor-container">
            <button class="clear-btn" title="Clear all text" onclick={() => { tiptapEditor?.commands.clearContent(); input = ''; }}>🗑</button>
            <ChatEditor
                onSend={(html) => { input = htmlToMarkdown(html); send(); }}
                onReady={(ed) => { tiptapEditor = ed; }}
                onUpdate={(text) => { input = text; }}
                disabled={sending}
            />
        </div>
        {#if recording}
        <div class="recording-indicator" title={speechStatus || 'Listening'}>
            <div class="rec-level-bar" style="width: {Math.min(100, recordRms * 8000)}%"></div>
            <span class="rec-label">{speechStatus || '🎙 Listening'}</span>
        </div>
        {/if}
        <button
            class="mic-btn {recording ? 'recording' : ''} {whisperRunning ? '' : 'disabled'} {whisperStarting ? 'starting' : ''}"
            onclick={toggleRecording}
            disabled={(!whisperRunning && !recording) || whisperStarting}
            title={recording ? 'Stop recording' : whisperRunning ? 'Speak to text' : app.serverStarting?.Whisper ? 'Waiting for Whisper server to start...' : 'Start the Whisper server first to use voice to text'}
        >{#if recording}⏹{:else if whisperStarting}<span class="spin-icon">◌</span>{:else}🎤{/if}</button>
        {#if sending || dispatching}
            <button class="stop-btn" onclick={stopChat} title="Stop the AI's response">⏹ Stop</button>
        {:else}
            <button onclick={send} disabled={!input.trim()}>Send</button>
        {/if}
    </div>
</div>

{#if pdfPreviewHtml}
    <div class="pdf-preview-overlay" onclick={closePdfPreview} role="presentation">
        <div class="pdf-preview-modal" onclick={(e) => e.stopPropagation()}
            onkeydown={(e) => { if (e.key === 'Escape') closePdfPreview(); }}
            role="dialog" aria-modal="true" aria-label="PDF preview" tabindex="-1">
            <div class="pdf-preview-header">
                <span class="pdf-preview-title">PDF Preview</span>
                <button class="pdf-preview-close" onclick={closePdfPreview} title="Close preview">✕ Close</button>
            </div>
            <iframe class="pdf-preview-frame" srcdoc={pdfPreviewHtml} title="PDF preview"></iframe>
        </div>
    </div>
{/if}

{#if imageViewer}
    {@const viewerEntry = chatImages.get(imageViewer.id)}
    <div class="image-viewer-overlay" onclick={closeImageViewer} role="presentation"
        onmousedown={onViewerMouseDown}
        onmousemove={onViewerMouseMove}
        onmouseup={onViewerMouseUp}
        onwheel={onViewerWheel}>
        <div class="image-viewer-modal" onclick={(e) => e.stopPropagation()}
            onkeydown={(e) => { if (e.key === 'Escape') closeImageViewer(); }}
            role="dialog" aria-modal="true" aria-label="Image viewer" tabindex="-1">
            <div class="image-viewer-header">
                <span class="image-viewer-title">
                    {viewerEntry?.meta?.caption || 'Image'}
                    {#if viewerEntry?.meta}
                        <span class="image-viewer-source">{viewerEntry.meta.source}</span>
                    {/if}
                </span>
                <span class="image-viewer-controls">
                    <button class="image-viewer-btn" onclick={() => { imageZoom = Math.max(0.25, imageZoom - 0.25); }} title="Zoom out">−</button>
                    <span class="image-viewer-zoom">{Math.round(imageZoom * 100)}%</span>
                    <button class="image-viewer-btn" onclick={() => { imageZoom = Math.min(4, imageZoom + 0.25); }} title="Zoom in">+</button>
                    <button class="image-viewer-btn" onclick={() => { imageZoom = 1; }} title="Reset zoom">⤢</button>
                    <button class="image-viewer-btn" onclick={downloadViewerImage} title="Download image">⬇</button>
                    <button class="image-viewer-close" onclick={closeImageViewer} title="Close viewer">✕ Close</button>
                </span>
            </div>
            <div class="image-viewer-body" bind:this={viewerBody}>
                {#if viewerEntry?.dataUrl}
                    <div class="image-viewer-sizer" style="width: {viewerEntry.naturalWidth ? viewerEntry.naturalWidth * imageZoom * viewerFitScale : 'auto'}px; height: {viewerEntry.naturalHeight ? viewerEntry.naturalHeight * imageZoom * viewerFitScale : 'auto'}px;">
                        <img
                            class="image-viewer-img"
                            src={viewerEntry.dataUrl}
                            alt={viewerEntry.meta?.caption || 'Captured image'}
                        />
                    </div>
                {:else if viewerEntry}
                    <div class="image-viewer-loading">Loading image…</div>
                {:else}
                    <div class="image-viewer-gone">🖼 Images are not shown after a restart for privacy and performance — only the last 50 per chat are kept, cleared when the chat is closed or deleted.</div>
                {/if}
            </div>
        </div>
    </div>
{/if}

<style>
    .chat-panel {
        display: flex;
        flex-direction: column;
        height: 100%;
    }
    .chat-header {
        display: flex;
        align-items: center;
        gap: 8px;
        padding: 6px 12px;
        border-bottom: 1px solid var(--border);
        background: var(--bg-secondary);
        /* Static height so the header never shifts as tabs are added */
        height: 44px;
        box-sizing: border-box;
        flex-shrink: 0;
    }
    .chat-tabs {
        display: flex;
        gap: 4px;
        flex: 1;
        min-width: 0;
        overflow-x: auto;
        overflow-y: hidden;
        /* Fixed height so the scrollbar appearing/disappearing never shifts the tabs */
        height: 36px;
        align-items: center;
        /* Keep the scrollbar out of the tabs' click area */
        padding-bottom: 5px;
        margin-bottom: -5px;
    }
    .chat-tabs::-webkit-scrollbar {
        height: 5px;
        width: 5px;
    }
    .chat-tabs::-webkit-scrollbar-track {
        background: transparent;
    }
    .chat-tabs::-webkit-scrollbar-thumb {
        background: var(--border);
        border-radius: 3px;
    }
    .chat-tabs::-webkit-scrollbar-thumb:hover {
        background: var(--border);
    }
    .chat-tabs::-webkit-scrollbar-corner {
        background: transparent;
    }
    .chat-tab {
        display: flex;
        align-items: center;
        background: var(--bg-tertiary);
        border: 1px solid var(--btn-border);
        border-radius: 4px 4px 0 0;
        flex-shrink: 0;
        /* Fixed width so tabs never shift position as more are opened */
        width: 140px;
        box-sizing: border-box;
    }
    .chat-tab.active {
        background: var(--bg);
        border-color: var(--accent);
    }
    /* Per-tab activity dot: green when the chat is idle, yellow while it is
       streaming/working. Scoped to this tab, not the global server status. */
    .tab-status-dot {
        width: 7px;
        height: 7px;
        border-radius: 50%;
        background: var(--success);
        flex-shrink: 0;
        margin-left: 6px;
    }
    .tab-status-dot.busy {
        background: var(--warning);
    }
    .tab-label {
        background: transparent;
        border: none;
        color: var(--text-muted);
        font-size: 11px;
        padding: 3px 6px 3px 10px;
        cursor: pointer;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        flex: 1;
        min-width: 0;
    }
    .chat-tab.active .tab-label { color: var(--text); }
    .tab-close {
        background: transparent;
        border: none;
        color: var(--text-muted);
        font-size: 13px;
        padding: 3px 8px 3px 4px;
        cursor: pointer;
        border-radius: 4px;
    }
    .tab-close:hover { color: var(--error, #f7768e); }
    .tab-rename {
        background: var(--bg);
        border: 1px solid var(--btn-border);
        border-radius: 3px;
        color: var(--text);
        font-size: 11px;
        padding: 2px 4px;
        width: 110px;
        margin: 1px;
    }
    .tab-rename:focus { outline: none; }
    .new-chat {
        background: transparent;
        border: 1px solid var(--btn-border);
        color: var(--text-muted);
        font-size: 12px;
        padding: 3px 10px;
        border-radius: 4px;
        cursor: pointer;
        flex-shrink: 0;
    }
    .new-chat:hover {
        color: var(--text);
        border-color: var(--accent);
    }
    .messages {
        flex: 1;
        overflow-y: auto;
        padding: 16px 20px;
        display: flex;
        flex-direction: column;
        gap: 20px;
        /* Anchor for the floating "Scroll to bottom" bubble. */
        position: relative;
    }
    /* Floating bubble shown when the user has scrolled away from the bottom.
       Sticky so it hovers at the bottom of the visible scroll area. */
    .scroll-to-bottom {
        position: sticky;
        bottom: 8px;
        align-self: center;
        margin-top: auto;
        background: var(--bg-tertiary);
        border: 1px solid var(--btn-border);
        border-radius: 999px;
        color: var(--text);
        font-size: 11px;
        font-family: inherit;
        padding: 5px 14px;
        cursor: pointer;
        box-shadow: 0 2px 8px rgba(0, 0, 0, 0.35);
        z-index: 5;
    }
    .scroll-to-bottom:hover {
        border-color: var(--accent);
        color: var(--accent);
    }
    /* Flat message surfaces (no heavy bubble fills), but user messages stay
       right-aligned and agent messages left-aligned. */
    .message {
        padding: 8px 12px;
        border-radius: 8px;
        max-width: 85%;
        /* Anchor for the hover action buttons so they position against this
           message's own boundary, not the messages container. */
        position: relative;
    }
    .message.user {
        align-self: flex-end;
        background: var(--bg-tertiary);
        color: var(--text);
        position: relative;
        /* Extra breathing room when a new prompt follows a full response. */
        margin-top: 12px;
    }
    .message.assistant {
        align-self: flex-start;
        background: var(--bg-tertiary);
    }

    /* Delete button: overlays the top-right corner of a user bubble on hover. */
    .delete-btn {
        position: absolute;
        top: -11px;
        right: 6px;
        width: 18px;
        height: 18px;
        display: none;
        align-items: center;
        justify-content: center;
        background: var(--bg-tertiary);
        border: 1px solid var(--btn-border);
        border-radius: 50%;
        color: var(--text-muted);
        font-size: 9px;
        line-height: 1;
        cursor: pointer;
        padding: 0;
        box-shadow: 0 2px 6px rgba(0, 0, 0, 0.3);
    }
    .message.user:hover .delete-btn,
    .message.assistant:hover .delete-btn {
        display: flex;
    }
    /* Agent responses mirror the user bubble: trash top-left, forward
       bottom-right. */
    .message.assistant .delete-btn {
        right: auto;
        left: 6px;
    }
    .delete-btn:hover:not(:disabled) {
        color: var(--error);
        border-color: var(--error);
    }
    .delete-btn:disabled {
        opacity: 0.5;
        cursor: not-allowed;
    }

    /* Forward button: bottom-left corner of a message on hover. */
    .forward-btn {
        position: absolute;
        bottom: -11px;
        left: 6px;
        width: 18px;
        height: 18px;
        display: none;
        align-items: center;
        justify-content: center;
        background: var(--bg-tertiary);
        border: 1px solid var(--btn-border);
        border-radius: 50%;
        color: var(--text-muted);
        font-size: 10px;
        line-height: 1;
        cursor: pointer;
        padding: 0;
        box-shadow: 0 2px 6px rgba(0, 0, 0, 0.3);
    }

    .message.user:hover .forward-btn,
    .message.assistant:hover .forward-btn {
        display: flex;
    }
    .message.assistant .forward-btn {
        left: auto;
        right: 6px;
    }

    .forward-btn:hover:not(:disabled) {
        color: var(--accent);
        border-color: var(--accent);
    }

    .forward-btn:disabled {
        opacity: 0.4;
        cursor: default;
    }

    /* Resend button: overlays the bottom-right corner of a user bubble on hover. */
    .resend-btn {
        position: absolute;
        bottom: -11px;
        right: 6px;
        width: 18px;
        height: 18px;
        display: none;
        align-items: center;
        justify-content: center;
        background: var(--bg-tertiary);
        border: 1px solid var(--btn-border);
        border-radius: 50%;
        color: var(--text-muted);
        font-size: 10px;
        line-height: 1;
        cursor: pointer;
        padding: 0;
        box-shadow: 0 2px 6px rgba(0, 0, 0, 0.3);
    }

    .message.user:hover .resend-btn {
        display: flex;
    }

    .resend-btn:hover:not(:disabled) {
        color: var(--accent);
        border-color: var(--accent);
    }

    .resend-btn:disabled {
        opacity: 0.4;
        cursor: default;
    }

    /* Export PDF button: circular, bottom-left of an assistant bubble on
       hover — same treatment as the forward button. */
    .export-pdf-btn {
        position: absolute;
        bottom: -11px;
        left: 6px;
        width: 18px;
        height: 18px;
        display: none;
        align-items: center;
        justify-content: center;
        background: var(--bg-tertiary);
        border: 1px solid var(--btn-border);
        border-radius: 50%;
        color: var(--text-muted);
        font-size: 10px;
        line-height: 1;
        cursor: pointer;
        padding: 0;
        box-shadow: 0 2px 6px rgba(0, 0, 0, 0.3);
    }
    .message.assistant:hover .export-pdf-btn {
        display: flex;
    }
    .export-pdf-btn:hover:not(:disabled) {
        color: var(--accent);
        border-color: var(--accent);
    }
    .export-pdf-btn:disabled {
        opacity: 0.4;
        cursor: default;
    }

    /* Small popup menu with Preview / Download choices. */
    .pdf-menu {
        position: absolute;
        bottom: -34px;
        left: 6px;
        display: flex;
        flex-direction: column;
        background: var(--bg-tertiary);
        border: 1px solid var(--btn-border);
        border-radius: 6px;
        box-shadow: 0 4px 12px rgba(0, 0, 0, 0.4);
        z-index: 20;
        overflow: hidden;
    }
    .pdf-menu-item {
        background: transparent;
        border: none;
        color: var(--text-muted);
        font-size: 11px;
        font-family: inherit;
        padding: 5px 12px;
        cursor: pointer;
        text-align: left;
        white-space: nowrap;
    }
    .pdf-menu-item:hover {
        background: var(--bg-secondary);
        color: var(--accent);
    }

    /* PDF preview modal: 90% of the viewport from all sides, gray backdrop
       click closes it. */
    .pdf-preview-overlay {
        position: fixed;
        inset: 5vh 5vw;
        background: rgba(0, 0, 0, 0.6);
        display: flex;
        align-items: center;
        justify-content: center;
        z-index: 1000;
        border-radius: 8px;
    }
    .pdf-preview-modal {
        width: 100%;
        height: 100%;
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 8px;
        display: flex;
        flex-direction: column;
        overflow: hidden;
    }
    .pdf-preview-header {
        display: flex;
        align-items: center;
        justify-content: space-between;
        padding: 8px 12px;
        border-bottom: 1px solid var(--border);
        background: var(--bg-tertiary);
        flex-shrink: 0;
    }
    .pdf-preview-title {
        font-size: 12px;
        font-weight: 600;
        color: var(--text);
    }
    .pdf-preview-close {
        background: transparent;
        border: 1px solid var(--btn-border);
        border-radius: 4px;
        color: var(--text-muted);
        font-size: 11px;
        font-family: inherit;
        padding: 3px 10px;
        cursor: pointer;
    }
    .pdf-preview-close:hover {
        color: var(--text);
        border-color: var(--accent);
    }
    .pdf-preview-frame {
        flex: 1;
        width: 100%;
        border: none;
        background: #fff;
    }

    /* Chat image thumbnails: small strip under assistant messages. */
    .chat-image-strip {
        display: flex;
        flex-wrap: wrap;
        gap: 6px;
        margin-top: 8px;
        align-items: center;
    }
    .chat-image-thumb {
        width: 120px;
        height: 80px;
        padding: 0;
        border: 1px solid var(--btn-border);
        border-radius: 6px;
        overflow: hidden;
        cursor: pointer;
        background: var(--bg-tertiary);
        display: flex;
        align-items: center;
        justify-content: center;
    }
    .chat-image-thumb img {
        width: 100%;
        height: 100%;
        object-fit: cover;
        display: block;
    }
    .chat-image-thumb:hover {
        border-color: var(--accent);
    }
    .chat-image-loading {
        color: var(--text-muted);
        font-size: 18px;
    }
    .chat-image-gone {
        font-size: 10px;
        color: var(--text-muted);
        font-style: italic;
        padding: 4px 8px;
        border: 1px dashed var(--btn-border);
        border-radius: 6px;
    }
    /* Clickable file paths in rendered markdown: opens the parent folder. */
    .file-path-link {
        cursor: pointer;
        color: var(--accent);
        border-bottom: 1px dotted color-mix(in srgb, var(--accent) 60%, transparent);
    }
    .file-path-link:hover {
        border-bottom-style: solid;
        cursor: pointer;
    }
    /* Pointer hand even when the path sits inside code/pre (UA styles can
       otherwise reset the cursor to text). */
    .markdown :global(code .file-path-link),
    .markdown :global(pre .file-path-link) {
        cursor: pointer;
    }
    .chat-image-vision-note {
        width: 100%;
        font-size: 10px;
        color: var(--warning);
    }

    /* Full-size image viewer: 90% overlay, zoom + download controls. */
    .image-viewer-overlay {
        position: fixed;
        inset: 5vh 5vw;
        background: rgba(0, 0, 0, 0.75);
        display: flex;
        align-items: center;
        justify-content: center;
        z-index: 1000;
        border-radius: 8px;
    }
    .image-viewer-modal {
        width: 100%;
        height: 100%;
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 8px;
        display: flex;
        flex-direction: column;
        overflow: hidden;
    }
    .image-viewer-header {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 8px;
        padding: 8px 12px;
        border-bottom: 1px solid var(--border);
        background: var(--bg-tertiary);
        flex-shrink: 0;
        flex-wrap: wrap;
    }
    .image-viewer-title {
        font-size: 12px;
        font-weight: 600;
        color: var(--text);
        display: flex;
        align-items: center;
        gap: 8px;
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }
    .image-viewer-source {
        font-size: 9px;
        font-weight: 400;
        color: var(--text-muted);
        border: 1px solid var(--btn-border);
        border-radius: 4px;
        padding: 1px 6px;
        text-transform: uppercase;
    }
    .image-viewer-controls {
        display: flex;
        align-items: center;
        gap: 6px;
    }
    .image-viewer-btn {
        background: transparent;
        border: 1px solid var(--btn-border);
        border-radius: 4px;
        color: var(--text-muted);
        font-size: 12px;
        font-family: inherit;
        width: 24px;
        height: 24px;
        cursor: pointer;
        display: flex;
        align-items: center;
        justify-content: center;
        padding: 0;
    }
    .image-viewer-btn:hover {
        color: var(--accent);
        border-color: var(--accent);
    }
    .image-viewer-zoom {
        font-size: 10px;
        color: var(--text-muted);
        min-width: 36px;
        text-align: center;
    }
    .image-viewer-close {
        background: transparent;
        border: 1px solid var(--btn-border);
        border-radius: 4px;
        color: var(--text-muted);
        font-size: 11px;
        font-family: inherit;
        padding: 3px 10px;
        cursor: pointer;
    }
    .image-viewer-close:hover {
        color: var(--text);
        border-color: var(--accent);
    }
    .image-viewer-body {
        flex: 1;
        overflow: auto;
        display: flex;
        /* flex-start (not center) so overflow is scrollable in both
           directions when the image is zoomed beyond the viewport. */
        align-items: flex-start;
        justify-content: flex-start;
        background: #111;
        cursor: grab;
    }
    .image-viewer-body:active {
        cursor: grabbing;
    }
    .image-viewer-sizer {
        display: flex;
        align-items: center;
        justify-content: center;
        flex-shrink: 0;
        /* Auto margins center the sizer when it is smaller than the body
           (fit-to-screen) while keeping overflow scrollable when larger. */
        margin: auto;
    }
    .image-viewer-img {
        width: 100%;
        height: 100%;
        object-fit: contain;
        user-select: none;
        -webkit-user-drag: none;
    }
    .image-viewer-loading,
    .image-viewer-gone {
        color: var(--text-muted);
        font-size: 12px;
    }

    /* Forward target picker: appears at the bottom of the message list. */
    /* Provenance tag on messages forwarded from another chat. */
    /* "Was forwarded" indicator on the source message: a small double
       carrot in the top-left corner of the bubble. */
    .was-forwarded-icon {
        position: absolute;
        top: -9px;
        left: 6px;
        font-size: 11px;
        font-weight: 700;
        letter-spacing: -1px;
        color: var(--accent);
        background: var(--bg-secondary);
        border: 1px solid color-mix(in srgb, var(--accent) 40%, transparent);
        border-radius: 4px;
        padding: 0 4px;
        line-height: 1.3;
        /* Interactive so the hover tooltip fires; it carries no click action. */
        cursor: default;
        z-index: 1;
    }
    .forwarded-tag {
        display: inline-block;
        font-size: 10px;
        color: var(--text-muted);
        background: color-mix(in srgb, var(--accent) 12%, transparent);
        border: 1px solid color-mix(in srgb, var(--accent) 40%, transparent);
        border-radius: 4px;
        padding: 1px 6px;
        margin-bottom: 4px;
    }
    /* Action button shown only on forwarded messages. */
    .send-to-agent-btn {
        display: block;
        margin-top: 6px;
        background: color-mix(in srgb, var(--success) 15%, transparent);
        border: 1px solid var(--btn-border);
        border-radius: 4px;
        color: var(--success);
        font-size: 11px;
        font-family: inherit;
        padding: 3px 10px;
        cursor: pointer;
    }
    .send-to-agent-btn:hover:not(:disabled) {
        background: color-mix(in srgb, var(--success) 25%, transparent);
    }
    .send-to-agent-btn:disabled {
        opacity: 0.4;
        cursor: default;
    }
    .forward-picker {
        display: flex;
        align-items: center;
        gap: 6px;
        padding: 6px 10px;
        margin-top: 8px;
        background: var(--bg);
        border: 1px solid var(--btn-border);
        border-radius: 6px;
    }
    .forward-picker-label {
        font-size: 11px;
        color: var(--text-muted);
        white-space: nowrap;
    }
    .forward-picker select {
        flex: 1;
        min-width: 0;
        background: var(--bg);
        color: var(--text);
        border: 1px solid var(--btn-border);
        border-radius: 4px;
        font-size: 11px;
        font-family: inherit;
        padding: 3px 6px;
    }
    .forward-picker-go,
    .forward-picker-cancel {
        background: color-mix(in srgb, var(--accent) 15%, transparent);
        border: 1px solid var(--btn-border);
        border-radius: 4px;
        color: var(--accent);
        font-size: 11px;
        font-family: inherit;
        padding: 3px 10px;
        cursor: pointer;
    }
    .forward-picker-go:disabled {
        opacity: 0.4;
        cursor: default;
    }
    .forward-picker-cancel {
        background: transparent;
        border-color: var(--border);
        color: var(--text-muted);
        padding: 3px 7px;
    }
    .message.error {
        align-self: flex-start;
        background: color-mix(in srgb, var(--error) 12%, var(--bg-secondary));
        color: var(--error);
    }
    .content {
        white-space: pre-wrap;
        word-break: break-word;
    }
    .markdown {
        white-space: normal;
    }
    .markdown :global(h1), .markdown :global(h2), .markdown :global(h3), .markdown :global(h4) {
        margin: 14px 0 6px 0;
        font-size: 14px;
    }
    .markdown :global(p) {
        margin: 8px 0;
        line-height: 1.55;
    }
    .markdown :global(ul), .markdown :global(ol) {
        margin: 8px 0;
        padding-left: 22px;
    }
    .markdown :global(li) {
        margin: 4px 0;
        line-height: 1.55;
    }
    /* Nested lists indent further and read as sub-sections. */
    .markdown :global(li > ul), .markdown :global(li > ol) {
        margin: 4px 0;
        padding-left: 20px;
    }
    .markdown :global(ul ul), .markdown :global(ol ol),
    .markdown :global(ul ol), .markdown :global(ol ul) {
        list-style-type: circle;
    }
    .markdown :global(ol ol) {
        list-style-type: lower-alpha;
    }
    .markdown :global(code) {
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
        padding: 1px 4px;
        border-radius: 3px;
        font-family: 'JetBrains Mono', 'Fira Code', monospace;
        font-size: 12px;
    }
    .markdown :global(hr) {
        border: none;
        border-top: 1px solid var(--text-muted);
        opacity: 0.3;
        margin: 16px 0;
    }
    .markdown :global(pre) {
        background: var(--bg);
        border: 1px solid var(--border);
        padding: 10px 12px;
        border-radius: 6px;
        overflow-x: auto;
        margin: 10px 0;
    }
    .markdown :global(pre code) {
        background: transparent;
        padding: 0;
    }
    /* highlight.js token colors (dark theme, matches ChatEditor) */
    .markdown :global(.hljs-keyword),
    .markdown :global(.hljs-selector-tag),
    .markdown :global(.hljs-meta) { color: #c678dd; }
    .markdown :global(.hljs-string),
    .markdown :global(.hljs-attribute) { color: #98c379; }
    .markdown :global(.hljs-number),
    .markdown :global(.hljs-literal) { color: #d19a66; }
    .markdown :global(.hljs-title),
    .markdown :global(.hljs-function .hljs-title) { color: #61afef; }
    .markdown :global(.hljs-built_in),
    .markdown :global(.hljs-type) { color: #e5c07b; }
    .markdown :global(.hljs-comment),
    .markdown :global(.hljs-quote) { color: #7f848e; font-style: italic; }
    .markdown :global(.hljs-variable),
    .markdown :global(.hljs-template-variable) { color: #e06c75; }
    .markdown :global(.hljs-regexp) { color: #56b6c2; }
    .markdown :global(a) {
        color: var(--accent);
    }
    .markdown :global(blockquote) {
        border-left: 3px solid var(--border);
        margin: 6px 0;
        padding-left: 10px;
        color: var(--text-muted);
    }
    .markdown :global(table) {
        border-collapse: collapse;
        margin: 6px 0;
    }
    .markdown :global(th), .markdown :global(td) {
        border: 1px solid var(--text-muted);
        padding: 4px 8px;
        font-size: 12px;
    }
    .cursor {
        animation: blink 1s step-end infinite;
    }
    @keyframes blink {
        50% { opacity: 0; }
    }
    .thinking {
        opacity: 0.6;
        font-style: italic;
    }
    .flow-progress {
        margin: 8px 12px;
        padding: 8px 10px;
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 6px;
        font-size: 12px;
    }

    .flow-progress-title {
        font-size: 10px;
        font-weight: 600;
        color: var(--text-muted);
        text-transform: uppercase;
        letter-spacing: 0.5px;
        margin-bottom: 4px;
        background: none;
        border: none;
        padding: 0;
        font-family: inherit;
        text-align: left;
        width: 100%;
        display: flex;
        align-items: center;
        gap: 6px;
    }

    .flow-progress-title.clickable {
        cursor: pointer;
    }

    .flow-progress-title.clickable:hover {
        color: var(--text);
    }

    .flow-progress-toggle {
        margin-left: auto;
        font-size: 10px;
    }

    .flow-progress.collapsed {
        padding-bottom: 6px;
    }

    .flow-progress.collapsed .flow-progress-title {
        margin-bottom: 0;
    }

    .flow-progress-step {
        display: flex;
        align-items: center;
        gap: 6px;
        padding: 2px 0;
        color: var(--text);
    }

    .flow-step-check {
        color: var(--success);
        text-shadow: 0 0 4px var(--success);
    }

    .flow-step-pending {
        color: var(--text-muted);
        opacity: 0.6;
    }

    /* Per-node collapsible sections inside the flow progress panel. */
    .flow-section {
        margin: 2px 0;
    }

    /* Parallel fan-out group: branches nested under their parent node. */
    .flow-parallel-group {
        margin: 4px 0 4px 14px;
        padding-left: 10px;
        border-left: 2px solid #4dd0e1;
    }

    .flow-parallel-branch-content {
        margin-left: 18px;
        padding-left: 10px;
        border-left: 1px solid var(--border);
    }

    .flow-parallel-header {
        font-size: 11px;
        font-weight: 600;
        color: #4dd0e1;
        padding: 2px 0;
    }


    .flow-section-header {
        display: flex;
        align-items: center;
        gap: 6px;
        width: 100%;
        background: none;
        border: none;
        padding: 2px 0;
        font-family: inherit;
        font-size: 12px;
        color: var(--text);
        cursor: pointer;
        text-align: left;
    }

    .flow-section-header:hover {
        color: var(--accent);
    }

    .flow-section-toggle {
        margin-left: auto;
        font-size: 9px;
        color: var(--text-muted);
    }

    .flow-complete {
        margin-top: 4px;
        padding-top: 4px;
        border-top: 1px solid var(--border);
        color: var(--success);
        font-weight: 600;
    }

    .tool-limit-prompt {
        margin-top: 6px;
        padding: 8px;
        background: var(--bg-tertiary);
        border: 1px solid var(--warning, #e0af68);
        border-radius: 6px;
    }

    .tool-limit-text {
        font-size: 11px;
        color: var(--text);
        margin-bottom: 6px;
        line-height: 1.4;
    }
    .tool-limit-hint {
        color: var(--text-muted);
    }

    .tool-limit-buttons {
        display: flex;
        gap: 6px;
        justify-content: flex-end;
    }

    .tool-limit-btn {
        background: var(--bg-secondary);
        border: 1px solid var(--btn-border);
        border-radius: 4px;
        color: var(--text);
        font-size: 11px;
        font-family: inherit;
        padding: 3px 10px;
        cursor: pointer;
    }

    .tool-limit-btn:hover {
        border-color: var(--accent);
        color: var(--accent);
    }

    .tool-limit-extend {
        border-color: var(--success);
        color: var(--success);
        font-weight: 600;
    }

    .tool-limit-extend:hover {
        border-color: var(--success);
        color: var(--success);
        background: color-mix(in srgb, var(--success) 12%, transparent);
    }

    .tool-approval-prompt {
        margin-top: 6px;
        padding: 8px;
        background: var(--bg-tertiary);
        border: 1px solid var(--accent);
        border-radius: 6px;
    }

    .plan-questions-card {
        margin-top: 6px;
        padding: 8px;
        background: var(--bg-tertiary);
        border: 1px solid var(--success);
        border-radius: 6px;
    }

    .plan-questions-header {
        font-size: 11px;
        font-weight: 600;
        color: var(--text);
        margin-bottom: 6px;
    }

    .plan-question-text {
        font-size: 11px;
        color: var(--text);
        margin-bottom: 4px;
    }

    .plan-options {
        display: flex;
        gap: 4px;
        flex-wrap: wrap;
        margin-bottom: 4px;
    }

    .plan-option-btn {
        background: var(--bg-secondary);
        border: 1px solid var(--btn-border);
        border-radius: 4px;
        color: var(--text);
        font-size: 11px;
        font-family: inherit;
        padding: 3px 10px;
        cursor: pointer;
    }

    .plan-option-btn:hover {
        border-color: var(--accent);
        color: var(--accent);
    }

    .plan-option-selected {
        background: color-mix(in srgb, var(--success) 18%, var(--bg-secondary));
        border-color: var(--success);
        color: var(--success);
        font-weight: 600;
    }

    .plan-recommended-badge {
        font-size: 9px;
        background: color-mix(in srgb, var(--success) 20%, transparent);
        color: var(--success);
        border-radius: 3px;
        padding: 0 4px;
        margin-left: 4px;
    }

    .plan-custom-input {
        display: block;
        width: 100%;
        box-sizing: border-box;
        background: var(--bg-secondary);
        border: 1px solid var(--btn-border);
        border-radius: 4px;
        color: var(--text);
        font-size: 10px;
        font-family: inherit;
        padding: 3px 6px;
        margin-bottom: 4px;
    }
    .plan-submit-row {
        display: flex;
        justify-content: flex-end;
        margin-top: 6px;
    }
    .plan-submit-btn {
        background: color-mix(in srgb, var(--success) 15%, transparent);
        border: 1px solid var(--btn-border);
        border-radius: 4px;
        color: var(--success);
        font-size: 11px;
        font-family: inherit;
        padding: 4px 12px;
        cursor: pointer;
    }
    .plan-submit-btn:hover {
        background: color-mix(in srgb, var(--success) 25%, transparent);
    }
    .plan-submit-btn:disabled {
        opacity: 0.4;
        cursor: default;
    }
    /* The approval row's Approve button is green, matching the tool-limit
       extend button's success styling. */
    .plan-approval-buttons .plan-submit-btn:not(.plan-reject-btn) {
        background: color-mix(in srgb, var(--success) 15%, transparent);
        border: 1px solid var(--success);
        color: var(--success);
    }
    .plan-approval-buttons .plan-submit-btn:not(.plan-reject-btn):hover {
        background: color-mix(in srgb, var(--success) 25%, transparent);
    }

    .plan-document-card {
        margin-top: 6px;
        padding: 8px;
        background: var(--bg-tertiary);
        border: 1px solid var(--accent);
        border-radius: 6px;
    }

    .plan-document-header {
        display: flex;
        align-items: center;
        gap: 6px;
        width: 100%;
        background: none;
        border: none;
        color: var(--text);
        font-size: 11px;
        font-weight: 600;
        font-family: inherit;
        padding: 0;
        cursor: pointer;
        text-align: left;
    }

    .plan-section-toggle {
        margin-left: auto;
        font-size: 10px;
        color: var(--text-muted);
    }

    .plan-approved-badge {
        font-size: 9px;
        background: color-mix(in srgb, var(--success) 20%, transparent);
        color: var(--success);
        border-radius: 3px;
        padding: 0 4px;
    }

    .plan-document-round {
        font-size: 10px;
        color: var(--text-muted);
        margin: 4px 0;
    }

    .plan-document-body {
        font-size: 11px;
        max-height: 320px;
        overflow-y: auto;
        border-top: 1px solid var(--border);
        padding-top: 6px;
    }

    .plan-feedback-row {
        display: flex;
        flex-direction: column;
        gap: 4px;
        margin-top: 6px;
    }

    .plan-feedback-input {
        display: block;
        width: 100%;
        box-sizing: border-box;
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 4px;
        color: var(--text);
        font-size: 10px;
        font-family: inherit;
        padding: 3px 6px;
        resize: vertical;
    }

    .plan-feedback-row .plan-submit-btn {
        align-self: flex-end;
    }

    .plan-approval-row {
        display: flex;
        flex-direction: column;
        gap: 4px;
        margin-top: 6px;
        border-top: 1px solid var(--border);
        padding-top: 6px;
    }

    /* User-confirmation requests bubble up with the node's own hue accent. */
    .user-confirmation-row {
        border-left: 2px solid #5e8ccb;
        padding-left: 8px;
    }

    /* Instruction-append proposals: the agent wants to grow a node's
       instruction set. Append-only, so the card shows the exact text. */
    .instruction-proposal-row {
        border-left: 2px solid #e0af68;
        padding-left: 8px;
    }

    .instruction-proposal-addition {
        margin: 4px 0;
        padding: 6px 8px;
        background: var(--bg-tertiary);
        border-radius: 4px;
        font-family: var(--font-mono, monospace);
        font-size: 12px;
        white-space: pre-wrap;
        word-break: break-word;
    }

    .instruction-proposal-reason {
        font-size: 11px;
        color: var(--text-muted);
        margin-bottom: 4px;
    }

    /* Sudo password requests: the user approves the exact command and types
       the password once; it goes only to the spawned sudo child's stdin. */
    .sudo-request-row {
        border-left: 2px solid #c07a8c;
        padding-left: 8px;
    }

    .sudo-command {
        display: block;
        margin: 4px 0;
        padding: 6px 8px;
        background: var(--bg-tertiary);
        border-radius: 4px;
        font-family: var(--font-mono, monospace);
        font-size: 12px;
        white-space: pre-wrap;
        word-break: break-word;
    }

    .sudo-hint {
        font-size: 11px;
        color: var(--text-muted);
        margin-bottom: 4px;
    }

    .sudo-password-input {
        width: 100%;
        box-sizing: border-box;
    }

    .plan-revising-status {
        font-size: 11px;
        color: var(--text-muted);
        padding: 4px 0;
    }

    .plan-approval-message {
        font-size: 11px;
        color: var(--text);
    }

    .plan-approval-buttons {
        display: flex;
        justify-content: flex-end;
        gap: 6px;
    }

    .plan-reject-btn {
        background: color-mix(in srgb, var(--warning, #e0af68) 15%, transparent);
        border: 1px solid var(--warning, #e0af68);
        color: var(--warning, #e0af68);
    }
    .plan-reject-btn:hover {
        background: color-mix(in srgb, var(--warning, #e0af68) 25%, transparent);
    }

    .tool-approval-text {
        font-size: 11px;
        color: var(--text);
        margin-bottom: 6px;
        line-height: 1.4;
    }
    .toolbar-sep {
        width: 1px;
        align-self: stretch;
        background: var(--border);
        margin: 2px 4px;
    }
    .perm-btn {
        font-size: 10px;
        padding: 2px 6px;
    }
    .perm-btn.perm-manual {
        border-color: var(--warning);
        color: var(--warning);
    }
    .perm-btn.perm-assisted {
        border-color: var(--accent, #6a9fd8);
        color: var(--accent, #6a9fd8);
    }
    .perm-btn.perm-allow {
        border-color: var(--error);
        color: var(--error);
        background: color-mix(in srgb, var(--error) 10%, transparent);
    }
    .chat-tool-picker-wrap {
        position: relative;
        display: inline-flex;
    }
    .toolbar-btn.chat-tools-filtered {
        border-color: var(--warning);
        color: var(--warning);
    }
    .chat-tool-dropdown {
        position: absolute;
        bottom: calc(100% + 6px);
        left: 0;
        z-index: 60;
        min-width: 180px;
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
        border-radius: 6px;
        padding: 6px;
        display: flex;
        flex-direction: column;
        gap: 2px;
        box-shadow: 0 4px 16px rgba(0, 0, 0, 0.4);
    }
    .chat-tool-option {
        display: flex;
        align-items: center;
        gap: 6px;
        font-size: 11px;
        color: var(--text);
        padding: 3px 4px;
        border-radius: 4px;
        cursor: pointer;
    }
    .chat-tool-option:hover {
        background: var(--bg-secondary);
    }
    .chat-tool-option.chat-tool-unavailable {
        opacity: 0.55;
        cursor: default;
    }
    .chat-tool-option input {
        accent-color: var(--accent);
    }
    .chat-tool-name {
        flex: 1;
    }
    .chat-tool-warn {
        color: var(--warning);
        font-size: 10px;
    }
    .chat-tool-force {
        background: none;
        border: none;
        padding: 0 2px;
        font-size: 10px;
        cursor: pointer;
        opacity: 0.35;
        filter: grayscale(1);
    }
    .chat-tool-force:hover {
        opacity: 0.8;
    }
    .chat-tool-force.active {
        opacity: 1;
        filter: none;
    }
    .tool-conflict-prompt {
        margin: 6px 12px;
        padding: 8px;
        background: var(--bg-tertiary);
        border: 1px solid var(--warning);
        border-radius: 6px;
    }
    .tool-conflict-text {
        font-size: 11px;
        color: var(--text);
        margin-bottom: 6px;
        line-height: 1.5;
    }
    .tool-conflict-row {
        margin-top: 3px;
        display: flex;
        align-items: baseline;
        gap: 6px;
        flex-wrap: wrap;
    }
    .tool-conflict-nodes {
        color: var(--text-muted);
        font-size: 10px;
    }
    .tool-conflict-where {
        color: var(--warning);
        font-size: 10px;
    }
    .tool-conflict-hint {
        margin-top: 5px;
        color: var(--text-muted);
        font-size: 10px;
    }
    .tool-limit-btn.tool-conflict-accept {
        border-color: var(--warning);
        color: var(--warning);
    }

    .flow-step-spinner {
        color: var(--accent);
        animation: flow-spin 1.2s linear infinite;
        display: inline-block;
    }

    @keyframes flow-spin {
        from { transform: rotate(0deg); }
        to { transform: rotate(360deg); }
    }

    /* Worker/split briefs: bordered card matching the plan document card so
       the brief doesn't bleed into surrounding flow-progress styling. */
    .flow-brief-card {
        margin: 6px 0 6px 2px;
        padding: 8px 10px;
        background: var(--bg-tertiary);
        border: 1px solid var(--accent);
        border-radius: 6px;
        font-size: 12px;
        color: var(--text);
    }
    .flow-brief-card :global(p) { margin: 4px 0; }
    .flow-brief-card :global(ul), .flow-brief-card :global(ol) { margin: 4px 0; padding-left: 20px; }
    .flow-brief-card :global(pre) { margin: 4px 0; }
    .flow-narration {
        padding: 2px 0 2px 4px;
        color: var(--text-muted);
        font-style: italic;
        border-left: 2px solid var(--border);
        margin: 2px 0 2px 2px;
        padding-left: 8px;
    }
    /* Inline tool activity for regular (non-flow) chat: styled like the
       flow panel's narration lines but rendered directly in the message
       list between the user message and the assistant response. */
    .chat-tool-activity {
        margin: 4px 0 4px 2px;
    }
    .chat-tool-activity-line {
        padding: 2px 0 2px 4px;
        color: var(--text-muted);
        font-style: italic;
        border-left: 2px solid var(--border);
        margin: 2px 0 2px 2px;
        padding-left: 8px;
        font-size: 12px;
    }
    .chat-tool-images {
        margin: 4px 0 4px 2px;
        padding-left: 10px;
    }
    /* Inline capture thumbnails in the flow progress: match the narration
       line indentation (border-left + padding) and add extra separation so
       the image reads as its own line under the tool call. */
    .flow-inline-image {
        margin: 6px 0 6px 2px;
        padding: 4px 0 4px 10px;
        border-left: 2px solid var(--border);
    }
    /* Loop-prevention interruption line: warning color so the user sees
       the agent was stopped for repeating itself. */
    .flow-loop-warning {
        padding: 4px 8px;
        color: var(--warning);
        border-left: 2px solid var(--warning);
        background: color-mix(in srgb, var(--warning) 8%, transparent);
        border-radius: 0 4px 4px 0;
        margin: 4px 0 4px 2px;
        font-size: 12px;
    }
    /* Animated ellipsis appended to the latest narration line while its
       step is still running, so it is clear work is in progress. */
    .flow-narration-dots::after {
        content: '';
        display: inline-block;
        width: 1.2em;
        text-align: left;
        animation: flow-dots 1.5s steps(4, end) infinite;
    }
    @keyframes flow-dots {
        0%   { content: ''; }
        25%  { content: '.'; }
        50%  { content: '..'; }
        75%  { content: '...'; }
        100% { content: ''; }
    }
    .flow-step-response {
        padding: 4px 0 4px 4px;
        border-left: 2px solid var(--accent);
        margin: 2px 0 2px 2px;
        padding-left: 8px;
        font-size: 12px;
        color: var(--text);
    }
    .flow-step-response :global(p) { margin: 4px 0; }
    .flow-step-response :global(pre) { margin: 4px 0; }

    .flow-step-label { flex: 1; }

    .flow-step-type {
        font-size: 10px;
        color: var(--text-muted);
        text-transform: uppercase;
    }
    .flow-step-subagent {
        font-size: 10px;
        color: var(--warning);
        background: color-mix(in srgb, var(--warning) 12%, transparent);
        border: 1px solid color-mix(in srgb, var(--warning) 30%, transparent);
        border-radius: 3px;
        padding: 1px 5px;
        margin-left: 4px;
    }

    .stats-bar {
        padding: 4px 12px;
        font-size: 11px;
        color: var(--text-muted);
        border-top: 1px solid var(--border);
        background: var(--bg-secondary);
        font-variant-numeric: tabular-nums;
    }
    .stats-bar.live {
        color: var(--success);
    }
    .repo-context-bar {
        display: flex;
        gap: 6px;
        padding: 4px 12px 0;
        align-items: center;
    }
    .repo-picker-wrap, .branch-picker-wrap, .server-picker-wrap, .flow-picker-wrap, .tool-picker-wrap {
        position: relative;
    }
    .repo-chip {
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
        border-radius: 4px;
        color: var(--text);
        font-size: 11px;
        padding: 3px 8px;
        cursor: pointer;
        display: flex;
        align-items: center;
        gap: 4px;
    }
    .repo-chip:hover { border-color: var(--accent); }
    .repo-chip.branch { color: var(--text-muted); }
    .repo-chip.server { color: var(--text-muted); }
    .repo-chip.flow { color: var(--text-muted); }
    .repo-chip.tools { color: var(--text-muted); }
    .server-offline { color: var(--text-muted); font-size: 8px; vertical-align: middle; }
    .chip-arrow { font-size: 9px; color: var(--text-muted); }
    .repo-dropdown {
        position: absolute;
        bottom: 100%;
        left: 0;
        margin-bottom: 4px;
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 6px;
        padding: 4px;
        display: flex;
        flex-direction: column;
        gap: 2px;
        z-index: 100;
        box-shadow: 0 4px 12px rgba(0,0,0,0.3);
        max-height: 240px;
        overflow-y: auto;
        min-width: 160px;
    }
    .repo-option {
        background: transparent;
        border: none;
        color: var(--text);
        font-size: 12px;
        padding: 4px 8px;
        border-radius: 4px;
        cursor: pointer;
        text-align: left;
        white-space: nowrap;
    }
    .repo-option:hover { background: var(--bg-tertiary); }
    .repo-option.active { color: var(--accent); }
    .repo-option.empty { color: var(--text-muted); cursor: default; }
    .repo-option.create { color: var(--success, #9ece6a); border-top: 1px solid var(--border); border-radius: 0 0 4px 4px; }
    .repo-section-label {
        font-size: 9px;
        font-weight: 600;
        text-transform: uppercase;
        letter-spacing: 0.5px;
        color: var(--text-muted);
        padding: 4px 8px 2px;
        margin-top: 2px;
    }
    .repo-section-label:first-of-type {
        margin-top: 0;
    }
    .branch-row {
        display: flex;
        align-items: center;
        border-radius: 4px;
    }
    .branch-row .branch-select { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; }
    .branch-row.active { background: var(--bg-tertiary); }
    .branch-delete {
        background: transparent;
        border: none;
        cursor: pointer;
        font-size: 11px;
        padding: 4px 6px;
        border-radius: 4px;
        opacity: 0;
        transition: opacity 0.1s;
        flex-shrink: 0;
    }
    .branch-row:hover .branch-delete { opacity: 0.7; }
    .branch-delete:hover { opacity: 1 !important; background: color-mix(in srgb, var(--error, #f7768e) 20%, transparent); }
    .new-branch-row {
        display: flex;
        gap: 4px;
        padding: 4px;
        border-top: 1px solid var(--border);
    }
    .new-branch-row input {
        flex: 1;
        background: var(--bg);
        border: 1px solid var(--border);
        border-radius: 4px;
        color: var(--text);
        font-size: 12px;
        padding: 3px 6px;
        min-width: 0;
    }
    .new-branch-row input:focus { outline: none; border-color: var(--accent); }
    .branch-list-label {
        font-size: 10px;
        text-transform: uppercase;
        letter-spacing: 0.5px;
        color: var(--text-muted);
        padding: 4px 8px 2px;
    }
    .branch-base-toggle {
        display: block;
        width: 100%;
        background: transparent;
        border: none;
        border-top: 1px solid var(--border);
        color: var(--text-muted);
        font-size: 11px;
        padding: 5px 8px;
        cursor: pointer;
        text-align: left;
    }
    .branch-base-toggle:hover { color: var(--text); background: var(--bg-tertiary); }
    .branch-base-list {
        max-height: 160px;
        overflow-y: auto;
        border-top: 1px solid var(--border);
    }
    .repo-option.base-option { width: 100%; text-align: left; }
    .repo-option.base-option.remote { color: var(--text-muted); font-style: italic; }
    .repo-option.base-option.active { color: var(--accent); }
    .repo-option.empty { color: var(--text-muted); font-style: italic; cursor: default; }
    .input-area {
        display: flex;
        flex-wrap: wrap;
        gap: 8px;
        padding: 12px;
        border-top: 1px solid var(--border);
        align-items: flex-end;
    }
    .editor-toolbar {
        width: 100%;
        display: flex;
        gap: 2px;
        padding: 4px 0;
        order: -1;
    }
    .editor-container {
        position: relative;
        flex: 1;
        min-width: 0;
    }
    .clear-btn {
        position: absolute;
        top: 4px;
        right: 8px;
        z-index: 10;
        background: transparent;
        border: none;
        color: var(--text-muted);
        font-size: 14px;
        cursor: pointer;
        padding: 2px 4px;
        border-radius: 4px;
        opacity: 0.6;
        transition: opacity 0.15s;
    }
    .clear-btn:hover {
        opacity: 1;
        color: var(--text);
    }
    .toolbar-btn {
        background: transparent;
        border: 1px solid transparent;
        color: var(--text-muted);
        font-size: 12px;
        padding: 4px 8px;
        border-radius: 4px;
        cursor: pointer;
        font-family: inherit;
        line-height: 1;
    }
    .toolbar-btn:hover {
        background: var(--bg-tertiary);
        border-color: var(--border);
        color: var(--text);
    }
    .lang-picker {
        position: absolute;
        bottom: 100%;
        left: 0;
        margin-bottom: 4px;
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 6px;
        padding: 4px;
        display: grid;
        grid-template-columns: repeat(3, 1fr);
        gap: 2px;
        z-index: 100;
        box-shadow: 0 4px 12px rgba(0,0,0,0.3);
        max-height: 200px;
        overflow-y: auto;
    }
    .lang-option {
        padding: 4px 8px;
        border: none;
        background: transparent;
        color: var(--text);
        font-size: 12px;
        border-radius: 4px;
        cursor: pointer;
        white-space: nowrap;
    }
    .lang-option:hover {
        background: var(--bg-tertiary);
    }
    .input-area > button {
        padding: 8px 16px;
        border-radius: 6px;
        border: none;
        background: var(--accent);
        color: white;
        cursor: pointer;
        font-weight: 500;
        height: 40px;
        box-sizing: border-box;
        align-self: flex-end;
    }
    .input-area > button:disabled {
        opacity: 0.5;
        cursor: not-allowed;
    }
    .input-area > .stop-btn {
        background: var(--error);
    }
    .input-area > .stop-btn:hover {
        filter: brightness(1.1);
    }
    /* Context-window ring: far right of the markdown toolbar row. */
    .context-ring {
        position: relative;
        width: 25px;
        height: 25px;
        margin-left: auto;
        align-self: center;
        flex-shrink: 0;
        cursor: default;
    }
    .context-ring svg {
        display: block;
    }
    .context-ring-label {
        position: absolute;
        inset: 0;
        display: flex;
        align-items: center;
        justify-content: center;
        font-size: 8px;
        font-weight: 600;
        color: var(--text-muted);
        pointer-events: none;
    }
    .context-ring.compacting .context-ring-label {
        color: var(--error);
    }
    /* Popup bubble pointing at the ring. */
    .context-ring-bubble {
        position: absolute;
        bottom: calc(100% + 8px);
        right: 0;
        width: 220px;
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 6px;
        padding: 8px 10px;
        font-size: 11px;
        line-height: 1.5;
        color: var(--text);
        box-shadow: 0 4px 12px rgba(0, 0, 0, 0.4);
        z-index: 20;
        pointer-events: none;
    }
    .context-ring-bubble .bubble-title {
        font-weight: 600;
        margin-bottom: 2px;
        color: var(--text);
    }
    .context-ring-bubble .bubble-hint {
        margin-top: 4px;
        color: var(--text-muted);
        font-size: 10px;
    }
    .context-ring-bubble .bubble-arrow {
        position: absolute;
        bottom: -5px;
        right: 8px;
        width: 8px;
        height: 8px;
        background: var(--bg-secondary);
        border-right: 1px solid var(--border);
        border-bottom: 1px solid var(--border);
        transform: rotate(45deg);
    }
    .recording-indicator {
        position: relative;
        height: 40px;
        min-width: 120px;
        background: var(--bg-tertiary);
        border: 1px solid var(--danger, #e5534b);
        border-radius: 6px;
        overflow: hidden;
        display: flex;
        align-items: center;
        justify-content: center;
        box-sizing: border-box;
        align-self: flex-end;
    }
    .rec-level-bar {
        position: absolute;
        left: 0;
        top: 0;
        bottom: 0;
        background: color-mix(in srgb, var(--danger, #e5534b) 30%, transparent);
        transition: width 0.1s ease;
    }
    .rec-label {
        position: relative;
        font-size: 11px;
        color: var(--text);
        white-space: nowrap;
        padding: 0 8px;
    }
    .mic-btn {
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        font-size: 16px;
        padding: 8px 12px;
    }
    .mic-btn.disabled {
        opacity: 0.35;
        cursor: not-allowed;
        filter: grayscale(1);
    }
    .mic-btn.recording {
        background: var(--danger, #e5534b);
        border-color: var(--danger, #e5534b);
        animation: mic-pulse 1.2s ease-in-out infinite;
    }
    @keyframes mic-pulse {
        0%, 100% { opacity: 1; }
        50% { opacity: 0.55; }
    }
    .mic-btn.starting {
        opacity: 0.7;
    }
    .spin-icon {
        display: inline-block;
        font-size: 18px;
        animation: mic-spin 1.5s linear infinite;
    }
    @keyframes mic-spin {
        from { transform: rotate(0deg); }
        to { transform: rotate(360deg); }
    }
</style>
