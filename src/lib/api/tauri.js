import { invoke } from '@tauri-apps/api/core';

export const api = {
    // Sessions
    createSession: (title) => invoke('create_session', { title }),
    listSessions: () => invoke('list_sessions'),
    sendMessage: (sessionId, content) => invoke('send_message', { sessionId, content }),
    compressSession: (sessionId) => invoke('compress_session', { sessionId }),

    // Models
    listModels: () => invoke('list_models'),
    setActiveModel: (modelId) => invoke('set_active_model', { modelId }),

    // Servers
    startServer: (name) => invoke('start_server', { name }),
    stopServer: (name) => invoke('stop_server', { name }),
    serverStatus: (name) => invoke('server_status', { name }),

    // System
    getSystemStats: () => invoke('get_system_stats'),

    // Git
    gitStatus: (repoPath) => invoke('git_status', { repoPath }),
    gitDiff: (repoPath, file) => invoke('git_diff', { repoPath, file }),
    gitStage: (repoPath, files) => invoke('git_stage', { repoPath, files }),
    gitCommit: (repoPath, message) => invoke('git_commit', { repoPath, message }),
    gitLog: (repoPath, limit) => invoke('git_log', { repoPath, limit }),
};
