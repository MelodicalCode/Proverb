<script>
    import { state as app } from '$lib/stores/app.svelte.js';
    import { api } from '$lib/api/tauri.js';
    import { onMount, onDestroy } from 'svelte';
    import { listen } from '@tauri-apps/api/event';
    import { marked } from 'marked';
    import DOMPurify from 'dompurify';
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


    let input = $state('');
    let tiptapEditor = $state(null);
    let showLangPicker = $state(false);

    // Repo/branch context for the chat — local repos under ~/Repos
    const REPOS_DIR = '/home/dylan/Repos';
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
        // Terminal nodes must be Finish nodes.
        for (const n of nodes) {
            if (outgoing.get(n.id).length === 0 && n.type !== 'output') return false;
        }
        // Decisions need yes/no branching.
        for (const n of nodes) {
            if (n.type === 'decision' && outgoing.get(n.id).length < 2) return false;
        }
        return true;
    }

    async function loadChatFlows() {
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
        } catch (e) { console.error('Failed to load flows:', e); }
    }

    // Load the selected flow's node list so the progress panel can show every
    // node (including pending ones like Finish) from the start of a run.
    async function loadFlowNodeList(flowId) {
        if (!flowId) { flowNodeList = []; return; }
        try {
            const data = await api.loadFlow(flowId);
            flowNodeList = (data.nodes || []).map(n => ({
                id: n.id,
                label: n.label,
                type: n.type,
                agent: n.agent || 'main',
            }));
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
        if (flowPickerOpen) loadChatFlows();
    }

    function selectChatFlow(flow) {
        activeFlow = flow ? flow.id : null;
        flowPickerOpen = false;
        if (session) api.setSessionFlow(session.id, activeFlow).catch(e => console.error(e));
    }

    function activeFlowName() {
        if (!activeFlow) return null;
        return chatFlows.find(f => f.id === activeFlow)?.name || activeFlow;
    }

    async function loadChatServers() {
        try {
            const servers = await api.listServers();
            chatServers = servers.filter(s => s.name !== 'Whisper');
        } catch (e) { console.error('Failed to load servers:', e); }
        try {
            defaultServer = await api.getDefaultServer();
        } catch (e) { console.error('Failed to load default server:', e); }
    }

    // Refresh the server list each time the picker opens so running state stays current
    function toggleServerPicker() {
        serverPickerOpen = !serverPickerOpen;
        repoPickerOpen = false;
        branchPickerOpen = false;
        flowPickerOpen = false;
        if (serverPickerOpen) loadChatServers();
    }

    async function selectChatServer(name) {
        activeServer = name;
        serverPickerOpen = false;
        if (session) api.setSessionServer(session.id, name).catch(e => console.error(e));
    }

    async function loadReposForChat() {
        try {
            const dirs = await api.listSubdirectories(REPOS_DIR);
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

    let messages = $state([]);
    let sending = $state(false);
    let streamingContent = $state('');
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
    // Flow-mode progress: [{ node_id, node_label, node_type, status: 'pending'|'running'|'done' }]
    let flowSteps = $state([]);
    // Flow manager narration lines shown alongside the progress list.
    let flowNarration = $state([]);
    // True once the flow run finishes successfully (green completion dot).
    let flowComplete = $state(false);
    // Tool-limit prompt: { node_label, limit } while a step awaits a choice.
    let toolLimitPrompt = $state(null);
    // Completed flow panels collapse; the user can expand to review the steps.
    let flowProgressExpanded = $state(false);
    // Per-section collapse state for the flow progress panel.
    let collapsedSections = $state({});
    // The flow's full node list (label + type), used to render pending nodes.
    let flowNodeList = $state([]);
    let maxToolCalls = $state(6);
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
    // Context-window usage for the active session: { used_tokens,
    // context_window, fraction }. fraction drives the ring indicator.
    let contextUsage = $state(null);
    // Hover state for the context ring's popup bubble.
    let contextRingHover = $state(false);

    async function refreshContextUsage() {
        if (!session) { contextUsage = null; return; }
        try {
            contextUsage = await api.getSessionContextUsage(session.id, activeServer);
        } catch (e) {
            contextUsage = null;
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

    async function checkWhisper() {
        try {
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
        app.activeSession = session;
        activeTabId = session.id;
        chatTabs = [...chatTabs, { id: session.id, title: session.title, updated_at: session.updated_at }];
        // New chats start with no repo context of their own
        return session;
    }

    async function loadTabs() {
        try {
            chatTabs = await api.listSessions();
        } catch (e) { console.error(e); }
    }

    // Switch to an existing chat tab — loads its history without erasing anything
    async function switchTab(tab) {
        if (tab.id === activeTabId) return;
        cleanupListeners();
        sending = false;
        streamingContent = '';
        input = '';
        if (tiptapEditor) tiptapEditor.commands.clearContent();
        try {
            const history = await api.getSessionMessages(tab.id);
            session = tab;
            activeTabId = tab.id;
            app.activeSession = tab;
            messages = history.map(m => ({ role: m.role, content: m.content, timestamp: m.timestamp || Date.now() }));
            lastResponseStats = null;
            liveStats = null;
            activeServer = tab.server || null;
            activeFlow = tab.flow || null;
            // Make sure the flow list is loaded so the id resolves to its name.
            if (activeFlow && chatFlows.length === 0) loadChatFlows();
            scrollToBottom();
            applyTabContext(tab);
            refreshContextUsage();
        } catch (e) { console.error(e); }
    }

    async function closeTab(tabId) {
        // Mark the session closed so it isn't restored on the next launch
        api.closeSession(tabId).catch(e => console.error(e));
        chatTabs = chatTabs.filter(t => t.id !== tabId);
        if (activeTabId === tabId) {
            if (chatTabs.length > 0) {
                await switchTab(chatTabs[0]);
            } else {
                await newChat();
            }
        }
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

    const URL_RE = /https?:\/\/[^\s<>"')]+/g;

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
    async function checkServerReady() {
        const target = activeServer || defaultServer;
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
    let dispatching = false;

    async function send() {
        // Get markdown from tiptap editor
        if (tiptapEditor) {
            input = htmlToMarkdown(tiptapEditor.getHTML());
        }
        if (!input.trim() || sending || dispatching) return;
        const content = input.trim();
        // Clear the editor immediately so the prompt doesn't linger while
        // the message dispatches.
        input = '';
        if (tiptapEditor) tiptapEditor.commands.clearContent();
        await dispatchMessage(content);
    }

    // Resend a previously sent user prompt (hover ↻ button on a bubble).
    async function resendMessage(content) {
        if (!content || sending || dispatching) return;
        await dispatchMessage(content);
    }

    // Delete a user prompt bubble from the chat (and from persisted history).
    async function deleteMessage(msg) {
        const idx = messages.indexOf(msg);
        if (idx === -1) return;
        messages = messages.filter((_, i) => i !== idx);
        // Persist the deletion so it stays deleted after a refresh/restart.
        if (session && msg.timestamp) {
            api.deleteMessage(session.id, msg.timestamp).catch(e => console.error(e));
        }
    }

    // Stop whatever the AI is currently doing for this chat: an in-flight
    // flow run or a direct streaming response.
    async function stopChat() {
        if (!session) return;
        try {
            await api.stopChat(session.id);
        } catch (e) {
            console.error('stopChat failed:', e);
        }
    }

    async function dispatchMessage(content) {
        if (dispatching) return;
        dispatching = true;
        // A new message starts a fresh run: clear the previous flow panel.
        cleanupListeners();
        flowRunStart = null;

        // Block the send (without consuming the draft) if the target server
        // isn't up — show an inline notice in the chat instead.
        const blocked = await checkServerReady();
        if (blocked) {
            messages = [...messages, { role: 'error', content: blocked, timestamp: Date.now() }];
            dispatching = false;
            scrollToBottom();
            return;
        }

        sending = true;
        messages = [...messages, { role: 'user', content, timestamp: Date.now() }];
        scrollToBottom();

        try {
            const s = await ensureSession();
            streamingContent = '';

            // Auto-fetch any URLs the user pasted and include content in the message
            let messageContent = content;
            const urls = content.match(URL_RE) || [];
            for (const url of urls.slice(0, 3)) {
                try {
                    const page = await api.fetchUrl(url);
                    messageContent += `\n\n[Content fetched from ${page.url}]\nTitle: ${page.title}\n\n${page.content.slice(0, 8000)}`;
                } catch (e) {
                    messageContent += `\n\n[Failed to fetch ${url}: ${e}]`;
                }
            }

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
                pendingDelta += event.payload.content;
                // Flow runs don't emit live stats; approximate them from the
                // streamed output so the timer/tok/s footer stays alive.
                if (activeFlow) {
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
                const finalContent = streamingContent + pendingDelta;
                pendingDelta = '';
                if (finalContent) {
                    messages = [...messages, { role: 'assistant', content: finalContent, timestamp: Date.now() }];
                    streamingContent = '';
                }
                // A user-initiated stop: show the stopped marker in the chat.
                if (event.payload?.stopped) {
                    messages = [...messages, { role: 'assistant', content: '*Stopped by user.*', timestamp: Date.now() }];
                }
                lastResponseStats = event.payload;
                liveStats = null;
                // Mark the flow as complete (the panel stays visible, collapsed,
                // above the response) and detach the run listeners without
                // clearing the panel state.
                if (activeFlow) flowComplete = true;
                detachRunListeners();
                // Refresh tab titles/order (session updated_at changed)
                loadTabs();
                // Context usage grew with the new messages.
                refreshContextUsage();
            });
            if (activeFlow) {
                // Flow mode: load the full node list so pending nodes (e.g.
                // Finish) show from the start, then track progress + errors.
                await loadFlowNodeList(activeFlow);
                api.getAgentCanvasSettings()
                    .then(s => { if (s?.max_tool_calls_per_node) maxToolCalls = s.max_tool_calls_per_node; })
                    .catch(e => console.error(e));
                flowSteps = flowNodeList.map(n => ({
                    node_id: n.id,
                    node_label: n.label,
                    node_type: n.type,
                    agent: n.agent,
                    status: 'pending',
                }));
                collapsedSections = {};
                unlistenStepStart = await listen(`chat://step-start/${s.id}`, (event) => {
                    const p = event.payload || {};
                    const idx = flowSteps.findIndex(st => st.node_id === p.node_id && st.status === 'pending');
                    if (idx >= 0) {
                        flowSteps = flowSteps.map((st, i) => i === idx ? { ...st, status: 'running', agent: p.agent || st.agent } : st);
                    } else {
                        flowSteps = [...flowSteps, { node_id: p.node_id, node_label: p.node_label, node_type: p.node_type, agent: p.agent, status: 'running' }];
                    }
                    scrollToBottom();
                });
                unlistenStepDone = await listen(`chat://step-done/${s.id}`, (event) => {
                    const p = event.payload || {};
                    const idx = flowSteps.findLastIndex(st => st.node_id === p.node_id && st.status === 'running');
                    if (idx >= 0) {
                        flowSteps = flowSteps.map((st, i) => i === idx ? { ...st, status: 'done' } : st);
                    }
                });
                unlistenError = await listen(`chat://error/${s.id}`, (event) => {
                    messages = [...messages, { role: 'error', content: event.payload?.message || 'Flow error', timestamp: Date.now() }];
                    cleanupListeners();
                });
                unlistenNarration = await listen(`chat://narration/${s.id}`, (event) => {
                    flowNarration = [...flowNarration, {
                        message: event.payload?.message || '',
                        node_id: event.payload?.node_id || null,
                    }];
                    scrollToBottom();
                });
                unlistenToolLimit = await listen(`chat://tool-limit/${s.id}`, (event) => {
                    toolLimitPrompt = event.payload || { node_label: '', limit: 0 };
                    scrollToBottom();
                });
            }

            await api.sendMessage(s.id, messageContent, activeServer, activeFlow);
        } catch (e) {
            // A user-initiated stop is expected — no error bubble for it.
            const msg = String(e);
            if (!msg.includes('Stopped by user') && !msg.includes('Flow was stopped')) {
                messages = [...messages, { role: 'error', content: msg, timestamp: Date.now() }];
            }
            cleanupListeners();
        }
        sending = false;
        dispatching = false;
        scrollToBottom();
    }

    // Detach event listeners without touching the flow panel state, so a
    // completed flow's panel stays visible (collapsed) above the response.
    function detachRunListeners() {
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
    }

    function cleanupListeners() {
        detachRunListeners();
        flowSteps = [];
        flowNarration = [];
        flowComplete = false;
        toolLimitPrompt = null;
        flowProgressExpanded = false;
        collapsedSections = {};
        flowNodeList = [];
    }

    // Resolve the tool-limit prompt: extend by another batch or end the step.
    async function resolveToolLimit(extend) {
        if (!session || !activeFlow) return;
        const flowId = activeFlow;
        toolLimitPrompt = null;
        try {
            await api.resolveToolLimitPrompt(flowId, extend);
        } catch (e) { console.error('Failed to resolve tool limit:', e); }
    }


    function formatStats(stats) {
        if (!stats) return '';
        const tps = stats.tokens_per_sec?.toFixed(1) ?? '?';
        const secs = stats.elapsed_secs?.toFixed(1) ?? '?';
        return `${stats.tokens ?? 0} tokens · ${tps} tok/s · ${secs}s`;
    }

    async function newChat() {
        cleanupListeners();
        sending = false;
        streamingContent = '';
        input = '';
        lastResponseStats = null;
        liveStats = null;
        if (tiptapEditor) tiptapEditor.commands.clearContent();
        // Create the session immediately so its tab appears right away
        try {
            session = await api.createSession('New Chat');
            app.activeSession = session;
            activeTabId = session.id;
            // Append to the right so existing tabs keep their position
            chatTabs = [...chatTabs.filter(t => t.id !== session.id), session];
            // New chat starts with its own empty context — don't inherit the previous tab's repo or server
            activeRepo = null;
            branches = [];
            activeBranch = '';
            app.selectedRepo = null;
            activeServer = null;
            activeFlow = null;
        } catch (e) { console.error(e); }
        messages = [];
        scrollToBottom();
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
            .then(s => { if (s?.max_tool_calls_per_node) maxToolCalls = s.max_tool_calls_per_node; })
            .catch(e => console.error(e));
        // Load the flow list so a restored session's flow id resolves to its name.
        loadChatFlows();
        try {
            // Restore exactly the tabs that were open when the app last closed
            const sessions = await api.listSessions();
            chatTabs = sessions;
            if (sessions.length > 0) {
                session = sessions[0];
                activeTabId = sessions[0].id;
                app.activeSession = session;
                activeServer = sessions[0].server || null;
                activeFlow = sessions[0].flow || null;
                const history = await api.getSessionMessages(session.id);
                messages = history.map(m => ({ role: m.role, content: m.content, timestamp: m.timestamp || Date.now() }));
                scrollToBottom();
                // Restore the repo + branch this session was targeting
                applyTabContext(session);
                refreshContextUsage();
            }
        } catch (e) { console.error(e); }
    });

    onDestroy(() => {
        if (whisperPoll) clearInterval(whisperPoll);
        cleanupListeners();
        unlistenChunk?.();
        unlistenSpeechText?.();
        unlistenSpeechError?.();
        unlistenSpeechStatus?.();
        unlistenSpeechLevel?.();
    });
</script>

<div class="chat-panel">
    <div class="chat-header">
        <div class="chat-tabs" bind:this={chatTabsEl} onwheel={tabsWheel}>
            {#each chatTabs as tab}
                <div class="chat-tab" class:active={tab.id === activeTabId}>
                    {#if renamingTabId === tab.id}
                        <input type="text" class="tab-rename" bind:value={renameValue}
                            onkeydown={(e) => { if (e.key === 'Enter') commitRename(); if (e.key === 'Escape') renamingTabId = ''; }}
                            onblur={commitRename}
                            autofocus />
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
    <div class="messages" bind:this={messagesEl} onscroll={onMessagesScroll}>
        {#each messages as msg}
            <div class="message {msg.role}">
                {#if msg.role === 'assistant'}
                    <div class="content markdown">{@html renderMarkdown(msg.content)}</div>
                {:else}
                    <div class="content">{msg.content}</div>
                    {#if msg.role === 'user'}
                        <button
                            class="delete-btn"
                            title="Delete this prompt"
                            disabled={sending}
                            onclick={() => deleteMessage(msg)}
                        >🗑</button>
                        <button
                            class="resend-btn"
                            title="Resend this prompt"
                            disabled={sending}
                            onclick={() => resendMessage(msg.content)}
                        >↻</button>
                    {/if}
                {/if}
            </div>
        {/each}
        {#if flowSteps.length || flowNarration.length}
            <div class="flow-progress" class:collapsed={flowComplete && !flowProgressExpanded}>
                <button
                    class="flow-progress-title"
                    onclick={() => { if (flowComplete) flowProgressExpanded = !flowProgressExpanded; }}
                    class:clickable={flowComplete}
                >
                    ⧉ Flow progress
                    {#if flowComplete}
                        <span class="flow-progress-toggle">{flowProgressExpanded ? '▾' : '▸'}</span>
                    {/if}
                </button>
                {#if !flowComplete || flowProgressExpanded}
                    {#each flowSteps as st (st.node_id)}
                        {@const narrationForStep = flowNarration.filter(l => l.node_id === st.node_id)}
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
                            {#if !collapsedSections[st.node_id]}
                                {#each narrationForStep as line}
                                    <div class="flow-narration">{@html renderMarkdown(line.message)}</div>
                                {/each}
                                {#if toolLimitPrompt && toolLimitPrompt.node_id === st.node_id}
                                    <div class="tool-limit-prompt">
                                        <div class="tool-limit-text">
                                            Step "{toolLimitPrompt.node_label}" hit its tool-call limit
                                            ({toolLimitPrompt.limit} rounds). Extend or end the step?
                                            <span class="tool-limit-hint">(This can be adjusted via the settings gear in the top right.)</span>
                                        </div>
                                        <div class="tool-limit-buttons">
                                            <button class="tool-limit-btn" onclick={() => resolveToolLimit(false)}>End step</button>
                                            <button class="tool-limit-btn tool-limit-extend" onclick={() => resolveToolLimit(true)}>+ Extend {toolLimitPrompt.limit}</button>
                                        </div>
                                    </div>
                                {/if}
                            {/if}
                        </div>
                    {/each}
                    {@const orphanNarration = flowNarration.filter(l => !l.node_id || !flowSteps.some(st => st.node_id === l.node_id))}
                    {#each orphanNarration as line}
                        <div class="flow-narration">{@html renderMarkdown(line.message)}</div>
                    {/each}
                    {#if flowComplete}
                        <div class="flow-complete">● Flow complete</div>
                    {/if}
                {/if}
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
    </div>
    {#if sending && liveStats}
        <div class="stats-bar live">{formatStats(liveStats)}</div>
    {:else if lastResponseStats}
        <div class="stats-bar">{formatStats(lastResponseStats)}</div>
    {/if}
    <div class="repo-context-bar">
        <div class="repo-picker-wrap">
            <button class="repo-chip" onclick={() => { repoPickerOpen = !repoPickerOpen; branchPickerOpen = false; flowPickerOpen = false; }} title="Switch repository">
                {activeRepo ? '⌂ ' + activeRepo.name : '⌂ Select repository'} <span class="chip-arrow">▾</span>
            </button>
            {#if repoPickerOpen}
                <div class="repo-dropdown">
                    {#each localRepos as repo}
                        <button class="repo-option" class:active={activeRepo?.name === repo.name}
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
                <button class="repo-chip branch" onclick={() => { branchPickerOpen = !branchPickerOpen; repoPickerOpen = false; flowPickerOpen = false; if (!branchPickerOpen) { newBranchMode = false; newBranchName = ''; newBranchBase = ''; showRemoteList = false; } }} title="Switch branch" disabled={repoBranchLoading}>
                    {repoBranchLoading ? '...' : '⎇ ' + (activeBranch || '?')} <span class="chip-arrow">▾</span>
                </button>
                {#if branchPickerOpen}
                    <div class="repo-dropdown">
                        <div class="branch-list-label">Local branches</div>
                        {#each branches as branch}
                            {@const isCurrent = branch === activeBranch}
                            <div class="branch-row" class:active={isCurrent}>
                                <button class="repo-option branch-select" class:active={isCurrent}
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
                                    autofocus />
                                <button class="repo-option create" onclick={createBranch} disabled={!newBranchName.trim()}>Create</button>
                            </div>
                            <button class="branch-base-toggle" onclick={toggleRemoteList}>
                                {showRemoteList ? '▾' : '▸'} Base: {newBranchBase || activeBranch || 'HEAD'}
                            </button>
                            {#if showRemoteList}
                                <div class="branch-base-list">
                                    <button class="repo-option base-option" class:active={newBranchBase === activeBranch}
                                        onclick={() => { newBranchBase = activeBranch; showRemoteList = false; }}>
                                        {activeBranch || 'HEAD'} (current)
                                    </button>
                                    {#each branches as b}
                                        {#if b !== activeBranch}
                                            <button class="repo-option base-option" class:active={newBranchBase === b}
                                                onclick={() => { newBranchBase = b; showRemoteList = false; }}>
                                                {b}
                                            </button>
                                        {/if}
                                    {/each}
                                    {#each remoteBranches as rb}
                                        {@const localName = rb.includes('/') ? rb.split('/').slice(1).join('/') : rb}
                                        <button class="repo-option base-option remote" class:active={newBranchBase === rb}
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
            <button class="repo-chip server" onclick={toggleServerPicker} title="Choose which AI server this chat talks to">
                {activeServer ? '✦ ' + activeServer : '✦ ' + (defaultServer ? 'Default: ' + defaultServer : 'Default: not set')} <span class="chip-arrow">▾</span>
            </button>
            {#if serverPickerOpen}
                <div class="repo-dropdown">
                    <button class="repo-option" class:active={activeServer === null}
                        onclick={() => selectChatServer(null)}
                        title={defaultServer ? 'Route to the default server set in Settings' : 'No default server set — pick one in Settings'}>
                        {defaultServer ? 'Default: ' + defaultServer : 'Default: not set'}
                    </button>
                    {#each chatServers as server}
                        <button class="repo-option" class:active={activeServer === server.name}
                            onclick={() => selectChatServer(server.name)}
                            title={server.running ? server.name + ' is running' : server.name + ' is not running'}>
                            {server.name}{#if !server.running} <span class="server-offline">●</span>{/if}
                        </button>
                    {/each}
                    {#if chatServers.length === 0}
                        <div class="repo-option empty">No servers found</div>
                    {/if}
                </div>
            {/if}
        </div>
        <div class="flow-picker-wrap">
            <button class="repo-chip flow" onclick={toggleFlowPicker} title="Route this chat's messages through a flow">
                {activeFlow ? '⧉ ' + (activeFlowName() || 'Flow') : '⧉ No flow'} <span class="chip-arrow">▾</span>
            </button>
            {#if flowPickerOpen}
                <div class="repo-dropdown">
                    <button class="repo-option" class:active={activeFlow === null}
                        onclick={() => selectChatFlow(null)}
                        title="Send messages directly to the AI server">
                        No flow
                    </button>
                    {#each chatFlows.filter(f => f.valid) as flow}
                        <button class="repo-option" class:active={activeFlow === flow.id}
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
            {#if contextUsage && contextUsage.context_window > 0}
                {@const frac = contextUsage.fraction}
                {@const pct = Math.round(frac * 100)}
                {@const ringColor = frac >= 0.85 ? 'var(--error)' : frac >= 0.6 ? 'var(--warning)' : 'var(--accent)'}
                <div
                    class="context-ring"
                    class:compacting={frac >= 0.85}
                    onmouseenter={() => contextRingHover = true}
                    onmouseleave={() => contextRingHover = false}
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
                    {#if contextRingHover}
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
        {#if sending}
            <button class="stop-btn" onclick={stopChat} title="Stop the AI's response">⏹ Stop</button>
        {:else}
            <button onclick={send} disabled={!input.trim()}>Send</button>
        {/if}
    </div>
</div>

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
        border: 1px solid var(--border);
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
        border: 1px solid var(--accent);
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
        border: 1px solid var(--border);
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
        padding: 12px;
        display: flex;
        flex-direction: column;
        gap: 8px;
    }
    .message {
        padding: 8px 12px;
        border-radius: 8px;
        max-width: 85%;
    }
    .message.user {
        align-self: flex-end;
        background: var(--accent);
        color: white;
        position: relative;
    }

    /* Delete button: overlays the top-right corner of a user bubble on hover. */
    .delete-btn {
        position: absolute;
        top: -7px;
        right: 6px;
        width: 18px;
        height: 18px;
        display: none;
        align-items: center;
        justify-content: center;
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
        border-radius: 50%;
        color: var(--text-muted);
        font-size: 9px;
        line-height: 1;
        cursor: pointer;
        padding: 0;
        box-shadow: 0 2px 6px rgba(0, 0, 0, 0.3);
    }
    .message.user:hover .delete-btn {
        display: flex;
    }
    .delete-btn:hover:not(:disabled) {
        color: var(--error);
        border-color: var(--error);
    }
    .delete-btn:disabled {
        opacity: 0.5;
        cursor: not-allowed;
    }

    /* Resend button: overlays the bottom-right corner of a user bubble on hover. */
    .resend-btn {
        position: absolute;
        bottom: -7px;
        right: 6px;
        width: 18px;
        height: 18px;
        display: none;
        align-items: center;
        justify-content: center;
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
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
    .message.assistant {
        align-self: flex-start;
        background: var(--bg-tertiary);
    }
    .message.error {
        align-self: flex-start;
        background: #2d1b1b;
        color: var(--error);
    }
    .role {
        font-size: 11px;
        opacity: 0.7;
        margin-bottom: 4px;
        text-transform: uppercase;
    }
    .content {
        white-space: pre-wrap;
        word-break: break-word;
    }
    .markdown {
        white-space: normal;
    }
    .markdown :global(h1), .markdown :global(h2), .markdown :global(h3), .markdown :global(h4) {
        margin: 8px 0 4px 0;
        font-size: 14px;
    }
    .markdown :global(p) {
        margin: 4px 0;
    }
    .markdown :global(ul), .markdown :global(ol) {
        margin: 4px 0;
        padding-left: 20px;
    }
    .markdown :global(code) {
        background: var(--bg);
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
        padding: 8px;
        border-radius: 6px;
        overflow-x: auto;
        margin: 6px 0;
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
        border: 1px solid var(--border);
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

    .flow-step-spinner {
        color: var(--accent);
        animation: flow-spin 1.2s linear infinite;
        display: inline-block;
    }

    @keyframes flow-spin {
        from { transform: rotate(0deg); }
        to { transform: rotate(360deg); }
    }

    .flow-narration {
        padding: 2px 0 2px 4px;
        color: var(--text-muted);
        font-style: italic;
        border-left: 2px solid var(--border);
        margin: 2px 0 2px 2px;
        padding-left: 8px;
    }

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
    .repo-picker-wrap, .branch-picker-wrap, .server-picker-wrap, .flow-picker-wrap {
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
    .branch-row:hover .branch-delete, .branch-row:hover .branch-pull { opacity: 0.7; }
    .branch-delete:hover { opacity: 1 !important; background: color-mix(in srgb, var(--error, #f7768e) 20%, transparent); }
    .branch-pull {
        background: transparent;
        border: none;
        cursor: pointer;
        font-size: 11px;
        padding: 4px 6px;
        border-radius: 4px;
        opacity: 0;
        transition: opacity 0.1s;
        flex-shrink: 0;
        color: var(--accent);
    }
    .branch-pull:hover { opacity: 1 !important; background: color-mix(in srgb, var(--accent) 20%, transparent); }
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
