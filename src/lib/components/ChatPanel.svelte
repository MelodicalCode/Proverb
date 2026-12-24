<script>
    import { state as app } from '$lib/stores/app.svelte.js';
    import { api } from '$lib/api/tauri.js';
    import { onMount, onDestroy } from 'svelte';
    import { listen } from '@tauri-apps/api/event';
    import { marked } from 'marked';
    import DOMPurify from 'dompurify';
    import ChatEditor from './ChatEditor.svelte';

    marked.setOptions({ breaks: true });

    function renderMarkdown(text) {
        return DOMPurify.sanitize(marked.parse(text));
    }


    let input = $state('');
    let tiptapEditor = $state(null);
    let showLangPicker = $state(false);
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
    let unlistenStats = null;
    let session = $state(null);
    let liveStats = $state(null);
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

    onMount(async () => {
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
        return session;
    }

    function scrollToBottom() {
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

    async function send() {
        // Get markdown from tiptap editor
        if (tiptapEditor) {
            input = htmlToMarkdown(tiptapEditor.getHTML());
        }
        if (!input.trim() || sending) return;
        const content = input.trim();
        input = '';
        if (tiptapEditor) tiptapEditor.commands.clearContent();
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

            unlistenDelta = await listen(`chat://delta/${s.id}`, (event) => {
                streamingContent += event.payload.content;
                scrollToBottom();
            });
            unlistenStats = await listen(`chat://stats/${s.id}`, (event) => {
                liveStats = event.payload;
            });
            unlistenDone = await listen(`chat://done/${s.id}`, (event) => {
                if (streamingContent) {
                    messages = [...messages, { role: 'assistant', content: streamingContent, timestamp: Date.now() }];
                    streamingContent = '';
                }
                lastResponseStats = event.payload;
                liveStats = null;
                cleanupListeners();
            });

            await api.sendMessage(s.id, messageContent);
        } catch (e) {
            messages = [...messages, { role: 'error', content: String(e), timestamp: Date.now() }];
            cleanupListeners();
        }
        sending = false;
        scrollToBottom();
    }

    function cleanupListeners() {
        if (unlistenDelta) { unlistenDelta(); unlistenDelta = null; }
        if (unlistenDone) { unlistenDone(); unlistenDone = null; }
        if (unlistenStats) { unlistenStats(); unlistenStats = null; }
    }


    function formatStats(stats) {
        if (!stats) return '';
        const tps = stats.tokens_per_sec?.toFixed(1) ?? '?';
        const secs = stats.elapsed_secs?.toFixed(1) ?? '?';
        return `${stats.tokens ?? 0} tokens · ${tps} tok/s · ${secs}s`;
    }

    async function newChat() {
        cleanupListeners();
        session = null;
        app.activeSession = null;
        messages = [];
        streamingContent = '';
        input = '';
        if (tiptapEditor) tiptapEditor.commands.clearContent();
    }

    onMount(async () => {
        checkWhisper();
        whisperPoll = setInterval(checkWhisper, 5000);
        try {
            const sessions = await api.listSessions();
            if (sessions.length > 0) {
                session = sessions[0];
                app.activeSession = session;
                const history = await api.getSessionMessages(session.id);
                messages = history.map(m => ({ role: m.role, content: m.content, timestamp: Date.now() }));
                scrollToBottom();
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
        <button class="new-chat" onclick={newChat} title="Start a new chat">+ New Chat</button>
    </div>
    <div class="messages" bind:this={messagesEl}>
        {#each messages as msg}
            <div class="message {msg.role}">
                {#if msg.role === 'assistant'}
                    <div class="content markdown">{@html renderMarkdown(msg.content)}</div>
                {:else}
                    <div class="content">{msg.content}</div>
                {/if}
            </div>
        {/each}
        {#if streamingContent}
            <div class="message assistant">
                <div class="content markdown">{@html renderMarkdown(streamingContent)}<span class="cursor">▊</span></div>
            </div>
        {:else if sending}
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
        <button onclick={send} disabled={sending || !input.trim()}>Send</button>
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
        padding: 6px 12px;
        border-bottom: 1px solid var(--border);
        background: var(--bg-secondary);
    }
    .new-chat {
        background: transparent;
        border: 1px solid var(--border);
        color: var(--text-muted);
        font-size: 12px;
        padding: 3px 10px;
        border-radius: 4px;
        cursor: pointer;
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
        border: 1px solid var(--border);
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
