<script>
    import { state as app } from '$lib/stores/app.svelte.js';
    import { api } from '$lib/api/tauri.js';
    import { onMount, onDestroy } from 'svelte';
    import { listen } from '@tauri-apps/api/event';

    let starting = $state(/** @type {Record<string, boolean>} */ ({}));
    let installing = $state(/** @type {Record<string, boolean>} */ ({}));
    let updating = $state(/** @type {Record<string, boolean>} */ ({}));
    let installProgress = $state(/** @type {Record<string, { phase: string, message: string }>} */ ({}));
    let pollTimer = null;
    let expanded = $state(/** @type {Record<string, boolean>} */ ({}));
    let collapsed = $state(false);
    let sectionCollapsed = $state({ internal: false, external: false });
    let modelDetails = $state(/** @type {Record<string, { model: string, ctx: string }>} */ ({}));
    // Basalt: filename of the config the server card should display (the one
    // the running server was started with, or the active config otherwise).
    let basaltConfigName = $state('');
    let serverLogs = $state(/** @type {Record<string, string>} */ ({}));
    /** @type {Record<string, ReturnType<typeof setInterval>>} */
    let logTimers = {};
    let logEl = $state(null);
    let availableModels = $state(/** @type {Record<string, any[]>} */ ({}));
    let activeModel = $state(/** @type {Record<string, string | null>} */ ({}));
    let switching = $state(/** @type {Record<string, boolean>} */ ({}));
    let modelModal = $state(null); // { name, selected } or null
    let downloadInput = $state('');
    let downloading = $state(false);
    let downloadStatus = $state('');
    let downloadSelected = $state('');
    let downloadCatalog = $state([]);
    let catalogLoading = $state(false);
    let downloadSearch = $state('');
    let capFilters = $state([]);
    let downloadProgress = $state({ phase: '', message: '', total: 0, downloaded: 0 });
    let configModal = $state(null); // { name, config: {...} } or null
    let configLoading = $state(false);
    let basaltConfigs = $state([]); // available Basalt config filenames
    let basaltActiveConfig = $state(''); // active Basalt config filename
    let basaltConfigModels = $state([]); // [{ config_file, model, alias }] for per-model assignment
    let basaltSwitching = $state(false);
    /** @type {{ id: string | null, name: string, url: string, apiKey: string, model: string } | null} */
    let customModal = $state(null); // { id, name, url, apiKey, model } or null (id null = adding new)
    let customSaving = $state(false);
    let customFetchStatus = $state('');
    let customFetching = $state(false);
    let renamingId = $state(null); // id of the custom server being renamed inline
    let renameValue = $state('');
    const INTERNAL_SERVERS = ['Basalt', 'Ollama', 'Whisper'];
    // Custom servers are user-defined; their ids are UUIDs, not in this list.
    const isCustomServer = (name) => !INTERNAL_SERVERS.includes(name);
    let colWidths = $state([28, 8, 10, 10, 10, 10, 12]);
    let draggingCol = $state(null);
    let dragStartX = 0;
    let dragStartWidths = [0, 0, 0, 0, 0, 0, 0];
    let tableEl = $state(null);

    /** @param {import('$lib/stores/app.svelte.js').ServerStatus} server */
    function toggleServerDetails(server) {
        toggleExpand(server.name, server.url);
    }

    /** @param {import('$lib/stores/app.svelte.js').ServerStatus} server */
    function isServerExpanded(server) {
        return !!expanded[server.name];
    }

    /** @param {HTMLInputElement} node */
    function focusRename(node) {
        node.focus();
    }

    /** @param {KeyboardEvent} e @param {number} colIndex */
    function resizeColumn(e, colIndex) {
        if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return;
        e.preventDefault();
        e.stopPropagation();
        const delta = e.key === 'ArrowRight' ? 1 : -1;
        const change = Math.max(6 - colWidths[colIndex], Math.min(delta, colWidths[colIndex + 1] - 6));
        const widths = [...colWidths];
        widths[colIndex] += change;
        widths[colIndex + 1] -= change;
        colWidths = widths;
    }

    function startColDrag(e, colIndex) {
        e.preventDefault();
        e.stopPropagation();
        draggingCol = colIndex;
        dragStartX = e.clientX;
        dragStartWidths = [...colWidths];
        window.addEventListener('mousemove', onColDrag);
        window.addEventListener('mouseup', stopColDrag);
    }

    function onColDrag(e) {
        if (draggingCol === null || !tableEl) return;
        const tableWidth = tableEl.offsetWidth;
        const dx = e.clientX - dragStartX;
        const dpct = (dx / tableWidth) * 100;
        const newWidths = [...dragStartWidths];
        newWidths[draggingCol] = Math.max(6, dragStartWidths[draggingCol] + dpct);
        newWidths[draggingCol + 1] = Math.max(6, dragStartWidths[draggingCol + 1] - dpct);
        colWidths = newWidths;
    }

    function stopColDrag() {
        draggingCol = null;
        window.removeEventListener('mousemove', onColDrag);
        window.removeEventListener('mouseup', stopColDrag);
    }

    let filteredCatalog = $derived(
        downloadCatalog.filter(m => {
            const matchesSearch = !downloadSearch.trim() || m.name.toLowerCase().includes(downloadSearch.toLowerCase());
            let matchesCap = true;
            if (capFilters.length > 0) {
                const filter = capFilters[0];
                if (filter === 'uncensored') {
                    const name = m.name.toLowerCase();
                    matchesCap = name.includes('uncens') || name.includes('abliterat') || name.includes('heretic') || name.includes('unbound') || name.includes('dolphin') || name.includes('openbmx');
                } else {
                    matchesCap = getModelCapabilities(m.name).includes(filter);
                }
            }
            return matchesSearch && matchesCap;
        })
    );

    function getModelCapabilities(modelName) {
        const name = modelName.toLowerCase();
        const caps = [];
        if (name.includes('vl') || name.includes('vision') || name.includes('llava') || name.includes('gemma3') || name.includes('gemma-4')) caps.push('image');
        if (name.includes('code') || name.includes('codellama') || name.includes('deepseek-coder') || name.includes('starcoder') || name.includes('phi4')) caps.push('code');
        if (name.includes('video') || name.includes('omni')) caps.push('video');
        if (name.includes('audio') || name.includes('whisper') || name.includes('speech')) caps.push('audio');
        if (name.includes('embed')) caps.push('embed');
        if (caps.length === 0) caps.push('text');
        return caps;
    }

    async function loadCatalog(serverName) {
        catalogLoading = true;
        downloadCatalog = [];
        try {
            downloadCatalog = await api.fetchAvailableModels(serverName);
        } catch (e) {
            downloadStatus = 'Failed to load catalog: ' + e;
        }
        catalogLoading = false;
    }

    let stickToBottom = $state(true);

    async function fetchLog(name) {
        try {
            serverLogs[name] = await api.serverLog(name, 50);
        } catch {
            serverLogs[name] = '';
        }
        if (stickToBottom) {
            requestAnimationFrame(() => {
                if (logEl) logEl.scrollTop = logEl.scrollHeight;
            });
        }
    }

    function onLogScroll() {
        if (!logEl) return;
        const threshold = 30; // px from bottom to consider "at bottom"
        stickToBottom = logEl.scrollHeight - logEl.scrollTop - logEl.clientHeight < threshold;
    }

    function startLogStream(name) {
        if (logTimers[name]) return;
        fetchLog(name);
        logTimers[name] = setInterval(() => fetchLog(name), 1500);
    }

    function stopLogStream(name) {
        if (logTimers[name]) {
            clearInterval(logTimers[name]);
            delete logTimers[name];
        }
    }

    function formatTokens(n) {
        if (n >= 1_000_000) {
            const m = n / 1_000_000;
            return (m % 1 === 0 ? m.toFixed(0) : m.toFixed(1)) + 'M';
        }
        if (n >= 1_000) {
            const k = Math.round(n / 1_000);
            return k + 'K';
        }
        return String(n);
    }

    async function loadModelDetails(name, url) {
        // Custom server: show the model the user configured, not whatever the
        // endpoint lists first (e.g. OpenRouter returns hundreds of models).
        if (isCustomServer(name)) {
            const cfg = customConfigs[name];
            if (!cfg?.url) {
                modelDetails[name] = { model: 'unconfigured', ctx: '' };
                return;
            }
            if (!cfg.model) {
                modelDetails[name] = { model: 'no model set', ctx: '' };
                return;
            }
            modelDetails[name] = { model: cfg.model, ctx: '' };
            return;
        }
        try {
            if (url.includes('11434')) {
                const resp = await fetch(url + '/api/tags');
                const data = await resp.json();
                modelDetails[name] = { model: (data.models || []).map(m => m.name).join(', ') || 'unknown', ctx: '' };
            } else if (url.includes('8178')) {
                // Whisper: no model API; report the model file from the process cmdline
                const details = await api.probeServerModels(url);
                modelDetails[name] = details;
            } else {
                const resp = await fetch(url + '/v1/models');
                const data = await resp.json();
                const m = (data.data || [])[0];
                if (m) {
                    const ctx = m.meta?.n_ctx ? formatTokens(m.meta.n_ctx) : '';
                    modelDetails[name] = { model: m.id, ctx };
                } else {
                    modelDetails[name] = { model: 'unknown', ctx: '' };
                }
            }
        } catch (e) {
            // WebKit may block cross-origin fetch; fall back to backend proxy
            try {
                const details = await api.probeServerModels(url);
                modelDetails[name] = details;
            } catch (e2) {
                modelDetails[name] = { model: 'unavailable', ctx: '' };
            }
        }
    }

    function toggleExpand(name, url) {
        expanded[name] = !expanded[name];
        if (expanded[name]) {
            loadModelDetails(name, url);
            startLogStream(name);
            loadModels(name);
        } else {
            stopLogStream(name);
        }
    }

    async function loadModels(name) {
        try {
            availableModels[name] = await api.listServerModels(name);
            activeModel[name] = await api.getServerModel(name);
        } catch {
            availableModels[name] = [];
            activeModel[name] = null;
        }
    }

    async function openModelModal(name) {
        if (!availableModels[name]?.length) await loadModels(name);
        modelModal = { name, selected: activeModel[name] || availableModels[name]?.[0] || '', modelConfigs: {} };
        // Reset download state for this server
        downloadCatalog = [];
        downloadSearch = '';
        downloadSelected = '';
        downloadStatus = '';
        capFilters = [];
        // For Basalt, load config files and auto-match each model to a config
        if (name === 'Basalt') {
            await refreshBasaltConfigs();
            if (modelModal) {
                await loadBasaltConfigModels();
            }
        }
        // For Whisper, load custom STT endpoint config
        if (name === 'Whisper') {
            await loadSttEndpointConfig();
        }
    }

    // Custom STT endpoint state for Whisper modal
    let sttModal = $state(/** @type {boolean} */ (false));
    let sttSaved = $state(/** @type {{ name: string, url: string, model: string } | null} */ (null));
    let sttSaving = $state(false);
    let sttEndpoint = $state(/** @type {{ name: string, url: string, apiKey: string, model: string } | null} */ (null));
    let sttPresetSelected = $state('');
    let sttModels = $state(/** @type {string[]} */ ([]));
    let sttFetching = $state(false);
    let sttFetchStatus = $state('');

    async function loadSttEndpointConfig() {
        try {
            const cfg = await api.getSttEndpoint();
            sttSaved = cfg;
            sttEndpoint = cfg ? { name: cfg.name, url: cfg.url, apiKey: '', model: cfg.model } : null;
        } catch {
            sttEndpoint = null;
        }
        sttPresetSelected = '';
        sttModels = [];
        sttFetchStatus = '';
    }

    async function openSttModal() {
        await loadSttEndpointConfig();
        sttModal = true;
        sttEndpoint = sttSaved
            ? { name: sttSaved.name, url: sttSaved.url, apiKey: '', model: sttSaved.model }
            : { name: '', url: '', apiKey: '', model: '' };
        sttPresetSelected = '';
        sttModels = [];
        sttFetchStatus = '';
    }

    function closeSttModal() {
        sttModal = false;
    }

    /** @param {string} presetName */
    function applySttPreset(presetName) {
        const preset = STT_PRESETS.find(p => p.name === presetName);
        if (!preset || !sttEndpoint) return;
        sttEndpoint.url = preset.url;
        if (!sttEndpoint.name.trim()) sttEndpoint.name = preset.name;
    }

    async function fetchSttModels() {
        if (!sttEndpoint || !sttEndpoint.url.trim()) {
            sttFetchStatus = 'Enter a URL first';
            return;
        }
        sttFetching = true;
        sttFetchStatus = '';
        sttModels = [];
        const draft = sttEndpoint;
        const url = draft.url.trim();
        const key = draft.apiKey.trim();
        try {
            const models = await api.listCustomServerModels(url, key || null, '__proverb_stt__');
            if (!sttModal || sttEndpoint !== draft || draft.url.trim() !== url || draft.apiKey.trim() !== key) return;
            sttModels = models;
            sttFetchStatus = `Found ${models.length} models`;
        } catch (e) {
            if (sttModal && sttEndpoint === draft) sttFetchStatus = 'Fetch failed: ' + e;
        }
        finally { sttFetching = false; }
    }

    async function saveSttEndpointConfig() {
        if (!sttEndpoint) {
            closeSttModal();
            return;
        }
        if (!sttEndpoint.url.trim() || !sttEndpoint.model.trim()) {
            alert('URL and model are required');
            return;
        }
        sttSaving = true;
        try {
            await api.saveSttEndpoint({
                name: sttEndpoint.name.trim() || 'Custom STT',
                url: sttEndpoint.url.trim(),
                api_key: sttEndpoint.apiKey.trim() || null,
                model: sttEndpoint.model.trim(),
            });
            await loadSttEndpointConfig();
            closeSttModal();
        } catch (e) {
            sttFetchStatus = 'Save failed: ' + e;
        } finally { sttSaving = false; }
    }

    async function useLocalStt() {
        sttSaving = true;
        try {
            await api.saveSttEndpoint(null);
            await loadSttEndpointConfig();
            closeSttModal();
        } catch (e) { sttFetchStatus = 'Save failed: ' + e; }
        finally { sttSaving = false; }
    }

    async function loadBasaltConfigModels() {
        try {
            basaltConfigModels = await api.getBasaltConfigModels();
        } catch {
            basaltConfigModels = [];
        }
    }

    // Match a model to a Basalt config by case-insensitive substring on the
    // config's model filename. Returns the config filename or ''.
    function matchBasaltConfig(model) {
        const m = model.toLowerCase();
        for (const cm of basaltConfigModels) {
            if (cm.model && m.includes(cm.model.toLowerCase())) return cm.config_file;
        }
        return '';
    }

    // Config file assigned to a model row: explicit user pick wins, else auto-match.
    function modelConfigFile(model) {
        const assigned = modelModal?.modelConfigs?.[model];
        if (assigned) return assigned;
        return matchBasaltConfig(model);
    }

    function closeModelModal() {
        modelModal = null;
        downloadInput = '';
        downloading = false;
        downloadStatus = '';
        downloadSelected = '';
        downloadSearch = '';
        capFilters = [];
    }

    // --- Update log modal ---
    let updateLogModal = $state(/** @type {{ name: string, commits: any[], loading: boolean, error: string } | null} */ (null));

    async function openUpdateLogModal(name) {
        updateLogModal = { name, commits: [], loading: true, error: '' };
        try {
            const commits = await api.getServerUpdateLog(name);
            if (updateLogModal?.name === name) {
                updateLogModal = { ...updateLogModal, commits, loading: false };
            }
        } catch (e) {
            if (updateLogModal?.name === name) {
                updateLogModal = { ...updateLogModal, loading: false, error: String(e) };
            }
        }
    }

    function closeUpdateLogModal() {
        updateLogModal = null;
    }

    async function downloadModel() {
        if (!modelModal || !downloadSelected) return;
        downloading = true;
        downloadStatus = '';
        downloadProgress = { phase: '', message: '', total: 0, downloaded: 0 };
        try {
            const result = await api.downloadServerModel(modelModal.name, downloadSelected);
            downloadStatus = result;
            downloadSelected = '';
            downloadSearch = '';
            await loadModels(modelModal.name);
        } catch (e) {
            downloadStatus = 'Failed: ' + e;
        }
        downloadProgress = { phase: '', message: '', total: 0, downloaded: 0 };
        downloading = false;
    }

    // Open the custom-server modal. Pass an existing server to edit it, or
    // nothing to add a new one.
    // Pre-built provider presets: picking one auto-fills the URL and name.
    const PROVIDER_PRESETS = [
        { name: 'OpenRouter', url: 'https://openrouter.ai/api/v1' },
        { name: 'OpenAI', url: 'https://api.openai.com/v1' },
        { name: 'Anthropic', url: 'https://api.anthropic.com/v1' },
        { name: 'Google Gemini', url: 'https://generativelanguage.googleapis.com/v1beta' },
        { name: 'Azure OpenAI', url: '' }, // account-specific endpoint
        { name: 'xAI (Grok)', url: 'https://api.x.ai/v1' },
        { name: 'Groq', url: 'https://api.groq.com/openai/v1' },
        { name: 'Mistral', url: 'https://api.mistral.ai/v1' },
        { name: 'DeepSeek', url: 'https://api.deepseek.com/v1' },
        { name: 'Custom URL', url: '' },
    ];
    // Only providers with an OpenAI-compatible audio transcription API.
    const STT_PRESETS = PROVIDER_PRESETS.filter(p => ['OpenAI', 'Groq', 'Custom URL'].includes(p.name));
    let presetSelected = $state('');
    let customModalModels = $state([]); // model ids fetched for the add/edit modal

    /** @param {import('$lib/stores/app.svelte.js').ServerStatus | null} [server] */
    async function openCustomModal(server = null) {
        if (server) {
            try {
                const all = await api.getCustomServerConfig();
                const cfg = all.find(c => c.id === server.name);
                // The API key never comes back from the backend (it lives in
                // the OS keyring); the field starts empty and a placeholder
                // shows when a key is already stored.
                customModal = {
                    id: server.name,
                    name: cfg?.name || server.name,
                    url: cfg?.url || server.url || '',
                    apiKey: '',
                    model: cfg?.model || '',
                };
            } catch (e) {
                alert('Failed to load custom server config: ' + e);
                customModal = { id: server.name, name: server.name, url: server.url || '', apiKey: '', model: '' };
            }
            presetSelected = '';
        } else {
            customModal = { id: null, name: '', url: '', apiKey: '', model: '' };
            presetSelected = '';
        }
        customModalModels = [];
        customFetchStatus = '';
    }

    function applyPreset(presetName) {
        presetSelected = presetName;
        const preset = PROVIDER_PRESETS.find(p => p.name === presetName);
        if (!preset || !customModal) return;
        customModal.url = preset.url;
        if (!customModal.name.trim()) customModal.name = preset.name;
        customFetchStatus = '';
    }

    function closeCustomModal() {
        customModal = null;
        customFetchStatus = '';
    }

    async function fetchCustomModels() {
        if (!customModal || !customModal.url.trim()) {
            customFetchStatus = 'Enter a URL first';
            return;
        }
        customFetching = true;
        customFetchStatus = '';
        customModalModels = [];
        const draft = customModal;
        const url = draft.url.trim();
        try {
            // Fetch the full model list via the backend proxy (avoids CORS).
            // When editing an existing server with no typed key, pass the
            // server id so the backend uses the stored keyring key.
            const models = await api.listCustomServerModels(
                customModal.url.trim(),
                customModal.apiKey.trim() || null,
                customModal.id || null,
            );
            if (customModal !== draft || draft.url.trim() !== url) return;
            // Sort alphabetically (case-insensitive) for easy scanning.
            customModalModels = [...models].sort((a, b) => a.localeCompare(b, undefined, { sensitivity: 'base' }));
            // Auto-select the first model; the user can pick another from the list.
            if (!customModal.model) customModal.model = models[0];
            customFetchStatus = `Found ${models.length} model${models.length > 1 ? 's' : ''} — pick one below or keep ${models[0]}`;
        } catch (e) {
            if (customModal === draft) customFetchStatus = 'Fetch failed: ' + e;
        }
        finally { customFetching = false; }
    }

    async function saveCustomConfig() {
        if (!customModal) return;
        if (!customModal.url.trim()) {
            customFetchStatus = 'URL is required';
            return;
        }
        if (!customModal.name.trim()) {
            customFetchStatus = 'Name is required';
            return;
        }
        customSaving = true;
        const savedId = customModal.id;
        try {
            if (savedId) {
                // Empty API key field means "keep the existing key" — send null
                // so the backend leaves it untouched. Only a typed key rotates it.
                const keyInput = customModal.apiKey.trim();
                await api.updateCustomServer(
                    savedId,
                    customModal.name.trim(),
                    customModal.url.trim(),
                    keyInput ? keyInput : null,
                    customModal.model.trim() || null,
                );
            } else {
                await api.addCustomServer({
                    name: customModal.name.trim(),
                    url: customModal.url.trim(),
                    apiKey: customModal.apiKey.trim() || null,
                    model: customModal.model.trim() || null,
                });
            }
            closeCustomModal();
            await refresh();
            // Drop cached details so the card re-reads the saved config.
            if (savedId) delete modelDetails[savedId];
        } catch (e) {
            customFetchStatus = 'Save failed: ' + e;
        }
        customSaving = false;
    }

    async function deleteCustomServer(id) {
        const server = app.servers.find(s => s.name === id);
        const name = server?.name || 'this server';
        if (!confirm(`Remove "${name}"? This cannot be undone.`)) return;
        try {
            await api.removeCustomServer(id);
            await refresh();
        } catch (e) {
            alert('Failed to remove custom server: ' + e);
        }
    }

    function startRename(server) {
        renamingId = server.name;
        renameValue = customConfigs[server.name]?.name || server.name;
    }

    async function commitRename() {
        if (!renamingId) return;
        const id = renamingId;
        const name = renameValue.trim();
        renamingId = null;
        // Skip when the name is empty or unchanged — no point calling the backend.
        const current = customConfigs[id]?.name;
        if (!name || name === current) return;
        try {
            await api.updateCustomServer(id, name, null, null, null);
            await refresh();
        } catch (e) {
            alert('Rename failed: ' + e);
        }
    }


    async function openConfigModal(name) {
        configLoading = true;
        try {
            const config = await api.getServerConfig(name);
            configModal = { name, config };
            if (name === 'Basalt') {
                await refreshBasaltConfigs();
            }
        } catch (e) {
            alert('Failed to load config: ' + e);
        }
        configLoading = false;
    }

    async function refreshBasaltConfigs() {
        try {
            basaltConfigs = await api.listBasaltConfigs();
            basaltActiveConfig = (await api.getActiveBasaltConfig()) || '';
        } catch (e) {
            basaltConfigs = [];
            basaltActiveConfig = '';
        }
    }

    async function selectBasaltConfig(filename) {
        if (!configModal || basaltSwitching) return;
        basaltSwitching = true;
        try {
            await api.setBasaltConfig(filename);
            basaltActiveConfig = filename;
            await refreshBasaltConfigName();
            const config = await api.getServerConfig('Basalt');
            configModal = { name: 'Basalt', config };
        } catch (e) {
            alert('Failed to switch Basalt config: ' + e);
        }
        basaltSwitching = false;
    }

    function closeConfigModal() {
        configModal = null;
    }

    async function saveConfig() {
        if (!configModal) return;
        try {
            await api.saveServerConfig(configModal.name, configModal.config);
            configModal = null;
        } catch (e) {
            alert('Failed to save config: ' + e);
        }
    }

    async function saveConfigAsNew() {
        if (!configModal) return;
        const name = prompt('New config filename (must start with basalt_config and end with .json):', 'basalt_config_new.json');
        if (!name) return;
        try {
            await api.saveServerConfigAsNew(configModal.name, configModal.config, name.trim());
            await refreshBasaltConfigs();
            await refreshBasaltConfigName();
            const config = await api.getServerConfig(configModal.name);
            configModal = { name: configModal.name, config };
        } catch (e) {
            alert('Failed to save config as new: ' + e);
        }
    }

    async function confirmModelSwitch() {
        if (!modelModal) return;
        const { name, selected, modelConfigs } = modelModal;
        if (!selected || selected === activeModel[name]) {
            closeModelModal();
            return;
        }
        closeModelModal();
        switching[name] = true;
        try {
            // For Basalt, use the config assigned to the selected model row.
            const basaltConfig = name === 'Basalt'
                ? (modelConfigs?.[selected] || matchBasaltConfig(selected)) || undefined
                : undefined;
            await api.switchServerModel(name, selected, name === 'Basalt' ? basaltConfig : undefined);
            activeModel[name] = selected;
            // The switch restarts the server with a (possibly new) config —
            // refresh the displayed config name and drop stale model details.
            if (name === 'Basalt') await refreshBasaltConfigName();
            delete modelDetails[name];
            const server = app.servers.find(s => s.name === name);
            if (server) {
                loading[name] = true;
                await waitForReady(name, server.url);
                loading[name] = false;
            }
            await refresh();
            loadModels(name);
        } catch (e) {
            alert('Failed to switch model: ' + e);
        }
        switching[name] = false;
    }

    // Preload model details for running servers so the header can show model · ctx
    $effect(() => {
        for (const s of app.servers) {
            if (s.running && !modelDetails[s.name]) {
                loadModelDetails(s.name, s.url);
            }
        }
    });

    // Custom server configs keyed by id — used to show display names and
    // whether an API key is set (the server list only carries the id).
    let customConfigs = $state(/** @type {Record<string, { id: string, name: string, url: string, model: string, hasApiKey: boolean }>} */ ({}));

    async function refreshCustomConfigs() {
        try {
            const all = await api.getCustomServerConfig();
            // Normalize the backend's snake_case fields to camelCase.
            customConfigs = Object.fromEntries(all.map(c => [c.id, {
                id: c.id, name: c.name, url: c.url, model: c.model, hasApiKey: c.has_api_key,
            }]));
        } catch (e) { /* ignore */ }
    }

    async function refresh() {
        try {
            app.servers = await api.listServers();
        } catch (e) { /* ignore */ }
        refreshCustomConfigs();
    }

    let unlistenProgress = /** @type {(() => void) | null} */ (null);
    let destroyed = false;
    let unlistenInstall = /** @type {(() => void) | null} */ (null);

    onMount(() => {
        refresh().then(() => {
            for (const s of app.servers) loadModels(s.name);
        });
        refreshBasaltConfigName();
        pollTimer = setInterval(refresh, 5000);
        listen('download-progress', (event) => {
            downloadProgress = event.payload;
        }).then(fn => { unlistenProgress = fn; });
        listen('install-progress', (event) => {
            const progress = event.payload;
            installProgress[progress.server] = progress;
        }).then(fn => { if (destroyed) fn(); else unlistenInstall = fn; });
    });

    onDestroy(() => {
        destroyed = true;
        if (pollTimer) clearInterval(pollTimer);
        for (const t of Object.values(logTimers)) clearInterval(t);
        if (unlistenProgress) unlistenProgress();
        if (unlistenInstall) unlistenInstall();
    });

    /** @param {string} name */
    async function installServer(name) {
        if (installing[name] || updating[name]) return;
        installing[name] = true;
        installProgress[name] = { phase: 'starting', message: 'Starting install...' };
        try {
            const result = await api.installServer(name);
            installProgress[name] = { phase: 'done', message: result };
            await refresh();
        } catch (e) {
            installProgress[name] = { phase: 'error', message: String(e) };
            alert('Install failed: ' + e);
        }
        installing[name] = false;
    }

    /** @param {string} name */
    async function updateServer(name) {
        if (installing[name] || updating[name]) return;
        updating[name] = true;
        installProgress[name] = { phase: 'updating', message: 'Starting update...' };
        try {
            const result = await api.updateServer(name);
            installProgress[name] = { phase: 'done', message: result };
            await refresh();
        } catch (e) {
            installProgress[name] = { phase: 'error', message: String(e) };
            alert('Update failed: ' + e);
        }
        updating[name] = false;
    }

    let loading = $state(/** @type {Record<string, boolean>} */ ({}));

    async function toggleServer(name) {
        const server = app.servers.find(s => s.name === name);
        if (!server) return;

        starting[name] = true;
        app.serverStarting[name] = true;
        try {
            if (server.running) {
                await api.stopServer(name);
            } else {
                // Capture the config the server is about to start with before
                // starting it, so the card can show which config is in use.
                if (name === 'Basalt') await refreshBasaltConfigName();
                await api.startServer(name);
                // Show loading bar until the server actually responds
                loading[name] = true;
                await waitForReady(name, server.url);
                loading[name] = false;
            }
        } catch (e) {
            console.error('Server toggle failed:', e);
            alert(String(e));
            loading[name] = false;
        }
        // Drop cached model details so the next probe re-reads the live
        // model/context from the server instead of showing stale values.
        delete modelDetails[name];
        starting[name] = false;
        app.serverStarting[name] = false;
        await refresh();
    }

    async function refreshBasaltConfigName() {
        try {
            basaltConfigName = (await api.getActiveBasaltConfig()) || '';
        } catch (e) {
            basaltConfigName = '';
        }
    }

    async function waitForReady(name, url, timeoutMs = 60000) {
        const start = Date.now();
        while (Date.now() - start < timeoutMs) {
            try {
                const resp = await fetch(url, { method: 'GET', signal: AbortSignal.timeout(1500) });
                if (resp.ok || resp.status < 500) return true;
            } catch (e) { /* not up yet */ }
            await new Promise(r => setTimeout(r, 500));
        }
        return false;
    }
