import { invoke } from '@tauri-apps/api/core';

export const api = {
    // Sessions
    createSession: (title) => invoke('create_session', { title }),
    listSessions: () => invoke('list_sessions'),
    getSessionMessages: (sessionId) => invoke('get_session_messages', { sessionId }),
    deleteMessage: (sessionId, timestamp) => invoke('delete_message', { sessionId, timestamp }),
    /**
     * @param {string} sessionId
     * @param {string} role
     * @param {string} content
     * @param {string} forwardedFrom
     * @param {number | null} sourceMessageId
     * @param {string} targetTitle
     */
    forwardMessage: (sessionId, role, content, forwardedFrom, sourceMessageId = null, targetTitle = 'Chat') => invoke('forward_message', { sessionId, role, content, forwardedFrom, sourceMessageId, targetTitle }),
    getSessionContextUsage: (sessionId, server = null) => invoke('get_session_context_usage', { sessionId, server }),
    sendMessage: (sessionId, content, server = null, flowId = null, toolPermission = 'manual') => invoke('send_message', { sessionId, content, server, flowId, toolPermission }),
    compressSession: (sessionId) => invoke('compress_session', { sessionId }),
    /** @param {string} sessionId @param {string} repoName @param {string} repoPath @param {string | null} [repoBranch] */
    setSessionRepo: (sessionId, repoName, repoPath, repoBranch = null) => invoke('set_session_repo', { sessionId, repoName, repoPath, repoBranch }),
    setSessionServer: (sessionId, server = null) => invoke('set_session_server', { sessionId, server }),
    setSessionFlow: (sessionId, flowId = null) => invoke('set_session_flow', { sessionId, flowId }),
    setSessionDisabledTools: (sessionId, disabled) => invoke('set_session_disabled_tools', { sessionId, disabled }),
    setSessionForcedManualTools: (sessionId, forced) => invoke('set_session_forced_manual_tools', { sessionId, forced }),
    getSessionFlow: (sessionId) => invoke('get_session_flow', { sessionId }),
    closeSession: (sessionId) => invoke('close_session', { sessionId }),
    renameSession: (sessionId, title) => invoke('rename_session', { sessionId, title }),

    // Models
    listModels: () => invoke('list_models'),
    setActiveModel: (baseUrl, modelId, contextWindow, apiKey = null) => invoke('set_active_model', { baseUrl, modelId, contextWindow, apiKey }),
    getActiveModel: () => invoke('get_active_model'),

    // Servers
    /** @returns {Promise<Array<{ name: string, running: boolean, installed: boolean, update_available: { current: string, latest: string, commits_behind: number | null } | null, url: string, pid: number | null, started_by: string, status_message: string }>>} */
    listServers: () => invoke('list_servers'),
    probeServerModels: (url, apiKey = null, serverId = null) => invoke('probe_server_models', { url, apiKey, serverId }),
    /** @param {string} url @param {string | null} [apiKey] @param {string | null} [serverId] */
    listCustomServerModels: (url, apiKey = null, serverId = null) => invoke('list_custom_server_models', { url, apiKey, serverId }),
    startServer: (name) => invoke('start_server', { name }),
    stopServer: (name) => invoke('stop_server', { name }),
    serverStatus: (name) => invoke('server_status', { name }),
    serverLog: (name, lines) => invoke('server_log', { name, lines }),
    listServerModels: (name) => invoke('list_server_models', { name }),
    getServerModel: (name) => invoke('get_server_model', { name }),
    switchServerModel: (name, model, configFile) => invoke('switch_server_model', { name, model, configFile }),
    downloadServerModel: (name, model) => invoke('download_server_model', { name, model }),
    /** @param {string} name */
    installServer: (name) => invoke('install_server', { name }),
    /** @param {string} name */
    updateServer: (name) => invoke('update_server', { name }),
    /** @param {string} name */
    getServerUpdateLog: (name) => invoke('get_server_update_log', { name }),
    fetchAvailableModels: (name) => invoke('fetch_available_models', { name }),
    getServerConfig: (name) => invoke('get_server_config', { name }),
    saveServerConfig: (name, config) => invoke('save_server_config', { name, config }),
    /** @returns {Promise<{ name: string, url: string, api_key: string | null, model: string } | null>} */
    getSttEndpoint: () => invoke('get_stt_endpoint'),
    /** @param {{ name: string, url: string, api_key: string | null, model: string } | null} config */
    saveSttEndpoint: (config) => invoke('save_stt_endpoint', { config }),
    saveServerConfigAsNew: (name, config, newFilename) => invoke('save_server_config_as_new', { name, config, newFilename }),
    listBasaltConfigs: () => invoke('list_basalt_configs'),
    getBasaltConfigModels: () => invoke('get_basalt_config_models'),
    getActiveBasaltConfig: () => invoke('get_active_basalt_config_name'),
    setBasaltConfig: (filename) => invoke('set_basalt_config', { filename }),
    getCustomServerConfig: () => invoke('get_custom_server_config'),
    addCustomServer: (config) => invoke('add_custom_server', { config }),
    updateCustomServer: (id, name, url, apiKey, model) => invoke('update_custom_server', { id, name, url, apiKey, model }),
    removeCustomServer: (id) => invoke('remove_custom_server', { id }),
    resolveChatServer: (name) => invoke('resolve_chat_server', { name }),
    getDefaultServer: () => invoke('get_default_server'),
    saveDefaultServer: (server = null) => invoke('save_default_server', { server }),
    getAgentCanvasSettings: () => invoke('get_agent_canvas_settings'),
    saveAgentCanvasSettings: (settings) => invoke('save_agent_canvas_settings', { settings }),
    listToolDefinitions: () => invoke('list_tool_definitions'),
    checkServerAvailable: (name) => invoke('check_server_available', { name }),

    // System
    getSystemStats: () => invoke('get_system_stats'),

    // Agent canvas flows
    listFlows: () => invoke('list_flows'),
    loadFlow: (id) => invoke('load_flow', { id }),
    saveFlow: (id, name, canvas) => invoke('save_flow', { id, name, canvas }),
    createFlow: (name) => invoke('create_flow', { name }),
    deleteFlow: (id) => invoke('delete_flow', { id }),
    setActiveFlow: (id) => invoke('set_active_flow', { id }),
    getActiveFlowId: () => invoke('get_active_flow_id'),
    exportFlow: (id, path) => invoke('export_flow', { id, path }),
    importFlow: (path) => invoke('import_flow', { path }),
    /** @param {string} html @param {string} path */
    exportMessagePdf: (html, path) => invoke('export_message_pdf', { html, path }),
    /** @param {string | null} sessionId @param {string} html @param {string | null} filename */
    exportSessionPdf: (sessionId, html, filename) => invoke('export_session_pdf', { sessionId, html, filename }),
    /** Ephemeral chat images: metadata list, base64 data URL, and registration. */
    /** @param {string} sessionId */
    listSessionImages: (sessionId) => invoke('list_session_images', { sessionId }),
    /** @param {string} sessionId @param {string} imageId */
    readSessionImage: (sessionId, imageId) => invoke('read_session_image', { sessionId, imageId }),
    /** @param {string} sessionId @param {string} path @param {string | null} source */
    saveSessionImage: (sessionId, path, source = null) => invoke('save_session_image', { sessionId, path, source }),
    /** @param {string} path @param {string} base64 */
    writeImageFile: (path, base64) => invoke('write_image_file', { path, base64 }),
    runFlow: (flowId, userMessage = null, sessionId = null) => invoke('run_flow', { flowId, userMessage, sessionId }),
    stopFlow: (flowId) => invoke('stop_flow', { flowId }),
    stopChat: (sessionId) => invoke('stop_chat', { sessionId }),
    resolveToolLimitPrompt: (flowId, extend, requestId = null) => invoke('resolve_tool_limit_prompt', { flowId, extend, requestId }),
    resolveToolApproval: (id, approve) => invoke('resolve_tool_approval', { id, approve }),
    /** @param {string} requestId @param {string} choice @param {number | null} [threshold] @param {number | null} [extraAttempts] */
    resolveCoverageDecision: (requestId, choice, threshold = null, extraAttempts = null) => invoke('resolve_coverage_decision', { requestId, choice, threshold, extraAttempts }),
    /** @param {string} sessionId @param {'manual'|'assisted'|'allow_all'} mode */
    setToolPermission: (sessionId, mode) => invoke('set_tool_permission', { sessionId, mode }),
    setChatDisabledTools: (sessionId, disabled) => invoke('set_chat_disabled_tools', { sessionId, disabled }),
    setChatForcedManualTools: (sessionId, forced) => invoke('set_chat_forced_manual_tools', { sessionId, forced }),
    /**
     * Answer a pending plan-node question set.
     * @param {string} id - The plan-questions request id.
     * @param {string} answer - The user's combined answers.
     */
    resolvePlanQuestions: (id, answer) => invoke('resolve_plan_questions', { id, answer }),
    /**
     * Submit freeform feedback for a pending plan-node revision round.
     * @param {string} id - The plan-feedback request id.
     * @param {string} feedback - The user's feedback text.
     */
    resolvePlanFeedback: (id, feedback) => invoke('resolve_plan_feedback', { id, feedback }),
    /**
     * Approve or reject a pending plan-node design approval.
     * @param {string} id - The plan-approval request id.
     * @param {boolean} approved - True to approve the design document.
     * @param {string | null} feedback - Optional rejection feedback.
     */
    resolvePlanApproval: (id, approved, feedback = null) => invoke('resolve_plan_approval', { id, approved, feedback }),
    /**
     * Answer a pending user-confirmation request raised by any node.
     * @param {string} id - The confirmation request id.
     * @param {boolean} approved - True to confirm; false to redirect.
     * @param {string | null} feedback - Optional redirect feedback.
     */
    resolveUserConfirmation: (id, approved, feedback = null) => invoke('resolve_user_confirmation', { id, approved, feedback }),
    /**
     * Answer a pending instruction-append proposal raised by a node.
     * @param {string} id - The proposal request id.
     * @param {boolean} approved - True to append; false to reject.
     * @param {string | null} feedback - On approval: extra text the user wants
     *   appended alongside the proposal. On rejection: redirect feedback.
     */
    resolveInstructionProposal: (id, approved, feedback = null) => invoke('resolve_instruction_proposal', { id, approved, feedback }),
    /**
     * Answer a pending sudo password request raised by the run_command sudo
     * gate. The password is delivered only to the spawned `sudo -S` child's
     * stdin — never shown to the agent, never persisted.
     * @param {string} id - The sudo request id.
     * @param {string | null} password - The user-typed password, or null to
     *   cancel (the backend reports BLOCKED to the agent).
     */
    resolveSudoRequest: (id, password) => invoke('resolve_sudo_request', { id, password }),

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
    gitUnpushedCount: (repoPath) => invoke('git_unpushed_count', { repoPath }),
    gitPush: (repoPath) => invoke('git_push', { repoPath }),
    gitStash: (repoPath, message = []) => invoke('git_stash', { repoPath, message }),
    gitStashPop: (repoPath) => invoke('git_stash_pop', { repoPath }),
    gitUndoCommit: (repoPath) => invoke('git_undo_commit', { repoPath }),
    gitAmend: (repoPath) => invoke('git_amend', { repoPath }),
    gitPullRebase: (repoPath, branch = null, merge = false) => invoke('git_pull_rebase', { repoPath, branch, merge }),
    gitConflictedFiles: (repoPath) => invoke('git_conflicted_files', { repoPath }),
    gitConflictSide: (repoPath, file, side) => invoke('git_conflict_side', { repoPath, file, side }),
    gitResolveFile: (repoPath, file, content) => invoke('git_resolve_file', { repoPath, file, content }),
    gitContinueMerge: (repoPath) => invoke('git_continue_merge', { repoPath }),
    gitAbortMerge: (repoPath) => invoke('git_abort_merge', { repoPath }),
    gitLog: (repoPath, limit) => invoke('git_log', { repoPath, limit }),
    listGithubRepos: (username) => invoke('list_github_repos', { username }),
    gitBranches: (repoPath) => invoke('git_branches', { repoPath }),
    gitCurrentBranch: (repoPath) => invoke('git_current_branch', { repoPath }),
    gitCheckout: (repoPath, branch) => invoke('git_checkout', { repoPath, branch }),
    gitFetchBranches: (repoPath) => invoke('git_fetch_branches', { repoPath }),
    /** @param {string} repoPath @param {string} branch @param {string | null} [base] */
    gitCreateBranch: (repoPath, branch, base = null) => invoke('git_create_branch', { repoPath, branch, base }),
    gitListRemoteBranches: (repoPath) => invoke('git_list_remote_branches', { repoPath }),
    /** @returns {Promise<string>} */
    getHomeDir: () => invoke('get_home_dir'),
    listSubdirectories: (path) => invoke('list_subdirectories', { path }),
    gitCloneRepo: (sshUrl, destDir) => invoke('git_clone_repo', { sshUrl, destDir }),
    gitGraphLog: (repoPath, limit) => invoke('git_graph_log', { repoPath, limit }),
    gitDeleteBranch: (repoPath, branch, local, remote) => invoke('git_delete_branch', { repoPath, branch, local, remote }),
};
