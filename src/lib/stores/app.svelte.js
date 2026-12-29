// Global app state using Svelte 5 runes
export const state = $state({
    activePanel: 'chat',
    terminalOpen: false,
    sessions: [],
    activeSession: null,
    systemStats: null,
    servers: [],
    serverStarting: {},
    models: [],
    activeModel: null,
    // True while the chat is processing (internal streaming or an external
    // API request awaiting its response). Drives the status dot in the
    // status bar.
    processing: false,
    // Per-chat token throughput stats for the performance monitor's TPS card.
    // Entries: { id, title, tokens, tokensPerSec, elapsedSecs, updatedAt }.
    // Capped at 5; the least-recently-updated chat is evicted first.
    chatTps: [],
    // Repo selected in the Explorer's source control panel, mirrored into the chat
    selectedRepo: null, // { name, path }
    // Active color scheme profile name (e.g. "tokyo-night"); components that
    // hardcode colors (terminal) watch this to re-theme.
    colorScheme: 'tokyo-night',
});