</script>

<div class="server-panel">
    <button type="button" class="panel-header" aria-expanded={!collapsed} onclick={() => { collapsed = !collapsed; }}>
        <h3>Servers</h3>
        <span class="panel-arrow">{collapsed ? '▸' : '▾'}</span>
    </button>
    {#if !collapsed}
    <button type="button" class="server-section-label" aria-expanded={!sectionCollapsed.internal} onclick={() => { sectionCollapsed.internal = !sectionCollapsed.internal; }}>
        Internal <span class="panel-arrow">{sectionCollapsed.internal ? '▸' : '▾'}</span>
    </button>
    {#if !sectionCollapsed.internal}
    {#each app.servers.filter(s => INTERNAL_SERVERS.includes(s.name)) as server}
        <div class="server-card">
            <div class="server-item">
                <button type="button" class="row-toggle" aria-label="Toggle server details" aria-expanded={isServerExpanded(server)} onclick={() => toggleExpand(server.name, server.url)}></button>
                <div class="server-info">
                    <span class="server-name">
                        {server.name}
                        {#if modelDetails[server.name]?.model && modelDetails[server.name].model !== 'unknown' && modelDetails[server.name].model !== 'unavailable'}
                            <span class="server-ctx">
                                {modelDetails[server.name].model}
                                {#if modelDetails[server.name].ctx} · {modelDetails[server.name].ctx}{/if}
                            </span>
                        {/if}
                    </span>
                    <span class="server-status-row">
                        <span class="server-status {loading[server.name] || installing[server.name] ? 'starting' : server.running ? 'running' : server.installed === false ? 'stopped' : 'stopped'}">
                            {installing[server.name] ? '◐ Installing' : loading[server.name] ? '◐ Starting' : server.running ? '● ' + server.status_message : server.installed === false ? '○ Not installed' : '○ ' + (server.status_message || 'Stopped')}
                        </span>
                        {#if server.update_available}
                            <button type="button" class="server-update-badge" title="Click to view update details" onclick={(e) => { e.stopPropagation(); openUpdateLogModal(server.name); }}>
                                ↑ Update ({server.update_available.commits_behind})
                            </button>
                        {/if}
                    </span>
                </div>
                <div class="server-actions">
                    {#if server.installed !== false || server.name === 'Whisper'}
                    <button
                        class="swap-btn"
                        title="Switch model"
                        disabled={switching[server.name] || installing[server.name] || updating[server.name]}
                        onclick={(e) => { e.stopPropagation(); openModelModal(server.name); }}
                    >
                        ⇄
                    </button>
                    {/if}
                    {#if server.installed === false}
                    <button
                        onclick={(e) => { e.stopPropagation(); installServer(server.name); }}
                        disabled={installing[server.name] || updating[server.name]}
                        class="start"
                    >
                        {installing[server.name] ? '...' : 'Install'}
                    </button>
                    {:else if server.update_available}
                    <button
                        onclick={(e) => { e.stopPropagation(); updateServer(server.name); }}
                        disabled={updating[server.name] || installing[server.name] || starting[server.name]}
                        title={server.running ? 'Server is running — the update will pull and rebuild; restart the server afterwards to use the new build.' : ''}
                        class="start"
                    >
                        {updating[server.name] ? '...' : 'Update'}
                    </button>
                    {:else}
                    <button
                        onclick={(e) => { e.stopPropagation(); toggleServer(server.name); }}
                        disabled={starting[server.name]}
                        class={server.running ? 'stop' : 'start'}
                    >
                        {starting[server.name] ? '...' : server.running ? 'Stop' : 'Start'}
                    </button>
                    {/if}
                </div>
            </div>
            {#if installing[server.name] || updating[server.name] || installProgress[server.name]?.phase === 'error'}
                <div class="install-progress">
                    <div class="install-progress-msg">{installProgress[server.name]?.message}</div>
                </div>
            {:else if loading[server.name]}
                <div class="loading-bar">
                    <div class="loading-fill"></div>
                    <span class="loading-text">Starting {server.name}...</span>
                </div>
            {/if}
            {#if expanded[server.name]}
                <div class="server-details">
                    <div class="detail-row">
                        <span class="detail-label">URL</span>
                        <span class="detail-value">{server.url}</span>
                    </div>
                    <div class="detail-row">
                        <span class="detail-label">Model</span>
                        <span class="detail-value">{modelDetails[server.name]?.model ?? 'loading...'}</span>
                    </div>
                    {#if modelDetails[server.name]?.ctx}
                        <div class="detail-row">
                            <span class="detail-label">Context</span>
                            <span class="detail-value">{modelDetails[server.name].ctx} tokens</span>
                        </div>
                    {/if}
                    {#if server.name === 'Basalt' && basaltConfigName}
                        <div class="detail-row">
                            <span class="detail-label">Config</span>
                            <span class="detail-value">{basaltConfigName}</span>
                        </div>
                    {/if}
                    {#if server.running && server.started_by}
                        <div class="detail-row">
                            <span class="detail-label">Started by</span>
                            <span class="detail-value">{server.started_by === 'proverb' ? 'Proverb' : 'External'}</span>
                        </div>
                    {/if}
                    {#if server.pid}
                        <div class="detail-row">
                            <span class="detail-label">PID</span>
                            <span class="detail-value">{server.pid}</span>
                        </div>
                    {/if}
                    {#if serverLogs[server.name] !== undefined}
                        <div class="server-terminal" bind:this={logEl} onscroll={onLogScroll}>
                            <pre>{serverLogs[server.name] || 'Restart the server from Proverb to enable live log output.'}</pre>
                        </div>
                    {/if}
                </div>
            {/if}
        </div>
    {/each}
    {/if}
    <button type="button" class="server-section-label" aria-expanded={!sectionCollapsed.external} onclick={() => { sectionCollapsed.external = !sectionCollapsed.external; }}>
        External <span class="panel-arrow">{sectionCollapsed.external ? '▸' : '▾'}</span>
    </button>
    {#if !sectionCollapsed.external}
    {#each app.servers.filter(s => isCustomServer(s.name)) as server}
        <div class="server-card">
            <div class="server-item">
                <button type="button" class="row-toggle" aria-label="Toggle server details" aria-expanded={isServerExpanded(server)} onclick={() => toggleExpand(server.name, server.url)}></button>
                <div class="server-info">
                    {#if renamingId === server.name}
                        <span class="server-name">
                            <input
                                class="rename-input"
                                bind:value={renameValue}
                                onclick={(e) => e.stopPropagation()}
                                onkeydown={(e) => {
                                    if (e.key === 'Enter') { e.currentTarget.blur(); commitRename(); }
                                    if (e.key === 'Escape') { renamingId = null; e.currentTarget.blur(); }
                                }}
                                onblur={commitRename}
                                aria-label="Server name"
                                {@attach focusRename}
                            />
                        </span>
                    {:else}
                        <button
                            type="button"
                            class="server-name rename-trigger"
                            onclick={(e) => { e.stopPropagation(); if (e.detail === 0) startRename(server); else toggleServerDetails(server); }}
                            title="Double-click or press Enter to rename"
                            ondblclick={(e) => { e.stopPropagation(); startRename(server); }}
                        >
                            {customConfigs[server.name]?.name || server.name}
                        </button>
                    {/if}
                    <span class="server-status {loading[server.name] ? 'starting' : server.running ? 'running' : 'stopped'}">
                        {loading[server.name] ? '◐ Starting' : server.running ? '● ' + server.status_message : '○ ' + (server.status_message || 'Stopped')}
                    </span>
                </div>
                <div class="server-actions">
                    <button
                        class="swap-btn"
                        title="Configure custom server"
                        onclick={(e) => { e.stopPropagation(); openCustomModal(server); }}
                    >
                        ⚙
                    </button>
                    <button
                        class="swap-btn delete-btn"
                        title="Remove this server"
                        onclick={(e) => { e.stopPropagation(); deleteCustomServer(server.name); }}
                    >
                        ✕
                    </button>
                </div>
            </div>
            {#if loading[server.name]}
                <div class="loading-bar">
                    <div class="loading-fill"></div>
                    <span class="loading-text">Starting {server.name}...</span>
                </div>
            {/if}
            {#if expanded[server.name]}
                <div class="server-details">
                    <div class="detail-row">
                        <span class="detail-label">URL</span>
                        <span class="detail-value">{server.url}</span>
                    </div>
                    <div class="detail-row">
                        <span class="detail-label">Model</span>
                        <span class="detail-value">{modelDetails[server.name]?.model ?? 'loading...'}</span>
                    </div>
                    {#if modelDetails[server.name]?.ctx}
                        <div class="detail-row">
                            <span class="detail-label">Context</span>
                            <span class="detail-value">{modelDetails[server.name].ctx} tokens</span>
                        </div>
                    {/if}
                </div>
            {/if}
        </div>
    {/each}
    <button class="add-server-btn" onclick={() => openCustomModal(null)}>
        + Add custom server
    </button>
    {/if}
    {#if app.servers.length === 0}
        <p class="empty">No servers configured</p>
    {/if}
    {/if}
</div>

{#if modelModal}
    <div class="modal-overlay">
        <button type="button" class="modal-dismiss" aria-label="Close switch model" onclick={closeModelModal}></button>
        <div class="modal" onclick={(e) => e.stopPropagation()} role="dialog" tabindex="-1" aria-label="Switch model" onkeydown={(e) => { if (e.key === 'Escape') { e.stopPropagation(); closeModelModal(); } }}>
            <h4>Switch model — {modelModal.name}</h4>
            <div class="modal-models">
                {#if modelModal.name === 'Basalt'}
                    <div
                        class="modal-models-hint"
                        title="Config files must start with 'basalt_config' and end with '.json' (e.g. basalt_config_qwen4.json). Files ending in .totals.json are ignored (stats only)."
                    >
                        Each model uses its own Basalt config file. Configs must be named basalt_config_*.json.
                    </div>
                {/if}
                {#each availableModels[modelModal.name] || [] as model}
                    <label class="modal-radio">
                        <input
                            type="radio"
                            name="model-choice"
                            value={model}
                            checked={modelModal.selected === model}
                            onchange={() => { modelModal.selected = model; }}
                        />
                        <span class="radio-label">{model}</span>
                        <span class="cap-tags">
                            {#each getModelCapabilities(model) as cap}
                                <span class="cap-tag">{cap}</span>
                            {/each}
                        </span>
                        {#if modelModal.name === 'Basalt' && basaltConfigs.length > 0}
                            <select
                                class={['model-config-select', { 'matched': !!matchBasaltConfig(model) && !modelModal.modelConfigs[model] }]}
                                aria-label="Config file for {model}"
                                value={modelModal.modelConfigs[model] || matchBasaltConfig(model) || ''}
                                onchange={(e) => { modelModal.modelConfigs[model] = e.currentTarget.value; }}
                                onclick={(e) => e.stopPropagation()}
                                title="Config files must start with 'basalt_config' and end with '.json'. Files ending in .totals.json are ignored."
                            >
                                <option value="">config: pick…</option>
                                {#each basaltConfigs as cfgFile (cfgFile)}
                                    <option value={cfgFile}>{cfgFile}</option>
                                {/each}
                            </select>
                        {/if}
                    </label>
                {/each}
            </div>
            {#if downloading}
                <div class="download-section">
                    {#if catalogLoading}
                        <div class="download-status">Loading catalog...</div>
                    {:else}
                        <input
                            class="download-search"
                            type="text"
                            placeholder="Search models..."
                            bind:value={downloadSearch}
                        />
                        <div class="cap-filter-row">
                            {#each ['text', 'image', 'code', 'video', 'audio', 'embed', 'uncensored'] as cap}
                                <button
                                    class={['cap-filter-btn', { 'active': capFilters.includes(cap) }]}
                                    onclick={() => {
                                        if (capFilters.includes(cap)) {
                                            capFilters = [];
                                        } else {
                                            capFilters = [cap];
                                        }
                                    }}
                                >{cap}</button>
                            {/each}
                        </div>
                        <div class="download-table" bind:this={tableEl}>
                            <div class="download-table-header">
                                <span class="col-name" style="flex: {colWidths[0]} 0 0" title="Model name">Model</span>
                                <button type="button" class="col-resize" aria-label="Resize Model column" onmousedown={(e) => startColDrag(e, 0)} onkeydown={(e) => resizeColumn(e, 0)}></button>
                                <span class="col-caps" style="flex: {colWidths[1]} 0 0" title="Capabilities: text, image, code, video, audio, embed">Caps</span>
                                <button type="button" class="col-resize" aria-label="Resize Caps column" onmousedown={(e) => startColDrag(e, 1)} onkeydown={(e) => resizeColumn(e, 1)}></button>
                                <span class="col-quant" style="flex: {colWidths[2]} 0 0" title="Quantization format — how much the model weights are compressed. Lower bits = smaller but less accurate.">Quant</span>
                                <button type="button" class="col-resize" aria-label="Resize Quant column" onmousedown={(e) => startColDrag(e, 2)} onkeydown={(e) => resizeColumn(e, 2)}></button>
                                <span class="col-size" style="flex: {colWidths[3]} 0 0" title="Download file size">Size</span>
                                <button type="button" class="col-resize" aria-label="Resize Size column" onmousedown={(e) => startColDrag(e, 3)} onkeydown={(e) => resizeColumn(e, 3)}></button>
                                <span class="col-vram" style="flex: {colWidths[4]} 0 0" title="Estimated VRAM/RAM needed to run the model">VRAM</span>
                                <button type="button" class="col-resize" aria-label="Resize VRAM column" onmousedown={(e) => startColDrag(e, 4)} onkeydown={(e) => resizeColumn(e, 4)}></button>
                                <span class="col-dl" style="flex: {colWidths[5]} 0 0" title="Number of downloads (popularity)">DLs</span>
                                <button type="button" class="col-resize" aria-label="Resize DLs column" onmousedown={(e) => startColDrag(e, 5)} onkeydown={(e) => resizeColumn(e, 5)}></button>
                                <span class="col-source" style="flex: {colWidths[6]} 0 0" title="Where the model is downloaded from">Source</span>
                            </div>
                            <div class="download-table-body">
                                {#each filteredCatalog as item}
                                    <button
                                        type="button"
                                        aria-pressed={downloadSelected === item.name}
                                        class={['download-table-row', { 'selected': downloadSelected === item.name }]}
                                        onclick={() => { downloadSelected = item.name; }}
                                        ondblclick={() => { downloadSelected = item.name; downloadInput = item.name; downloadModel(); }}
                                    >
                                        <span class="col-name" style="flex: {colWidths[0]} 0 0">{item.name || '?'}</span>
                                        <span class="col-caps" style="flex: {colWidths[1]} 0 0">
                                            {#each getModelCapabilities(item.name) as cap}
                                                <span class="cap-tag">{cap}</span>
                                            {/each}
                                        </span>
                                        <span class="col-quant" style="flex: {colWidths[2]} 0 0">{item.quant || '?'}</span>
                                        <span class="col-size" style="flex: {colWidths[3]} 0 0">{item.size || '?'}</span>
                                        <span class="col-vram" style="flex: {colWidths[4]} 0 0">{item.vram || '?'}</span>
                                        <span class="col-dl" style="flex: {colWidths[5]} 0 0">{item.downloads || '?'}</span>
                                        <span class="col-source" style="flex: {colWidths[6]} 0 0">{item.source || '?'}</span>
                                    </button>
                                {/each}
                                {#if filteredCatalog.length === 0 && downloadSearch}
                                    <div class="download-no-results">No models match "{downloadSearch}"</div>
                                {/if}
                            </div>
                        </div>
                        <div class="download-get-row">
                            <button class="modal-confirm" disabled={!downloadSelected} onclick={downloadModel}>Get Selected</button>
                        </div>
                    {/if}
                </div>
            {/if}
            {#if downloadProgress.phase && downloadProgress.phase !== 'done'}
                <div class="download-progress">
                    <div class="download-progress-msg">{downloadProgress.message}</div>
                    {#if downloadProgress.total > 0}
                        <div class="download-progress-bar">
                            <div class="download-progress-fill" style="width: {Math.round((downloadProgress.downloaded / downloadProgress.total) * 100)}%"></div>
                        </div>
                    {/if}
                </div>
            {/if}
            {#if downloadStatus}
                <div class="download-status">{downloadStatus}</div>
            {/if}
            {#if modelModal.name === 'Whisper'}
                <div class="stt-endpoint-section">
                    <div class="stt-endpoint-header">
                        <span class="stt-section-title">Custom speech-to-text endpoint</span>
                        <button class="modal-add" title="Add custom STT endpoint" onclick={openSttModal}>+</button>
                    </div>
                    {#if sttSaved}
                        <div class="stt-endpoint-info">
                            <span class="stt-endpoint-name">{sttSaved.name}</span>
                            <span class="stt-endpoint-model">{sttSaved.model}</span>
                        </div>
                    {:else}
                        <div class="stt-endpoint-empty">No custom endpoint configured. Using local Whisper.</div>
                    {/if}
                </div>
            {/if}
            <div class="modal-actions">
                {#if !isCustomServer(modelModal.name)}
                    <button class="modal-add" title="Download new model" onclick={() => { downloading = !downloading; if (downloading && !downloadCatalog.length) loadCatalog(modelModal.name); }}>+</button>
                {/if}
                <div class="modal-actions-right">
                    {#if modelModal.name === 'Basalt'}
                        <button class="modal-config" onclick={() => openConfigModal(modelModal.name)}>Config</button>
                    {/if}
                    <button class="modal-cancel" onclick={closeModelModal}>Cancel</button>
                    <button class="modal-confirm" onclick={confirmModelSwitch}>Switch</button>
                </div>
            </div>
        </div>
    </div>
{/if}

{#if updateLogModal}
    <div class="modal-overlay">
        <button type="button" class="modal-dismiss" aria-label="Close update log" onclick={closeUpdateLogModal}></button>
        <div class="modal update-log-modal" onclick={(e) => e.stopPropagation()} role="dialog" tabindex="-1" aria-label="Update log" onkeydown={(e) => { if (e.key === 'Escape') { e.stopPropagation(); closeUpdateLogModal(); } }}>
            <h4>Update details — {updateLogModal.name}</h4>
            {#if updateLogModal.loading}
                <div class="update-log-loading">Loading commit log...</div>
            {:else if updateLogModal.error}
                <div class="update-log-error">{updateLogModal.error}</div>
            {:else}
                <div class="update-log-list">
                    {#each updateLogModal.commits as commit (commit.hash)}
                        <div class="update-log-entry">
                            <span class="update-log-hash" title={commit.hash}>{commit.hash.slice(0, 7)}</span>
                            <span class="update-log-subject" title={commit.body ? `${commit.subject}\n\n${commit.body}` : commit.subject}>{commit.subject}</span>
                            <span class="update-log-meta">{commit.author} · {commit.date.slice(0, 10)}</span>
                        </div>
                    {/each}
                    {#if updateLogModal.commits.length === 0}
                        <div class="update-log-loading">No commits found (already up to date?).</div>
                    {/if}
                </div>
            {/if}
            <div class="modal-actions">
                <button class="modal-cancel" onclick={closeUpdateLogModal}>Close</button>
                <button class="modal-confirm" onclick={() => { closeUpdateLogModal(); updateServer(updateLogModal.name); }}>Update now</button>
            </div>
        </div>
    </div>
{/if}

{#if customModal}
    <div class="modal-overlay">
        <button type="button" class="modal-dismiss" aria-label="Close custom server config" onclick={closeCustomModal}></button>
        <div class="modal config-modal" onclick={(e) => e.stopPropagation()} role="dialog" tabindex="-1" aria-label="Custom server config" onkeydown={(e) => { if (e.key === 'Escape') { e.stopPropagation(); closeCustomModal(); } }}>
            <h4>{customModal.id ? 'Edit custom server' : 'Add custom server'}</h4>
            <div class="config-form">
                {#if !customModal.id}
                    <div class="config-row" title="Pick a provider to auto-fill its API URL">
                        <label for="server-provider">Provider</label>
                        <select id="server-provider"
                            class="preset-select"
                            value={presetSelected}
                            onchange={(e) => applyPreset(e.currentTarget.value)}
                        >
                            <option value="">Choose a provider…</option>
                            {#each PROVIDER_PRESETS as preset (preset.name)}
                                <option value={preset.name}>{preset.name}</option>
                            {/each}
                        </select>
                    </div>
                {/if}
                <div class="config-row" title="Display name for this server">
                    <label for="server-name">Name</label>
                    <input id="server-name" type="text" placeholder="e.g. My vLLM" bind:value={customModal.name} />
                </div>
                <div class="config-row" title="Base URL of an OpenAI-compatible server, e.g. http://host:port">
                    <label for="server-url">URL</label>
                    <input id="server-url" type="text" placeholder="http://host:port" bind:value={customModal.url} />
                </div>
                <div class="config-row" title="Optional API key, sent as Authorization: Bearer header">
                    <label for="server-api-key">API key</label>
                    <input id="server-api-key"
                        type="password"
                        placeholder={customModal.id && customConfigs[customModal.id]?.hasApiKey
                            ? '•••••••• (set — leave blank to keep)'
                            : 'Optional'}
                        bind:value={customModal.apiKey}
                    />
                </div>
                <div class="config-row" title="Model name to use for chat completions">
                    <label for="server-model">Model</label>
                    <input id="server-model" type="text" placeholder="Model name" bind:value={customModal.model} />
                </div>
                <div class="config-row">
                    <span class="config-label-spacer" aria-hidden="true">&nbsp;</span>
                    <button class="modal-cancel" disabled={customFetching} onclick={fetchCustomModels}>
                        {customFetching ? 'Fetching...' : 'Fetch models from URL'}
                    </button>
                </div>
                {#if customModalModels.length > 0}
                    <div class="config-row" title="Pick a model from the fetched list — it fills the Model field">
                        <label for="server-pick">Pick</label>
                        <select id="server-pick"
                            class="preset-select"
                            value={customModal.model}
                            onchange={(e) => { customModal.model = e.currentTarget.value; }}
                        >
                            {#if !customModalModels.includes(customModal.model)}
                                <option value={customModal.model}>{customModal.model || '(type a model name)'}</option>
                            {/if}
                            {#each customModalModels as m (m)}
                                <option value={m}>{m}</option>
                            {/each}
                        </select>
                    </div>
                {/if}
                {#if customFetchStatus}
                    <div class="download-status">{customFetchStatus}</div>
                {/if}
            </div>
            <div class="modal-actions">
                <div class="modal-actions-right">
                    <button class="modal-cancel" onclick={closeCustomModal}>Cancel</button>
                    <button class="modal-confirm" disabled={customSaving} onclick={saveCustomConfig}>Save</button>
                </div>
            </div>
        </div>
    </div>
{/if}

{#if sttModal && sttEndpoint}
    <div class="modal-overlay">
        <button type="button" class="modal-dismiss" aria-label="Close STT endpoint config" onclick={closeSttModal}></button>
        <div class="modal config-modal" onclick={(e) => e.stopPropagation()} role="dialog" tabindex="-1" aria-label="STT endpoint config" onkeydown={(e) => { if (e.key === 'Escape') { e.stopPropagation(); closeSttModal(); } }}>
            <h4>Custom speech-to-text endpoint</h4>
            <div class="config-form">
                <div class="config-row" title="Pick a provider to auto-fill its API URL">
                    <label for="stt-provider">Provider</label>
                    <select id="stt-provider"
                        class="preset-select"
                        value={sttPresetSelected}
                        onchange={(e) => { sttPresetSelected = e.currentTarget.value; applySttPreset(e.currentTarget.value); }}
                    >
                        <option value="">Choose a provider…</option>
                        {#each STT_PRESETS as preset (preset.name)}
                            <option value={preset.name}>{preset.name}</option>
                        {/each}
                    </select>
                </div>
                <div class="config-row" title="Display name for this endpoint">
                    <label for="stt-name">Name</label>
                    <input id="stt-name" type="text" placeholder="e.g. OpenRouter Whisper" bind:value={sttEndpoint.name} />
                </div>
                <div class="config-row" title="Base URL of an OpenAI-compatible endpoint">
                    <label for="stt-url">URL</label>
                    <input id="stt-url" type="text" placeholder="https://api.example.com/v1" bind:value={sttEndpoint.url} />
                </div>
                <div class="config-row" title="Optional API key">
                    <label for="stt-api-key">API key</label>
                    <input id="stt-api-key" type="password" placeholder="Leave blank to keep the saved key" bind:value={sttEndpoint.apiKey} />
                </div>
                <div class="config-row" title="Model name for transcription">
                    <label for="stt-model">Model</label>
                    <input id="stt-model" type="text" placeholder="whisper-1" bind:value={sttEndpoint.model} />
                </div>
                <div class="config-row">
                    <span class="config-label-spacer" aria-hidden="true">&nbsp;</span>
                    <button class="modal-cancel" disabled={sttFetching} onclick={fetchSttModels}>
                        {sttFetching ? 'Fetching...' : 'Fetch models from URL'}
                    </button>
                </div>
                {#if sttModels.length > 0}
                    <div class="config-row" title="Pick a model from the fetched list">
                        <label for="stt-pick">Pick</label>
                        <select id="stt-pick"
                            class="preset-select"
                            value={sttEndpoint?.model}
                            onchange={(e) => { if (sttEndpoint) sttEndpoint.model = e.currentTarget.value; }}
                        >
                            {#if !sttModels.includes(sttEndpoint.model)}
                                <option value={sttEndpoint.model}>{sttEndpoint.model || '(type a model name)'}</option>
                            {/if}
                            {#each sttModels as m (m)}
                                <option value={m}>{m}</option>
                            {/each}
                        </select>
                    </div>
                {/if}
                {#if sttFetchStatus}
                    <div class="download-status">{sttFetchStatus}</div>
                {/if}
            </div>
            <div class="modal-actions">
                <div class="modal-actions-right">
                    <button class="modal-cancel" onclick={closeSttModal}>Cancel</button>
                    <button class="modal-cancel" disabled={sttSaving} onclick={useLocalStt}>Use local Whisper</button>
                    <button class="modal-confirm" disabled={sttSaving} onclick={saveSttEndpointConfig}>{sttSaving ? 'Saving...' : 'Save'}</button>
                </div>
            </div>
        </div>
    </div>
{/if}

{#if configModal}
    <div class="modal-overlay">
        <button type="button" class="modal-dismiss" aria-label="Close server config" onclick={closeConfigModal}></button>
        <div class="modal config-modal" onclick={(e) => e.stopPropagation()} role="dialog" tabindex="-1" aria-label="Server config" onkeydown={(e) => { if (e.key === 'Escape') { e.stopPropagation(); closeConfigModal(); } }}>
            <h4>Config — {configModal.name}</h4>
            {#if configLoading}
                <div class="download-status">Loading config...</div>
            {:else if configModal.name === 'Basalt'}
                <div class="config-form">
                    <div class="config-row" title="Which Basalt config file is active. Switching loads that file's settings here; Save writes back to it.">
                        <label for="server-config-file">Config file</label>
                        <select id="server-config-file"
                            value={basaltActiveConfig}
                            disabled={basaltSwitching || basaltConfigs.length === 0}
                            onchange={(e) => selectBasaltConfig(e.currentTarget.value)}
                        >
                            {#if basaltConfigs.length === 0}
                                <option value="">No config files found</option>
                            {:else}
                                {#each basaltConfigs as cfgFile (cfgFile)}
                                    <option value={cfgFile}>{cfgFile}</option>
                                {/each}
                            {/if}
                        </select>
                    </div>
                    <div class="config-row" title="Enable image/video understanding. Dynamic loads vision capabilities only when needed.">
                        <label for="server-vision">Vision</label>
                        <select id="server-vision" bind:value={configModal.config.vision}>
                            <option value="dynamic">Dynamic</option>
                            <option value="on">On</option>
                            <option value="off">Off</option>
                        </select>
                    </div>
                    <div class="config-row" title="Pre-allocates a shared memory pool for key-value cache. On = faster inference, uses more RAM.">
                        <label for="server-kv-pool">KV Pool</label>
                        <select id="server-kv-pool" bind:value={configModal.config.kvPool}>
                            <option value="on">On</option>
                            <option value="off">Off</option>
                        </select>
                    </div>
                    <div class="config-row" title="Compression for the key-value cache. int8 saves memory with minimal quality loss. float16 = highest quality, more memory.">
                        <label for="server-kv-quantization">KV Quantization</label>
                        <select id="server-kv-quantization" bind:value={configModal.config.kv}>
                            <option value="int8">int8</option>
                            <option value="float16">float16</option>
                            <option value="q4_0">q4_0</option>
                        </select>
                    </div>
                    <div class="config-row" title="Maximum number of tokens the model can see at once. Higher = longer conversations but more VRAM/RAM usage.">
                        <label for="server-max-context">Max Context</label>
                        <input id="server-max-context" type="number" bind:value={configModal.config.maxContext} step="1024" />
                    </div>
                    <div class="config-row" title="How many simultaneous conversations/agents the server can handle. Higher = more parallel requests but more memory.">
                        <label for="server-max-running">Max Running</label>
                        <input id="server-max-running" type="number" bind:value={configModal.config.maxRunning} min="1" max="64" />
                    </div>
                    <div class="config-row" title="How the model loads weight files into memory. Direct = faster startup, mapped = lower memory usage via mmap.">
                        <label for="server-ple-io">PLE IO</label>
                        <select id="server-ple-io" bind:value={configModal.config.pleIo}>
                            <option value="direct">direct</option>
                            <option value="mapped">mapped</option>
                        </select>
                    </div>
                    <div class="config-row" title="Which GPU device to use (0 = first GPU).">
                        <label for="server-gpu">GPU</label>
                        <input id="server-gpu" type="number" bind:value={configModal.config.gpu} min="0" max="8" />
                    </div>
                </div>
            {:else}
                <div class="config-form">
                    <p class="config-unsupported">Config editing is not available for {configModal.name} yet.</p>
                </div>
            {/if}
            <div class="modal-actions">
                <div class="modal-actions-right">
                    <button class="modal-cancel" onclick={closeConfigModal}>Cancel</button>
                    {#if configModal.name === 'Basalt'}
                        <button class="modal-confirm" onclick={saveConfig}>Save</button>
                        <button class="modal-confirm save-as-new" onclick={saveConfigAsNew}>Save As New</button>
                    {/if}
                </div>
            </div>
        </div>
    </div>
{/if}

<style>
    button.panel-header, button.server-section-label {
        width: 100%;
        border: 0;
        border-radius: 0;
        background: transparent;
        text-align: left;
    }
    button.panel-header { padding: 0; }
    .server-item { position: relative; }
    button.row-toggle {
        position: absolute;
        inset: 0;
        width: 100%;
        background: transparent;
    }
    .server-info { position: relative; pointer-events: none; }
    .server-actions { position: relative; }
    .rename-input, button.rename-trigger, .server-update-badge { pointer-events: auto; }
    button.rename-trigger {
        padding: 0;
        background: transparent;
        color: inherit;
        text-align: left;
        font-family: inherit;
    }
    :where(button).download-table-row {
        width: 100%;
        border: 0;
        border-bottom: 1px solid var(--border);
        border-radius: 0;
        background: transparent;
        color: inherit;
        text-align: left;
        font-family: inherit;
        font-weight: inherit;
    }
    button.col-resize { padding: 0; border: 0; border-radius: 0; }
    button.modal-dismiss {
        position: absolute;
        inset: 0;
        width: 100%;
        height: 100%;
        padding: 0;
        border: 0;
        border-radius: 0;
        background: transparent;
        cursor: default;
    }
    .modal { position: relative; }

    .server-panel {
        padding: 12px;
    }
    h3 {
        margin: 0 0 12px 0;
        font-size: 14px;
        color: var(--text-muted);
        text-transform: uppercase;
        letter-spacing: 0.5px;
    }
    .panel-header {
        cursor: pointer;
        user-select: none;
        margin-bottom: 12px;
        display: flex;
        align-items: center;
        justify-content: space-between;
    }
    .panel-header:hover h3 { color: var(--text); }
    .panel-header h3 { margin: 0; }
    .panel-arrow { color: var(--text-muted); font-size: 12px; }
    .server-section-label {
        font-size: 9px;
        font-weight: 600;
        text-transform: uppercase;
        letter-spacing: 0.5px;
        color: var(--text-muted);
        padding: 6px 0 4px;
        cursor: pointer;
        user-select: none;
        display: flex;
        align-items: center;
        justify-content: space-between;
        margin-top: 4px;
    }
    .server-section-label:first-of-type {
        margin-top: 0;
    }
    .server-card {
        margin-bottom: 8px;
    }
    .server-item {
        display: grid;
        grid-template-columns: 1fr auto;
        align-items: center;
        padding: 8px;
        border-radius: 6px;
        background: var(--bg-tertiary);
        cursor: pointer;
        gap: 8px;
    }
    .server-item:hover {
        outline: 1px solid var(--border);
    }
    .loading-bar {
        position: relative;
        height: 18px;
        background: var(--bg);
        border: 1px solid var(--border);
        border-top: none;
        border-radius: 0 0 6px 6px;
        overflow: hidden;
    }
    .install-progress {
        padding: 6px 10px;
        background: var(--bg);
        border: 1px solid var(--border);
        border-top: none;
        border-radius: 0 0 6px 6px;
        font-size: 11px;
        color: var(--text-secondary);
        white-space: nowrap;
        overflow: hidden;
        text-overflow: ellipsis;
    }
    .install-progress-msg {
        overflow: hidden;
        text-overflow: ellipsis;
    }
    .loading-fill {
        position: absolute;
        top: 0;
        left: 0;
        height: 100%;
        width: 30%;
        background: var(--accent);
        opacity: 0.5;
        border-radius: 3px;
        animation: slide 1.2s ease-in-out infinite;
    }
    @keyframes slide {
        0% { left: -30%; }
        100% { left: 100%; }
    }
    .loading-text {
        position: relative;
        display: block;
        text-align: center;
        font-size: 10px;
        line-height: 18px;
        color: var(--text-muted);
    }
    .server-details {
        padding: 8px;
        background: var(--bg);
        border: 1px solid var(--border);
        border-top: none;
        border-radius: 0 0 6px 6px;
        display: flex;
        flex-direction: column;
        gap: 4px;
    }
    .detail-row {
        display: flex;
        gap: 8px;
        font-size: 11px;
    }
    .detail-label {
        color: var(--text-muted);
        min-width: 64px;
        flex-shrink: 0;
    }
    .detail-value {
        color: var(--text);
        word-break: break-all;
    }
    .server-actions {
        display: flex;
        align-items: center;
        gap: 6px;
    }
    .swap-btn {
        background: var(--bg-secondary);
        color: var(--text-muted);
        border: 1px solid var(--border);
        font-size: 12px;
        font-weight: 500;
        padding: 4px 12px;
    }
    .swap-btn:hover:not(:disabled) {
        color: var(--text);
        border-color: var(--accent);
    }
    .delete-btn:hover:not(:disabled) {
        color: var(--danger, #e5534b);
        border-color: var(--danger, #e5534b);
    }
    .add-server-btn {
        width: 100%;
        margin: 4px 0 8px;
        padding: 6px;
        background: transparent;
        color: var(--text-muted);
        border: 1px dashed var(--border);
        border-radius: 6px;
        font-size: 12px;
        cursor: pointer;
    }
    .add-server-btn:hover {
        color: var(--text);
        border-color: var(--accent);
    }
    .rename-input {
        width: 100%;
        font: inherit;
        font-weight: 600;
        font-size: 13px;
        color: var(--text);
        background: var(--bg-secondary);
        border: 1px solid var(--accent);
        border-radius: 4px;
        padding: 2px 6px;
    }
    .modal-overlay {
        position: fixed;
        inset: 0;
        background: rgba(0, 0, 0, 0.6);
        display: flex;
        align-items: center;
        justify-content: center;
        z-index: 1000;
    }
    .modal {
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 8px;
        padding: 16px;
        width: 70vw;
        max-width: 900px;
    }
    .modal h4 {
        margin: 0 0 12px 0;
        font-size: 13px;
        color: var(--text);
    }
    .modal-models {
        display: flex;
        flex-direction: column;
        gap: 6px;
        margin-bottom: 16px;
    }
    .modal-models-hint {
        font-size: 11px;
        color: var(--text-muted);
        cursor: help;
        margin-bottom: 2px;
    }
    .model-config-select {
        margin-left: auto;
        background: var(--bg-tertiary);
        color: var(--text);
        border: 1px solid var(--border);
        border-radius: 4px;
        padding: 2px 20px 2px 6px;
        font-size: 10px;
        font-family: inherit;
        max-width: 220px;
        color-scheme: dark;
        appearance: none;
        -webkit-appearance: none;
        background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='8' height='5'%3E%3Cpath d='M0 0l4 5 4-5z' fill='%23999'/%3E%3C/svg%3E");
        background-repeat: no-repeat;
        background-position: right 6px center;
        cursor: pointer;
    }
    .model-config-select option {
        background: var(--bg-secondary);
        color: var(--text);
    }
    .model-config-select:focus {
        outline: none;
        border-color: var(--accent);
    }
    .modal-radio {
        display: flex;
        align-items: center;
        gap: 8px;
        font-size: 12px;
        color: var(--text);
        cursor: pointer;
        padding: 6px 8px;
        border-radius: 4px;
        background: var(--bg-tertiary);
    }
    .modal-radio:hover {
        outline: 1px solid var(--border);
    }
    .modal-radio input[type="radio"] {
        accent-color: var(--accent);
    }
    .radio-label {
        flex: 1;
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }
    .cap-tags {
        display: flex;
        gap: 3px;
        flex-shrink: 0;
    }
    .cap-tag {
        font-size: 9px;
        padding: 1px 5px;
        border-radius: 3px;
        background: var(--bg);
        color: var(--text-muted);
        text-transform: uppercase;
        letter-spacing: 0.3px;
    }
    .modal-actions {
        display: flex;
        justify-content: flex-end;
        align-items: center;
        gap: 8px;
    }
    .modal-actions-right {
        display: flex;
        align-items: center;
        gap: 8px;
    }
    .download-section {
        margin-bottom: 10px;
    }
    .download-table {
        border: 1px solid var(--border);
        border-radius: 6px;
        overflow: hidden;
        margin-bottom: 8px;
    }
    .download-table-header {
        display: flex;
        align-items: center;
        background: var(--bg-tertiary);
        border-bottom: 1px solid var(--border);
        padding: 4px 8px;
        font-size: 10px;
        font-weight: 600;
        color: var(--text-muted);
        text-transform: uppercase;
        letter-spacing: 0.3px;
    }
    .download-table-body {
        max-height: 160px;
        overflow-y: auto;
    }
    .download-table-row {
        display: flex;
        align-items: center;
        padding: 5px 8px;
        font-size: 11px;
        cursor: pointer;
        border-bottom: 1px solid var(--border);
    }
    .download-table-row:last-child {
        border-bottom: none;
    }
    .download-table-row:hover {
        background: var(--bg-tertiary);
    }
    .download-table-row.selected {
        background: var(--accent);
        color: #000;
    }
    .col-name { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; padding-right: 8px; }
    .col-caps { display: flex; gap: 2px; flex-wrap: wrap; align-items: center; padding: 0 4px; }
    .col-quant { text-align: center; color: var(--text-muted); padding: 0 4px; }
    .col-size { text-align: center; padding: 0 4px; }
    .col-vram { text-align: center; padding: 0 4px; }
    .col-dl { text-align: center; padding: 0 4px; color: var(--text-muted); }
    .col-source { text-align: right; color: var(--text-muted); padding-left: 8px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
    .col-resize {
        width: 6px;
        min-width: 6px;
        cursor: col-resize;
        background: transparent;
        flex-shrink: 0;
        align-self: stretch;
    }
    .col-resize:hover {
        background: var(--accent);
        opacity: 0.5;
    }
    .download-table-row.selected .col-quant,
    .download-table-row.selected .col-source { color: #333; }
    .modal-add {
        background: var(--bg-tertiary);
        color: var(--text);
        border: 1px solid var(--border);
        font-size: 16px;
        font-weight: 600;
        width: 28px;
        height: 28px;
        padding: 0;
        display: flex;
        align-items: center;
        justify-content: center;
        border-radius: 4px;
    }
    .modal-add:hover {
        border-color: var(--accent);
        color: var(--accent);
    }
    .download-search {
        width: 100%;
        background: var(--bg-tertiary);
        color: var(--text);
        border: 1px solid var(--border);
        border-radius: 4px;
        padding: 6px 10px;
        font-size: 12px;
        font-family: inherit;
        margin-bottom: 6px;
        box-sizing: border-box;
    }
    .download-search:focus {
        outline: none;
        border-color: var(--accent);
    }
    .cap-filter-row {
        display: flex;
        gap: 4px;
        margin-bottom: 8px;
        flex-wrap: wrap;
    }
    .cap-filter-btn {
        font-size: 10px;
        padding: 3px 8px;
        border-radius: 12px;
        border: 1px solid var(--border);
        background: var(--bg-tertiary);
        color: var(--text-muted);
        cursor: pointer;
        text-transform: uppercase;
        letter-spacing: 0.3px;
    }
    .cap-filter-btn:hover {
        border-color: var(--accent);
        color: var(--text);
    }
    .cap-filter-btn.active {
        background: var(--accent);
        color: #000;
        border-color: var(--accent);
    }
    .download-no-results {
        padding: 12px;
        text-align: center;
        font-size: 11px;
        color: var(--text-muted);
    }
    .download-get-row {
        display: flex;
        justify-content: flex-end;
        margin-top: 8px;
    }
    .download-progress {
        margin-bottom: 10px;
    }
    .download-progress-msg {
        font-size: 11px;
        color: var(--text);
        margin-bottom: 4px;
    }
    .download-progress-bar {
        height: 6px;
        background: var(--bg-tertiary);
        border-radius: 3px;
        overflow: hidden;
    }
    .download-progress-fill {
        height: 100%;
        background: var(--accent);
        border-radius: 3px;
        transition: width 0.3s ease;
    }
    .download-status {
        font-size: 11px;
        color: var(--text-muted);
        margin-bottom: 8px;
    }
    .modal-config {
        background: var(--bg-tertiary);
        color: var(--text);
        border: 1px solid var(--border);
    }
    .modal-config:hover {
        border-color: var(--accent);
    }
    .modal-cancel {
        background: var(--bg-tertiary);
        color: var(--text);
        border: 1px solid var(--border);
    }
    .modal-confirm {
        background: var(--accent);
        color: #000;
        border: none;
    }
    .config-modal {
        width: auto;
        max-width: 420px;
        min-width: 360px;
    }
    .update-log-modal {
        width: 56vw;
        max-width: 720px;
        min-width: 420px;
    }
    .update-log-loading, .update-log-error {
        padding: 12px;
        color: var(--text-muted);
        font-size: 12px;
    }
    .update-log-error { color: var(--error); }
    .update-log-list {
        max-height: 300px;
        overflow-y: auto;
        margin-bottom: 12px;
        border: 1px solid var(--border);
        border-radius: 4px;
    }
    .update-log-entry {
        display: flex;
        align-items: baseline;
        gap: 8px;
        padding: 6px 10px;
        border-bottom: 1px solid var(--border);
        font-size: 12px;
    }
    .update-log-entry:last-child { border-bottom: none; }
    .update-log-hash {
        font-family: monospace;
        color: var(--accent);
        flex-shrink: 0;
    }
    .update-log-subject {
        flex: 1;
        color: var(--text);
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }
    .update-log-meta {
        color: var(--text-muted);
        font-size: 10px;
        flex-shrink: 0;
    }
    .config-form {
        display: flex;
        flex-direction: column;
        gap: 8px;
        margin-bottom: 16px;
    }
    .config-row {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 12px;
    }
    .config-row label, .config-label-spacer {
        font-size: 12px;
        color: var(--text-muted);
        min-width: 100px;
    }
    .config-row select {
        background: var(--bg-tertiary);
        color: var(--text);
        border: 1px solid var(--border);
        border-radius: 4px;
        padding: 4px 8px;
        font-size: 12px;
        font-family: inherit;
        width: 148px;
        color-scheme: dark;
        box-sizing: border-box;
        appearance: none;
        -webkit-appearance: none;
        background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='10' height='6'%3E%3Cpath d='M0 0l5 6 5-6z' fill='%23999'/%3E%3C/svg%3E");
        background-repeat: no-repeat;
        background-position: right 8px center;
        padding-right: 24px;
    }
    .config-row input {
        background: var(--bg-tertiary);
        color: var(--text);
        border: 1px solid var(--border);
        border-radius: 4px;
        padding: 4px 8px;
        font-size: 12px;
        font-family: inherit;
        width: 148px;
        color-scheme: dark;
        box-sizing: border-box;
    }
    .config-row select option {
        background: var(--bg-secondary);
        color: var(--text);
    }
    /* Provider/model pickers can hold long names — let them stretch. */
    .config-row select.preset-select {
        width: 100%;
        max-width: 260px;
        text-overflow: ellipsis;
    }
    .config-row select:focus,
    .config-row input:focus {
        outline: none;
        border-color: var(--accent);
    }
    .stt-endpoint-section {
        margin-top: 16px;
        padding-top: 12px;
        border-top: 1px solid var(--border);
    }
    .stt-endpoint-header {
        display: flex;
        align-items: center;
        justify-content: space-between;
        margin-bottom: 8px;
    }
    .stt-section-title {
        font-size: 12px;
        color: var(--text-muted);
    }
    .stt-endpoint-info {
        display: flex;
        gap: 8px;
        font-size: 12px;
    }
    .stt-endpoint-name {
        color: var(--text);
    }
    .stt-endpoint-model {
        color: var(--text-muted);
    }
    .stt-endpoint-empty {
        font-size: 12px;
        color: var(--text-muted);
        font-style: italic;
    }
    .config-unsupported {
        font-size: 12px;
        color: var(--text-muted);
        font-style: italic;
    }
    .server-terminal {
        margin-top: 8px;
        max-height: 200px;
        overflow-y: auto;
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 6px;
        padding: 8px;
    }
    .server-terminal pre {
        margin: 0;
        font-family: 'JetBrains Mono', 'Fira Code', monospace;
        font-size: 11px;
        line-height: 1.4;
        color: var(--text);
        white-space: pre-wrap;
        word-break: break-all;
    }
    .server-info {
        display: flex;
        flex-direction: column;
        gap: 2px;
        min-width: 0;
        overflow: hidden;
    }
    .server-name {
        font-weight: 600;
        font-size: 13px;
        display: flex;
        align-items: baseline;
        overflow: hidden;
        white-space: nowrap;
        text-overflow: ellipsis;
        min-width: 0;
        flex-shrink: 1;
    }
    .server-ctx {
        font-weight: 400;
        font-size: 11px;
        color: var(--text-muted);
        margin-left: 6px;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        min-width: 0;
    }
    .server-status {
        font-size: 11px;
    }
    .server-status.running { color: var(--success); }
    .server-status.stopped { color: var(--text-muted); }
    .server-status.starting { color: var(--warning); }
    .server-status-row {
        display: flex;
        align-items: center;
        gap: 6px;
        min-width: 0;
    }
    .server-update-badge {
        font-size: 8px;
        padding: 3px 19px;
        background: var(--accent);
        color: var(--bg);
        border-radius: 3px;
        font-weight: 600;
        border: none;
        cursor: pointer;
        white-space: nowrap;
        flex-shrink: 0;
    }
    .server-update-badge:hover {
        filter: brightness(1.2);
    }
    button {
        padding: 4px 12px;
        border-radius: 4px;
        border: none;
        cursor: pointer;
        font-size: 12px;
        font-weight: 500;
    }
    button.start, button.stop { min-width: 52px; text-align: center; }
    button.start { background: var(--success); color: #000; }
    button.stop { background: var(--error); color: #000; }
    button:disabled { opacity: 0.5; cursor: not-allowed; }
    .empty {
        color: var(--text-muted);
        font-size: 12px;
        font-style: italic;
    }
</style>
