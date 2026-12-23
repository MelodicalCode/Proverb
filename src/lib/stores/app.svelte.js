// Global app state using Svelte 5 runes
export const state = $state({
    activePanel: 'chat',
    sessions: [],
    activeSession: null,
    systemStats: null,
    servers: [],
    models: [],
    activeModel: null,
});
