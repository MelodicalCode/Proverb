import { invoke } from '@tauri-apps/api/core';

export const api = {
    // Sessions
    createSession: (title) => invoke('create_session', { title }),
    listSessions: () => invoke('list_sessions'),
    getSessionMessages: (sessionId) => invoke('get_session_messages', { sessionId }),
    sendMessage: (sessionId, content) => invoke('send_message', { sessionId, content }),
    compressSession: (sessionId) => invoke('compress_session', { sessionId }),
    setSessionRepo: (sessionId, repoName, repoPath, repoBranch = null) => invoke('set_session_repo', { sessionId, repoName, repoPath, repoBranch }),
    closeSession: (sessionId) => invoke('close_session', { sessionId }),
    renameSession: (sessionId, title) => invoke('rename_session', { sessionId, title }),

    // Models
    listModels: () => invoke('list_models'),
    setActiveModel: (baseUrl, modelId, contextWindow) => invoke('set_active_model', { baseUrl, modelId, contextWindow }),
    getActiveModel: () => invoke('get_active_model'),

    // Servers
    listServers: () => invoke('list_servers'),
    probeServerModels: (url) => invoke('probe_server_models', { url }),
    startServer: (name) => invoke('start_server', { name }),
    stopServer: (name) => invoke('stop_server', { name }),
    serverStatus: (name) => invoke('server_status', { name }),
    serverLog: (name, lines) => invoke('server_log', { name, lines }),
    listServerModels: (name) => invoke('list_server_models', { name }),
    getServerModel: (name) => invoke('get_server_model', { name }),
    switchServerModel: (name, model) => invoke('switch_server_model', { name, model }),
    downloadServerModel: (name, model) => invoke('download_server_model', { name, model }),
    fetchAvailableModels: (name) => invoke('fetch_available_models', { name }),
    getServerConfig: (name) => invoke('get_server_config', { name }),
    saveServerConfig: (name, config) => invoke('save_server_config', { name, config }),

    // System
    getSystemStats: () => invoke('get_system_stats'),

    // Terminal
    spawnTerminal: (cols, rows) => invoke('spawn_terminal', { cols, rows }),
    writeTerminal: (id, data) => invoke('write_terminal', { id, data }),
    resizeTerminal: (id, cols, rows) => invoke('resize_terminal', { id, cols, rows }),
    killTerminal: (id) => invoke('kill_terminal', { id }),

    // Web tools
    fetchUrl: (url) => invoke('fetch_url', { url }),
    webSearch: (query, maxResults) => invoke('web_search', { query, maxResults }),

    // Speech
    startRecording: () => invoke('start_recording'),
    stopRecording: () => invoke('stop_recording'),
    listInputDevices: () => invoke('list_input_devices'),
    getInputDevice: () => invoke('get_input_device'),
    setInputDevice: (device) => invoke('set_input_device', { device }),
    startInputLevel: () => invoke('start_input_level'),
    stopInputLevel: () => invoke('stop_input_level'),

    // Git
    gitStatus: (repoPath) => invoke('git_status', { repoPath }),
    gitDiff: (repoPath, file) => invoke('git_diff', { repoPath, file }),
    gitWorkingDiff: (repoPath) => invoke('git_working_diff', { repoPath }),
    gitStage: (repoPath, files) => invoke('git_stage', { repoPath, files }),
    gitUnstage: (repoPath, files) => invoke('git_unstage', { repoPath, files }),
    gitCommit: (repoPath, message) => invoke('git_commit', { repoPath, message }),
    gitLog: (repoPath, limit) => invoke('git_log', { repoPath, limit }),
    listGithubRepos: (username) => invoke('list_github_repos', { username }),
    gitBranches: (repoPath) => invoke('git_branches', { repoPath }),
    gitCurrentBranch: (repoPath) => invoke('git_current_branch', { repoPath }),
    gitCheckout: (repoPath, branch) => invoke('git_checkout', { repoPath, branch }),
    gitFetchBranches: (repoPath) => invoke('git_fetch_branches', { repoPath }),
    gitCreateBranch: (repoPath, branch, base = null) => invoke('git_create_branch', { repoPath, branch, base }),
    gitListRemoteBranches: (repoPath) => invoke('git_list_remote_branches', { repoPath }),
    listSubdirectories: (path) => invoke('list_subdirectories', { path }),
    gitCloneRepo: (sshUrl, destDir) => invoke('git_clone_repo', { sshUrl, destDir }),
    gitGraphLog: (repoPath, limit) => invoke('git_graph_log', { repoPath, limit }),
    gitDeleteBranch: (repoPath, branch, local, remote) => invoke('git_delete_branch', { repoPath, branch, local, remote }),
};
