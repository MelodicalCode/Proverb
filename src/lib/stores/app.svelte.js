// Global app state using Svelte 5 runes
/**
 * @typedef {Object} ServerUpdateInfo
 * @property {string} current
 * @property {string} latest
 * @property {number | null} commits_behind
 */

/**
 * @typedef {Object} ServerStatus
 * @property {string} name
 * @property {boolean} running
 * @property {boolean} installed
 * @property {ServerUpdateInfo | null} update_available
 * @property {string} url
 * @property {number | null} pid
 * @property {string} started_by
 * @property {string} status_message
 */

/**
 * @type {{
 *   activePanel: string,
 *   terminalOpen: boolean,
 *   sessions: any[],
 *   activeSession: any,
 *   systemStats: any,
 *   servers: ServerStatus[],
 *   serverStarting: Record<string, boolean>,
 *   models: any[],
 *   activeModel: any,
 *   processing: boolean,
 *   chatTps: any[],
 *   selectedRepo: any,
 *   colorScheme: string,
 *   [key: string]: any
 * }}
 */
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
