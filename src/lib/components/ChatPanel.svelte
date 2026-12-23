<script>
    import { state } from '$lib/stores/app.svelte.js';
    import { api } from '$lib/api/tauri.js';

    let input = $state('');
    let messages = $state([]);
    let sending = $state(false);

    async function send() {
        if (!input.trim() || !state.activeSession) return;
        const content = input.trim();
        input = '';
        sending = true;
        messages = [...messages, { role: 'user', content, timestamp: Date.now() }];
        try {
            const response = await api.sendMessage(state.activeSession.id, content);
            messages = [...messages, { role: 'assistant', content: response, timestamp: Date.now() }];
        } catch (e) {
            messages = [...messages, { role: 'error', content: String(e), timestamp: Date.now() }];
        }
        sending = false;
    }

    function onKeydown(e) {
        if (e.key === 'Enter' && !e.shiftKey) {
            e.preventDefault();
            send();
        }
    }
</script>

<div class="chat-panel">
    <div class="messages">
        {#each messages as msg}
            <div class="message {msg.role}">
                <div class="role">{msg.role}</div>
                <div class="content">{msg.content}</div>
            </div>
        {/each}
        {#if sending}
            <div class="message assistant">
                <div class="role">assistant</div>
                <div class="content thinking">Thinking...</div>
            </div>
        {/if}
    </div>
    <div class="input-area">
        <textarea
            bind:value={input}
            onkeydown={onKeydown}
            placeholder="Send a message..."
            rows="3"
        ></textarea>
        <button onclick={send} disabled={sending || !input.trim()}>Send</button>
    </div>
</div>

<style>
    .chat-panel {
        display: flex;
        flex-direction: column;
        height: 100%;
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
    .thinking {
        opacity: 0.6;
        font-style: italic;
    }
    .input-area {
        display: flex;
        gap: 8px;
        padding: 12px;
        border-top: 1px solid var(--border);
    }
    textarea {
        flex: 1;
        resize: none;
        padding: 8px;
        border-radius: 6px;
        border: 1px solid var(--border);
        background: var(--bg);
        color: var(--text);
        font-family: inherit;
        font-size: 14px;
    }
    button {
        padding: 8px 16px;
        border-radius: 6px;
        border: none;
        background: var(--accent);
        color: white;
        cursor: pointer;
        font-weight: 500;
    }
    button:disabled {
        opacity: 0.5;
        cursor: not-allowed;
    }
</style>
