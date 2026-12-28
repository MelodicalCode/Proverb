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
    // Repo selected in the Explorer's source control panel, mirrored into the chat
    selectedRepo: null, // { name, path }
});
