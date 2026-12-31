<script>
    import { onDestroy, tick } from 'svelte';
    import { listen } from '@tauri-apps/api/event';
    import { api } from '$lib/api/tauri.js';
    import { simulateFlowPass } from '$lib/flowSimulation.js';
    import CoverageDecisionCards from './CoverageDecisionCards.svelte';
    import { createCoverageDecisions } from '$lib/coverageDecisions.js';
    import { createSaveQueue, createCanvasTaskScope } from '$lib/agentCanvasLifecycle.js';
    import { save as saveFileDialog, open as openFileDialog } from '@tauri-apps/plugin-dialog';

    let { onClose } = $props();

    const NODE_W = 140;
    const NODE_H = 68;

    // Infinite-canvas sizing constants. Declared up here because load() runs
    // at component setup and (via seedBounds/centerOnContent) reads them —
    // referencing them further down would be a temporal-dead-zone error.
    const DEFAULT_W = 2400;
    const DEFAULT_H = 1600;
    // Kept small enough that bounds (and the bounds-sized edge SVG inside
    // the transformed layer) stay under the WebView's GPU texture limit
    // (~4096-8192px): oversized layers fail to repaint on transform-only
    // changes, which froze the first pan after a flow swap.
    const GROW_MARGIN = 1200; // px added per side when the viewport nears an edge
    const EDGE_TRIGGER = 250; // viewport distance from a bound that triggers growth
    const CONTENT_PAD = 400; // padding kept around nodes when shrinking

    let nodes = $state([]);
    let edges = $state([]);
    let selectedNodeId = $state(null);
    let selectedEdgeId = $state(null);
    let selectedNodeIds = $state(new Set()); // multi-select set (rubber band / group drag)
    let clipboard = $state(null); // { nodes: [...], edges: [...] } snapshot for copy/paste
    let selectionRect = $state(null); // { x, y, w, h } in canvas coords while rubber-banding
    let renamingId = $state(null);
    let renameValue = $state('');
    let editingInstructionId = $state(null); // node whose instruction editor is open
    let nodeOptionsId = $state(null); // node whose options panel is open
    let editingToolsId = $state(null); // node whose tool-selection panel is open
    let toolDefs = $state([]); // [{ name, description, category, dangerous }] from the backend registry
    let instructionDraft = $state(''); // textarea draft; committed on Done/Escape/outside click
    let pendingEdge = $state(null); // { fromId, x, y } while dragging from a connector
    // { fromId, x, y } — connector dropped on empty canvas; node-type picker open
    /** @type {{ fromId: string, x: number, y: number } | null} */
    let edgeDropPicker = $state(null);
    let loaded = $state(false);
    let servers = $state([]); // available servers for subagent node selection
    // Custom server display names keyed by id (listServers carries ids for customs).
    let customNames = $state({});
    const INTERNAL_SERVERS = ['Basalt', 'Ollama', 'Whisper'];
    const serverDisplayName = (name) => customNames[name] || name;
    let armedType = $state(null); // palette shape type awaiting placement on the canvas
    let panning = $state(false); // true while click-and-drag panning the canvas view

    let zoom = $state(1.0);
    const ZOOM_MIN = 0.25;
    const ZOOM_MAX = 3.0;

    /** @type {HTMLElement | null} */
    let surfaceEl = $state(null);
    /** @type {ReturnType<typeof setTimeout> | null} */
    let saveTimer = null;
    const saveQueue = createSaveQueue((e) => console.error('Failed to save flow:', e));
    const loadScope = createCanvasTaskScope();
    const simulationScope = createCanvasTaskScope();
    let destroyed = false;
    // Id of the flow whose content the canvas currently holds. Saves are
    // gated on this so a swap can never write one flow's canvas under
    // another flow's id (cross-flow data clobbering).
    /** @type {string | null} */
    let loadedFlowId = null;
    // Bumped on every flow swap / canvas reset. Queued saves capture the
    // epoch at queue time and drop themselves at execution time if the
    // epoch moved — their snapshot is stale (old flow's content) and
    // writing it would clobber the flow now on screen.
    let canvasEpoch = 0;
    let idCounter = 0;
    let vGuideX = $state(null); // x of active vertical snap guide, or null
    let hGuideY = $state(null); // y of active horizontal snap guide, or null
    let draggingNodeId = $state(null); // id of the node currently being dragged

    // ---- named flows ----
    let flows = $state([]); // [{ id, name }]
    let flowPickerOpen = $state(false);
    // The "New Flow" section inside the flow dropdown is collapsible and
    // closed by default: templates and Clear canvas stay hidden until opened.
    let flowTemplatesOpen = $state(false);
    /** @type {string | null} */
    let activeFlowId = $state(null);
    let activeFlowName = $state('');
    let saveBubbleOpen = $state(false);
    let saveBubbleName = $state('');
    // Viewport position of the Save As button, captured when the bubble opens
    // so the bubble can anchor directly below it.
    let saveBubbleAnchor = $state({ top: 0, left: 0 });
    // Unsaved-work guard: set when the user tries to close a "New Flow" canvas
    // that has content but hasn't been saved yet.
    let unsavedPromptOpen = $state(false);
    let flowMessage = $state(''); // transient status line for export/import feedback
    /** @type {boolean | null} */
    let flowMessageOk = $state(null); // true = success (green), false = error (red), null = default
    let validationDropdownOpen = $state(false); // expands the error pill into the full list
    /** @type {ReturnType<typeof setTimeout> | null} */
    let flowMessageTimer = null;
    let dragDepth = $state(0); // dragenter/leave counter for the drop overlay

    /** @param {Element} element */
    function focusEditor(element) {
        if (element instanceof HTMLElement) element.focus();
    }

    function uid(prefix) {
        // Random suffix: idCounter resets to 0 on every component mount, so
        // a counter-only ID (e.g. n_<ts>_1) can collide with IDs from a
        // previously loaded flow created in the same millisecond — stale
        // runSteps/simulation state keyed by node ID would then glow on the
        // WRONG node in the new flow.
        idCounter += 1;
        return `${prefix}_${Date.now().toString(36)}_${idCounter}_${Math.random().toString(36).slice(2, 10)}`;
    }

    // Snapshot the current canvas content for a save.
    function snapshot() {
        // Deep copy: a shallow {...n} shares nested objects (instruction,
        // tools, ...) with the live $state. A save queued on the chain runs
        // LATER, and by then the live node may have been mutated — the
        // queued snapshot would silently capture the NEW flow's content
        // and write it under the OLD flow's id (flow-swap data clobbering).
        // JSON round-trip, NOT structuredClone: node/edge objects carry
        // non-cloneable values (Svelte internals / functions), and
        // structuredClone throws DataCloneError on them.
        return JSON.parse(JSON.stringify({ nodes, edges }));
    }

    // Queue a save on the serialized write chain so concurrent saves (e.g. a
    // debounced autosave racing a flow switch) can't interleave and clobber
    // the store with stale content.
    //
    // `epoch` is the canvas epoch at QUEUE time. Every queued write re-checks
    // it at EXECUTION time: if a flow swap (or any other canvas-content
    // change) happened while the write sat in the chain, the snapshot is
    // STALE — it holds the OLD flow's content — and writing it now would
    // clobber the current flow. Stale writes reject; callers that
    // flush before bumping the epoch (await flushSave()) ensure the old
    // content is persisted first.
    function queueSave(id, name, data, epoch) {
        return saveQueue.enqueue(() => {
            if (destroyed || epoch !== canvasEpoch) {
                throw new Error('Canvas changed before the flow could be saved');
            }
            return api.saveFlow(id, name, data);
        });
    }

    function scheduleSave() {
        if (saveTimer) clearTimeout(saveTimer);
        if (destroyed || loadedFlowId !== activeFlowId) return;
        // Capture the flow id/name AT MUTATION time: the debounced timer
        // fires later, possibly after a flow swap has reassigned
        // activeFlowId — saving then would write the old canvas under the
        // new flow's id and clobber it.
        const id = activeFlowId;
        const name = activeFlowName;
        const epoch = canvasEpoch;
        // Capture the content AT MUTATION time too: by fire time the canvas
        // may already show a DIFFERENT flow (swap), and snapshotting then
        // would write the new flow's nodes under this flow's id.
        const data = snapshot();
        // Short debounce: long enough to coalesce a burst of mutations from
        // one gesture (drag = one save per gesture, not per pointermove),
        // short enough that the write lands essentially at mutation time.
        saveTimer = setTimeout(() => {
            saveTimer = null;
            if (!id || id === NEW_FLOW_ID) return;
            void queueSave(id, name, data, epoch).catch(() => {
                if (!destroyed && epoch === canvasEpoch) showFlowMessage('Failed to save flow', false);
            });
        }, 120);
    }

    function mutate() {
        scheduleSave();
    }

    // Flush any pending autosave before switching flows or closing.
    // Returns the save promise so callers can await it BEFORE bumping the
    // epoch: queueSave drops writes whose epoch changed while queued, so a
    // flush followed immediately by canvasEpoch++ would discard the very
    // save it just queued (edits made within the last 120ms debounce).
    function flushSave() {
        if (saveTimer) {
            clearTimeout(saveTimer);
            saveTimer = null;
        }
        // Only flush when the CURRENT canvas belongs to the flow being saved.
        // After a swap the canvas may already hold the new flow's content;
        // writing that under the old flow's id clobbers it.
        if (activeFlowId && activeFlowId !== NEW_FLOW_ID && loadedFlowId === activeFlowId) {
            return queueSave(activeFlowId, activeFlowName, snapshot(), canvasEpoch);
        }
        return saveQueue.idle();
    }

    async function loadFlowIntoCanvas(id, generation = loadScope.begin()) {
        if (!loadScope.current(generation)) return;
        // Cancel any pending debounced autosave BEFORE loading: if it fired
        // after the swap it would write the NEW flow's canvas under the OLD
        // flow's id (cross-flow clobbering). Callers await flushSave()
        // before reaching here, so the old flow's content is persisted.
        if (saveTimer) {
            clearTimeout(saveTimer);
            saveTimer = null;
        }
        // Bump the canvas epoch FIRST: any save still queued on the chain
        // from the previous flow is now stale and will drop itself at
        // execution time instead of clobbering this flow's content.
        canvasEpoch++;
        // Track which flow's content the canvas currently holds, so saves
        // can never write one flow's canvas under another flow's id.
        loadedFlowId = null;
        endSimulation();
        try {
            const data = await api.loadFlow(id);
            if (!loadScope.current(generation)) return;
            nodes = data.nodes || [];
            edges = withParallel(data.edges || []);
            loadedFlowId = id;
        } catch (e) {
            if (!loadScope.current(generation)) return;
            // Load failed: the canvas still holds the PREVIOUS flow's
            // content. Mark it as belonging to no flow so autosaves can't
            // write it under this (or any) flow's id.
            console.error('Failed to load flow:', e);
            loadedFlowId = null;
            return;
        }
        selectedNodeId = null;
        selectedEdgeId = null;
        renamingId = null;
        armedType = null;
        clearValidation();
        // Tear down any in-flight rubber band / node drag from the previous
        // flow: their window pointermove/pointerup listeners would otherwise
        // survive the swap and fight the next gesture's listeners (and a
        // stale selectionRect would linger over the new canvas).
        endRubberBand();
        endNodeDrag();
        selectedNodeIds = new Set();
        selectionRect = null;
        // Clear run/simulation state from the PREVIOUS flow: runSteps and
        // simActiveNodeId are keyed by node ID, and stale entries would put
        // run-*/sim-active glow classes on unrelated nodes in the new flow.
        // Stop any in-flight run/simulation first so its listeners and
        // timeouts can't write back into the new flow's state.
        if (running) stopRun();
        if (simulating) endSimulation();
        runSteps = [];
        runStreamText = '';
        runError = '';
        runDone = false;
        runPanelOpen = false;
        simActiveNodeIds = new Set();
        simActiveEdgeIds = [];
        // Re-seed bounds around the new content, then center on it.
        seedBounds();
        // Snapshot the navigation epoch and pan AT swap time (before any
        // await/tick lands). The deferred centering below is skipped if the
        // user navigated (pan/zoom/drag) or moved the view in the meantime —
        // otherwise it would clobber the view they moved to.
        viewEpoch++;
        const epochAtSwap = viewEpoch;
        const panAtSwap = { x: panX, y: panY };
        tick().then(() => {
            if (!loadScope.current(generation)) return;
            // Force the compositor to re-rasterize the zoom layer with the
            // NEW flow's content (see nudgeLayerRepaint): without this the
            // WebView can keep showing the previous flow's stale texture.
            nudgeLayerRepaint();
            if (viewEpoch !== epochAtSwap) return;
            if (panX !== panAtSwap.x || panY !== panAtSwap.y) return;
            centerOnContent();
        });
    }

    // Reload the CURRENT flow's content from the store without resetting the
    // view (no re-center, no selection clear). Used when the backend mutates
    // a node mid-run — e.g. update_node_instruction appends to a node's
    // instruction set — so the canvas and the instruction editor show the
    // persisted text instead of a stale in-memory copy. Skipped while the
    // user is editing an instruction (a live draft must not be clobbered) or
    // when the canvas holds an unsaved draft flow.
    async function reloadFlowContent() {
        if (!activeFlowId || activeFlowId === NEW_FLOW_ID) return;
        if (loadedFlowId !== activeFlowId) return;
        if (editingInstructionId) return; // live draft wins; user commits first
        const generation = loadScope.begin();
        try {
            const data = await api.loadFlow(activeFlowId);
            if (!loadScope.current(generation) || loadedFlowId !== activeFlowId) return;
            nodes = data.nodes || [];
            edges = withParallel(data.edges || []);
        } catch (e) {
            console.error('Failed to reload flow content:', e);
        }
    }

    async function refreshFlows() {
        try {
            flows = await api.listFlows();
        } catch (e) {
            console.error('Failed to list flows:', e);
            flows = [];
        }
    }

    const NEW_FLOW_ID = '__new__'; // virtual "New Flow" option: unsaved, clear canvas

    async function load() {
        const generation = loadScope.begin();
        try {
            await refreshFlows();
            if (!loadScope.current(generation)) return;
            let activeId = null;
            try {
                activeId = await api.getActiveFlowId();
            } catch { /* ignore */ }
            if (!loadScope.current(generation)) return;
            if (!activeId || !flows.some(f => f.id === activeId)) {
                activeId = flows[0]?.id || null;
            }
            activeFlowId = activeId;
            activeFlowName = flows.find(f => f.id === activeId)?.name || 'Untitled Flow';
            if (activeId) {
                await api.setActiveFlow(activeId).catch(() => {});
                if (!loadScope.current(generation)) return;
                await loadFlowIntoCanvas(activeId, generation);
            } else {
                // No flows exist yet: start on a clear "New Flow" canvas.
                activeFlowId = NEW_FLOW_ID;
                activeFlowName = 'New Flow';
                nodes = [];
                edges = [];
            }
        } catch (e) {
            console.error('Failed to load canvas:', e);
        }
        if (!loadScope.current(generation)) return;
        loaded = true;
        seedBounds();
        tick().then(() => {
            if (loadScope.current(generation)) centerOnContent();
        });
    }

    load();

    // The backend can mutate a node's instruction set mid-run
    // (update_node_instruction appends to the persisted flow). Listen for
    // those appends and reload the current flow's content so the canvas and
    // the instruction editor show the new text instead of a stale copy.
    // Only reload when the canvas holds the flow that was mutated.
    /** @type {(() => void) | null} */
    let unlistenInstructionAppended = null;
    listen('flow://instruction-appended', (event) => {
        const p = event.payload || {};
        const flowId = p.flow_id;
        if (!flowId || flowId !== activeFlowId) return;
        void reloadFlowContent();
    }).then((fn) => { unlistenInstructionAppended = fn; });

    onDestroy(() => {
        unlistenInstructionAppended?.();
    });

    async function loadServers() {
        try {
            servers = await api.listServers();
        } catch (e) {
            console.error('Failed to list servers:', e);
            servers = [];
        }
        try {
            const customs = await api.getCustomServerConfig();
            customNames = Object.fromEntries(customs.map(c => [c.id, c.name]));
        } catch (e) {
            customNames = {};
        }
    }

    loadServers();

    async function loadToolDefs() {
        try {
            toolDefs = await api.listToolDefinitions();
        } catch (e) {
            console.error('Failed to load tool definitions:', e);
            toolDefs = [];
        }
    }

    loadToolDefs();

    async function selectFlow(id) {
        flowPickerOpen = false;
        if (id === activeFlowId && id !== NEW_FLOW_ID) return;
        const generation = loadScope.begin();
        try {
            await flushSave();
        } catch (e) {
            if (loadScope.current(generation)) showFlowMessage('Failed to save flow — switch cancelled', false);
            return;
        }
        if (!loadScope.current(generation)) return;
        // Re-selecting the current option (e.g. "New Flow" while already on it)
        // still resets the canvas to a clear state.
        if (id === NEW_FLOW_ID) {
            endSimulation();
            canvasEpoch++; // invalidate any queued saves from the old flow
            activeFlowId = NEW_FLOW_ID;
            activeFlowName = 'New Flow';
            loadedFlowId = null;
            nodes = [];
            edges = [];
            selectedNodeId = null;
            selectedEdgeId = null;
            renamingId = null;
            armedType = null;
            clearValidation();
            return;
        }
        activeFlowId = id;
        activeFlowName = flows.find(f => f.id === id)?.name || 'Untitled Flow';
        api.setActiveFlow(id).catch((e) => console.error('Failed to set active flow:', e));
        await loadFlowIntoCanvas(id, generation);
    }

    // Flow templates: pre-built graphs for common missions. Each template is
    // a vertical column layout mirroring the operator's saved flows:
    // - Bug Fix: Start → Plan → Diagnose → Fix → Review → Test → Finish
    //   (test-reported defects fall back to Fix for rework).
    // - Development: Start → Design → (parallel: Implement ∥ nothing) →
    //   Review → Test → Finish (test defects fall back to Implement).
    // - Research: Start → Plan → Research → Condense → Finish.
    /** @type {Record<string, { name: string, title: string, build: () => { nodes: object[], edges: object[] } }>} */
    const FLOW_TEMPLATES = {
        'bug-fix': {
            name: 'Bug Fix',
            title: 'Create a Bug Fix flow: Start → Plan → Diagnose → Fix → Review → Test → Finish',
            build: () => {
                const ids = { start: uid('n'), plan: uid('n'), diag: uid('n'), step: uid('n'), review: uid('n'), test: uid('n'), finish: uid('n') };
                const nodes = [
                    { id: ids.start, type: 'input', label: 'Start', x: 420, y: 60 },
                    { id: ids.plan, type: 'plan', label: 'Plan', x: 440, y: 170, agent: 'main' },
                    { id: ids.diag, type: 'diagnose', label: 'Diagnose', x: 440, y: 295, agent: 'main' },
                    { id: ids.step, type: 'step', label: 'Fix', x: 420, y: 420, agent: 'main' },
                    { id: ids.review, type: 'review', label: 'Review', x: 380, y: 527, agent: 'main' },
                    { id: ids.test, type: 'test', label: 'Test', x: 567, y: 527, agent: 'main' },
                    { id: ids.finish, type: 'output', label: 'Finish', x: 607, y: 691 },
                ];
                const edges = [
                    { id: uid('e'), from: ids.start, to: ids.plan },
                    { id: uid('e'), from: ids.plan, to: ids.diag },
                    { id: uid('e'), from: ids.diag, to: ids.step },
                    { id: uid('e'), from: ids.step, to: ids.review },
                    { id: uid('e'), from: ids.review, to: ids.test },
                    { id: uid('e'), from: ids.test, to: ids.finish },
                    // Fallback: a test-reported defect routes back to Fix.
                    { id: uid('e'), from: ids.test, to: ids.step, fallback: true },
                ];
                return { nodes, edges };
            },
        },
        'development': {
            name: 'Development',
            title: 'Create a Development flow: Start → Design → Implement → Review → Test → Finish',
            build: () => {
                const ids = { start: uid('n'), plan: uid('n'), impl: uid('n'), review: uid('n'), test: uid('n'), finish: uid('n') };
                const nodes = [
                    { id: ids.start, type: 'input', label: 'Start', x: 380, y: 175 },
                    { id: ids.plan, type: 'plan', label: 'Design', x: 400, y: 285, agent: 'main' },
                    { id: ids.impl, type: 'step', label: 'Implement', x: 380, y: 410, agent: 'main' },
                    { id: ids.review, type: 'review', label: 'Review', x: 340, y: 515, agent: 'main', loop_on_fail: true },
                    { id: ids.test, type: 'test', label: 'Test', x: 520, y: 515, agent: 'main' },
                    { id: ids.finish, type: 'output', label: 'Finish', x: 560, y: 680 },
                ];
                const edges = [
                    { id: uid('e'), from: ids.start, to: ids.plan },
                    { id: uid('e'), from: ids.plan, to: ids.impl, label: 'parallel' },
                    { id: uid('e'), from: ids.impl, to: ids.review },
                    { id: uid('e'), from: ids.review, to: ids.test },
                    { id: uid('e'), from: ids.test, to: ids.finish },
                    // Fallback: a test-reported defect routes back to Implement.
                    { id: uid('e'), from: ids.test, to: ids.impl, fallback: true },
                ];
                return { nodes, edges };
            },
        },
        'research': {
            name: 'Research',
            title: 'Create a Research flow: Start → Plan → Research → Condense → Finish',
            build: () => {
                const ids = { start: uid('n'), plan: uid('n'), research: uid('n'), condense: uid('n'), finish: uid('n') };
                const nodes = [
                    { id: ids.start, type: 'input', label: 'Start', x: 270, y: 110 },
                    { id: ids.plan, type: 'plan', label: 'Plan', x: 290, y: 210, agent: 'main' },
                    { id: ids.research, type: 'step', label: 'Research', x: 270, y: 325, agent: 'main' },
                    { id: ids.condense, type: 'step', label: 'Condense', x: 270, y: 430, agent: 'main' },
                    { id: ids.finish, type: 'output', label: 'Finish', x: 270, y: 530 },
                ];
                const edges = [
                    { id: uid('e'), from: ids.start, to: ids.plan },
                    { id: uid('e'), from: ids.plan, to: ids.research },
                    { id: uid('e'), from: ids.research, to: ids.condense },
                    { id: uid('e'), from: ids.condense, to: ids.finish },
                ];
                return { nodes, edges };
            },
        },
    };

    // Template flows load onto the canvas as an unsaved draft (like "New
    // Flow"): the operator can view, edit, and rearrange the template before
    // deciding. Nothing joins the flow list until they explicitly Save As.
    /** @type {string | null} */
    let pendingTemplate = $state(null);

    /** @param {string} template */
    async function createTemplateFlow(template) {
        flowPickerOpen = false;
        const spec = FLOW_TEMPLATES[template];
        if (!spec) return;
        try {
            await flushSave();
        } catch (e) {
            showFlowMessage('Failed to save flow — template cancelled', false);
            return;
        }
        const { nodes: templateNodes, edges: templateEdges } = spec.build();
        endSimulation();
        loadScope.begin();
        canvasEpoch++; // invalidate any queued saves from the old flow
        pendingTemplate = template;
        activeFlowId = NEW_FLOW_ID;
        activeFlowName = `${spec.name} (template)`;
        loadedFlowId = null;
        nodes = templateNodes;
        edges = templateEdges;
        selectedNodeId = null;
        selectedEdgeId = null;
        renamingId = null;
        armedType = null;
        clearValidation();
        showFlowMessage(`"${spec.name}" template loaded — edit it, then Save As to keep it`);
    }

    function openSaveBubble(e) {
        // A loaded template draft keeps its template name (minus the marker)
        // as the suggested flow name; other canvases use the active name.
        const templateSpec = pendingTemplate ? FLOW_TEMPLATES[pendingTemplate] : null;
        const base = templateSpec ? templateSpec.name : (activeFlowName || 'Untitled Flow');
        saveBubbleName = flows.some(f => f.name === base) ? `${base} (2)` : base;
        // Anchor the bubble under the button that opened it.
        const rect = e?.currentTarget?.getBoundingClientRect?.();
        if (rect) saveBubbleAnchor = { top: rect.bottom + 6, left: rect.left };
        saveBubbleOpen = true;
    }

    // All modal dismissals use this guard. Named flows close only once the
    // latest snapshot has been persisted successfully.
    export async function requestClose() {
        if (activeFlowId === NEW_FLOW_ID && nodes.length > 0) {
            unsavedPromptOpen = true;
            return;
        }
        try {
            await flushSave();
            if (!destroyed) onClose();
        } catch (e) {
            if (!destroyed) showFlowMessage('Failed to save flow — close cancelled', false);
        }
    }

    function discardAndClose() {
        unsavedPromptOpen = false;
        onClose();
    }

    async function saveAsAndClose() {
        unsavedPromptOpen = false;
        const name = (saveBubbleName.trim() || 'Untitled Flow');
        try {
            const flow = await api.createFlow(name);
            await queueSave(flow.id, name, snapshot(), canvasEpoch);
            await refreshFlows();
            if (destroyed) return;
            loadScope.begin();
            canvasEpoch++; // canvas now belongs to the new flow
            activeFlowId = flow.id;
            activeFlowName = name;
            loadedFlowId = flow.id;
            api.setActiveFlow(flow.id).catch((e) => console.error('Failed to set active flow:', e));
        } catch (e) {
            console.error('Failed to save flow:', e);
            showFlowMessage('Failed to save flow', false);
            return;
        }
        onClose();
    }

    async function confirmSaveBubble() {
        const name = saveBubbleName.trim() || 'Untitled Flow';
        saveBubbleOpen = false;
        pendingTemplate = null;
        try {
            await flushSave(); // a failed flush must not create or adopt a new flow
            const flow = await api.createFlow(name);
            // Copy the current canvas content into the new flow.
            await queueSave(flow.id, name, snapshot(), canvasEpoch);
            await refreshFlows();
            if (destroyed) return;
            loadScope.begin();
            canvasEpoch++; // canvas now belongs to the new flow
            activeFlowId = flow.id;
            activeFlowName = name;
            loadedFlowId = flow.id;
            api.setActiveFlow(flow.id).catch((e) => console.error('Failed to set active flow:', e));
            showFlowMessage(`Saved "${name}" to config`, true);
        } catch (e) {
            console.error('Failed to create flow:', e);
            showFlowMessage('Failed to save flow', false);
        }
    }

    // Flow deletion requires an explicit confirmation dialog — a whole flow
    // is never deleted on a single button click.
    let deleteConfirmOpen = $state(false);

    function requestDeleteActiveFlow() {
        if (flows.length <= 1) return;
        if (activeFlowId === NEW_FLOW_ID) return;
        deleteConfirmOpen = true;
    }

    function cancelDeleteFlow() {
        deleteConfirmOpen = false;
    }

    function confirmDeleteFlow() {
        deleteConfirmOpen = false;
        deleteActiveFlow();
    }

    async function deleteActiveFlow() {
        if (flows.length <= 1) return;
        if (activeFlowId === NEW_FLOW_ID) return;
        const id = activeFlowId;
        try {
            await flushSave();
            await api.deleteFlow(id);
            await refreshFlows();
            // Always reset to a clear "New Flow" canvas after deleting.
            loadScope.begin();
            endSimulation();
            canvasEpoch++; // invalidate any queued saves from the deleted flow
            activeFlowId = NEW_FLOW_ID;
            activeFlowName = 'New Flow';
            loadedFlowId = null;
            nodes = [];
            edges = [];
            selectedNodeId = null;
            selectedEdgeId = null;
            renamingId = null;
            armedType = null;
            clearValidation();
            api.setActiveFlow('').catch(() => {});
            return;
        } catch (e) {
            console.error('Failed to delete flow:', e);
        }
    }

    /** @param {string} text @param {boolean | null} [ok] */
    function showFlowMessage(text, ok = null) {
        if (destroyed) return;
        flowMessage = text;
        flowMessageOk = ok;
        // The validation-error pill stays until dismissed; other messages
        // auto-expire.
        if (flowMessageTimer) clearTimeout(flowMessageTimer);
        if (validationErrors.length > 0) return;
        flowMessageTimer = setTimeout(() => { flowMessage = ''; flowMessageOk = null; }, 4000);
    }

    async function exportActiveFlow() {
        if (!activeFlowId) return;
        try {
            await flushSave();
            const path = await saveFileDialog({
                defaultPath: `${(activeFlowName || 'flow').replace(/[^\w\- ]+/g, '_')}.json`,
                filters: [{ name: 'JSON', extensions: ['json'] }],
                title: 'Export flow'
            });
            if (!path) return;
            await api.exportFlow(activeFlowId, path);
            showFlowMessage(`Exported to ${path}`);
        } catch (e) {
            console.error('Failed to export flow:', e);
            showFlowMessage(`Export failed: ${e}`);
        }
    }

    async function importActiveFlow() {
        try {
            const path = await openFileDialog({
                filters: [{ name: 'JSON', extensions: ['json'] }],
                multiple: false,
                title: 'Import flow'
            });
            if (!path) return;
            await importFlowFromPath(path);
        } catch (e) {
            console.error('Failed to import flow:', e);
            showFlowMessage(`Import failed: ${e}`);
        }
    }

    // Create a new flow from parsed JSON ({app, version, flow} envelope or
    // bare {name, nodes, edges}), then switch to it.
    async function importFlowData(data) {
        const flowData = data && typeof data.flow === 'object' && data.flow !== null ? data.flow : data;
        if (!flowData || typeof flowData !== 'object') throw new Error('not a flow file');
        const name = typeof flowData.name === 'string' && flowData.name.trim() ? flowData.name.trim() : 'Imported Flow';
        const nodes = Array.isArray(flowData.nodes) ? flowData.nodes : [];
        const edges = Array.isArray(flowData.edges) ? flowData.edges : [];
        if (nodes.length === 0 && edges.length === 0) throw new Error('no nodes or edges');
        await flushSave(); // persist pending edits before switching to the imported flow
        let finalName = name;
        if (flows.some(f => f.name === finalName)) finalName = `${name} (imported)`;
        const flow = await api.createFlow(finalName);
        // Save the IMPORTED graph, not the canvas's current content — the
        // canvas still holds the previous flow until loadFlowIntoCanvas runs.
        await queueSave(flow.id, finalName, JSON.parse(JSON.stringify({ nodes, edges })), canvasEpoch);
        await refreshFlows();
        activeFlowId = flow.id;
        activeFlowName = finalName;
        api.setActiveFlow(flow.id).catch((e) => console.error('Failed to set active flow:', e));
        await loadFlowIntoCanvas(flow.id); // bumps canvasEpoch; canvas now holds the imported flow
        showFlowMessage(`Imported "${finalName}"`);
    }

    async function importFlowFromPath(path) {
        const flow = await api.importFlow(path);
        await refreshFlows();
        activeFlowId = flow.id;
        activeFlowName = flow.name;
        api.setActiveFlow(flow.id).catch((e) => console.error('Failed to set active flow:', e));
        await loadFlowIntoCanvas(flow.id);
        showFlowMessage(`Imported "${flow.name}"`);
    }

    // Suppress native HTML5 drag entirely inside the canvas. Without this,
    // a pointer-drag on a node can also initiate a native drag (e.g. when
    // text selection starts one), which fires dragenter/dragover and makes
    // the "drop a JSON flow file" overlay appear mid node-drag.
    function onNativeDragStart(e) {
        e.preventDefault();
    }

    function onDragOver(e) {
        e.preventDefault();
    }

    function onDragEnter(e) {
        // Ignore native drags that originate inside the canvas (node drags,
        // text-selection drags) — only real external file drags count.
        if (e.dataTransfer && Array.from(e.dataTransfer.types || []).includes('Files')) {
            e.preventDefault();
            dragDepth += 1;
        }
    }

    function onDragLeave(e) {
        e.preventDefault();
        dragDepth = Math.max(0, dragDepth - 1);
    }

    async function onDrop(e) {
        e.preventDefault();
        dragDepth = 0;
        const file = Array.from(e.dataTransfer?.files || []).find(
            (f) => f.name.toLowerCase().endsWith('.json') || f.type === 'application/json'
        );
        if (!file) {
            showFlowMessage('Drop a .json flow file');
            return;
        }
        try {
            const text = await file.text();
            await importFlowData(JSON.parse(text));
        } catch (err) {
            console.error('Failed to import dropped flow:', err);
            showFlowMessage(`Import failed: ${err.message || err}`);
        }
    }

    function onBubbleKeydown(e) {
        if (e.key === 'Enter') {
            e.preventDefault();
            confirmSaveBubble();
        } else if (e.key === 'Escape') {
            saveBubbleOpen = false;
            pendingTemplate = null;
        }
        e.stopPropagation();
    }

    // ---- palette / node creation ----

    const PALETTE = [
        { type: 'input', label: 'Start', title: 'Start node — the entry point of the flow. The chat window hits this node to begin execution; its instruction becomes the initial mission handed to the first downstream node.' },
        { type: 'plan', label: 'Plan', title: 'Plan node — probes the user with clarifying questions before proceeding. Use it when the mission is ambiguous and the agent should ask instead of guessing; the flow pauses until the user answers, then continues with their input folded into the context.' },
        { type: 'diagnose', label: 'Diagnose', title: 'Diagnose node — reproduces and verifies a reported problem before any fix is attempted. It inspects real state, runs the code, produces a bug design document (Reported / Observed / Evidence / Root cause / Proposed fix), and BLOCKS until the user confirms the reproduction. From this node onward its document is the source of truth for the flow. It never changes code.' },
        { type: 'step', label: 'Step', title: 'Step node — the general-purpose work unit. Executes an instruction with the available tools (file read/write/edit, search, web, terminal, screenshot), streams its reasoning, and passes its output downstream. This is where features get built and tasks get done. Optionally enables screenshot self-verification (⚙ gear) so it visually checks its UI work before reporting done.' },
        { type: 'review', label: 'Review', title: 'Review gate — judges whether the previous work satisfies the mission. The result is sent back to the model for a PASS/FAIL verdict; a FAIL can loop the flow back to a step node for rework (bounded retries). Optionally verifies visually via screenshot. This is the accountability gate for "does it actually work?"' },
        { type: 'test', label: 'Test', title: 'Test coverage node — runs the project\'s existing test suite, measures delta coverage of the lines the feature just changed, and tops the suite up to your threshold (test files only; it never verifies the feature works — that is the review node\'s job). If the app crashes outright it reports a DEFECT and the flow routes back through the yellow fallback edge to the development step (bounded retries). Optionally writes Playwright UI regression tests.' },
        { type: 'decision', label: 'Decision', title: 'Decision branch — a yes/no routing point. The model evaluates the condition and the flow follows the Yes or No edge accordingly. Use it to fork the flow into different paths based on what was found or decided upstream.' },
        { type: 'output', label: 'Finish', title: 'Finish node — terminates the flow and delivers the final answer to the user. It composes a user-facing response from the accumulated work (no further tool calls) and marks the run complete.' },
    ];

    // Per-type node dimensions: the single source of truth for node sizing.
    // Rendering, edge geometry, drag clamping, and placement all derive from
    // these, so changing a size here updates everything consistently.
    //
    // Each type stores a BASE size plus a SCALE factor. To resize a node
    // type (e.g. when adding inline controls), change only its scale — the
    // height follows the width through the base aspect ratio, so the shape's
    // proportions are preserved automatically.
    const NODE_BASE = { w: NODE_W, h: NODE_H };
    /** @type {Record<string, number>} */
    const NODE_SCALES = {
        input: 1,
        step: 1,
        decision: 1,
        plan: 1,
        diagnose: 1,
        // Review nodes carry the Main/Sub agent toggle, server dropdown, loop
        // button, and screenshot gear inline, so they get extra room to keep
        // the controls from stacking on top of each other.
        review: 1,
        // Test nodes carry the agent toggle, server dropdown, coverage
        // threshold input, and Playwright toggle inline.
        test: 1,
        output: 1,
    };
    // Base dimensions per type, captured once at the currently-approved look.
    // Scaling multiplies these, keeping each shape's width:height ratio fixed.
    /** @type {Record<string, { w: number, h: number }>} */
    const NODE_BASE_SIZES = {
        input: { w: NODE_BASE.w, h: NODE_BASE.h },
        step: { w: NODE_BASE.w, h: NODE_BASE.h },
        decision: { w: 140, h: 120 },
        plan: { w: 100, h: 84 },
        // Diagnose nodes carry the same footprint as plan nodes: a compact
        // investigation unit between Plan and Step.
        diagnose: { w: 100, h: 84 },
        review: { w: 220, h: 124 },
        test: { w: 220, h: 124 },
        output: { w: NODE_BASE.w, h: NODE_BASE.h },
    };
    const NODE_SIZES = Object.fromEntries(
        Object.entries(NODE_BASE_SIZES).map(([type, base]) => {
            const s = NODE_SCALES[type] ?? 1;
            return [type, { w: Math.round(base.w * s), h: Math.round(base.h * s) }];
        })
    );
    function nodeSize(type) {
        return NODE_SIZES[type] || { w: NODE_W, h: NODE_H };
    }

    // ---- virtual pan offset ----
    // Native scroll offsets clamp at 0, so negative canvas space (bounds
    // grown left/above the origin) is unreachable via scroll alone. The
    // viewport is therefore tracked as an explicit virtual pan offset
    // (panX/panY = canvas coords of the viewport's top-left corner, which
    // may be negative). The zoom layer is translated by -pan * zoom so a
    // node at (x, y) paints at screen position (x - panX) * zoom.
    let panX = $state(0);
    let panY = $state(0);
    // Bumped on every user-initiated view navigation (pan/zoom/node drag).
    // Deferred centering (e.g. after a flow swap) checks it so it never
    // clobbers a view the user has already moved away from.
    let viewEpoch = 0;
    // Direct handle to the zoom layer: during pan/zoom the transform is
    // written imperatively (no Svelte re-render of the node list per frame),
    // and coalesced through requestAnimationFrame.
    let zoomLayerEl = $state(null);
    let surfaceGridEl = $state(null); // .canvas-inner: grid painted via background
    let panRaf = 0;
    let repaintRaf = 0;
    /** @type {null | (() => void)} */
    let activePanCleanup = null;
    const GRID_CELL = 24; // grid spacing in canvas units

    function applyLayerTransformTo(layerEl, gridEl) {
        if (layerEl) {
            layerEl.style.transform = `translate3d(${-panX * zoom}px, ${-panY * zoom}px, 0) scale(${zoom})`;
        }
        if (gridEl) {
            // Offset the grid by the pan (mod cell size, so the value stays
            // small) and scale the cell with zoom: grid tracks the content.
            const cell = GRID_CELL * zoom;
            const ox = ((-panX * zoom) % cell + cell) % cell;
            const oy = ((-panY * zoom) % cell + cell) % cell;
            gridEl.style.backgroundSize = `${cell}px ${cell}px`;
            gridEl.style.backgroundPosition = `${ox}px ${oy}px`;
        }
    }
    function applyLayerTransform() {
        applyLayerTransformTo(zoomLayerEl, surfaceGridEl);
    }
    function scheduleLayerTransform() {
        if (panRaf) return;
        panRaf = requestAnimationFrame(() => {
            panRaf = 0;
            applyLayerTransform();
        });
    }

    // ---- compositor staleness remedy ----
    // After a flow swap the WebView's compositor can keep showing the
    // PREVIOUS flow's rasterized texture for the zoom layer: the DOM and
    // transform writes are correct, but the layer never re-rasterizes
    // (stale pixels; first gesture after the swap appears frozen).
    // Transform-only changes don't invalidate a composited layer's texture,
    // so we force a genuine style invalidation: a near-1 opacity change
    // (visually imperceptible) plus a forced reflow read between two
    // transform writes. Belt-and-suspenders: called on swap AND on the
    // first gesture, so a stale layer re-rasterizes even if the swap-time
    // nudge is missed.
    function nudgeLayerRepaint() {
        const el = zoomLayerEl;
        if (!el) return;
        el.style.opacity = '0.999';
        void el.offsetWidth; // forced reflow: flush the style change
        applyLayerTransform();
        if (repaintRaf) cancelAnimationFrame(repaintRaf);
        repaintRaf = requestAnimationFrame(() => {
            repaintRaf = 0;
            if (destroyed) return;
            el.style.opacity = '';
            applyLayerTransform();
        });
    }

    function viewX() {
        return panX;
    }
    function viewY() {
        return panY;
    }

    // ---- dynamic (effectively infinite) canvas bounds ----
    // The surface starts at a small default box and grows outward when the
    // viewport nears an edge, shrinking back toward the nodes' bounding box
    // when the viewport moves away. Rendering, clamping, and panning all use
    // these reactive bounds instead of fixed constants.
    let bounds = $state({ x: 0, y: 0, w: DEFAULT_W, h: DEFAULT_H });
    let lastGrow = 0; // timestamp gate so rapid edge-approach doesn't thrash

    // Bounding box of all nodes (plus padding); origin (0,0) when empty.
    function contentBounds() {
        if (nodes.length === 0) return { x: 0, y: 0, w: 0, h: 0 };
        let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
        for (const n of nodes) {
            const { w, h } = nodeSize(n.type);
            minX = Math.min(minX, n.x);
            minY = Math.min(minY, n.y);
            maxX = Math.max(maxX, n.x + w);
            maxY = Math.max(maxY, n.y + h);
        }
        return {
            x: minX - CONTENT_PAD,
            y: minY - CONTENT_PAD,
            w: maxX - minX + CONTENT_PAD * 2,
            h: maxY - minY + CONTENT_PAD * 2,
        };
    }

    // Grow/shrink the bounds based on the current viewport position. Called
    // on pan, zoom, and after node changes. Growth is gated by time so
    // repeated edge-approach events can't oscillate the size.
    function updateBounds() {
        if (!surfaceEl) return;
        const vw = surfaceEl.clientWidth / zoom;
        const vh = surfaceEl.clientHeight / zoom;
        const vx = panX;
        const vy = panY;
        let { x, y, w, h } = bounds;
        let changed = false;
        if (vx - x < EDGE_TRIGGER) { x -= GROW_MARGIN; w += GROW_MARGIN; changed = true; }
        if (vy - y < EDGE_TRIGGER) { y -= GROW_MARGIN; h += GROW_MARGIN; changed = true; }
        if (x + w - (vx + vw) < EDGE_TRIGGER) { w += GROW_MARGIN; changed = true; }
        if (y + h - (vy + vh) < EDGE_TRIGGER) { h += GROW_MARGIN; changed = true; }
        if (changed) {
            const now = Date.now();
            if (now - lastGrow > 250) {
                lastGrow = now;
                bounds = { x, y, w, h };
            }
            return;
        }
        // Viewport is comfortably inside: shrink toward the content bounds.
        const cb = contentBounds();
        const nx = Math.max(cb.x, Math.min(x, cb.x + cb.w - w));
        const ny = Math.max(cb.y, Math.min(y, cb.y + cb.h - h));
        if (nx !== x || ny !== y || w !== cb.w || h !== cb.h) {
            bounds = { x: nx, y: ny, w: cb.w, h: cb.h };
        }
    }

    // Move the viewport so the given canvas rect is centered.
    function centerOn(cx, cy, cw, ch) {
        if (!surfaceEl) return;
        // Never yank the viewport mid-gesture: if a pan is in progress (or
        // just started), skip the centering — the user is already navigating.
        if (panning) return;
        panX = cx + cw / 2 - surfaceEl.clientWidth / zoom / 2;
        panY = cy + ch / 2 - surfaceEl.clientHeight / zoom / 2;
        updateBounds();
    }

    // Center the viewport on the nodes' bounding box (origin when empty).
    // Runs after bounds are seeded so the scroll math uses the final bounds.
    function centerOnContent() {
        const cb = contentBounds();
        if (nodes.length === 0) {
            centerOn(-DEFAULT_W / 2, -DEFAULT_H / 2, DEFAULT_W, DEFAULT_H);
        } else {
            centerOn(cb.x, cb.y, cb.w, cb.h);
        }
    }

    // Refocus: snap the viewport back onto the nodes and zoom so that ALL
    // nodes fit the current viewport (zoom-to-fit). If the user has scrolled
    // far away or zoomed in/out, one click restores full context.
    function refocusView() {
        if (!surfaceEl) return;
        viewEpoch++;
        const vw = surfaceEl.clientWidth;
        const vh = surfaceEl.clientHeight;
        if (nodes.length === 0) {
            // Empty canvas: reset to the default centered view at 100%.
            zoom = 1.0;
            panX = -vw / 2;
            panY = -vh / 2;
            seedBounds();
            nudgeLayerRepaint();
            updateBounds();
            return;
        }
        const cb = contentBounds();
        // Zoom-to-fit: scale so the content bounding box fits the viewport,
        // clamped to the zoom limits. A little headroom keeps nodes off the
        // very edge of the window.
        const fit = Math.min(vw / cb.w, vh / cb.h) * 0.92;
        zoom = Math.max(ZOOM_MIN, Math.min(ZOOM_MAX, fit));
        // Center the content bounding box in the viewport at the new zoom.
        panX = cb.x + cb.w / 2 - vw / zoom / 2;
        panY = cb.y + cb.h / 2 - vh / zoom / 2;
        seedBounds();
        nudgeLayerRepaint();
        updateBounds();
    }

    // Seed the bounds around the content before the first centering pass, so
    // a loaded flow's nodes are never clipped by a stale 0,0-anchored box.
    function seedBounds() {
        const cb = contentBounds();
        if (nodes.length === 0) {
            bounds = { x: -DEFAULT_W / 2, y: -DEFAULT_H / 2, w: DEFAULT_W, h: DEFAULT_H };
        } else {
            bounds = {
                x: cb.x - GROW_MARGIN,
                y: cb.y - GROW_MARGIN,
                w: cb.w + GROW_MARGIN * 2,
                h: cb.h + GROW_MARGIN * 2,
            };
        }
    }

    function clampToCanvas(x, y, w, h) {
        return {
            x: Math.max(bounds.x, Math.min(bounds.x + bounds.w - w, x)),
            y: Math.max(bounds.y, Math.min(bounds.y + bounds.h - h, y)),
        };
    }

    // Arm a palette shape for click-to-place; clicking the armed button again cancels.
    function armPalette(type) {
        armedType = armedType === type ? null : type;
    }

    function placeNode(type, x, y) {
        const { w, h } = nodeSize(type);
        const pos = clampToCanvas(x - w / 2, y - h / 2, w, h);
        const node = { id: uid('n'), type, label: PALETTE.find(p => p.type === type)?.label || type, x: pos.x, y: pos.y };
        if (type === 'step' || type === 'plan' || type === 'diagnose' || type === 'review' || type === 'decision' || type === 'test') node.agent = 'main';
        nodes = [...nodes, node];
        selectedNodeId = nodes[nodes.length - 1].id;
        selectedEdgeId = null;
        armedType = null;
        mutate();
    }

    // ---- agent type (step nodes only) ----

    function setNodeAgent(node, agent) {
        nodes = nodes.map(n => n.id === node.id ? { ...n, agent } : n);
        mutate();
    }

    // ---- subagent server selection (step nodes only) ----

    function setNodeServer(node, server) {
        nodes = nodes.map(n => {
            if (n.id !== node.id) return n;
            const next = { ...n };
            if (server) next.server = server;
            else delete next.server;
            return next;
        });
        mutate();
    }

    function setNodeLoop(node) {
        nodes = nodes.map(n => n.id === node.id ? { ...n, loop_on_fail: n.loop_on_fail === false ? true : false } : n);
        mutate();
    }

    // Review, step, and diagnose nodes: toggle screenshot verification (gives the node
    // the screenshot tool so it can visually verify the work product — a
    // review before its verdict, a step as self-verification).
    function setNodeScreenshot(node) {
        nodes = nodes.map(n => {
            if (n.id !== node.id) return n;
            const next = { ...n };
            if (next.screenshot === true) delete next.screenshot;
            else next.screenshot = true;
            return next;
        });
        mutate();
    }

    // Test nodes: delta-coverage threshold (percent). Stored as a number;
    // absent = the backend default (80).
    /** @param {{ id: string }} node @param {string | number} value */
    function setNodeCoverage(node, value) {
        nodes = nodes.map(n => {
            if (n.id !== node.id) return n;
            const next = { ...n };
            const num = Number(value);
            if (String(value).trim() && Number.isFinite(num)) next.coverage_threshold = Math.max(1, Math.min(100, Math.round(num)));
            else delete next.coverage_threshold;
            return next;
        });
        mutate();
    }

    // Test nodes: Playwright UI regression tests on/off.
    /** @param {{ id: string }} node */
    function setNodePlaywright(node) {
        nodes = nodes.map(n => {
            if (n.id !== node.id) return n;
            const next = { ...n };
            if (next.playwright === true) delete next.playwright;
            else next.playwright = true;
            return next;
        });
        mutate();
    }

    // Toggle an edge's fallback flag (test -> step loop-back routing).
    /** @param {string} edgeId */
    function toggleEdgeFallback(edgeId) {
        edges = edges.map(ed => {
            if (ed.id !== edgeId) return ed;
            const next = { ...ed };
            if (next.fallback === true) delete next.fallback;
            else next.fallback = true;
            return next;
        });
        edges = withParallel(edges);
        mutate();
    }

    // Which review node has its vision-server popover open (null = none).
    let shotMenuFor = $state(null);

    // ---- geometry ----

    function nodeW(n) { return nodeSize(n.type).w; }
    function nodeH(n) { return nodeSize(n.type).h; }

    // Shape geometry for the SVG-painted shaped nodes (input/plan/decision/
    // review). Percent polygons from the old clip-path design, converted to
    // pixel points for the node's actual size.
    /** @type {Record<string, number[][]>} */
    const SHAPE_POLYS = {
        input: [[25, 0], [75, 0], [100, 50], [75, 100], [25, 100], [0, 50]],
        plan: [[0, 0], [100, 0], [100, 75], [75, 100], [0, 100]],
        // Diagnose shares the plan's notched-corner silhouette: it is the
        // investigation sibling of Plan in the bug-fix flow.
        diagnose: [[0, 0], [100, 0], [100, 75], [75, 100], [0, 100]],
        decision: [[50, 0], [100, 50], [50, 100], [0, 50]],
        review: [[50, 0], [78, 10], [78, 88], [50, 100], [22, 88], [22, 10]],
        // Test nodes share the review shield silhouette (same size family).
        test: [[50, 0], [78, 10], [78, 88], [50, 100], [22, 88], [22, 10]],
        // Step and finish share the same SVG machinery as rectangles.
        step: [[0, 0], [100, 0], [100, 100], [0, 100]],
        output: [[0, 0], [100, 0], [100, 100], [0, 100]],
    };
    function shapePoints(type, w, h) {
        return SHAPE_POLYS[type].map(([px, py]) => `${(px / 100 * w).toFixed(1)},${(py / 100 * h).toFixed(1)}`).join(' ');
    }
    // Finish node keeps its pill silhouette: a rounded-rect path instead of
    // the plain rectangle polygon.
    function outputShapePath(w, h) {
        const r = Math.min(h / 2, 28);
        return `M ${r} 0 H ${w - r} A ${r} ${r} 0 0 1 ${w} ${h / 2} A ${r} ${r} 0 0 1 ${w - r} ${h} H ${r} A ${r} ${r} 0 0 1 0 ${h / 2} A ${r} ${r} 0 0 1 ${r} 0 Z`;
    }

    function nodeCenter(n) {
        return { x: n.x + nodeW(n) / 2, y: n.y + nodeH(n) / 2 };
    }

    // Point on the node's bounding box border along the direction toward (tx, ty).
    function borderPoint(n, tx, ty) {
        const c = nodeCenter(n);
        const dx = tx - c.x;
        const dy = ty - c.y;
        if (dx === 0 && dy === 0) return c;
        const sx = dx !== 0 ? (nodeW(n) / 2) / Math.abs(dx) : Infinity;
        const sy = dy !== 0 ? (nodeH(n) / 2) / Math.abs(dy) : Infinity;
        const s = Math.min(sx, sy);
        return { x: c.x + dx * s, y: c.y + dy * s };
    }

    function edgeLabel(edge) {
        // Fallback edges always show their "Fallback" label.
        if (edge.fallback === true) return 'fallback';
        // Parallel edges are automatic (source node fans out): they always
        // show a "Parallel" label and can't be manually labeled.
        if (edge.parallel === true) return 'parallel';
        const l = (edge.label || '').toLowerCase();
        return l === 'yes' || l === 'no' ? l : null;
    }

    // The Yes/No label picker only applies to edges stemming from a
    // decision node; parallel edges are auto-labeled and never pickable.
    function canLabelEdge(edge) {
        if (edge.parallel === true) return false;
        const from = nodes.find(n => n.id === edge.from);
        return from?.type === 'decision';
    }

    // The fallback toggle applies to edges from a test node to a step node
    // (the backend requires exactly that pairing for fallback edges).
    /** @param {{ from: string, to: string }} edge */
    function canToggleFallback(edge) {
        const from = nodes.find(n => n.id === edge.from);
        const to = nodes.find(n => n.id === edge.to);
        return from?.type === 'test' && to?.type === 'step';
    }

    function setEdgeLabel(edgeId, label) {
        edges = edges.map(ed => {
            if (ed.id !== edgeId) return ed;
            const next = { ...ed };
            if (label) next.label = label;
            else delete next.label;
            return next;
        });
        mutate();
    }

    function edgeGeometry(edge) {
        const from = nodes.find(n => n.id === edge.from);
        const to = nodes.find(n => n.id === edge.to);
        if (!from || !to) return null;
        const fc = nodeCenter(from);
        const tc = nodeCenter(to);
        return { x1: fc.x, y1: fc.y, x2: tc.x, y2: tc.y };
    }

    // Visible midpoint of an edge: for a perfectly vertical connector, the
    // midpoint between the source node's bottom edge and the target node's
    // top edge (so tall nodes like review/decision don't drag the midpoint
    // off the visible line). Angled connectors keep the plain center.
    /** @param {{ from: string, to: string }} edge */
    function edgeVisibleMidpoint(edge) {
        const from = nodes.find(n => n.id === edge.from);
        const to = nodes.find(n => n.id === edge.to);
        const geo = edgeGeometry(edge);
        if (!from || !to || !geo) return null;
        const fc = nodeCenter(from);
        const tc = nodeCenter(to);
        if (Math.abs(fc.x - tc.x) < 1) {
            const [top, bottom] = fc.y <= tc.y ? [from, to] : [to, from];
            return { x: fc.x, y: (top.y + nodeH(top) + bottom.y) / 2 };
        }
        return { x: (geo.x1 + geo.x2) / 2, y: (geo.y1 + geo.y2) / 2 };
    }

    // Review nodes with the loop option draw a reciprocal pair of parallel
    // lines (forward + return) instead of a single connector.
    function isLoopEdge(edge) {
        const to = nodes.find(n => n.id === edge.to);
        return !!to && to.type === 'review' && to.loop_on_fail !== false;
    }

    // Fallback edges are the yellow loop-back connectors from a test node
    // to a step node (defect routing). They are never parallel fan-out.
    /** @param {{ fallback?: boolean }} edge */
    function isFallbackEdge(edge) {
        return edge.fallback === true;
    }

    // Offset a line perpendicular to its direction by `d` canvas units.
    function offsetLine(geo, d) {
        const dx = geo.x2 - geo.x1;
        const dy = geo.y2 - geo.y1;
        const len = Math.hypot(dx, dy) || 1;
        const nx = (-dy / len) * d;
        const ny = (dx / len) * d;
        return { x1: geo.x1 + nx, y1: geo.y1 + ny, x2: geo.x2 + nx, y2: geo.y2 + ny };
    }

    function toCanvasCoords(e) {
        const rect = surfaceEl.getBoundingClientRect();
        return {
            x: viewX() + (e.clientX - rect.left) / zoom,
            y: viewY() + (e.clientY - rect.top) / zoom,
        };
    }

    // ---- zoom ----

    const zoomPercent = $derived(Math.round(zoom * 100));

    // Zoom toward a viewport-relative point (client coords) so the canvas
    // point under it stays fixed. Pass null to zoom around the viewport center.
    async function zoomAt(clientX, clientY, factor) {
        if (!surfaceEl) return;
        const oldZoom = zoom;
        const newZoom = Math.max(ZOOM_MIN, Math.min(ZOOM_MAX, oldZoom * factor));
        if (newZoom === oldZoom) return;
        viewEpoch++;
        const rect = surfaceEl.getBoundingClientRect();
        const vx = clientX !== null ? clientX - rect.left : surfaceEl.clientWidth / 2;
        const vy = clientY !== null ? clientY - rect.top : surfaceEl.clientHeight / 2;
        const cx = panX + vx / oldZoom;
        const cy = panY + vy / oldZoom;
        zoom = newZoom;
        await tick();
        if (destroyed) return;
        // Keep the canvas point under the cursor fixed: pan = cx - v/newZoom.
        panX = cx - vx / newZoom;
        panY = cy - vy / newZoom;
        // Force re-rasterization in case the layer still shows a stale
        // texture from a previous flow (see nudgeLayerRepaint).
        nudgeLayerRepaint();
        updateBounds();
    }

    function onSurfaceWheel(e) {
        // Both ctrl+wheel (browser pinch-zoom gesture) and plain wheel
        // scroll zoom the canvas anchored at the cursor.
        e.preventDefault(); // stop page scroll / WebView page-zooming
        // Smooth per-notch factor: ~1.1x per 100 units of deltaY (pixel
        // mode); line mode gets a fixed notch factor.
        const factor = e.deltaMode === 1
            ? (e.deltaY < 0 ? 1.1 : 1 / 1.1)
            : Math.pow(1.0015, -e.deltaY) || (e.deltaY < 0 ? 1.1 : 1 / 1.1);
        zoomAt(e.clientX, e.clientY, factor);
    }

    function zoomIn() {
        zoomAt(null, null, 1.1);
    }

    function zoomOut() {
        zoomAt(null, null, 1 / 1.1);
    }

    function resetZoom() {
        zoomAt(null, null, 1 / zoom);
    }

    // ---- snap-to-align guides ----

    const SNAP_THRESHOLD = 7;

    // Alignment coordinates of a node: center, left/right, top/bottom edges.
    function nodeSnapCoords(n) {
        const w = nodeW(n), h = nodeH(n);
        return {
            xs: [n.x, n.x + w / 2, n.x + w],
            ys: [n.y, n.y + h / 2, n.y + h],
        };
    }

    // Snap the dragged node's x/y to the nearest target coordinate on each
    // axis (independently), within SNAP_THRESHOLD. Returns the adjusted
    // position and the guide lines to render.
    function applySnap(dragged, x, y) {
        const connected = new Set();
        for (const ed of edges) {
            if (ed.from === dragged.id) connected.add(ed.to);
            if (ed.to === dragged.id) connected.add(ed.from);
        }
        const targets = nodes.filter(n => n.id !== dragged.id).map(n => ({
            ...nodeSnapCoords(n),
            connected: connected.has(n.id),
        }));

        const dw = nodeW(dragged), dh = nodeH(dragged);
        const draggedXs = [x, x + dw / 2, x + dw];
        const draggedYs = [y, y + dh / 2, y + dh];

        let bestX = null;
        let bestY = null;
        for (const t of targets) {
            for (const tx of t.xs) {
                for (const dx of draggedXs) {
                    const d = Math.abs(tx - dx);
                    if (d <= SNAP_THRESHOLD && (!bestX || d < bestX.d || (d === bestX.d && t.connected && !bestX.connected))) {
                        bestX = { d, delta: tx - dx, guide: tx, connected: t.connected };
                    }
                }
            }
            for (const ty of t.ys) {
                for (const dy of draggedYs) {
                    const d = Math.abs(ty - dy);
                    if (d <= SNAP_THRESHOLD && (!bestY || d < bestY.d || (d === bestY.d && t.connected && !bestY.connected))) {
                        bestY = { d, delta: ty - dy, guide: ty, connected: t.connected };
                    }
                }
            }
        }

        return {
            x: bestX ? x + bestX.delta : x,
            y: bestY ? y + bestY.delta : y,
            vGuideX: bestX ? bestX.guide : null,
            hGuideY: bestY ? bestY.guide : null,
        };
    }

    // ---- node dragging ----

    // Cleanup for the currently active node drag, if any. A missed pointerup
    // (released outside the window, pointercancel, window blur) would
    // otherwise leave stale window listeners behind, so the next pointerdown
    // would start a second drag handler — causing the node to detach from the
    // cursor and keep following the mouse after release.
    let activeNodeDragCleanup = null;

    function endNodeDrag() {
        if (!activeNodeDragCleanup) return;
        const cleanup = activeNodeDragCleanup;
        activeNodeDragCleanup = null;
        cleanup();
    }

    function onDragPointerCancel() {
        endNodeDrag();
    }

    function onWindowBlur() {
        endNodeDrag();
    }

    window.addEventListener('pointercancel', onDragPointerCancel);
    window.addEventListener('blur', onWindowBlur);
    onDestroy(() => {
        endNodeDrag();
        window.removeEventListener('pointercancel', onDragPointerCancel);
        window.removeEventListener('blur', onWindowBlur);
    });

    function startNodeDrag(e, node) {
        if (e.button !== 0) return;
        viewEpoch++;
        // Don't start a drag from inside the rename input — let the user
        // select/highlight the text with the mouse instead. Checked before
        // endNodeDrag() so a pointerdown inside the input can't tear down
        // an in-flight drag either.
        if (e.target instanceof Element && e.target.closest('.rename-input')) return;
        // Clean up any stale drag from a previous interrupted pointerup
        // before starting a new one, so two handlers never fight.
        endNodeDrag();
        // Clicking another node (or elsewhere on this one) commits any
        // in-progress rename so the edit box doesn't linger.
        if (renamingId && renamingId !== node.id) commitRename();
        e.stopPropagation();
        // Selection: clicking an already-multi-selected node keeps the whole
        // set so dragging moves the group; otherwise selection collapses to
        // this node (existing single-select behavior).
        if (!selectedNodeIds.has(node.id)) {
            selectedNodeIds = new Set([node.id]);
        }
        selectedNodeId = node.id;
        selectedEdgeId = null;
        const start = toCanvasCoords(e);
        // Group drag: every selected node moves together, preserving its
        // offset from the node that was grabbed.
        const group = nodes
            .filter(n => selectedNodeIds.has(n.id))
            .map(n => ({ id: n.id, origX: n.x, origY: n.y }));
        const origX = node.x;
        const origY = node.y;
        let moved = false;
        draggingNodeId = node.id;
        const onMove = (ev) => {
            const p = toCanvasCoords(ev);
            const dx = p.x - start.x;
            const dy = p.y - start.y;
            if (!moved && Math.abs(dx) + Math.abs(dy) < 3) return;
            moved = true;
            const rawX = Math.max(bounds.x, Math.min(bounds.x + bounds.w - nodeW(node), origX + dx));
            const rawY = Math.max(bounds.y, Math.min(bounds.y + bounds.h - nodeH(node), origY + dy));
            const snapped = applySnap(node, rawX, rawY);
            const groupDX = snapped.x - origX;
            const groupDY = snapped.y - origY;
            // Clamp the group delta so every member stays inside the bounds,
            // using each member's own per-type size.
            let minDX = -Infinity, minDY = -Infinity, maxDX = Infinity, maxDY = Infinity;
            for (const m of group) {
                const mn = nodes.find(n => n.id === m.id);
                if (!mn) continue;
                const { w: mw, h: mh } = nodeSize(mn.type);
                minDX = Math.max(minDX, bounds.x - m.origX);
                minDY = Math.max(minDY, bounds.y - m.origY);
                maxDX = Math.min(maxDX, bounds.x + bounds.w - mw - m.origX);
                maxDY = Math.min(maxDY, bounds.y + bounds.h - mh - m.origY);
            }
            const groupDX2 = Math.max(minDX, Math.min(maxDX, groupDX));
            const groupDY2 = Math.max(minDY, Math.min(maxDY, groupDY));
            // Reassign the array so Svelte re-renders; direct property
            // mutation on the node object can leave stale rendering.
            nodes = nodes.map(n => {
                if (n.id === node.id) return { ...n, x: snapped.x, y: snapped.y };
                const g = group.find(m => m.id === n.id);
                if (!g) return n;
                return { ...n, x: g.origX + groupDX2, y: g.origY + groupDY2 };
            });
            vGuideX = snapped.vGuideX;
            hGuideY = snapped.hGuideY;
        };
        const onUp = () => {
            // endNodeDrag() is idempotent, so this is safe even if the drag
            // was already torn down (pointercancel, blur, next pointerdown).
            endNodeDrag();
            if (moved) mutate();
        };
        const cleanup = () => {
            window.removeEventListener('pointermove', onMove);
            window.removeEventListener('pointerup', onUp);
            window.removeEventListener('pointercancel', onDragPointerCancel);
            vGuideX = null;
            hGuideY = null;
            draggingNodeId = null;
        };
        activeNodeDragCleanup = cleanup;
        window.addEventListener('pointermove', onMove);
        window.addEventListener('pointerup', onUp);
        window.addEventListener('pointercancel', onDragPointerCancel);
    }

    // ---- edge creation ----

    // Auto-mark parallel fan-out: every edge whose source node has >= 2
    // outgoing edges gets parallel: true; edges whose source has exactly 1
    // outgoing edge lose the flag. Decision nodes are excluded — their
    // yes/no branches are labeled, not parallel. Applied after every
    // edge-creation site AND on load, so the flag always matches the
    // current graph shape.
    function withParallel(list) {
        const counts = new Map();
        // Fallback (loop-back) edges never count toward fan-out.
        for (const ed of list) {
            if (ed.fallback === true) continue;
            counts.set(ed.from, (counts.get(ed.from) || 0) + 1);
        }
        return list.map(ed => {
            const fromNode = nodes.find(n => n.id === ed.from);
            if (fromNode?.type === 'decision' || ed.fallback === true) {
                const { parallel: _drop, ...rest } = ed;
                return rest;
            }
            if ((counts.get(ed.from) || 0) >= 2) return { ...ed, parallel: true };
            const { parallel: _drop, ...rest } = ed;
            return rest;
        });
    }

    function startEdgeDrag(e, node) {
        if (e.button !== 0) return;
        e.stopPropagation();
        const p = toCanvasCoords(e);
        pendingEdge = { fromId: node.id, x: p.x, y: p.y };

        const onMove = (ev) => {
            const q = toCanvasCoords(ev);
            pendingEdge = { ...pendingEdge, x: q.x, y: q.y };
        };
        const onUp = (ev) => {
            window.removeEventListener('pointermove', onMove);
            window.removeEventListener('pointerup', onUp);
            // Snapshot the drag source before any null-out; the closure
            // captured it at drag start so it is always present here.
            const drag = { fromId: node.id, x: p.x, y: p.y };
            const target = ev.target instanceof Element ? ev.target.closest('[data-node-id]') : null;
            const targetId = target?.dataset?.nodeId;
            if (targetId && targetId !== drag.fromId) {
                const exists = edges.some(ed => ed.from === drag.fromId && ed.to === targetId);
                if (!exists) {
                    const fromNode = nodes.find(n => n.id === drag.fromId);
                    const toNode = nodes.find(n => n.id === targetId);
                    // Dragging from a test node onto a step node creates the
                    // defect-routing fallback edge (yellow loop-back).
                    const fallback = fromNode?.type === 'test' && toNode?.type === 'step';
                    /** @type {{ id: string, from: string, to: string, fallback?: boolean }} */
                    const edge = { id: uid('e'), from: drag.fromId, to: targetId };
                    if (fallback) edge.fallback = true;
                    edges = withParallel([...edges, edge]);
                    mutate();
                }
            } else if (!targetId) {
                // Dropped on empty canvas: open the node-type picker at the drop
                // point so the user can place a connected node right there.
                const p = toCanvasCoords(ev);
                edgeDropPicker = { fromId: drag.fromId, x: p.x, y: p.y };
            }
            pendingEdge = null;
        };
        window.addEventListener('pointermove', onMove);
        window.addEventListener('pointerup', onUp);
    }

    // Place a node at the edge-drop picker location, connected from the source.
    function placeFromEdgeDrop(type) {
        if (!edgeDropPicker) return;
        const { fromId, x, y } = edgeDropPicker;
        const { w, h } = nodeSize(type);
        const pos = clampToCanvas(x - w / 2, y - h / 2, w, h);
        const node = { id: uid('n'), type, label: PALETTE.find(p => p.type === type)?.label || type, x: pos.x, y: pos.y };
        if (type === 'step' || type === 'plan' || type === 'diagnose' || type === 'review' || type === 'decision' || type === 'test') node.agent = 'main';
        nodes = [...nodes, node];
        const exists = edges.some(ed => ed.from === fromId && ed.to === node.id);
        if (!exists) {
            edges = withParallel([...edges, { id: uid('e'), from: fromId, to: node.id }]);
        }
        selectedNodeId = node.id;
        selectedEdgeId = null;
        edgeDropPicker = null;
        mutate();
    }

    // ---- rename ----

    function startRename(node) {
        renamingId = node.id;
        renameValue = node.label;
    }

    function commitRename() {
        if (!renamingId) return;
        const label = renameValue.trim();
        if (label) {
            nodes = nodes.map(n => n.id === renamingId ? { ...n, label } : n);
            mutate();
        }
        renamingId = null;
    }

    function onRenameKeydown(e, node) {
        if (e.key === 'Enter') {
            e.preventDefault();
            commitRename();
        } else if (e.key === 'Escape') {
            renamingId = null;
        }
        e.stopPropagation();
    }

    // ---- instruction editor (step / decision nodes) ----

    function toggleNodeOptions(id) {
        nodeOptionsId = nodeOptionsId === id ? null : id;
    }

    // Mirror the backend prompts in flow_runner/mod.rs system_prompt().
    // The editor edits the criteria/instruction portion; the System prompt
    // view shows the fully assembled prompt that gets sent to the model.
    // Mirror the backend prompts in flow_runner/mod.rs system_prompt().
    // Every node type ends with a consistent "User's instructions" section.
    const PLAN_SYSTEM_PROMPT = `You are a planning node in an automated flow. Your job is to scan the user's request and the context so far, then probe the user with short clarifying questions ONLY where the answer would materially change what the next nodes do — never ask questions that are merely interesting or tangential. Ask up to 10 questions, but only as many as genuinely needed (often zero). Respond ONLY with a JSON array (no prose, no markdown fences): [{"question": "...", "options": ["...", "..."], "recommended": 0}] where each question has 2-4 short options and "recommended" is the 0-based index of the option you recommend. If no clarification is genuinely needed, respond with an empty array [].`;
    const PLAN_DEFAULT_INSTRUCTION = 'Scan the user\'s request and ask any clarifying questions needed before the flow proceeds.';
    const DIAGNOSE_SYSTEM_PROMPT = `You are a diagnose node in an automated flow. Your job is to REPRODUCE and VERIFY a reported problem — not to fix it. The plan node's contract is a hypothesis: prove or disprove it against reality using your tools (inspect real data, run the code or tests, use get_proverb_state / get_flow_graph for Proverb's internals). Produce a bug design document in markdown with exactly these sections: ## Reported, ## Observed, ## Evidence, ## Root cause, ## Proposed fix (direction only — do NOT implement it). When the document is complete, call request_user_confirmation and BLOCK until the user confirms the reproduction or redirects with feedback. Start your final answer with the line "REPRODUCED" (or "NOT_REPRODUCED"); an unreproduced problem or missing marker stops the run unverified. You never change code.`;
    const DIAGNOSE_DEFAULT_INSTRUCTION = 'Reproduce the reported problem, verify it against real evidence, and produce the bug design document.';
    const DECISION_SYSTEM_PROMPT = `You are a decision node in an automated flow. Your ONLY job is to evaluate the context and the user's instructions below, then respond with exactly one word: "yes" or "no". Do not explain, do not elaborate, do not provide any other text. Your response will be used to route the flow along the matching edge. If the instructions are ambiguous, default to "no".`;
    const DECISION_DEFAULT_INSTRUCTION = 'Evaluate the context from previous steps and decide whether to continue or stop.';
    const REVIEW_SYSTEM_PROMPT_LOOP = `You are a review node in an automated flow. Your job is to evaluate the work from previous steps against the user's instructions below, then give a clear verdict: start your final response with "PASS" (verified success), "FAIL" (actual work defect), or "BLOCKED" (cannot verify). BLOCKED or invalid verdicts stop the flow unverified; finish all tool rounds first. On FAIL the flow loops back to the previous step, so make your explanation actionable for that step.`;
    const REVIEW_SYSTEM_PROMPT_CONTINUE = `You are a review node in an automated flow. Your job is to evaluate the work from previous steps against the user's instructions below, then give a clear verdict: start your final response with "PASS" (verified success), "FAIL" (actual work defect), or "BLOCKED" (cannot verify). BLOCKED or invalid verdicts stop the flow unverified; finish all tool rounds first. On FAIL the flow continues to the next step anyway, so make your explanation useful context for the following steps.`;
    const REVIEW_DEFAULT_INSTRUCTION = 'Evaluate the output from the previous step against the flow\'s goal. Report whether it passes review.';
    const TEST_SYSTEM_PROMPT = `You are a test coverage node in an automated flow. You do NOT verify that the feature works — that is the review node's job. Your job is to build and bolster test coverage for the work the development steps produced, improving the codebase's resiliency. Follow the test loop: run the existing suite, measure delta coverage of the changed lines, skip or top up to the threshold, then report the outcome (TESTS ADDED / SKIPPED / DEFECT). You may only create or modify test files — never production code.`;
    const TEST_DEFAULT_INSTRUCTION = 'Run the existing test suite, measure delta coverage of the changed lines, and top the suite up to the threshold. Test files only.';
    const STEP_SYSTEM_PROMPT_MAIN = `You are the primary agent executing a step of an automated flow. Complete the task thoroughly.`;
    const STEP_SYSTEM_PROMPT_SUB = `You are a delegated subagent executing a single step of an automated flow. You run in your own isolated process: you cannot see the main agent's conversation, and your response is handed back to the main agent as a work report — it is not shown to the user directly. Work autonomously: use your tools (web search, URL fetch) as many rounds as the task needs to fully complete it, verify your findings against multiple sources when accuracy matters, and do not stop at the first plausible answer. When done, report only the finished result: the concrete findings, data, or artifacts the task produced, formatted so the main agent can use them directly. Do not narrate your process, do not ask questions (no one can answer), and do not add preambles or closing remarks.`;
    const STEP_DEFAULT_INSTRUCTION = 'Continue the flow. Summarize the current state briefly.';
    const INPUT_SYSTEM_PROMPT = `You are running within an automated flow. The flow is a graph of nodes connected by edges: Start (entry point), Steps (work to be done), Decisions (yes/no branch points), Reviews (pass/fail gates that can loop back), and Finish (end). You are currently at the Start node and are responsible for routing traffic to the correct next step. The full flow definition (nodes, edges, and instructions) is stored as JSON at: ~/.local/share/proverb/agent_flows.json — consult it when you need to understand the overall flow structure.`;
    const INPUT_DEFAULT_INSTRUCTION = `Follow the flow's outgoing edge from the Start node to determine the next step.`;
    const OUTPUT_SYSTEM_PROMPT = `You are the finish node of an automated flow. The flow has reached its end. An AI call is made here to summarize the accumulated context from every step and respond to the user's original prompt. List everything that occurred through the process and respond to the user's original request, covering how the work was done and the outcome, formatted for final submission to the user.`;
    const OUTPUT_DEFAULT_INSTRUCTION = 'Summarize everything that occurred through the flow and respond to the user\'s original prompt.';

    function nodeSystemPrompt(node, instruction) {
        const criteria = (instruction || '').trim();
        const instructions = (def) => `\n\nUser's instructions are as follows:\n${criteria || def}`;
        switch (node.type) {
            case 'plan':
                return PLAN_SYSTEM_PROMPT + instructions(PLAN_DEFAULT_INSTRUCTION);
            case 'diagnose':
                return DIAGNOSE_SYSTEM_PROMPT + instructions(DIAGNOSE_DEFAULT_INSTRUCTION);
            case 'decision':
                return DECISION_SYSTEM_PROMPT + instructions(DECISION_DEFAULT_INSTRUCTION);
            case 'review': {
                const reviewPrompt = node.loop_on_fail !== false
                    ? REVIEW_SYSTEM_PROMPT_LOOP
                    : REVIEW_SYSTEM_PROMPT_CONTINUE;
                return reviewPrompt + instructions(REVIEW_DEFAULT_INSTRUCTION);
            }
            case 'test':
                return TEST_SYSTEM_PROMPT + instructions(TEST_DEFAULT_INSTRUCTION);
            case 'input':
                return INPUT_SYSTEM_PROMPT + instructions(INPUT_DEFAULT_INSTRUCTION);
            case 'output':
                return OUTPUT_SYSTEM_PROMPT + instructions(OUTPUT_DEFAULT_INSTRUCTION);
            default: {
                const role = node.agent === 'subagent' ? STEP_SYSTEM_PROMPT_SUB : STEP_SYSTEM_PROMPT_MAIN;
                return `${role} Flow node: "${node.label}".` + instructions(STEP_DEFAULT_INSTRUCTION);
            }
        }
    }

    function openInstructionEditor(node) {
        editingInstructionId = node.id;
        // Decision/review nodes pre-fill default guidance so the operator can edit it.
        let draft = node.instruction || '';
        if (!draft && node.type === 'decision') draft = DECISION_DEFAULT_INSTRUCTION;
        if (!draft && node.type === 'review') draft = REVIEW_DEFAULT_INSTRUCTION;
        if (!draft && node.type === 'plan') draft = PLAN_DEFAULT_INSTRUCTION;
        if (!draft && node.type === 'diagnose') draft = DIAGNOSE_DEFAULT_INSTRUCTION;
        if (!draft && node.type === 'test') draft = TEST_DEFAULT_INSTRUCTION;
        instructionDraft = draft;
        nodeOptionsId = null;
        showSystemPrompt = false;
    }

    let showSystemPrompt = $state(false);

    function commitInstruction() {
        if (!editingInstructionId) return;
        const id = editingInstructionId;
        const value = instructionDraft;
        editingInstructionId = null;
        nodes = nodes.map(n => {
            if (n.id !== id) return n;
            const next = { ...n };
            if (value.trim()) next.instruction = value;
            else delete next.instruction;
            return next;
        });
        mutate();
    }

    function closeInstructionEditor() {
        if (!editingInstructionId) return;
        commitInstruction();
    }

    // ---- per-node tool selection ----

    function openToolPanel(node) {
        // Commit any in-progress instruction draft before switching panels.
        if (editingInstructionId) commitInstruction();
        toolsPanelReturnTo = node.id;
        editingToolsId = node.id;
        editingInstructionId = null;
        nodeOptionsId = null;
        showSystemPrompt = false;
        // Refresh dependency availability each time the panel opens so the
        // ⛔ flags match the current browser-tooling state (the backend's
        // browser_tooling_ready check is the single source of truth).
        loadToolDefs();
    }

    // Which node's instruction editor to reopen when the tool panel closes.
    let toolsPanelReturnTo = $state(null);

    function closeToolPanel() {
        const returnTo = toolsPanelReturnTo;
        editingToolsId = null;
        toolsPanelReturnTo = null;
        // Return to the instruction editor so the user can keep editing.
        if (returnTo && nodes.some(n => n.id === returnTo)) {
            const node = nodes.find(n => n.id === returnTo);
            openInstructionEditor(node);
        }
    }

    // A tool is enabled on the node when node.tools is unset (all allowed)
    // or contains the tool name.
    function isToolEnabled(node, name) {
        // Tools with missing dependencies are never shown as enabled.
        const def = toolDefs.find(t => t.name === name);
        if (def?.available === false) return false;
        return !node.tools || node.tools.includes(name);
    }

    function toggleNodeTool(node, name) {
        const enabled = isToolEnabled(node, name);
        // Tools with missing dependencies can't be selected; treat the
        // "all tools" default as excluding them.
        const selectable = toolDefs.filter(t => t.available !== false).map(t => t.name);
        nodes = nodes.map(n => {
            if (n.id !== node.id) return n;
            const next = { ...n };
            if (enabled) {
                const remaining = (n.tools || selectable).filter(t => t !== name);
                if (remaining.length === selectable.length) delete next.tools;
                else next.tools = remaining;
            } else {
                next.tools = [...(n.tools || selectable), name];
            }
            return next;
        });
        mutate();
    }

    function onInstructionKeydown(e) {
        if (e.key === 'Escape') {
            e.preventDefault();
            editingInstructionId = null; // discard draft
        }
        e.stopPropagation();
    }

    // ---- undo (deletions) ----

    // Small stack of pre-deletion {nodes, edges} snapshots (deep copies).
    // Ctrl/Cmd+Z restores the latest one. Redo is not supported.
    const UNDO_LIMIT = 20;
    let undoStack = [];

    function pushUndoSnapshot() {
        // JSON round-trip instead of structuredClone: node/edge objects may carry
        // non-cloneable values (proxies, functions) that throw DataCloneError.
        undoStack.push(JSON.parse(JSON.stringify({ nodes, edges })));
        if (undoStack.length > UNDO_LIMIT) undoStack.shift();
    }

    function undoDelete() {
        const snap = undoStack.pop();
        if (!snap) return;
        nodes = snap.nodes;
        edges = snap.edges;
        selectedNodeId = null;
        selectedEdgeId = null;
        selectedNodeIds = new Set();
        mutate();
    }

    // ---- delete ----

    function deleteNode(id) {
        pushUndoSnapshot();
        nodes = nodes.filter(n => n.id !== id);
        // Re-run withParallel so surviving nodes that drop below 2 outgoing
        // edges reset their remaining line(s) back to regular.
        edges = withParallel(edges.filter(ed => ed.from !== id && ed.to !== id));
        if (selectedNodeId === id) selectedNodeId = null;
        if (editingInstructionId === id) editingInstructionId = null;
        if (editingToolsId === id) editingToolsId = null;
        mutate();
    }

    function deleteEdge(id) {
        pushUndoSnapshot();
        // Re-run withParallel so a node that drops below 2 outgoing edges
        // resets its remaining line(s) back to regular (no parallel flag).
        edges = withParallel(edges.filter(ed => ed.id !== id));
        if (selectedEdgeId === id) selectedEdgeId = null;
        mutate();
    }

    // ---- static flow validation (client-side graph checks) ----

    let validationErrors = $state([]); // messages from the last failed validation
    let validationBadNodeIds = $state([]); // nodes to highlight while validation feedback is fresh
    /** @type {ReturnType<typeof setTimeout> | null} */
    let validationTimer = null;

    // Pure graph checks: returns { errors, badNodeIds }. Empty errors = valid.
    function validateFlow() {
        const errors = [];
        const badNodeIds = new Set();
        if (nodes.length === 0) {
            return { errors: ['Flow is empty — add nodes before running.'], badNodeIds };
        }
        const start = nodes.find(n => n.type === 'input');
        const finish = nodes.find(n => n.type === 'output');
        if (!start) errors.push('Flow must have a Start node.');
        if (!finish) errors.push('Flow must have a Finish node.');
        if (!start) return { errors, badNodeIds };

        // Fallback (loop-back) edges are intentional revisits, not graph
        // structure: they never count as fan-out, terminals, or reachability.
        const outgoing = new Map(nodes.map(n => [n.id, []]));
        for (const ed of edges) {
            if (ed.fallback === true) continue;
            if (outgoing.has(ed.from)) outgoing.get(ed.from).push(ed);
        }

        // Start must connect onward.
        if (outgoing.get(start.id).length === 0) {
            errors.push('Start node has no outgoing connections.');
            badNodeIds.add(start.id);
        }

        // Reachability: BFS from Start along edges.
        const reachable = new Set([start.id]);
        const queue = [start.id];
        while (queue.length > 0) {
            const id = queue.shift();
            for (const ed of outgoing.get(id)) {
                if (!reachable.has(ed.to) && nodes.some(n => n.id === ed.to)) {
                    reachable.add(ed.to);
                    queue.push(ed.to);
                }
            }
        }
        for (const n of nodes) {
            if (!reachable.has(n.id)) {
                errors.push(`Node "${n.label}" is not connected to the flow (unreachable from Start).`);
                badNodeIds.add(n.id);
            }
        }

        // Every terminal node (no outgoing edges) must be a common end node:
        // all terminal nodes must be the same node, so every path ends together.
        const terminals = nodes.filter(n => outgoing.get(n.id).length === 0);
        if (terminals.length > 1) {
            for (const n of terminals) {
                errors.push(`Node "${n.label}" is a dead end — all paths must end at a common node.`);
                badNodeIds.add(n.id);
            }
        }

        // Decision nodes need yes/no branching.
        for (const n of nodes) {
            if (n.type === 'decision' && outgoing.get(n.id).length < 2) {
                errors.push(`Decision node "${n.label}" needs at least 2 outgoing connections (yes/no).`);
                badNodeIds.add(n.id);
            }
        }

        // Fallback edges must run from a test node to a step node (the
        // backend enforces the same rule at run time).
        for (const ed of edges) {
            if (ed.fallback !== true) continue;
            const from = nodes.find(n => n.id === ed.from);
            const to = nodes.find(n => n.id === ed.to);
            if (!from || !to || from.type !== 'test' || to.type !== 'step') {
                errors.push('Fallback edges must run from a Test node to a Step node.');
                if (from) badNodeIds.add(from.id);
                if (to) badNodeIds.add(to.id);
            }
        }

        // Parallel fan-out convergence: every node with 2+ outgoing edges
        // fans out in parallel, so all branches must rejoin at a common node.
        const reachableFrom = (startId) => {
            const seen = new Set([startId]);
            const queue = [startId];
            while (queue.length > 0) {
                const id = queue.shift();
                for (const ed of outgoing.get(id) || []) {
                    if (!seen.has(ed.to) && nodes.some(n => n.id === ed.to)) {
                        seen.add(ed.to);
                        queue.push(ed.to);
                    }
                }
            }
            return seen;
        };
        for (const n of nodes) {
            const outs = outgoing.get(n.id);
            if (outs.length < 2) continue;
            const branchSets = outs.map(ed => reachableFrom(ed.to));
            const common = branchSets.reduce((acc, set) => new Set([...acc].filter(id => set.has(id))));
            if (common.size === 0) {
                errors.push(`Parallel branches from "${n.label}" never converge — every branch must rejoin at a common node.`);
                badNodeIds.add(n.id);
            }
        }

        return { errors, badNodeIds };
    }

    function clearValidation() {
        validationErrors = [];
        validationBadNodeIds = [];
        validationDropdownOpen = false;
        flowMessage = '';
        flowMessageOk = null;
        if (flowMessageTimer) {
            clearTimeout(flowMessageTimer);
            flowMessageTimer = null;
        }
        if (validationTimer) {
            clearTimeout(validationTimer);
            validationTimer = null;
        }
    }

    // Run validation; returns true when the flow is valid. On failure, shows
    // the errors and briefly highlights the offending nodes.
    function checkFlowValid() {
        const { errors, badNodeIds } = validateFlow();
        if (errors.length === 0) {
            clearValidation();
            return true;
        }
        validationErrors = errors;
        validationBadNodeIds = [...badNodeIds];
        validationDropdownOpen = false; // collapsed by default; click the pill to expand
        if (validationTimer) clearTimeout(validationTimer);
        validationTimer = setTimeout(() => {
            validationBadNodeIds = [];
            validationTimer = null;
        }, 2000);
        return false;
    }

    // ---- flow execution ----

    let running = $state(false);
    let runSteps = $state([]); // [{ nodeId, nodeLabel, nodeType, agent, response, status }]
    let runStreamText = $state(''); // accumulated streaming text for the current step
    let runError = $state('');
    let runPanelOpen = $state(false);
    let runDone = $state(false); // flow finished successfully (for the panel summary)
    let unlistenFns = [];
    /** @type {import('$lib/coverageDecisions.js').CoverageRequest[]} */
    let coverageRequests = $state([]);
    /** @type {import('$lib/coverageDecisions.js').CoverageRequest[]} */
    let coverageAccepted = $state([]);
    /** @type {ReturnType<typeof createCoverageDecisions> | null} */
    let coverageDecisions = null;
    /** @type {import('$lib/coverageDecisions.js').Decide} */
    async function decideCoverage(...args) { await coverageDecisions?.decide(...args); }
    let coverageListenerError = $state('');

    $effect(() => {
        const flowId = activeFlowId;
        coverageRequests = [];
        coverageAccepted = [];
        coverageListenerError = '';
        if (!flowId || flowId === NEW_FLOW_ID) return;
        const decisions = createCoverageDecisions({
            listen, resolve: api.resolveCoverageDecision, flowId, sessionId: null,
            onChange: ({ requests, accepted }) => {
                coverageRequests = requests;
                coverageAccepted = accepted;
            },
        });
        coverageDecisions = decisions;
        let disposed = false;
        /** @type {Array<() => void>} */
        const unlisteners = [];
        async function subscribe() {
            try {
                await decisions.start();
                for (const name of [`flow://flow-done/${flowId}`, `flow://error/${flowId}`]) {
                    const unlisten = await listen(name, () => decisions.clearPending());
                    if (disposed) unlisten();
                    else unlisteners.push(unlisten);
                }
            } catch (error) {
                if (!disposed) coverageListenerError = `Decision prompts unavailable: ${error}`;
            }
        }
        subscribe();
        return () => {
            disposed = true;
            decisions.dispose();
            for (const unlisten of unlisteners) unlisten();
            if (coverageDecisions === decisions) coverageDecisions = null;
        };
    });

    const canRun = $derived(
        !!activeFlowId && activeFlowId !== NEW_FLOW_ID && nodes.length > 0 && !running
    );

    async function cleanupRunListeners() {
        const fns = unlistenFns;
        unlistenFns = [];
        for (const fn of fns) {
            try { await fn(); } catch { /* already gone */ }
        }
    }

    async function startRun() {
        if (!canRun) return;
        if (!checkFlowValid()) {
            showFlowMessage('Flow has validation errors — see the list', false);
            return;
        }
        showFlowMessage('Flow is valid ✓', true);
    }

    async function stopRun() {
        if (!activeFlowId || activeFlowId === NEW_FLOW_ID) return;
        try {
            await api.stopFlow(activeFlowId);
            coverageDecisions?.clearPending();
        } catch (err) {
            console.error('Failed to stop flow:', err);
            showFlowMessage(`Failed to stop flow: ${err} — try Stop again`, false);
            return;
        }
        running = false;
        runSteps = runSteps.map(s => s.status === 'running' ? { ...s, status: 'error' } : s);
        showFlowMessage('Flow stopped');
        cleanupRunListeners();
    }

    function closeRunPanel() {
        runPanelOpen = false;
        // Clear the run-status glows too: leaving run-done/run-error rings
        // on nodes after the panel is dismissed reads as phantom highlights.
        runSteps = [];
        runDone = false;
    }

    // ---- visual simulation (no AI — walks the graph with highlights) ----

    let simulating = $state(false);
    // Set of lit node ids during the simulation walk. A Set (not a single
    // id) so parallel branches can light every in-flight node at once.
    let simActiveNodeIds = $state(new Set());
    // Active connectors during the simulation walk. An array so parallel
    // fan-out can light every outgoing edge at once.
    let simActiveEdgeIds = $state([]);

    const canSimulate = $derived(
        !!activeFlowId && activeFlowId !== NEW_FLOW_ID && nodes.length > 0
    );

    function endSimulation(message = '') {
        simulationScope.begin();
        simulating = false;
        simActiveNodeIds = new Set();
        simActiveEdgeIds = [];
        if (message) showFlowMessage(message, true);
    }

    function stopSimulation() {
        if (!simulating) return;
        endSimulation();
        showFlowMessage('Simulation stopped');
    }

    // Align along plain graph connections, starting at nodes with no incoming
    // plain edge. Original centers determine column membership; adjusted
    // positions propagate a shared center and fixed gap down each column.
    // Disconnected nodes and fallback/parallel walk steps stay untouched.
    const COLUMN_TOLERANCE = 75;
    // Fixed vertical spacing (px, edge to edge) between nodes in an aligned
    // column.
    const COLUMN_GAP = 40;

    function alignNodes() {
        if (nodes.length < 2) return;
        /** @param {{ type: string }} n */
        const sizeOf = (n) => ({ w: nodeW(n), h: nodeH(n) });
        const byId = new Map(nodes.map(n => [n.id, n]));
        // Only nodes that participate in at least one connection are
        // eligible for alignment; unconnected nodes are left untouched.
        const connected = new Set();
        for (const ed of edges) {
            connected.add(ed.from);
            connected.add(ed.to);
        }
        // Working positions: every connected node starts at its current
        // spot; the graph walk mutates these as it aligns.
        /** @type {Map<string, { x: number, y: number }>} */
        const pos = new Map();
        for (const n of nodes) {
            if (connected.has(n.id)) {
                pos.set(n.id, { x: n.x, y: n.y });
            }
        }
        // Graph walk: BFS from the start node (or every node with no
        // incoming plain edge, so partial flows align too), following plain
        // connectors only. Column rule: when the target's ORIGINAL position
        // is within COLUMN_TOLERANCE of the source's center, snap the target
        // to the source's center and place it COLUMN_GAP px under the
        // source's bottom. The walk compares against each node's original
        // position (not its adjusted one) so a whole column snaps in one
        // pass. Parallel and fallback edges are skipped as walk steps, but
        // their nodes still participate via their plain connections.
        const incoming = new Map();
        const outgoing = new Map();
        for (const ed of edges) {
            if (ed.fallback === true || ed.parallel === true) continue;
            if (!pos.has(ed.from) || !pos.has(ed.to)) continue;
            if (!outgoing.has(ed.from)) outgoing.set(ed.from, []);
            outgoing.get(ed.from).push(ed.to);
            incoming.set(ed.to, (incoming.get(ed.to) || 0) + 1);
        }
        const queue = nodes
            .filter(n => pos.has(n.id) && !(incoming.get(n.id) > 0))
            .map(n => n.id);
        const visited = new Set(queue);
        while (queue.length > 0) {
            const id = queue.shift();
            const from = byId.get(id);
            const fromPos = pos.get(id);
            if (!from || !fromPos) continue;
            for (const toId of outgoing.get(id) || []) {
                if (visited.has(toId)) continue;
                visited.add(toId);
                const to = byId.get(toId);
                const toPos = pos.get(toId);
                if (!to || !toPos) continue;
                const fromCx = fromPos.x + sizeOf(from).w / 2;
                const toOrigCx = to.x + sizeOf(to).w / 2;
                const fromOrigCx = from.x + sizeOf(from).w / 2;
                if (Math.abs(toOrigCx - fromOrigCx) <= COLUMN_TOLERANCE) {
                    // Column: align x to the source center, fixed gap below.
                    toPos.x = fromCx - sizeOf(to).w / 2;
                    toPos.y = fromPos.y + sizeOf(from).h + COLUMN_GAP;
                }
                queue.push(toId);
            }
        }
        let moved = 0;
        nodes = nodes.map(n => {
            const p = pos.get(n.id);
            if (!p || (p.x === n.x && p.y === n.y)) return n;
            moved++;
            return { ...n, x: p.x, y: p.y };
        });
        if (moved === 0) {
            showFlowMessage('Nothing to align', true);
            return;
        }
        mutate();
        showFlowMessage(`Aligned ${moved} node${moved === 1 ? '' : 's'}`, true);
    }

    async function startSimulation() {
        if (destroyed || simulating || !canSimulate || loadedFlowId !== activeFlowId) return;
        const start = nodes.find(n => n.type === 'input');
        if (!start) return;
        const generation = simulationScope.begin();
        const isCurrent = () => simulationScope.current(generation) && simulating;
        simulating = true;
        simActiveNodeIds = new Set([start.id]);
        simActiveEdgeIds = [];

        const graph = JSON.parse(JSON.stringify({ nodes, edges }));
        while (isCurrent()) {
            await simulateFlowPass({
                ...graph,
                delay: (ms) => simulationScope.delay(ms, generation),
                isRunning: isCurrent,
                onUpdate: ({ nodeIds, edgeIds }) => {
                    if (!isCurrent()) return;
                    simActiveNodeIds = nodeIds;
                    simActiveEdgeIds = edgeIds;
                },
            });
            if (!isCurrent()) return;
            await simulationScope.delay(400, generation);
        }
    }

    // Node execution status from the latest run: 'running' | 'done' | 'error' | null
    function nodeRunStatus(nodeId) {
        for (let i = runSteps.length - 1; i >= 0; i--) {
            if (runSteps[i].nodeId === nodeId) return runSteps[i].status;
        }
        return null;
    }

    $effect(() => {
        if (running) return;
        return () => {
            cleanupRunListeners();
        };
    });

    // True when keyboard focus is inside a text-entry surface (rename input,
    // instruction editor, chat input, contenteditable) so canvas shortcuts
    // don't hijack the user's typing.
    function isTextEntryTarget(target) {
        if (!(target instanceof Element)) return false;
        if (target.closest('input, textarea, [contenteditable]')) return true;
        const ae = document.activeElement;
        return ae instanceof Element && ae.closest('input, textarea, [contenteditable]') !== null;
    }

    function onSurfaceKeydown(e) {
        if (e.key === 'Escape' && flowPickerOpen) {
            flowPickerOpen = false;
            return;
        }
        if (e.key === 'Escape' && armedType) {
            armedType = null;
            return;
        }
        // Ctrl+C / Ctrl+V copy & paste of the selected nodes. Scoped to the
        // canvas: bail while the user is typing in any text field.
        if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey) {
            const k = e.key.toLowerCase();
            if (k === 'c' || k === 'v') {
                if (isTextEntryTarget(e.target)) return;
                e.preventDefault();
                if (k === 'c') copySelection();
                else pasteClipboard();
                return;
            }
            if (k === 'z') {
                if (isTextEntryTarget(e.target)) return;
                e.preventDefault();
                undoDelete();
                return;
            }
        }
        if (e.key !== 'Delete' && e.key !== 'Backspace') return;
        if (renamingId || editingInstructionId) return;
        if (isTextEntryTarget(e.target)) return;
        if (selectedEdgeId) {
            e.preventDefault();
            deleteEdge(selectedEdgeId);
            return;
        }
        // Delete removes the entire multi-selection plus any edges touching
        // the removed nodes, then clears the selection.
        const doomed = new Set(selectedNodeIds);
        if (selectedNodeId) doomed.add(selectedNodeId);
        if (doomed.size === 0) return;
        e.preventDefault();
        pushUndoSnapshot();
        nodes = nodes.filter(n => !doomed.has(n.id));
        edges = edges.filter(ed => !doomed.has(ed.from) && !doomed.has(ed.to));
        if (editingInstructionId && doomed.has(editingInstructionId)) editingInstructionId = null;
        if (editingToolsId && doomed.has(editingToolsId)) editingToolsId = null;
        selectedNodeIds = new Set();
        selectedNodeId = null;
        mutate();
    }

    // ---- copy / paste ----

    function copySelection() {
        const ids = selectedNodeIds.size > 0
            ? selectedNodeIds
            : (selectedNodeId ? new Set([selectedNodeId]) : new Set());
        if (ids.size === 0) {
            clipboard = null;
            return;
        }
        // Copy every field except the id; edges only between copied nodes.
        const copiedNodes = nodes.filter(n => ids.has(n.id)).map(n => ({ ...n }));
        const copiedEdges = edges
            .filter(ed => ids.has(ed.from) && ids.has(ed.to))
            .map(ed => ({ ...ed }));
        clipboard = { nodes: copiedNodes, edges: copiedEdges };
    }

    function pasteClipboard() {
        if (!clipboard || clipboard.nodes.length === 0) return;
        const OFFSET = 36;
        const idMap = new Map();
        const newNodes = clipboard.nodes.map(n => {
            const id = crypto.randomUUID();
            idMap.set(n.id, id);
            const { id: _drop, ...rest } = n;
            const { w, h } = nodeSize(n.type);
            const pos = clampToCanvas(n.x + OFFSET, n.y + OFFSET, w, h);
            return { ...rest, id, x: pos.x, y: pos.y };
        });
        const newEdges = clipboard.edges.map(ed => ({
            id: uid('e'),
            from: idMap.get(ed.from),
            to: idMap.get(ed.to),
            ...(ed.label ? { label: ed.label } : {}),
            ...(ed.parallel ? { parallel: true } : {}),
            ...(ed.fallback ? { fallback: true } : {}),
        }));
        nodes = [...nodes, ...newNodes];
        edges = withParallel([...edges, ...newEdges]);
        // Select the pasted group so it can be dragged immediately.
        selectedNodeIds = new Set(newNodes.map(n => n.id));
        selectedNodeId = newNodes[newNodes.length - 1].id;
        selectedEdgeId = null;
        mutate();
    }

    // ---- rubber-band multi-select ----

    let activeRubberBandCleanup = null;

    function endRubberBand() {
        if (!activeRubberBandCleanup) return;
        const cleanup = activeRubberBandCleanup;
        activeRubberBandCleanup = null;
        cleanup();
    }

    function onRubberPointerCancel() {
        endRubberBand();
    }

    function onRubberWindowBlur() {
        endRubberBand();
    }

    window.addEventListener('pointercancel', onRubberPointerCancel);
    window.addEventListener('blur', onRubberWindowBlur);
    onDestroy(() => {
        endRubberBand();
        window.removeEventListener('pointercancel', onRubberPointerCancel);
        window.removeEventListener('blur', onRubberWindowBlur);
    });

    // Left-drag on empty canvas draws a selection rectangle; on release every
    // node whose bounding box intersects it becomes selected. A click without
    // dragging clears the selection instead.
    function startRubberBand(e) {
        endRubberBand();
        const start = toCanvasCoords(e);
        let active = false;
        const onMove = (ev) => {
            const p = toCanvasCoords(ev);
            const dx = p.x - start.x;
            const dy = p.y - start.y;
            if (!active) {
                if (Math.abs(dx) + Math.abs(dy) < 4) return;
                active = true;
            }
            selectionRect = {
                x: Math.min(start.x, p.x),
                y: Math.min(start.y, p.y),
                w: Math.abs(dx),
                h: Math.abs(dy),
            };
        };
        const onUp = (ev) => {
            endRubberBand();
            if (!active) {
                // Plain click on empty canvas: clear the selection.
                selectedNodeIds = new Set();
                selectedNodeId = null;
                selectedEdgeId = null;
                return;
            }
            const p = toCanvasCoords(ev);
            const rx = Math.min(start.x, p.x);
            const ry = Math.min(start.y, p.y);
            const rw = Math.abs(p.x - start.x);
            const rh = Math.abs(p.y - start.y);
            const hit = new Set();
            for (const n of nodes) {
                const w = nodeW(n);
                const h = nodeH(n);
                if (n.x < rx + rw && n.x + w > rx && n.y < ry + rh && n.y + h > ry) {
                    hit.add(n.id);
                }
            }
            selectedNodeIds = hit;
            selectedEdgeId = null;
            selectedNodeId = hit.size === 1 ? [...hit][0] : null;
        };
        const cleanup = () => {
            window.removeEventListener('pointermove', onMove);
            window.removeEventListener('pointerup', onUp);
            window.removeEventListener('pointercancel', onRubberPointerCancel);
            selectionRect = null;
        };
        activeRubberBandCleanup = cleanup;
        window.addEventListener('pointermove', onMove);
        window.addEventListener('pointerup', onUp);
        window.addEventListener('pointercancel', onRubberPointerCancel);
    }

    function onSurfacePointerDown(e) {
        // Empty-space click: the target is the surface/background itself.
        // Nodes, edge hit-lines, the ✕ delete button, and the label picker
        // stop propagation, but guard anyway so their children never count
        // as an empty-canvas click.
        const t = e.target;
        if (!(t instanceof Element)) return;
        if (t.closest('.node, .edge-label-picker, .edge-drop-picker, .edge-label, .edge-delete-overlay, .edge-hit, .instruction-editor, .tool-panel')) return;
        // Clicking empty canvas closes the flow and vision-server menus.
        flowPickerOpen = false;
        // Clicking empty canvas closes any open review vision-server popover.
        shotMenuFor = null;
        if (armedType) {
            // Placement takes precedence over deselect: drop the node where clicked.
            const p = toCanvasCoords(e);
            placeNode(armedType, p.x, p.y);
            return;
        }
        // Clicking empty canvas closes the instruction editor (saving the draft).
        if (editingInstructionId) commitInstruction();
        // Clicking elsewhere also commits any in-progress node rename.
        if (renamingId) commitRename();
        edgeDropPicker = null;
        if (e.button === 2) {
            // Right-drag pans the canvas; selection is left untouched.
            startPan(e);
        } else if (e.button === 0) {
            startRubberBand(e);
        }
    }

    // Suppress the native context menu on the canvas so right-drag panning
    // doesn't pop a menu.
    function onSurfaceContextMenu(e) {
        e.preventDefault();
    }

    // ---- click-and-drag panning ----

    // Pan the virtual viewport from an empty-space right-press. A small
    // movement threshold keeps accidental jitter from starting a pan.
    function startPan(e) {
        activePanCleanup?.();
        // Incremental deltas: each move applies the delta since the previous
        // event to the CURRENT pan, so the gesture never computes against a
        // stale origin.
        let lastX = e.clientX;
        let lastY = e.clientY;
        let active = false;
        viewEpoch++;
        const onMove = (ev) => {
            const dx = ev.clientX - lastX;
            const dy = ev.clientY - lastY;
            lastX = ev.clientX;
            lastY = ev.clientY;
            if (!active) {
                // Threshold measured from the gesture start, not per-event.
                if (Math.abs(ev.clientX - e.clientX) + Math.abs(ev.clientY - e.clientY) < 4) return;
                active = true;
                panning = true;
                // First gesture after a flow swap: if the swap-time repaint
                // nudge was missed, force re-rasterization now so the pan
                // delta lands on fresh content instead of a stale texture.
                nudgeLayerRepaint();
            }
            // Inverted: dragging right moves the view left. Update the
            // transform imperatively (rAF-coalesced) so panning never
            // re-renders the node list; sync reactive state only at the end.
            panX -= dx / zoom;
            panY -= dy / zoom;
            // Write the transform synchronously through the CURRENT bind:this
            // refs (never captured at gesture start — a re-render during the
            // drag could swap the elements out from under a captured ref).
            applyLayerTransform();
            scheduleLayerTransform();
        };
        const onUp = () => {
            activePanCleanup = null;
            window.removeEventListener('pointermove', onMove);
            window.removeEventListener('pointerup', onUp);
            window.removeEventListener('pointercancel', onUp);
            panning = false;
            if (panRaf) { cancelAnimationFrame(panRaf); panRaf = 0; }
            applyLayerTransform();
            updateBounds();
        };
        window.addEventListener('pointermove', onMove);
        window.addEventListener('pointerup', onUp);
        activePanCleanup = onUp;
        // A cancelled pointer (e.g. the WebView stealing the gesture) must
        // tear the pan down too, or its move/up listeners dangle and fight
        // the next gesture's listeners.
        window.addEventListener('pointercancel', onUp);
    }

    onDestroy(() => {
        destroyed = true;
        canvasEpoch++;
        viewEpoch++;
        loadScope.dispose();
        endSimulation();
        simulationScope.dispose();
        if (saveTimer) clearTimeout(saveTimer);
        if (flowMessageTimer) clearTimeout(flowMessageTimer);
        if (validationTimer) clearTimeout(validationTimer);
        if (panRaf) cancelAnimationFrame(panRaf);
        if (repaintRaf) cancelAnimationFrame(repaintRaf);
        activePanCleanup?.();
        cleanupRunListeners();
    });
</script>

<svelte:window onkeydown={onSurfaceKeydown} />

<div class="canvas-root">
    <div class="canvas-titlebar">
        <span class="canvas-title">Agent Canvas</span>
        <button class="canvas-close" onclick={requestClose} title="Close canvas">✕</button>
    </div>
    <div class="canvas-body">
    <div
        class={['canvas-surface', { placing: armedType, panning, dropping: dragDepth > 0 }]}
        role="region"
        aria-label="Flow graph"
        bind:this={surfaceEl}
        onpointerdown={onSurfacePointerDown}
        ondragstart={onNativeDragStart}
        ondragover={onDragOver}
        ondragenter={onDragEnter}
        ondragleave={onDragLeave}
        ondrop={onDrop}
        onwheel={onSurfaceWheel}
        oncontextmenu={onSurfaceContextMenu}
        onauxclick={(e) => { if (e.button === 1) e.preventDefault(); }}
        tabindex="-1"
    >
        <div class="canvas-inner" bind:this={surfaceGridEl} style="width: 100%; height: 100%; background-size: {GRID_CELL * zoom}px {GRID_CELL * zoom}px; background-position: {((-panX * zoom) % (GRID_CELL * zoom) + GRID_CELL * zoom) % (GRID_CELL * zoom)}px {((-panY * zoom) % (GRID_CELL * zoom) + GRID_CELL * zoom) % (GRID_CELL * zoom)}px;">
            <div
                class="canvas-zoom-layer"
                bind:this={zoomLayerEl}
                style="transform: translate3d({-panX * zoom}px, {-panY * zoom}px, 0) scale({zoom});"
            >
            <svg class="canvas-svg" width={bounds.w} height={bounds.h}>
                <defs>
                    <marker id="arrowhead" markerWidth="10" markerHeight="8" refX="9" refY="4" orient="auto" markerUnits="userSpaceOnUse">
                        <path d="M0,0 L10,4 L0,8 z" fill="var(--text-muted)" />
                    </marker>
                    <marker id="arrowhead-selected" markerWidth="10" markerHeight="8" refX="9" refY="4" orient="auto" markerUnits="userSpaceOnUse">
                        <path d="M0,0 L10,4 L0,8 z" fill="var(--accent)" />
                    </marker>
                    <marker id="arrowhead-yes" markerWidth="10" markerHeight="8" refX="9" refY="4" orient="auto" markerUnits="userSpaceOnUse">
                        <path d="M0,0 L10,4 L0,8 z" fill="#4caf50" />
                    </marker>
                    <marker id="arrowhead-no" markerWidth="10" markerHeight="8" refX="9" refY="4" orient="auto" markerUnits="userSpaceOnUse">
                        <path d="M0,0 L10,4 L0,8 z" fill="#f44336" />
                    </marker>
                    <marker id="arrowhead-parallel" markerWidth="10" markerHeight="8" refX="9" refY="4" orient="auto" markerUnits="userSpaceOnUse">
                        <path d="M0,0 L10,4 L0,8 z" fill="#4dd0e1" />
                    </marker>
                    <marker id="arrowhead-fallback" markerWidth="10" markerHeight="8" refX="9" refY="4" orient="auto" markerUnits="userSpaceOnUse">
                        <path d="M0,0 L10,4 L0,8 z" fill="#e6c94b" />
                    </marker>
                </defs>
                {#each edges as edge (edge.id)}
                    {const geo = $derived(edgeGeometry(edge))}
                    {const lbl = $derived(edgeLabel(edge))}
                    {const loop = $derived(isLoopEdge(edge))}
                    {const fwd = $derived(loop ? offsetLine(geo, 5) : geo)}
                    {const ret = $derived(loop ? offsetLine(geo, -5) : geo)}
                    {#if geo}
                        <line
                            class="edge-hit"
                            role="button"
                            tabindex="0"
                            aria-label="Select connection"
                            x1={geo.x1} y1={geo.y1} x2={geo.x2} y2={geo.y2}
                            onpointerdown={(e) => { e.stopPropagation(); selectedEdgeId = edge.id; selectedNodeId = null; }}
                            onkeydown={(e) => {
                                if (e.key === 'Enter' || e.key === ' ') {
                                    e.preventDefault();
                                    e.stopPropagation();
                                    selectedEdgeId = edge.id;
                                    selectedNodeId = null;
                                }
                            }}
                        />
                        {#if loop}
                            <!-- Reciprocal pair: forward line + return line, side by side -->
                            <line
                                class={["edge", { "selected": selectedEdgeId === edge.id, "sim-edge-active": simActiveEdgeIds.includes(edge.id), "edge-parallel": edge.parallel === true }]}
                                x1={ret.x1} y1={ret.y1} x2={ret.x2} y2={ret.y2}
                                markerEnd={selectedEdgeId === edge.id
                                    ? 'url(#arrowhead-selected)'
                                    : edge.parallel === true ? 'url(#arrowhead-parallel)'
                                    : 'url(#arrowhead)'}
                            />
                        {/if}
                        <line
                            class={["edge", { "selected": selectedEdgeId === edge.id, "sim-edge-active": simActiveEdgeIds.includes(edge.id), "edge-parallel": edge.parallel === true, "edge-yes": lbl === 'yes', "edge-no": lbl === 'no', "edge-fallback": isFallbackEdge(edge) }]}
                            x1={fwd.x1} y1={fwd.y1} x2={fwd.x2} y2={fwd.y2}
                            markerEnd={selectedEdgeId === edge.id
                                ? 'url(#arrowhead-selected)'
                                : isFallbackEdge(edge) ? 'url(#arrowhead-fallback)'
                                : edge.parallel === true ? 'url(#arrowhead-parallel)'
                                : lbl === 'yes' ? 'url(#arrowhead-yes)'
                                : lbl === 'no' ? 'url(#arrowhead-no)'
                                : 'url(#arrowhead)'}
                        />
                        {#if isFallbackEdge(edge)}
                            {const mid = $derived(edgeVisibleMidpoint(edge))}
                            {const mx = $derived(mid ? mid.x : (geo.x1 + geo.x2) / 2)}
                            {const my = $derived(mid ? mid.y : (geo.y1 + geo.y2) / 2)}
                            <g
                                class="edge-label edge-label-fallback"
                                role="button"
                                tabindex="0"
                                aria-label="Select fallback connection"
                                onpointerdown={(e) => { e.stopPropagation(); selectedEdgeId = edge.id; selectedNodeId = null; }}
                                onkeydown={(e) => {
                                    if (e.key === 'Enter' || e.key === ' ') {
                                        e.preventDefault();
                                        e.stopPropagation();
                                        selectedEdgeId = edge.id;
                                        selectedNodeId = null;
                                    }
                                }}
                            >
                                <title>Fallback edge: if the test node reports a DEFECT (the app crashes or the feature is broken), the flow loops back along this edge to the development step for rework — bounded retries, then it gives up.</title>
                                <rect x={mx - 34} y={my - 9} width="68" height="18" rx="4" />
                                <text x={mx} y={my} text-anchor="middle" dy="4">Fallback</text>
                            </g>
                        {:else if lbl}
                            {const mid = $derived(edgeVisibleMidpoint(edge))}
                            {const mx = $derived(mid ? mid.x : (geo.x1 + geo.x2) / 2)}
                            {const my = $derived(mid ? mid.y : (geo.y1 + geo.y2) / 2)}
                            <g
                                class={["edge-label", { "edge-label-yes": lbl === 'yes', "edge-label-no": lbl === 'no', "edge-label-parallel": lbl === 'parallel' }]}
                                role="button"
                                tabindex="0"
                                aria-label="Select connection"
                                onpointerdown={(e) => { e.stopPropagation(); selectedEdgeId = edge.id; selectedNodeId = null; }}
                                onkeydown={(e) => {
                                    if (e.key === 'Enter' || e.key === ' ') {
                                        e.preventDefault();
                                        e.stopPropagation();
                                        selectedEdgeId = edge.id;
                                        selectedNodeId = null;
                                    }
                                }}
                            >
                                <rect x={mx - (lbl === 'parallel' ? 30 : 16)} y={my - 9} width={lbl === 'parallel' ? 60 : 32} height="18" rx="4" />
                                <text x={mx} y={my} text-anchor="middle" dy="4">{lbl === 'yes' ? 'Yes' : lbl === 'no' ? 'No' : 'Parallel'}</text>
                            </g>
                        {/if}
                    {/if}
                {/each}
                {#if pendingEdge}
                    {const from = $derived(nodes.find(n => n.id === pendingEdge.fromId))}
                    {#if from}
                        {const c = $derived(nodeCenter(from))}
                        <line class="edge pending" x1={c.x} y1={c.y} x2={pendingEdge.x} y2={pendingEdge.y} markerEnd="url(#arrowhead)" />
                    {/if}
                {/if}
                {#if vGuideX !== null}
                    <line class="snap-guide" x1={vGuideX} y1={0} x2={vGuideX} y2={bounds.h} />
                {/if}
                {#if hGuideY !== null}
                    <line class="snap-guide" x1={0} y1={hGuideY} x2={bounds.w} y2={hGuideY} />
                {/if}
            </svg>

            {#each edges as edge (edge.id)}
                {const geo = $derived(edgeGeometry(edge))}
                {const mid = $derived(edgeVisibleMidpoint(edge))}
                {const lbl = $derived(edgeLabel(edge))}
                {const hasLabel = $derived(lbl !== null)}
                {#if geo && mid && selectedEdgeId === edge.id}
                    <!-- Delete button lives in its own top layer so nodes can
                         never cover it; it sits above any edge label too. -->
                    <div
                        class="edge-delete-overlay"
                        role="button"
                        tabindex="0"
                        aria-label="Delete connection"
                        style="left: {mid.x - 10}px; top: {(hasLabel ? mid.y - 26 : mid.y) - 10}px;"
                        onkeydown={(e) => {
                            if (e.key === 'Enter' || e.key === ' ') {
                                e.preventDefault();
                                e.stopPropagation();
                                deleteEdge(edge.id);
                            }
                        }}
                        onclick={(e) => { e.stopPropagation(); deleteEdge(edge.id); }}
                    >
                        <span class="edge-delete-x">✕</span>
                    </div>
                {/if}
            {/each}

            {#each nodes as node (node.id)}
                {const runStatus = $derived(nodeRunStatus(node.id))}
                {const nw = $derived(nodeW(node))}
                {const nh = $derived(nodeH(node))}
                <div
                    class={['node', `node-${node.type}`, (selectedNodeId === node.id || selectedNodeIds.has(node.id)) ? 'selected' : '', shotMenuFor === node.id ? 'menu-open' : '', runStatus ? `run-${runStatus}` : '', simActiveNodeIds.has(node.id) ? 'sim-active' : '', validationBadNodeIds.includes(node.id) ? 'validation-error' : '', draggingNodeId === node.id ? 'dragging' : ''].join(' ')}
                    data-node-id={node.id}
                    role="group"
                    aria-label={node.label}
                    style="left: {node.x}px; top: {node.y}px; width: {nw}px; height: {nh}px;"
                    onpointerdown={(e) => startNodeDrag(e, node)}
                    ondblclick={(e) => {
                        // Double-clicks on inline controls (e.g. the coverage
                        // stepper) must not trigger the rename editor.
                        if (e.target instanceof Element && e.target.closest('.test-controls, .review-controls, .node-agent-toggle, .node-server-select, .node-loop-btn, .node-shot-btn, .shot-menu, .node-instruction, .rename-input')) return;
                        startRename(node);
                    }}
                >
                    {#if ['input', 'plan', 'diagnose', 'decision', 'review', 'test', 'step', 'output'].includes(node.type)}
                        {const gradId = $derived(`shape-grad-${node.id}`)}
                        <!-- Shaped nodes: an inline SVG paints the shape (gradient
                             fill + shape-hugging stroke border). The parent .node
                             is pointer-events:none; the path re-enables hit-testing
                             only inside the shape polygon. Children are direct
                             children of .node, layered above the SVG. -->
                        <svg class="node-shape-svg" width={nw} height={nh} aria-hidden="true">
                            <defs>
                                <linearGradient id={gradId} x1="0" y1="0" x2="0.6" y2="1">
                                    <stop offset="0%" class={[`stop-a type-${node.type}`, { "selected": selectedNodeId === node.id || selectedNodeIds.has(node.id) }]} />
                                    <stop offset="60%" class={`stop-b type-${node.type}`} />
                                    <stop offset="100%" class={`stop-c type-${node.type}`} />
                                </linearGradient>
                            </defs>
                            {#if node.type === 'output'}
                                <path class="shape-path" d={outputShapePath(nw, nh)} fill={`url(#${gradId})`} />
                            {:else}
                                <polygon class="shape-path" points={shapePoints(node.type, nw, nh)} fill={`url(#${gradId})`} />
                            {/if}
                        </svg>
                        {#if renamingId === node.id}
                            <input
                                class="rename-input"
                                bind:value={renameValue}
                                onkeydown={(e) => onRenameKeydown(e, node)}
                                onblur={commitRename}
                                aria-label="Node name"
                                {@attach focusEditor}
                            />
                        {:else}
                            <button
                                class="node-label"
                                aria-label={`Select ${node.label}; F2 to rename`}
                                onclick={(e) => {
                                    e.stopPropagation();
                                    if (e.detail !== 0) return;
                                    selectedNodeId = node.id;
                                    selectedNodeIds = new Set([node.id]);
                                    selectedEdgeId = null;
                                }}
                                onkeydown={(e) => {
                                    if (e.key === 'F2') {
                                        e.preventDefault();
                                        startRename(node);
                                    }
                                }}
                            >{node.label}</button>
                        {/if}
                        {#if node.type === 'plan' || node.type === 'diagnose' || node.type === 'step' || node.type === 'review' || node.type === 'decision' || node.type === 'test'}
                            <div
                                class="node-agent-toggle"
                                role="group"
                                aria-label="Agent"
                                onpointerdown={(e) => e.stopPropagation()}
                            >
                                <button
                                    class={["agent-opt", { "active": (node.agent || 'main') === 'main' }]}
                                    title="Main Agent"
                                    onclick={(e) => { e.stopPropagation(); setNodeAgent(node, 'main'); }}
                                >Main</button>
                                <button
                                    class={["agent-opt", { "active": (node.agent || 'subagent') === 'subagent' }]}
                                    title="Subagent"
                                    onclick={(e) => { e.stopPropagation(); setNodeAgent(node, 'subagent'); }}
                                >Sub</button>
                            </div>
                            {#if (node.agent || 'main') === 'subagent'}
                                <select
                                    class="node-server-select"
                                    value={node.server || ''}
                                    title="Server for this subagent (uses whatever model it is running)"
                                    onpointerdown={(e) => e.stopPropagation()}
                                    onchange={(e) => { e.stopPropagation(); setNodeServer(node, e.currentTarget.value); }}
                                >
                                    <option value="">Chat Default</option>
                                    {#each servers as s (s.name)}
                                        <option value={s.name}>{serverDisplayName(s.name)}</option>
                                    {/each}
                                </select>
                            {/if}
                        {/if}
                        {#if node.type === 'review'}
                            <!-- Opening the gear does not enable capture. -->
                            <button
                                class="node-loop-btn"
                                title={node.loop_on_fail !== false
                                    ? 'Loop until the review passes its checks'
                                    : 'Continue to the next node regardless of the review passing'}
                                onpointerdown={(e) => e.stopPropagation()}
                                onclick={(e) => { e.stopPropagation(); setNodeLoop(node); }}
                            >{node.loop_on_fail !== false ? '↩ Loop' : '→ Continue'}</button>
                            <div class="review-controls" role="group" aria-label="Review options" onpointerdown={(e) => e.stopPropagation()}>
                                <button
                                    class={["node-shot-btn", { "active": node.screenshot === true }]}
                                    title={node.screenshot === true ? 'Screenshot verification ON — click to change the vision server' : 'Screenshot verification OFF — click for options'}
                                    onclick={(e) => {
                                        e.stopPropagation();
                                        shotMenuFor = shotMenuFor === node.id ? null : node.id;
                                    }}
                                >⚙</button>
                                {#if shotMenuFor === node.id}
                                    <div class="shot-menu" role="group" aria-label="Screenshot verification">
                                        <div class="shot-menu-title">Screenshot verification</div>
                                        <button
                                            class={["shot-menu-opt", { "active": node.screenshot !== true }]}
                                            onclick={(e) => {
                                                e.stopPropagation();
                                                if (node.screenshot === true) setNodeScreenshot(node);
                                                shotMenuFor = null;
                                            }}
                                        >No screenshot</button>
                                        <div class="shot-menu-sep"></div>
                                        <button
                                            class={["shot-menu-opt", { "active": node.screenshot === true && !node.server }]}
                                            onclick={(e) => {
                                                e.stopPropagation();
                                                if (node.screenshot !== true) setNodeScreenshot(node);
                                                setNodeServer(node, '');
                                                shotMenuFor = null;
                                            }}
                                        >Auto (selected / local)</button>
                                        {#each servers as s (s.name)}
                                            <button
                                                class={["shot-menu-opt", { "active": node.screenshot === true && node.server === s.name }]}
                                                onclick={(e) => {
                                                    e.stopPropagation();
                                                    if (node.screenshot !== true) setNodeScreenshot(node);
                                                    setNodeServer(node, s.name);
                                                    shotMenuFor = null;
                                                }}
                                            >{serverDisplayName(s.name)}</button>
                                        {/each}
                                    </div>
                                {/if}
                            </div>
                        {/if}
                        {#if node.type === 'step' || node.type === 'diagnose'}
                            <!-- Step and Diagnose nodes: optional screenshot verification.
                                 Absolutely positioned in the corner so it never
                                 joins the flex column and squishes the node. -->
                            <div class="step-controls" role="group" aria-label="Step options" onpointerdown={(e) => e.stopPropagation()}>
                                <button
                                    class={["node-shot-btn", { "active": node.screenshot === true }]}
                                    title={node.screenshot === true ? 'Screenshot self-verification ON — click to change the vision server' : 'Screenshot self-verification OFF — click for options'}
                                    onclick={(e) => {
                                        e.stopPropagation();
                                        shotMenuFor = shotMenuFor === node.id ? null : node.id;
                                    }}
                                >👁</button>
                                {#if shotMenuFor === node.id}
                                    <div class="shot-menu" role="group" aria-label="Screenshot verification">
                                        <div class="shot-menu-title">Screenshot self-verification</div>
                                        <button
                                            class={["shot-menu-opt", { "active": node.screenshot !== true }]}
                                            onclick={(e) => {
                                                e.stopPropagation();
                                                if (node.screenshot === true) setNodeScreenshot(node);
                                                shotMenuFor = null;
                                            }}
                                        >No screenshot</button>
                                        <div class="shot-menu-sep"></div>
                                        <button
                                            class={["shot-menu-opt", { "active": node.screenshot === true && !node.server }]}
                                            onclick={(e) => {
                                                e.stopPropagation();
                                                if (node.screenshot !== true) setNodeScreenshot(node);
                                                setNodeServer(node, '');
                                                shotMenuFor = null;
                                            }}
                                        >Auto (selected / local)</button>
                                        {#each servers as s (s.name)}
                                            <button
                                                class={["shot-menu-opt", { "active": node.screenshot === true && node.server === s.name }]}
                                                onclick={(e) => {
                                                    e.stopPropagation();
                                                    if (node.screenshot !== true) setNodeScreenshot(node);
                                                    setNodeServer(node, s.name);
                                                    shotMenuFor = null;
                                                }}
                                            >{serverDisplayName(s.name)}</button>
                                        {/each}
                                    </div>
                                {/if}
                            </div>
                        {/if}
                        {#if node.type === 'test'}
                            <div class="test-controls" role="group" aria-label="Test options" onpointerdown={(e) => e.stopPropagation()}>
                                <label class="test-threshold" title="Delta-coverage threshold (percent) this node tops the suite up to">
                                    <span class="test-controls-label">Cov</span>
                                    <input
                                        class="test-threshold-input"
                                        type="number"
                                        min="1"
                                        max="100"
                                        step="1"
                                        value={node.coverage_threshold ?? 80}
                                        aria-label="Coverage threshold percent"
                                        onpointerdown={(e) => e.stopPropagation()}
                                        onchange={(e) => { e.stopPropagation(); setNodeCoverage(node, e.currentTarget.value); }}
                                    />
                                    <span class="test-controls-label">%</span>
                                    <span class="test-step-arrows">
                                        <button
                                            class="test-step-btn"
                                            title="Increase threshold"
                                            aria-label="Increase coverage threshold"
                                            onpointerdown={(e) => e.stopPropagation()}
                                            onclick={(e) => { e.stopPropagation(); setNodeCoverage(node, (node.coverage_threshold ?? 80) + 1); }}
                                        >▲</button>
                                        <button
                                            class="test-step-btn"
                                            title="Decrease threshold"
                                            aria-label="Decrease coverage threshold"
                                            onpointerdown={(e) => e.stopPropagation()}
                                            onclick={(e) => { e.stopPropagation(); setNodeCoverage(node, (node.coverage_threshold ?? 80) - 1); }}
                                        >▼</button>
                                    </span>
                                </label>
                                <button
                                    class={["node-playwright-btn", { "active": node.playwright === true }]}
                                    title={node.playwright === true ? 'Playwright UI regression tests ON — click to disable' : 'Playwright UI regression tests OFF — click to enable'}
                                    onclick={(e) => { e.stopPropagation(); setNodePlaywright(node); }}
                                >▶ Playwright</button>
                            </div>
                        {/if}
                        {#if node.type === 'input' || node.type === 'output'}
                            <div class="node-agent-toggle" aria-hidden="true">
                                <span class="agent-opt active">Main</span>
                            </div>
                        {/if}
                        <button
                            class={["node-instruction", { "has-instruction": !!(node.instruction && node.instruction.trim()) }]}
                            title={node.instruction ? 'Edit instructions' : 'Add instructions'}
                            onpointerdown={(e) => e.stopPropagation()}
                            onclick={(e) => { e.stopPropagation(); openInstructionEditor(node); }}
                        >≡</button>
                    {/if}
                    <button
                        class="node-delete"
                        title="Delete node"
                        onpointerdown={(e) => e.stopPropagation()}
                        onclick={(e) => { e.stopPropagation(); deleteNode(node.id); }}
                    >✕</button>
                    {#if node.type !== 'output'}
                        <button
                            class="connector"
                            title="Drag to another shape to connect, or activate to add a connected node"
                            aria-label={`Add connection from ${node.label}`}
                            onpointerdown={(e) => startEdgeDrag(e, node)}
                            onclick={(e) => {
                                e.stopPropagation();
                                if (e.detail === 0) edgeDropPicker = { fromId: node.id, x: node.x + nodeW(node) / 2, y: node.y + nodeH(node) + 40 };
                            }}
                        ></button>
                    {/if}
                </div>
            {/each}

            {#if editingInstructionId}
                {const instrNode = $derived(nodes.find(n => n.id === editingInstructionId))}
                {#if instrNode}
                    <div
                        class="instruction-editor"
                        role="group"
                        aria-label="Node instructions"
                        style="left: {instrNode.x + nodeW(instrNode) + 10}px; top: {instrNode.y}px;"
                        onpointerdown={(e) => e.stopPropagation()}
                        ondblclick={(e) => e.stopPropagation()}
                    >
                        <div class="instruction-editor-title">Instructions</div>
                        {#if showSystemPrompt}
                            <div class="system-prompt-view">{nodeSystemPrompt(instrNode, instructionDraft)}</div>
                        {:else}
                            <textarea
                                class="instruction-textarea"
                                bind:value={instructionDraft}
                                onkeydown={onInstructionKeydown}
                                placeholder="Instruction set for this node…"
                                aria-label="Instruction set for this node"
                                {@attach focusEditor}
                            ></textarea>
                        {/if}
                        <div class="instruction-editor-buttons">
                            {#if instrNode.type !== 'input' && instrNode.type !== 'output'}
                            <button
                                class={["label-btn tools-btn", { "active": !!instrNode.tools }]}
                                title={instrNode.tools ? 'Tools limited for this node' : 'Choose which tools this node may use'}
                                onclick={() => openToolPanel(instrNode)}
                            >🔧 {instrNode.tools ? instrNode.tools.length + ' allowed' : 'All tools'}</button>
                            {/if}
                            <button
                                class={["label-btn", { "active": showSystemPrompt }]}
                                onclick={() => showSystemPrompt = !showSystemPrompt}
                            >{showSystemPrompt ? '✎ Back' : '👁 System prompt'}</button>
                            <button class="label-btn label-yes active" onclick={commitInstruction}>💾 Save</button>
                        </div>
                    </div>
                {/if}
            {/if}

            {#if editingToolsId}
                {const toolsNode = $derived(nodes.find(n => n.id === editingToolsId))}
                {#if toolsNode}
                    <div
                        class="tool-panel"
                        role="group"
                        aria-label="Node tools"
                        style="left: {toolsNode.x + nodeW(toolsNode) + 10}px; top: {toolsNode.y}px;"
                        onpointerdown={(e) => e.stopPropagation()}
                        ondblclick={(e) => e.stopPropagation()}
                    >
                        <div class="tool-panel-title">Tools</div>
                        <div class="tool-panel-list">
                            {#each toolDefs as tool (tool.name)}
                                <label class={['tool-panel-row', { 'tool-panel-unavailable': tool.available === false }]}>
                                    <input
                                        type="checkbox"
                                        disabled={tool.available === false}
                                        checked={isToolEnabled(toolsNode, tool.name)}
                                        onchange={() => toggleNodeTool(toolsNode, tool.name)}
                                    />
                                    <span class="tool-panel-name">{tool.name}</span>
                                    <span class="tool-panel-category">{tool.category}</span>
                                    {#if tool.available === false}
                                        <span class="tool-panel-danger" title="Dependencies missing — set up Browser tooling in Settings to enable this tool">⛔</span>
                                    {/if}
                                    {#if tool.dangerous}
                                        <span class="tool-panel-danger" title="Dangerous tool — prompts for approval in manual permission mode, unless forced to manual with 🔒">⚠</span>
                                    {/if}
                                </label>
                            {/each}
                        </div>
                        <div class="tool-panel-hint">Unchecked tools are unavailable to this node. Global settings still apply.</div>
                        <div class="tool-panel-buttons">
                            <button class="label-btn label-yes active" onclick={closeToolPanel}>💾 Save</button>
                        </div>
                    </div>
                {/if}
            {/if}

            {#if edgeDropPicker}
                <div
                    class="edge-drop-picker"
                    role="group"
                    aria-label="Add connected node"
                    style="left: {edgeDropPicker.x}px; top: {edgeDropPicker.y}px;"
                    onpointerdown={(e) => e.stopPropagation()}
                    ondblclick={(e) => e.stopPropagation()}
                >
                    <div class="edge-drop-picker-title">Add connected node</div>
                    {#each PALETTE.filter(p => p.type !== 'input') as item}
                        <button
                            class={["edge-drop-option", { "shape-input": item.type === 'input', "shape-step": item.type === 'step', "shape-plan": item.type === 'plan', "shape-diagnose": item.type === 'diagnose', "shape-decision": item.type === 'decision', "shape-review": item.type === 'review', "shape-test": item.type === 'test', "shape-output": item.type === 'output' }]}
                            title={item.title}
                            onclick={() => placeFromEdgeDrop(item.type)}
                        >{item.label}</button>
                    {/each}
                </div>
            {/if}

            {#if selectedEdgeId}
                {const selEdge = $derived(edges.find(ed => ed.id === selectedEdgeId))}
                {const selGeo = $derived(selEdge ? edgeGeometry(selEdge) : null)}
                {#if selEdge && selGeo && canLabelEdge(selEdge)}
                    <div
                        class="edge-label-picker"
                        role="group"
                        aria-label="Connection label"
                        style="left: {(selGeo.x1 + selGeo.x2) / 2 + 18}px; top: {(selGeo.y1 + selGeo.y2) / 2 + 14}px;"
                        onpointerdown={(e) => e.stopPropagation()}
                    >
                        <button class={["label-btn label-yes", { "active": edgeLabel(selEdge) === 'yes' }]} onclick={() => setEdgeLabel(selEdge.id, 'yes')}>Yes</button>
                        <button class={["label-btn label-no", { "active": edgeLabel(selEdge) === 'no' }]} onclick={() => setEdgeLabel(selEdge.id, 'no')}>No</button>
                        <button class="label-btn label-clear" disabled={!edgeLabel(selEdge)} onclick={() => setEdgeLabel(selEdge.id, null)}>Clear</button>
                    </div>
                {/if}
                {#if selEdge && selGeo && canToggleFallback(selEdge)}
                    <div
                        class="edge-label-picker"
                        role="group"
                        aria-label="Connection type"
                        style="left: {(selGeo.x1 + selGeo.x2) / 2 + 18}px; top: {(selGeo.y1 + selGeo.y2) / 2 + 14}px;"
                        onpointerdown={(e) => e.stopPropagation()}
                    >
                        <button
                            class={["label-btn", { "active": isFallbackEdge(selEdge) }]}
                            title={isFallbackEdge(selEdge)
                                ? 'Unmark fallback: turn this yellow loop-back edge back into a normal connection'
                                : 'Mark as fallback: a defect at the test node routes back along this edge (yellow loop-back)'}
                            onclick={() => toggleEdgeFallback(selEdge.id)}
                        >{isFallbackEdge(selEdge) ? '↩ Unmark Fallback' : 'Mark Fallback →'}</button>
                    </div>
                {/if}
            {/if}
            {#if selectionRect}
                <div
                    class="selection-rect"
                    style="left: {selectionRect.x}px; top: {selectionRect.y}px; width: {selectionRect.w}px; height: {selectionRect.h}px;"
                ></div>
            {/if}
            </div>
        </div>
    </div>

    <div class="canvas-overlay">
        <div class="canvas-toolbar canvas-toolbar-top">
            <div class="palette">
                {#each PALETTE as item}
                    <button
                        class={["palette-btn", { "armed": armedType === item.type }]}
                        onclick={() => armPalette(item.type)}
                        title={armedType === item.type ? 'Click on the canvas to place (Esc to cancel)' : item.title}
                    >
                        {#if item.type === 'input'}<span class="shape-icon hexagon"></span>
                        {:else if item.type === 'plan'}<span class="shape-icon notch"></span>
                        {:else if item.type === 'diagnose'}<span class="shape-icon notch diagnose-icon"></span>
                        {:else if item.type === 'decision'}<span class="shape-icon diamond"></span>
                        {:else if item.type === 'review'}<span class="shape-icon shield"></span>
                        {:else if item.type === 'test'}<span class="shape-icon shield test-icon"></span>
                        {:else if item.type === 'output'}<span class="shape-icon circle"></span>
                        {:else}<span class="shape-icon square"></span>{/if}
                        {item.label}
                    </button>
                {/each}
            </div>
            <div class="zoom-controls">
                <button class="zoom-btn" onclick={zoomOut} title="Zoom out">−</button>
                <button class="zoom-pct" onclick={resetZoom} title="Reset zoom to 100%">{zoomPercent}%</button>
                <button class="zoom-btn" onclick={zoomIn} title="Zoom in">+</button>
            </div>
        </div>
        <div class="canvas-toolbar canvas-toolbar-bottom">
            <div class="flow-picker">
                <button
                    class="flow-select"
                    aria-label="Switch flow"
                    aria-haspopup="true"
                    aria-expanded={flowPickerOpen}
                    onclick={() => flowPickerOpen = !flowPickerOpen}
                    title="Switch flow"
                >{activeFlowId === NEW_FLOW_ID ? 'New Flow' : activeFlowName} <span aria-hidden="true">▾</span></button>
                {#if flowPickerOpen}
                    <div class="flow-dropdown">
                        <div class="flow-new-section">
                            <button class="flow-dropdown-section" onclick={() => { flowTemplatesOpen = !flowTemplatesOpen; }} aria-expanded={flowTemplatesOpen}>
                                New Flow <span class="flow-section-caret" aria-hidden="true">{flowTemplatesOpen ? '▾' : '▸'}</span>
                            </button>
                            {#if flowTemplatesOpen}
                                <button class="flow-template-option" onclick={() => { selectFlow(NEW_FLOW_ID); flowPickerOpen = false; }} title="Start from scratch — a blank, open flow">Start from scratch</button>
                                {#each Object.entries(FLOW_TEMPLATES) as [key, spec] (key)}
                                    <button class="flow-template-option" onclick={() => createTemplateFlow(key)} title={spec.title}>＋ {spec.name} template</button>
                                {/each}
                            {/if}
                        </div>
                        {#each flows as flow (flow.id)}
                            <button class={[{ "active": activeFlowId === flow.id }]} onclick={() => selectFlow(flow.id)}>{flow.name}</button>
                        {/each}
                    </div>
                {/if}
                <div class="flow-actions">
                    <button
                        class="flow-btn"
                        onclick={openSaveBubble}
                        title="Save current canvas as a new named flow"
                    >Save As</button>
                    <button
                        class="flow-btn"
                        onclick={exportActiveFlow}
                        title="Export current flow to a JSON file"
                    >Export</button>
                    <button
                        class="flow-btn"
                        onclick={importActiveFlow}
                        title="Import a flow from a JSON file (or drop one on the canvas)"
                    >Import</button>
                    <button
                        class="flow-btn flow-delete"
                        disabled={flows.length <= 1 || activeFlowId === NEW_FLOW_ID}
                        onclick={requestDeleteActiveFlow}
                        title="Delete current flow"
                    >✕</button>
                    {#if running}
                        <button
                            class="flow-btn flow-run flow-stop"
                            onclick={stopRun}
                            title="Stop the running flow"
                        >⏹ Stop</button>
                    {:else}
                        <button
                            class="flow-btn flow-run"
                            disabled={!canRun}
                            onclick={startRun}
                            title={activeFlowId === NEW_FLOW_ID
                                ? 'Save the flow before testing it'
                                : nodes.length === 0
                                    ? 'Add nodes to the canvas before testing'
                                    : 'Validate this flow'}
                        >✓ Test</button>
                    {/if}
                    {#if simulating}
                        <button
                            class="flow-btn flow-simulate flow-sim-stop"
                            onclick={stopSimulation}
                            title="Stop the simulation"
                        >⏹ Stop</button>
                    {:else}
                        <button
                            class="flow-btn flow-simulate"
                            disabled={!canSimulate}
                            onclick={startSimulation}
                            title={activeFlowId === NEW_FLOW_ID
                                ? 'Save the flow before simulating it'
                                : nodes.length === 0
                                    ? 'Add nodes to the canvas before simulating'
                                    : 'Visually walk the flow graph (no AI calls)'}
                        >⚡ Simulate</button>
                    {/if}
                    <button
                        class="flow-btn flow-align"
                        disabled={nodes.length < 2}
                        onclick={alignNodes}
                        title="Auto-align along plain connections: linked nodes whose original horizontal centers are within 75px share a column with 40px vertical gaps. Nodes with no incoming plain connection anchor the layout; disconnected nodes and parallel/fallback connections are skipped."
                    >⇹ Align</button>
                    <button
                        class="flow-btn flow-refocus"
                        onclick={refocusView}
                        title="Refocus: snap the view back onto the nodes and zoom so everything fits the window. Use this if you've scrolled or zoomed far away and lost context."
                    >⊙ Refocus</button>
                </div>
            </div>
        </div>
        {#if flowMessage}
            <div class="flow-message-wrap">
                <button
                    class={["canvas-pill flow-message", { "msg-ok": flowMessageOk === true, "msg-err": flowMessageOk === false, "expandable": validationErrors.length > 0 }]}
                    disabled={validationErrors.length === 0}
                    onclick={() => { validationDropdownOpen = !validationDropdownOpen; }}
                >{flowMessage}{#if validationErrors.length > 0} <span class="flow-message-caret">{validationDropdownOpen ? '▾' : '▸'}</span>{/if}</button>
                {#if validationDropdownOpen && validationErrors.length > 0}
                    <div class="validation-dropdown">
                        {#each validationErrors as err}
                            <div class="validation-panel-item">{err}</div>
                        {/each}
                        <button class="validation-dropdown-dismiss" onclick={() => { validationDropdownOpen = false; clearValidation(); }}>Dismiss</button>
                    </div>
                {/if}
            </div>
        {/if}
        {#if armedType}
            <div class="canvas-pill placement-hint">Click on the canvas to place the {PALETTE.find(p => p.type === armedType)?.label || armedType} · Esc to cancel</div>
        {/if}
    </div>

    {#if activeFlowId && activeFlowId !== NEW_FLOW_ID}
        <div class="autosave-sticky">
            <span class="autosave-dot"></span> Auto-save on
            <span class="autosave-tooltip">Every change made within this canvas is automatically saved</span>
        </div>
    {/if}

    {#if coverageRequests.length || coverageAccepted.length || coverageListenerError}
        <aside class="coverage-decisions" aria-label="Flow verification decisions">
            {#if coverageListenerError}<p role="alert">{coverageListenerError}</p>{/if}
            <CoverageDecisionCards requests={coverageRequests} accepted={coverageAccepted}
                onDecision={decideCoverage} />
        </aside>
    {/if}

    {#if runPanelOpen && (running || runSteps.length > 0)}
        <div class="run-panel">
            <div class="run-panel-header">
                <span class="run-panel-title">{running ? 'Running flow' : runDone ? 'Flow complete' : runError ? 'Flow failed' : 'Flow run'}</span>
                <button class="run-panel-close" onclick={closeRunPanel} title="Close panel">✕</button>
            </div>
            <div class="run-panel-steps">
                {#each runSteps as step (step.nodeId)}
                    <div class={["run-step", { "run-step-error": step.status === 'error' }]}>
                        <span class="run-step-indicator">
                            {#if step.status === 'running'}<span class="run-spinner"></span>
                            {:else if step.status === 'done'}<span class="run-check">✓</span>
                            {:else}<span class="run-cross">✕</span>{/if}
                        </span>
                        <span class="run-step-label">{step.nodeLabel}</span>
                        {#if step.agent}<span class="run-step-agent">{step.agent}</span>{/if}
                    </div>
                {/each}
            </div>
            {#if runError}
                <div class="run-panel-error">{runError}</div>
            {:else if runDone}
                <div class="run-panel-done">✓ Flow finished — {runSteps.length} step{runSteps.length === 1 ? '' : 's'} visited</div>
            {/if}
            {#if running && runStreamText}
                <div class="run-stream">{runStreamText}</div>
            {/if}
        </div>
    {/if}

    {#if unsavedPromptOpen}
        <div class="flow-bubble-backdrop">
            <div class="flow-bubble" role="dialog" aria-label="Unsaved flow">
                <div class="flow-bubble-label">Unsaved flow</div>
                <div class="unsaved-prompt-text">
                    This flow hasn't been saved yet. Closing now will discard the
                    {nodes.length} node{nodes.length === 1 ? '' : 's'} on the canvas.
                </div>
                <div class="flow-bubble-buttons">
                    <button class="label-btn" onclick={discardAndClose}>Discard</button>
                    <button class="label-btn" onclick={saveAsAndClose}>Save as…</button>
                    <button class="label-btn label-yes active" onclick={() => unsavedPromptOpen = false}>Keep editing</button>
                </div>
            </div>
        </div>
    {/if}

    {#if deleteConfirmOpen}
        <div class="flow-bubble-backdrop">
            <div class="flow-bubble delete-confirm-bubble" role="dialog" aria-label="Delete flow">
                <div class="flow-bubble-label">Delete flow</div>
                <div class="unsaved-prompt-text">
                    Permanently delete "{activeFlowName}" and its
                    {nodes.length} node{nodes.length === 1 ? '' : 's'}?
                    This cannot be undone.
                </div>
                <div class="flow-bubble-buttons">
                    <button class="label-btn" onclick={cancelDeleteFlow}>Cancel</button>
                    <button class="label-btn delete-confirm-btn" onclick={confirmDeleteFlow}>Delete</button>
                </div>
            </div>
        </div>
    {/if}

    {#if saveBubbleOpen}
        <div class="flow-bubble-backdrop">
            <div
                class="flow-bubble save-bubble"
                role="dialog"
                aria-label="Save as new flow"
                tabindex="-1"
                style="top: {saveBubbleAnchor.top}px; left: {saveBubbleAnchor.left}px;"
                onkeydown={onBubbleKeydown}
            >
                <label class="flow-bubble-label" for="canvas-flow-name">{pendingTemplate ? 'Save template as a flow' : 'Save as new flow'}</label>
                <input
                    class="flow-bubble-input"
                    id="canvas-flow-name"
                    bind:value={saveBubbleName}
                    onkeydown={onBubbleKeydown}
                    placeholder="Flow name"
                    {@attach focusEditor}
                />
                <div class="flow-bubble-buttons">
                    <button class="label-btn" onclick={() => { saveBubbleOpen = false; pendingTemplate = null; }}>Cancel</button>
                    <button class="label-btn label-yes active" onclick={confirmSaveBubble}>Create</button>
                </div>
            </div>
        </div>
    {/if}
    </div>
</div>

<style>
    .coverage-decisions { position: absolute; z-index: 30; bottom: 48px; right: 16px; width: min(440px, calc(100% - 32px)); max-height: 65%; overflow-y: auto; color: var(--warning); background: var(--bg-secondary); border-radius: 8px; }
    .canvas-root {
        display: flex;
        flex-direction: column;
        height: 100%;
        background: var(--bg);
    }

    .canvas-titlebar {
        display: flex;
        align-items: center;
        justify-content: space-between;
        padding: 8px 12px 4px;
        background: var(--bg-secondary);
        flex-shrink: 0;
    }

    .canvas-body {
        position: relative;
        flex: 1;
        min-height: 0;
        display: flex;
        flex-direction: column;
    }

    /* Floating controls layer: spans the canvas but lets clicks through
       except on the actual controls. */
    .canvas-overlay {
        position: absolute;
        top: 8px;
        left: 8px;
        right: 8px;
        z-index: 20;
        display: flex;
        flex-direction: column;
        align-items: center;
        gap: 6px;
        pointer-events: none;
    }

    .canvas-overlay > * {
        pointer-events: auto;
    }

    .canvas-toolbar {
        display: flex;
        align-items: center;
        gap: 10px;
        padding: 5px 10px;
        background: color-mix(in srgb, var(--bg-secondary) 82%, transparent);
        -webkit-backdrop-filter: blur(8px);
        backdrop-filter: blur(8px);
        border: 1px solid var(--border);
        border-radius: 8px;
        box-shadow: 0 4px 16px rgba(0, 0, 0, 0.35);
    }

    .canvas-pill {
        font-size: 10px;
        font-style: italic;
        padding: 3px 10px;
        border-radius: 999px;
        background: color-mix(in srgb, var(--bg-secondary) 82%, transparent);
        -webkit-backdrop-filter: blur(8px);
        backdrop-filter: blur(8px);
        border: 1px solid var(--border);
        box-shadow: 0 2px 10px rgba(0, 0, 0, 0.3);
    }

    .canvas-title {
        font-size: 13px;
        font-weight: 600;
        color: var(--text);
        text-transform: uppercase;
        letter-spacing: 0.5px;
    }

    .flow-picker {
        position: relative;
        display: flex;
        align-items: center;
        gap: 4px;
    }

    .flow-select {
        background: var(--bg-tertiary);
        color: var(--text);
        border: 1px solid var(--border);
        border-radius: 4px;
        padding: 4px 8px;
        font-size: 12px;
        font-family: inherit;
        max-width: 160px;
        box-sizing: border-box;
        cursor: pointer;
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 12px;
        white-space: nowrap;
        overflow: hidden;
        text-overflow: ellipsis;
    }

    .flow-select:hover {
        border-color: var(--accent);
    }

    .flow-dropdown {
        position: absolute;
        left: 0;
        top: calc(100% + 6px);
        z-index: 40;
        min-width: 160px;
        max-width: 260px;
        max-height: 50vh;
        overflow-y: auto;
        /* Keep the scrollbar off the right edge so it doesn't crowd the
           clickable rows inside the dropdown (same as the Explorer panel). */
        padding-right: 6px;
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 6px;
        box-shadow: 0 6px 18px rgba(0, 0, 0, 0.4);
        padding: 4px;
    }

    .flow-dropdown button {
        display: block;
        width: 100%;
        text-align: left;
        background: transparent;
        border: 0;
        border-radius: 4px;
        color: var(--text);
        font: inherit;
        font-size: 12px;
        padding: 6px 8px;
        cursor: pointer;
    }

    .flow-dropdown button:hover,
    .flow-dropdown button.active {
        background: var(--bg-tertiary);
        color: var(--accent);
    }

    /* The "New Flow" collapsible section: distinguished only by a deeper
       blue than the selection accent, no border or background block. */
    .flow-dropdown .flow-new-section {
        margin-bottom: 4px;
    }

    .flow-dropdown .flow-dropdown-section {
        display: flex;
        align-items: center;
        justify-content: space-between;
        width: 100%;
        color: #3b6fd4;
        font-weight: 600;
    }

    .flow-dropdown .flow-section-caret {
        font-size: 10px;
        color: #3b6fd4;
    }

    /* Options under the New Flow section are indented as its children. */
    .flow-dropdown .flow-template-option {
        padding-left: 16px;
        color: #3b6fd4;
    }

    .flow-actions {
        display: flex;
        align-items: center;
        gap: 4px;
    }

    .flow-btn {
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
        border-radius: 4px;
        color: var(--text);
        font-size: 11px;
        font-family: inherit;
        padding: 3px 8px;
        cursor: pointer;
    }

    .flow-btn:hover:not(:disabled) {
        border-color: var(--accent);
    }

    .flow-btn:disabled {
        opacity: 0.4;
        cursor: default;
    }

    .flow-delete {
        padding: 3px 6px;
        color: var(--text-muted);
    }

    .flow-delete:hover:not(:disabled) {
        color: var(--error);
        border-color: var(--error);
    }

    /* Primary action: Run / Stop, tinted to stand out from the other buttons. */
    .flow-run {
        color: var(--success);
        border-color: color-mix(in srgb, var(--success) 45%, var(--border));
        background: color-mix(in srgb, var(--success) 12%, var(--bg-tertiary));
        font-weight: 600;
    }

    .flow-run:hover:not(:disabled) {
        border-color: var(--success);
        background: color-mix(in srgb, var(--success) 22%, var(--bg-tertiary));
    }

    .flow-run.flow-stop {
        color: var(--error);
        border-color: color-mix(in srgb, var(--error) 45%, var(--border));
        background: color-mix(in srgb, var(--error) 12%, var(--bg-tertiary));
    }

    .flow-run.flow-stop:hover:not(:disabled) {
        border-color: var(--error);
        background: color-mix(in srgb, var(--error) 22%, var(--bg-tertiary));
    }

    /* Visual simulation action: warning-yellow tint to distinguish it from Run. */
    .flow-simulate {
        color: var(--warning);
        border-color: color-mix(in srgb, var(--warning) 45%, var(--border));
        background: color-mix(in srgb, var(--warning) 12%, var(--bg-tertiary));
        font-weight: 600;
    }

    .flow-simulate:hover:not(:disabled) {
        border-color: var(--warning);
        background: color-mix(in srgb, var(--warning) 22%, var(--bg-tertiary));
    }

    /* Auto-align action: neutral accent tint, sits right of Simulate. */
    .flow-align {
        color: var(--accent);
        border-color: color-mix(in srgb, var(--accent) 45%, var(--border));
        background: color-mix(in srgb, var(--accent) 12%, var(--bg-tertiary));
        font-weight: 600;
    }

    .flow-align:hover:not(:disabled) {
        border-color: var(--accent);
        background: color-mix(in srgb, var(--accent) 22%, var(--bg-tertiary));
    }

    /* Refocus action: red tint (as recorded in the idea), sits right of Align. */
    .flow-refocus {
        color: var(--error);
        border-color: color-mix(in srgb, var(--error) 45%, var(--border));
        background: color-mix(in srgb, var(--error) 12%, var(--bg-tertiary));
        font-weight: 600;
    }

    .flow-refocus:hover:not(:disabled) {
        border-color: var(--error);
        background: color-mix(in srgb, var(--error) 22%, var(--bg-tertiary));
    }

    .flow-simulate.flow-sim-stop {
        color: var(--error);
        border-color: color-mix(in srgb, var(--error) 45%, var(--border));
        background: color-mix(in srgb, var(--error) 12%, var(--bg-tertiary));
    }

    .flow-simulate.flow-sim-stop:hover:not(:disabled) {
        border-color: var(--error);
        background: color-mix(in srgb, var(--error) 22%, var(--bg-tertiary));
    }

    .unsaved-prompt-text {
        font-size: 11px;
        color: var(--text-muted);
        line-height: 1.4;
        padding: 2px 0 4px;
    }

    .flow-bubble-backdrop {
        position: fixed;
        inset: 0;
        z-index: 50;
        display: flex;
        align-items: flex-start;
        justify-content: flex-start;
        padding: 48px 0 0 120px;
    }

    .flow-bubble {
        display: flex;
        flex-direction: column;
        gap: 6px;
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 6px;
        padding: 10px;
        box-shadow: 0 6px 20px rgba(0, 0, 0, 0.35);
        min-width: 220px;
    }

    /* Save-as bubble: anchored directly below the Save As button (position
       captured from the button's bounding rect when it opens). */
    .save-bubble {
        position: fixed;
    }

    /* Delete confirmation: anchored just below the bottom toolbar (the flow
       picker / Save As / Export / ✕ row) instead of the default top-left
       position. The toolbar sits at the top of the canvas body, which starts
       ~6vh (modal centering) + ~34px (titlebar) + 8px (overlay inset) +
       ~34px (toolbar height + gap) down the viewport. */
    .delete-confirm-bubble {
        position: fixed;
        top: calc(6vh + 80px);
        left: 50%;
        transform: translateX(-50%);
    }

    .flow-bubble-label {
        font-size: 10px;
        font-weight: 600;
        color: var(--text-muted);
        text-transform: uppercase;
        letter-spacing: 0.5px;
    }

    .flow-bubble-input {
        background: var(--bg);
        border: 1px solid var(--accent);
        border-radius: 3px;
        color: var(--text);
        font-size: 12px;
        font-family: inherit;
        padding: 4px 6px;
        outline: none;
    }

    .flow-bubble-buttons {
        display: flex;
        justify-content: flex-end;
        gap: 4px;
    }

    /* Destructive confirm button: bright red, matching the "no" connector
       path color. !important beats the shared .label-btn / hover rules
       defined later in this sheet (same specificity, later wins). */
    .label-btn.delete-confirm-btn {
        color: #f44336 !important;
        border-color: #f44336 !important;
        background: color-mix(in srgb, #f44336 12%, var(--bg-tertiary)) !important;
    }

    .label-btn.delete-confirm-btn:hover {
        background: color-mix(in srgb, #f44336 22%, var(--bg-tertiary)) !important;
        border-color: #ff6b5e !important;
        color: #ff6b5e !important;
    }

    .palette {
        display: flex;
        gap: 6px;
    }

    .palette-btn {
        display: flex;
        align-items: center;
        gap: 6px;
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
        border-radius: 4px;
        color: var(--text);
        font-size: 11px;
        font-family: inherit;
        padding: 3px 8px;
        cursor: pointer;
    }

    .palette-btn:hover {
        border-color: var(--accent);
    }

    .palette-btn.armed {
        border-color: var(--accent);
        background: color-mix(in srgb, var(--accent) 18%, var(--bg-tertiary));
        box-shadow: 0 0 0 1px var(--accent);
    }

    .zoom-controls {
        display: flex;
        align-items: center;
        gap: 2px;
    }

    .zoom-btn {
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
        border-radius: 4px;
        color: var(--text);
        font-size: 12px;
        font-family: inherit;
        width: 22px;
        height: 22px;
        display: flex;
        align-items: center;
        justify-content: center;
        padding: 0;
        cursor: pointer;
        line-height: 1;
    }

    .zoom-btn:hover {
        border-color: var(--accent);
    }

    .zoom-pct {
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
        border-radius: 4px;
        color: var(--text-muted);
        font-size: 11px;
        font-family: inherit;
        padding: 3px 6px;
        min-width: 44px;
        text-align: center;
        cursor: pointer;
    }

    .zoom-pct:hover {
        border-color: var(--accent);
        color: var(--text);
    }

    .placement-hint {
        color: var(--accent);
    }

    .shape-icon {
        display: inline-block;
        width: 10px;
        height: 10px;
        border: 1.5px solid var(--accent);
    }

    .shape-icon.square { border-radius: 2px; }
    .shape-icon.circle { border-radius: 50%; }
    .shape-icon.diamond { transform: rotate(45deg) scale(0.8); }
    .shape-icon.hexagon {
        border: none;
        width: 10px;
        height: 10px;
        background: var(--success);
        clip-path: polygon(25% 0, 75% 0, 100% 50%, 75% 100%, 25% 100%, 0 50%);
    }
    .shape-icon.shield {
        border: none;
        width: 10px;
        height: 10px;
        background: #9a7ccb;
        clip-path: polygon(50% 0, 100% 25%, 100% 70%, 50% 100%, 0 70%, 0 25%);
    }
    .shape-icon.shield.test-icon {
        background: #5fbf7a;
    }
    .shape-icon.notch {
        border: none;
        background: #dcc050;
        clip-path: polygon(0 0, 100% 0, 100% 75%, 75% 100%, 0 100%);
    }
    .shape-icon.notch.diagnose-icon {
        background: #5e8ccb;
    }

    /* Static sticky indicator: reassures the user that edits are saved. */
    .autosave-sticky {
        position: absolute;
        bottom: 22px;
        right: 22px;
        z-index: 20;
        display: flex;
        align-items: center;
        gap: 5px;
        font-size: 10px;
        font-weight: 600;
        color: var(--success);
        padding: 3px 10px;
        border-radius: 999px;
        background: color-mix(in srgb, var(--bg-secondary) 82%, transparent);
        -webkit-backdrop-filter: blur(8px);
        backdrop-filter: blur(8px);
        border: 1px solid color-mix(in srgb, var(--success) 40%, transparent);
        box-shadow: 0 2px 10px rgba(0, 0, 0, 0.3);
        pointer-events: auto;
        user-select: none;
    }

    /* Hover tooltip above the pill. */
    .autosave-tooltip {
        position: absolute;
        bottom: calc(100% + 6px);
        right: 0;
        width: max-content;
        max-width: 220px;
        padding: 5px 9px;
        font-size: 10px;
        font-weight: 400;
        color: var(--text);
        background: color-mix(in srgb, var(--bg-secondary) 95%, transparent);
        border: 1px solid var(--border);
        border-radius: 5px;
        box-shadow: 0 4px 14px rgba(0, 0, 0, 0.35);
        opacity: 0;
        transform: translateY(3px);
        transition: opacity 0.12s ease, transform 0.12s ease;
        pointer-events: none;
    }

    .autosave-sticky:hover .autosave-tooltip {
        opacity: 1;
        transform: translateY(0);
    }

    .autosave-dot {
        width: 6px;
        height: 6px;
        border-radius: 50%;
        background: var(--success);
        box-shadow: 0 0 4px var(--success);
    }

    .flow-message {
        color: var(--accent);
    }

    .flow-message.msg-ok {
        color: var(--success);
        border-color: color-mix(in srgb, var(--success) 40%, transparent);
    }

    .flow-message.msg-err {
        color: var(--error);
        border-color: color-mix(in srgb, var(--error) 40%, transparent);
    }

    .canvas-surface.dropping {
        outline: 2px dashed var(--accent);
        outline-offset: -4px;
    }

    .canvas-close {
        background: transparent;
        border: none;
        color: var(--text-muted);
        font-size: 12px;
        cursor: pointer;
        padding: 2px 6px;
    }

    .canvas-close:hover {
        color: var(--text);
    }

    .canvas-surface {
        flex: 1;
        min-height: 0;
        overflow: hidden; /* no scrollbars: right-drag panning navigates instead */
        outline: none;
        cursor: grab;
    }

    .canvas-surface.panning {
        cursor: grabbing;
    }

    .canvas-surface.placing {
        cursor: crosshair;
    }

    /* Grid is painted here (not on the surface) so background-position and
       background-size can be driven imperatively from the pan/zoom offset —
       cells stay in canvas units and always cover the viewport. */
    .canvas-inner {
        position: relative;
        overflow: hidden;
        background-image:
            linear-gradient(var(--grid, var(--border)) 1px, transparent 1px),
            linear-gradient(90deg, var(--grid, var(--border)) 1px, transparent 1px);
        background-size: 24px 24px;
        background-color: var(--bg);
    }

    /* Scaled content layer: nodes, edges, and guides all live inside so
       they zoom together. The layer is translated by the virtual pan offset
       (see viewX/viewY) so negative canvas space is pannable; the scroll
       offset only moves the viewport within the slack around the bounds. */
    .canvas-zoom-layer {
        position: absolute;
        top: 0;
        left: 0;
        /* Fill the viewport-sized .canvas-inner instead of collapsing to
           0x0: a zero-sized layer gets a degenerate GPU compositing surface
           in the WebView, so its (overflowing) children can fail to repaint
           during transform-only pans. Children are absolutely positioned in
           canvas coords and rely on overflow: visible, which this keeps. */
        width: 100%;
        height: 100%;
        transform-origin: 0 0;
        /* Permanent GPU promotion: gives the layer a stable compositing
           surface so transform-only pans never re-rasterize (and can't
           tear). The earlier "millions of copies" ghosting was a re-render
           storm, long gone now that pan is rAF-coalesced imperative writes;
           any residual post-swap texture staleness is handled by
           nudgeLayerRepaint() in the script. */
        will-change: transform;
        backface-visibility: hidden;
        /* GPU promotion creates a stacking context, so children z-indexes
           (nodes, popovers) only compare among themselves — without this,
           the layer would paint BELOW the non-positioned .canvas-svg edges
           regardless of child z-index values. */
        z-index: 0;
    }

    /* Rubber-band selection rectangle (canvas coords, inside the zoom layer). */
    .selection-rect {
        position: absolute;
        background: color-mix(in srgb, var(--accent) 15%, transparent);
        border: 1px solid var(--accent);
        pointer-events: none;
        z-index: 10;
    }

    .canvas-svg {
        position: absolute;
        top: 0;
        left: 0;
        /* overflow: visible so edges/guides drawn beyond the bounds-sized
           width/height still paint, and the SVG doesn't force the WebView
           to rasterize its full (potentially huge) bounds area as an opaque
           layer — a known WebKit limitation that can stall repaints of the
           transformed zoom layer during transform-only pans. */
        overflow: visible;
        pointer-events: none;
    }

    .canvas-svg line {
        pointer-events: auto;
    }

    .edge {
        stroke: var(--text-muted);
        stroke-width: 1.5;
        pointer-events: none;
    }

    .edge.selected {
        stroke: var(--accent);
        stroke-width: 2;
    }

    .edge.pending {
        stroke: var(--accent);
        stroke-dasharray: 5 4;
        pointer-events: none;
    }

    /* Simulation traversal highlight on the active connector. */
    .edge.sim-edge-active {
        stroke: var(--warning);
        stroke-width: 3;
    }

    .snap-guide {
        stroke: var(--accent);
        stroke-width: 1;
        stroke-dasharray: 4 4;
        pointer-events: none;
    }

    .edge.edge-yes {
        stroke: #4caf50;
    }

    .edge.edge-no {
        stroke: #f44336;
    }

    /* Parallel fan-out edges (source node has 2+ outgoing edges). */
    .edge.edge-parallel {
        stroke: #4dd0e1;
    }

    /* Fallback (defect loop-back) edges from test nodes to step nodes. */
    .edge.edge-fallback {
        stroke: #e6c94b;
        stroke-dasharray: 6 4;
    }

    .edge-label rect {
        fill: var(--bg-tertiary);
        stroke: var(--border);
        stroke-width: 1;
    }

    .edge-label text {
        fill: var(--text-muted);
        font-size: 10px;
        font-weight: 600;
        user-select: none;
    }

    .edge-label-yes rect {
        stroke: #4caf50;
    }

    .edge-label-yes text {
        fill: #4caf50;
    }

    .edge-label-no rect {
        stroke: #f44336;
    }

    .edge-label-no text {
        fill: #f44336;
    }

    .edge-label-parallel rect {
        stroke: #4dd0e1;
    }

    .edge-label-parallel text {
        fill: #4dd0e1;
    }

    .edge-label-fallback rect {
        stroke: #e6c94b;
    }

    .edge-label-fallback text {
        fill: #e6c94b;
    }

    /* Edge labels act as an extension of their line: hovering shows any
       tooltip and clicking selects the edge (bringing up the delete ✕). */
    .edge-label {
        pointer-events: auto;
        cursor: pointer;
    }

    .edge-label-picker {
        position: absolute;
        display: flex;
        gap: 4px;
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 5px;
        padding: 3px;
        z-index: 10;
    }

    /* Node-type picker shown when a connector is dropped on empty canvas. */
    .edge-drop-picker {
        position: absolute;
        transform: translate(-50%, 8px);
        display: flex;
        flex-direction: column;
        gap: 3px;
        min-width: 130px;
        background: color-mix(in srgb, var(--bg-secondary) 92%, transparent);
        -webkit-backdrop-filter: blur(8px);
        backdrop-filter: blur(8px);
        border: 1px solid var(--border);
        border-radius: 6px;
        padding: 6px;
        box-shadow: 0 6px 20px rgba(0, 0, 0, 0.35);
        z-index: 30;
        pointer-events: auto;
        cursor: default;
    }

    .edge-drop-picker-title {
        font-size: 9px;
        font-weight: 600;
        color: var(--text-muted);
        text-transform: uppercase;
        letter-spacing: 0.5px;
        padding: 0 2px 2px;
    }

    .edge-drop-option {
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
        color: var(--text);
        font-size: 11px;
        font-family: inherit;
        padding: 4px 8px;
        cursor: pointer;
        text-align: left;
        border-radius: 3px;
    }

    .edge-drop-option:hover {
        border-color: var(--accent);
        color: var(--accent);
    }

    /* Small shape hint on each option, matching the node silhouettes. */
    .edge-drop-option::before {
        content: '';
        display: inline-block;
        width: 10px;
        height: 10px;
        margin-right: 6px;
        vertical-align: -1px;
        background: var(--text-muted);
    }

    .shape-input::before {
        clip-path: polygon(25% 0, 75% 0, 100% 50%, 75% 100%, 25% 100%, 0 50%);
    }

    .shape-step::before { border-radius: 2px; }

    .shape-plan::before {
        clip-path: polygon(0 0, 100% 0, 100% 75%, 75% 100%, 0 100%);
        background: #dcc050;
    }

    .shape-diagnose::before {
        clip-path: polygon(0 0, 100% 0, 100% 75%, 75% 100%, 0 100%);
        background: #5e8ccb;
    }

    .shape-decision::before {
        clip-path: polygon(50% 0, 100% 50%, 50% 100%, 0 50%);
        background: #f0a35e;
    }

    .shape-review::before {
        clip-path: polygon(50% 0, 78% 10%, 78% 88%, 50% 100%, 22% 88%, 22% 10%);
        background: #9a7ccb;
    }

    .shape-test::before {
        clip-path: polygon(50% 0, 78% 10%, 78% 88%, 50% 100%, 22% 88%, 22% 10%);
        background: #5fbf7a;
    }


    .shape-output::before {
        border-radius: 50%;
        background: #d98a94;
    }

    .label-btn {
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
        border-radius: 3px;
        color: var(--text);
        font-size: 10px;
        font-family: inherit;
        padding: 2px 7px;
        cursor: pointer;
    }

    .label-btn:hover:not(:disabled) {
        border-color: var(--text-muted);
    }

    .label-btn:disabled {
        opacity: 0.4;
        cursor: default;
    }

    .label-yes.active {
        border-color: #4caf50;
        color: #4caf50;
    }

    .label-no.active {
        border-color: #f44336;
        color: #f44336;
    }


    .edge-hit {
        stroke: transparent;
        stroke-width: 10;
        cursor: pointer;
    }

    /* Delete-connection button: a DOM element in the zoom layer rendered
       after the nodes, so it always sits on top — nodes and edge labels can
       never cover it. Centered on the selected edge's midpoint. */
    .edge-delete-overlay {
        position: absolute;
        width: 20px;
        height: 20px;
        border-radius: 50%;
        background: var(--bg-tertiary);
        border: 1.5px solid var(--accent);
        display: flex;
        align-items: center;
        justify-content: center;
        cursor: pointer;
        z-index: 60;
    }

    .edge-delete-x {
        color: var(--text);
        font-size: 10px;
        line-height: 1;
        user-select: none;
    }

    .node {
        position: absolute;
        display: flex;
        flex-direction: column;
        align-items: center;
        justify-content: center;
        background: linear-gradient(160deg, color-mix(in srgb, var(--bg-tertiary) 85%, #fff 4%) 0%, var(--bg-tertiary) 55%, color-mix(in srgb, var(--bg-tertiary) 92%, #000 8%) 100%);
        border: 1.5px solid var(--border);
        border-radius: 8px;
        cursor: grab;
        user-select: none;
        touch-action: none;
        /* transform is in the base transition so the drop "settle" eases
           smoothly; .dragging disables it for instant lift during drag. */
        transition: border-color 0.15s ease, transform 0.15s ease;
    }

    /* While dragging: skip transitions so per-frame position updates stay
       smooth. No lift transform — it made aligning nodes confusing. */
    .node.dragging {
        transition: none;
        will-change: left, top;
    }

    .node:hover {
        border-color: color-mix(in srgb, var(--border) 60%, var(--text-muted) 40%);
    }

    .node:active {
        cursor: grabbing;
    }

    .node.selected {
        border-color: var(--accent);
        /* Nodes are DOM-ordered, so a LATER node would otherwise paint over
           an earlier node's popovers (e.g. the review gear's shot-menu) even
           though both use z-index:30 — z-index only compares within the same
           stacking context. Lift the whole node (and its popovers) above
           every unselected node while it is selected or has a menu open. */
        z-index: 40;
    }
    /* A node with its vision-server popover open gets the same lift, even
       when it isn't the selected node. */
    .node.menu-open {
        z-index: 40;
    }

    /* Shaped nodes: the shape is painted by the inline SVG (.node-shape-svg);
       the element itself is a transparent, borderless box. pointer-events:none
       stops the empty bounding-box rectangle from hit-testing; the SVG
       polygon re-enables pointer events only inside the shape. */
    .node-input {
        border: none;
        background: transparent;
        border-radius: 0;
        box-shadow: none;
        pointer-events: none;
    }

    /* SVG shape layer for shaped nodes: paints the polygon (gradient fill +
       shape-hugging stroke border). The SVG itself never hit-tests; the
       polygon re-enables pointer events only inside the shape, so hovering
       the empty bounding-box corners hits nothing. Hovering the polygon
       triggers the parent .node:hover via the ancestor relationship. */
    .node-shape-svg {
        position: absolute;
        top: 0;
        left: 0;
        overflow: visible;
        pointer-events: none;
    }

    .node-shape-svg .shape-path {
        pointer-events: auto;
        stroke: color-mix(in srgb, currentColor 45%, var(--border));
        stroke-width: 2;
        transition: stroke 0.15s ease, stroke-width 0.15s ease;
    }

    /* Per-type hue for the default stroke (currentColor) and gradient stops.
       Same color mixes as the old ::before gradients; step keeps its gray
       base gradient, finish its muted red. */
    .node-input .shape-path { color: var(--success); }
    .node-plan .shape-path { color: #dcc050; }
    /* Diagnose: a cooler blue-violet — investigation, distinct from Plan's
       gold and Review's purple. */
    .node-diagnose .shape-path { color: #5e8ccb; }
    .node-decision .shape-path { color: #f0a35e; }
    .node-review .shape-path { color: #9a7ccb; }
    .node-test .shape-path { color: #5fbf7a; }
    .node-step .shape-path { color: var(--text-muted); }
    .node-output .shape-path { color: #d98a94; }

    .stop-a.type-input { stop-color: color-mix(in srgb, var(--success) 26%, var(--bg-tertiary)); }
    .stop-b.type-input { stop-color: color-mix(in srgb, var(--success) 16%, var(--bg-tertiary)); }
    .stop-c.type-input { stop-color: color-mix(in srgb, var(--success) 10%, var(--bg-tertiary)); }
    .stop-a.type-plan { stop-color: color-mix(in srgb, #dcc050 30%, var(--bg-tertiary)); }
    .stop-b.type-plan { stop-color: color-mix(in srgb, #dcc050 19%, var(--bg-tertiary)); }
    .stop-c.type-plan { stop-color: color-mix(in srgb, #dcc050 12%, var(--bg-tertiary)); }
    .stop-a.type-diagnose { stop-color: color-mix(in srgb, #5e8ccb 30%, var(--bg-tertiary)); }
    .stop-b.type-diagnose { stop-color: color-mix(in srgb, #5e8ccb 19%, var(--bg-tertiary)); }
    .stop-c.type-diagnose { stop-color: color-mix(in srgb, #5e8ccb 12%, var(--bg-tertiary)); }
    .stop-a.type-decision { stop-color: color-mix(in srgb, #f0a35e 32%, var(--bg-tertiary)); }
    .stop-b.type-decision { stop-color: color-mix(in srgb, #f0a35e 21%, var(--bg-tertiary)); }
    .stop-c.type-decision { stop-color: color-mix(in srgb, #f0a35e 13%, var(--bg-tertiary)); }
    .stop-a.type-review { stop-color: color-mix(in srgb, #9a7ccb 30%, var(--bg-tertiary)); }
    .stop-b.type-review { stop-color: color-mix(in srgb, #9a7ccb 19%, var(--bg-tertiary)); }
    .stop-c.type-review { stop-color: color-mix(in srgb, #9a7ccb 12%, var(--bg-tertiary)); }
    .stop-a.type-test { stop-color: color-mix(in srgb, #5fbf7a 30%, var(--bg-tertiary)); }
    .stop-b.type-test { stop-color: color-mix(in srgb, #5fbf7a 19%, var(--bg-tertiary)); }
    .stop-c.type-test { stop-color: color-mix(in srgb, #5fbf7a 12%, var(--bg-tertiary)); }
    /* Step: the old flat gray gradient, as SVG stops. */
    .stop-a.type-step { stop-color: color-mix(in srgb, var(--bg-tertiary) 85%, #fff 4%); }
    .stop-b.type-step { stop-color: var(--bg-tertiary); }
    .stop-c.type-step { stop-color: color-mix(in srgb, var(--bg-tertiary) 92%, #000 8%); }
    /* Screenshot: cyan/teal gradient, same mix ratios as the other hues. */
    /* Finish: the old muted-red gradient, as SVG stops. */
    .stop-a.type-output { stop-color: color-mix(in srgb, #d98a94 24%, var(--bg-tertiary)); }
    .stop-b.type-output { stop-color: color-mix(in srgb, #d98a94 15%, var(--bg-tertiary)); }
    .stop-c.type-output { stop-color: color-mix(in srgb, #d98a94 10%, var(--bg-tertiary)); }

    /* Selected: brighter fill (bump the top stop) + accent stroke. */
    .node-input.selected .stop-a.type-input { stop-color: color-mix(in srgb, var(--success) 32%, var(--bg-tertiary)); }
    .node-plan.selected .stop-a.type-plan { stop-color: color-mix(in srgb, #dcc050 36%, var(--bg-tertiary)); }
    .node-diagnose.selected .stop-a.type-diagnose { stop-color: color-mix(in srgb, #5e8ccb 36%, var(--bg-tertiary)); }
    .node-decision.selected .stop-a.type-decision { stop-color: color-mix(in srgb, #f0a35e 38%, var(--bg-tertiary)); }
    .node-review.selected .stop-a.type-review { stop-color: color-mix(in srgb, #9a7ccb 36%, var(--bg-tertiary)); }
    .node-test.selected .stop-a.type-test { stop-color: color-mix(in srgb, #5fbf7a 36%, var(--bg-tertiary)); }
    .node-step.selected .stop-a.type-step { stop-color: color-mix(in srgb, var(--bg-tertiary) 75%, #fff 10%); }
    .node-output.selected .stop-a.type-output { stop-color: color-mix(in srgb, #d98a94 30%, var(--bg-tertiary)); }

    /* Hover/selected borders: shape-hugging accent stroke, no filters or
       shadows. */
    .node-input:hover .shape-path,
    .node-plan:hover .shape-path,
    .node-diagnose:hover .shape-path,
    .node-decision:hover .shape-path,
    .node-review:hover .shape-path,
    .node-test:hover .shape-path,
    .node-step:hover .shape-path,
    .node-output:hover .shape-path {
        stroke: var(--accent);
    }

    .node-input.selected .shape-path,
    .node-plan.selected .shape-path,
    .node-diagnose.selected .shape-path,
    .node-decision.selected .shape-path,
    .node-review.selected .shape-path,
    .node-test.selected .shape-path,
    .node-step.selected .shape-path,
    .node-output.selected .shape-path {
        stroke: var(--accent);
        stroke-width: 2.5;
    }

    /* Run/simulation feedback in the node's OWN color language (no
       box-shadow glows): the SVG element brightens and the stroke pulses
       thicker in the node's hue (currentColor). Filter on the SVG (not a
       clipped parent) is safe — no clip-path is involved anymore. */
    .node.sim-active .node-shape-svg,
    .node.run-running .node-shape-svg {
        animation: shape-svg-pulse 1.2s ease-in-out infinite;
    }

    .node.sim-active .shape-path,
    .node.run-running .shape-path {
        animation: shape-stroke-pulse 1.2s ease-in-out infinite;
    }

    @keyframes shape-svg-pulse {
        0%, 100% { filter: brightness(1); }
        50% { filter: brightness(1.35); }
    }

    @keyframes shape-stroke-pulse {
        0%, 100% { stroke-width: 2; }
        50% { stroke-width: 3.5; }
    }

    /* Done: steady brighter stroke in the node's own hue, subtly mixed
       toward success green. Error: steady error-red stroke. */
    .node.run-done .shape-path {
        stroke: color-mix(in srgb, currentColor 75%, var(--success));
        stroke-width: 3;
        animation: none;
    }

    .node.run-error .shape-path {
        stroke: var(--error);
        stroke-width: 3;
        animation: none;
    }

    /* No pulsing mid-drag: keep per-frame updates cheap and consistent. */
    .node.dragging .node-shape-svg,
    .node.dragging .shape-path {
        animation: none;
    }

    /* Nudge ✕ onto the triangle's right edge instead of the empty top-right corner. */
    .node-input .node-delete {
        top: 6px;
        right: 11px;
        z-index: 2;
    }

    .node-input .node-label {
        margin-top: 0;
        font-size: 11px;
    }

    .node-input .node-instruction {
        top: 4px;
        left: 50%;
        transform: translateX(-50%);
        margin-left: -28px;
    }

    .node-plan,
    .node-diagnose {
        border: none;
        background: transparent;
        border-radius: 0;
        box-shadow: none;
        pointer-events: none;
    }

    .node-plan .node-delete,
    .node-diagnose .node-delete {
        top: 4px;
        right: 4px;
    }

    .node-plan .node-label,
    .node-diagnose .node-label {
        font-size: 11px;
    }

    .node-decision {
        border: none;
        background: transparent;
        border-radius: 0;
        box-shadow: none;
        pointer-events: none;
    }

    /* Nudge ✕ onto the diamond's upper-right edge instead of the empty top-right corner. */
    .node-decision .node-delete {
        top: 10px;
        right: 24px;
        z-index: 2;
    }

    .node-decision .node-label {
        font-size: 11px;
    }

    .node-decision .node-instruction {
        top: 50%;
        left: 50%;
        transform: translate(-50%, -50%);
        margin-left: -50px;
    }

    .node-review,
    .node-test {
        border: none;
        background: transparent;
        border-radius: 0;
        box-shadow: none;
        pointer-events: none;
    }

    /* Review and test nodes only: cap the server dropdown tighter so it
       stays inside the shield shape's sidelines (other types keep default). */
    .node-review .node-server-select,
    .node-test .node-server-select {
        width: calc(100% - 113px);
    }

    /* Decision nodes only: the diamond's sidelines converge, so the dropdown
       needs extra inset to stay inside the shape. */
    .node-decision .node-server-select {
        width: calc(100% - 58px);
    }

    .node-review .node-delete,
    .node-test .node-delete {
        top: 4px;
        right: 41px;
        z-index: 2;
    }

    .node-review .node-label,
    .node-test .node-label {
        font-size: 11px;
    }

    .node-review .node-instruction,
    .node-test .node-instruction {
        top: 14px;
        left: 50%;
        transform: translateX(-50%);
        margin-left: -47px;
    }

    /* Step and finish render through the shared SVG shape
       machinery (rectangle polygons); the element itself is a transparent box. */
    .node-step,
    .node-output {
        border: none;
        background: transparent;
        box-shadow: none;
        pointer-events: none;
    }

    .node-output .node-instruction {
        top: 50%;
        left: 4px;
        transform: translateY(-50%);
    }

    /* Finish node is a pill: nudge the ✕ down and left a few pixels. */
    .node-output .node-delete {
        top: -1px;
        right: -2px;
    }

    .node-label {
        border: 0;
        background: transparent;
        font-family: inherit;
        line-height: inherit;
        cursor: inherit;
        font-size: 12px;
        font-weight: 600;
        letter-spacing: 0.2px;
        color: var(--text);
        text-align: center;
        padding: 0 8px;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        max-width: 100%;
        position: relative;
        z-index: 1;
    }

    /* Decision and plan nodes: shift the whole inline group (label + agent
       toggle + optional server dropdown) up together by pulling the label
       up, keeping the spacing between the items unchanged. */
    .node-decision .node-label {
        margin-top: -8px;
    }
    .node-plan .node-label,
    .node-diagnose .node-label {
        margin-top: -4px;
    }

    /* Compact agent-type picker inside step nodes. */
    .node-agent-toggle {
        position: relative;
        z-index: 1;
        margin-top: 5px;
        display: flex;
        gap: 0;
        border-radius: 3px;
        overflow: hidden;
        border: 1px solid var(--border);
    }

    .agent-opt {
        background: var(--bg-secondary);
        color: var(--text-muted);
        border: none;
        font-size: 10px;
        font-weight: 600;
        font-family: inherit;
        padding: 1px 5px;
        cursor: pointer;
        outline: none;
        transition: background 0.15s, color 0.15s;
    }

    .agent-opt:first-child {
        border-right: 1px solid var(--border);
    }

    .agent-opt.active {
        background: var(--accent);
        color: #fff;
    }

    .agent-opt:not(.active):hover {
        background: var(--bg-tertiary);
        color: var(--text);
    }

    .node-loop-btn {
        position: relative;
        z-index: 1;
        margin-top: 4px;
        background: color-mix(in srgb, var(--warning) 18%, var(--bg-secondary));
        border: 1px solid color-mix(in srgb, var(--warning) 40%, var(--border));
        border-radius: 3px;
        color: var(--warning);
        font-size: 9px;
        font-weight: 600;
        font-family: inherit;
        padding: 1px 6px;
        cursor: default;
        outline: none;
    }

    /* Review node screenshot gear: sits below the loop toggle. */
    .review-controls {
        position: relative;
        z-index: 1;
        margin-top: 5px;
        display: flex;
        align-items: center;
    }

    /* Step node screenshot gear: absolutely positioned directly below the
       instruction badge (top: 3px, left: 3px, 16x16 → gear sits at top: 22px,
       left: 3px). It must NOT join the node's flex column — an extra inline
       row squishes the compact 140x68 step node. Sized to match the
       instruction badge exactly (16x16, centered glyph). */
    .step-controls {
        position: absolute;
        top: 22px;
        left: 3px;
        z-index: 2;
        display: flex;
        align-items: center;
    }

    .step-controls .node-shot-btn {
        width: 16px;
        height: 16px;
        padding: 0;
        display: flex;
        align-items: center;
        justify-content: center;
        border-radius: 4px;
        font-size: 10px;
        line-height: 1;
    }

    /* The Eye: when verification is ON it burns bright; when OFF it stays
       a dim, watchful slit. */
    .step-controls .node-shot-btn.active {
        color: #ff6b35;
        border-color: color-mix(in srgb, #ff6b35 55%, var(--border));
        background: color-mix(in srgb, #ff6b35 12%, var(--bg-secondary));
        text-shadow: 0 0 4px rgba(255, 107, 53, 0.8);
    }

    /* Test node controls: coverage threshold and Playwright toggle stacked
       on their own rows, centered like the other inline control rows. */
    .test-controls {
        position: relative;
        z-index: 1;
        margin-top: 4px;
        display: flex;
        flex-direction: column;
        align-items: center;
        gap: 3px;
    }

    .test-controls-label {
        color: var(--text-muted);
        font-size: 9px;
        font-weight: 600;
    }

    .test-threshold {
        display: flex;
        align-items: center;
        gap: 2px;
        background: color-mix(in srgb, #5fbf7a 8%, var(--bg-secondary));
        border: 1px solid color-mix(in srgb, #5fbf7a 22%, var(--border));
        border-radius: 3px;
        padding: 0 3px;
    }

    .test-threshold-input {
        width: 26px;
        background: transparent;
        border: none;
        color: var(--text);
        font-size: 10px;
        font-weight: 600;
        font-family: inherit;
        text-align: center;
        outline: none;
        -moz-appearance: textfield;
        appearance: textfield;
    }

    .test-threshold-input::-webkit-outer-spin-button,
    .test-threshold-input::-webkit-inner-spin-button {
        -webkit-appearance: none;
        margin: 0;
    }

    /* Custom up/down stepper arrows (native spinners hidden above). */
    .test-step-arrows {
        display: flex;
        flex-direction: column;
        line-height: 1;
    }

    .test-step-btn {
        background: transparent;
        border: none;
        color: var(--text-muted);
        font-size: 8px;
        font-family: inherit;
        line-height: 1;
        padding: 1px 2px;
        cursor: pointer;
        outline: none;
        transition: color 0.15s;
    }

    .test-step-btn:hover {
        color: #5fbf7a;
    }

    .node-playwright-btn {
        background: color-mix(in srgb, #5fbf7a 8%, var(--bg-secondary));
        border: 1px solid color-mix(in srgb, #5fbf7a 22%, var(--border));
        border-radius: 3px;
        color: var(--text-muted);
        font-size: 9px;
        font-weight: 600;
        font-family: inherit;
        padding: 1px 6px;
        cursor: pointer;
        outline: none;
        opacity: 0.55;
        line-height: 1.2;
        transition: opacity 0.15s, background 0.15s, border-color 0.15s;
    }

    .node-playwright-btn:hover {
        opacity: 0.85;
    }

    .node-playwright-btn.active {
        background: linear-gradient(160deg,
            color-mix(in srgb, #5fbf7a 45%, var(--bg-secondary)) 0%,
            color-mix(in srgb, #5fbf7a 28%, var(--bg-secondary)) 100%);
        border-color: #5fbf7a;
        color: #5fbf7a;
        opacity: 1;
        text-shadow: 0 0 6px color-mix(in srgb, #5fbf7a 70%, transparent);
    }

    /* Screenshot-verification gear: muted when off, cyan when active. */
    .node-shot-btn {
        position: relative;
        background: color-mix(in srgb, #7dcfff 8%, var(--bg-secondary));
        border: 1px solid color-mix(in srgb, #7dcfff 22%, var(--border));
        border-radius: 3px;
        color: var(--text-muted);
        font-size: 11px;
        font-family: inherit;
        padding: 1px 6px;
        cursor: default;
        outline: none;
        opacity: 0.55;
        line-height: 1.2;
        transition: opacity 0.15s, background 0.15s, border-color 0.15s;
    }

    .node-shot-btn.active {
        background: linear-gradient(160deg,
            color-mix(in srgb, #7dcfff 45%, var(--bg-secondary)) 0%,
            color-mix(in srgb, #7dcfff 28%, var(--bg-secondary)) 100%);
        border-color: #7dcfff;
        color: #7dcfff;
        opacity: 1;
        text-shadow: 0 0 6px color-mix(in srgb, #7dcfff 70%, transparent);
    }

    /* Vision-server popover opened from the review's gear. */
    .shot-menu {
        position: absolute;
        top: calc(100% + 5px);
        left: 50%;
        transform: translateX(-50%);
        z-index: 30;
        min-width: 130px;
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 6px;
        padding: 4px;
        display: flex;
        flex-direction: column;
        gap: 2px;
        box-shadow: 0 4px 14px rgba(0, 0, 0, 0.45);
    }

    .shot-menu-title {
        font-size: 9px;
        font-weight: 600;
        color: var(--text-muted);
        text-transform: uppercase;
        letter-spacing: 0.4px;
        padding: 2px 6px;
    }

    .shot-menu-sep {
        height: 1px;
        background: var(--border);
        margin: 2px 4px;
    }

    .shot-menu-opt {
        background: transparent;
        border: none;
        border-radius: 4px;
        color: var(--text);
        font-size: 10px;
        font-family: inherit;
        text-align: left;
        padding: 3px 6px;
        cursor: default;
        outline: none;
        white-space: nowrap;
    }

    .shot-menu-opt:hover {
        background: var(--bg-tertiary);
    }

    .shot-menu-opt.active {
        background: color-mix(in srgb, #7dcfff 20%, var(--bg-tertiary));
        color: #7dcfff;
    }

    /* Compact server picker shown on subagent step nodes. */
    .node-server-select {
        position: relative;
        z-index: 1;
        margin-top: 4px;
        /* Contain the dropdown inside the node shape: the node is a flex
           column, so min-width: 0 lets the select shrink below its content
           width and respect the width constraint. */
        width: calc(100% - 12px);
        min-width: 0;
        box-sizing: border-box;
        background: var(--bg-secondary);
        color: var(--text-muted);
        border: 1px solid var(--border);
        border-radius: 3px;
        font-size: 10px;
        font-family: inherit;
        padding: 1px 16px 1px 4px;
        color-scheme: dark;
        appearance: none;
        -webkit-appearance: none;
        background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='8' height='5'%3E%3Cpath d='M0 0l4 5 4-5z' fill='%23999'/%3E%3C/svg%3E");
        background-repeat: no-repeat;
        background-position: right 4px center;
        cursor: pointer;
        outline: none;
    }

    .node-server-select:hover {
        border-color: var(--accent);
    }

    .rename-input {
        width: calc(100% - 12px);
        background: var(--bg-secondary);
        border: 1px solid var(--accent);
        border-radius: 3px;
        color: var(--text);
        font-size: 12px;
        font-family: inherit;
        text-align: center;
        padding: 2px 4px;
        outline: none;
        position: relative;
        z-index: 2;
        box-shadow: 0 0 0 2px color-mix(in srgb, var(--bg) 60%, transparent);
    }

    .node-delete {
        position: absolute;
        top: -8px;
        right: -8px;
        width: 16px;
        height: 16px;
        display: none;
        align-items: center;
        justify-content: center;
        background: color-mix(in srgb, var(--bg-tertiary) 85%, #fff 5%);
        border: 1px solid var(--border);
        border-radius: 50%;
        color: var(--text-muted);
        font-size: 8px;
        cursor: pointer;
        padding: 0;
        line-height: 1;
        box-shadow: 0 1px 4px rgba(0, 0, 0, 0.4);
        transition: color 0.15s ease, border-color 0.15s ease, transform 0.15s ease;
    }

    .node:hover .node-delete,
    .node.selected .node-delete {
        display: flex;
    }

    .node-delete:hover {
        color: var(--error);
        border-color: var(--error);
        transform: scale(1.15);
    }

    /* All nodes set pointer-events:none on the parent (so the empty
       bounding box never hit-tests); interactive children re-enable it
       explicitly. The ✕ is scoped to hovered/selected: an always-hit-
       testable ✕ on an overlapping neighbor would steal hover from the
       shape beneath it. */
    .node:hover .node-delete,
    .node.selected .node-delete {
        pointer-events: auto;
    }

    /* Inline controls: always clickable (they're small and sit inside the
       shape, so they can't steal hover from a neighbor's empty corners). */
    .rename-input,
    .node-agent-toggle,
    .node-server-select,
    .review-controls,
    .node-loop-btn,
    .node-shot-btn,
    .shot-menu,
    .test-controls,
    .node-instruction {
        pointer-events: auto;
    }

    .connector {
        padding: 0;
        box-sizing: content-box;
        position: absolute;
        bottom: -7px;
        left: 50%;
        transform: translateX(-50%);
        width: 12px;
        height: 12px;
        border-radius: 50%;
        background: var(--bg-tertiary);
        border: 1.5px solid var(--text-muted);
        cursor: crosshair;
        opacity: 0;
        transition: opacity 0.1s ease;
        touch-action: none;
        /* Invisible (opacity: 0) but still hit-testable: without this it
           would hover/drag-capture the node below it through the gap. */
        pointer-events: none;
    }

    .node:hover .connector,
    .node.selected .connector {
        opacity: 1;
        pointer-events: auto;
    }

    .connector:hover {
        border-color: var(--accent);
        background: var(--accent);
    }

    /* Instruction badge: top-left corner of step/decision nodes. Filled
       accent when the node has instructions, muted outline when empty. */
    .node-instruction {
        position: absolute;
        top: 3px;
        left: 3px;
        width: 16px;
        height: 16px;
        display: flex;
        align-items: center;
        justify-content: center;
        background: color-mix(in srgb, var(--bg-secondary) 80%, #fff 6%);
        border: 1px solid var(--text-muted);
        border-radius: 4px;
        color: var(--text-muted);
        font-size: 10px;
        line-height: 1;
        padding: 0;
        cursor: pointer;
        z-index: 2;
        box-shadow: 0 1px 3px rgba(0, 0, 0, 0.3);
        transition: border-color 0.15s ease, color 0.15s ease;
    }

    .node-instruction:hover {
        border-color: var(--accent);
        color: var(--text);
    }

    .node-instruction.has-instruction {
        background: var(--accent);
        border-color: var(--accent);
        color: #fff;
    }

    /* Floating tool-selection panel, anchored next to its node like the
       instruction editor. */
    .tool-panel {
        position: absolute;
        width: 240px;
        display: flex;
        flex-direction: column;
        gap: 6px;
        background: color-mix(in srgb, var(--bg-secondary) 92%, transparent);
        -webkit-backdrop-filter: blur(8px);
        backdrop-filter: blur(8px);
        border: 1px solid var(--border);
        border-radius: 6px;
        padding: 8px;
        box-shadow: 0 6px 20px rgba(0, 0, 0, 0.35);
        z-index: 30;
        pointer-events: auto;
        cursor: default;
    }

    .tool-panel-title {
        font-size: 10px;
        font-weight: 600;
        color: var(--text-muted);
        text-transform: uppercase;
        letter-spacing: 0.5px;
    }

    .tool-panel-list {
        display: flex;
        flex-direction: column;
        gap: 3px;
    }

    .tool-panel-row {
        display: flex;
        align-items: center;
        gap: 6px;
        font-size: 11px;
        color: var(--text);
        cursor: pointer;
    }

    .tool-panel-row.tool-panel-unavailable {
        opacity: 0.55;
        cursor: default;
    }

    .tool-panel-row input {
        accent-color: var(--accent);
    }

    .tool-panel-name {
        flex: 1;
        font-family: monospace;
    }

    .tool-panel-category {
        font-size: 9px;
        color: var(--text-muted);
        text-transform: uppercase;
    }

    .tool-panel-danger {
        font-size: 10px;
        color: var(--warning, #e0a030);
    }

    .tool-panel-hint {
        font-size: 9px;
        line-height: 1.4;
        color: var(--text-muted);
    }

    .tool-panel-buttons {
        display: flex;
        justify-content: flex-end;
    }

    /* Floating instruction editor panel, positioned next to its node inside
       the zoom layer so it tracks the node under zoom/pan. */
    .instruction-editor {
        position: absolute;
        width: 280px;
        height: 180px;
        display: flex;
        flex-direction: column;
        gap: 6px;
        background: color-mix(in srgb, var(--bg-secondary) 92%, transparent);
        -webkit-backdrop-filter: blur(8px);
        backdrop-filter: blur(8px);
        border: 1px solid var(--border);
        border-radius: 6px;
        padding: 8px;
        box-shadow: 0 6px 20px rgba(0, 0, 0, 0.35);
        z-index: 30;
        pointer-events: auto;
        cursor: default;
    }

    .instruction-editor-title {
        font-size: 10px;
        font-weight: 600;
        color: var(--text-muted);
        text-transform: uppercase;
        letter-spacing: 0.5px;
    }

    .instruction-textarea {
        flex: 1;
        min-height: 0;
        resize: none;
        background: var(--bg);
        border: 1px solid var(--border);
        border-radius: 3px;
        color: var(--text);
        font-size: 11px;
        font-family: inherit;
        padding: 4px 6px;
        outline: none;
    }

    .instruction-textarea:focus {
        border-color: var(--accent);
    }

    .instruction-editor-buttons {
        display: flex;
        justify-content: flex-end;
        gap: 6px;
    }

    /* Tools button sits at the left end of the button row. */
    .instruction-editor-buttons .tools-btn {
        margin-right: auto;
    }

    .system-prompt-view {
        flex: 1;
        min-height: 0;
        overflow-y: auto;
        background: var(--bg);
        border: 1px solid var(--border);
        border-radius: 3px;
        color: var(--text-muted);
        font-size: 10px;
        line-height: 1.45;
        padding: 4px 6px;
        white-space: pre-wrap;
        user-select: text;
    }

    /* Node options button (⚙) — bottom-right of node, visible on hover/select. */
    .node-options-btn {
        position: absolute;
        bottom: -8px;
        right: -8px;
        width: 16px;
        height: 16px;
        display: none;
        align-items: center;
        justify-content: center;
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
        border-radius: 50%;
        color: var(--text-muted);
        font-size: 9px;
        cursor: pointer;
        padding: 0;
        line-height: 1;
        z-index: 2;
    }

    .node:hover .node-options-btn,
    .node.selected .node-options-btn {
        display: flex;
    }

    .node-options-btn:hover {
        color: var(--accent);
        border-color: var(--accent);
    }

    /* Floating node options panel, positioned to the right of its node. */
    .node-options-panel {
        position: absolute;
        width: 200px;
        display: flex;
        flex-direction: column;
        gap: 8px;
        background: color-mix(in srgb, var(--bg-secondary) 92%, transparent);
        -webkit-backdrop-filter: blur(8px);
        backdrop-filter: blur(8px);
        border: 1px solid var(--border);
        border-radius: 6px;
        padding: 10px;
        box-shadow: 0 6px 20px rgba(0, 0, 0, 0.35);
        z-index: 30;
        pointer-events: auto;
        cursor: default;
    }

    .node-options-title {
        font-size: 10px;
        font-weight: 600;
        color: var(--text-muted);
        text-transform: uppercase;
        letter-spacing: 0.5px;
    }

    .node-option-row {
        display: flex;
        align-items: center;
        gap: 8px;
    }

    .node-instr-btn {
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
        border-radius: 3px;
        color: var(--text-muted);
        font-size: 10px;
        font-family: inherit;
        padding: 2px 8px;
        cursor: pointer;
        outline: none;
    }

    .node-instr-btn:hover {
        border-color: var(--accent);
        color: var(--text);
    }

    .node-instr-btn.has-instruction {
        background: color-mix(in srgb, var(--accent) 15%, var(--bg-tertiary));
        border-color: var(--accent);
        color: var(--accent);
    }

    /* Floating flow-execution progress panel, bottom-right of the canvas.
       The container itself doesn't block canvas interaction; only the panel
       captures pointer events. */
    /* Validation feedback: red border + shake on nodes that failed checks. */
    .node.validation-error {
        border-color: var(--error);
        box-shadow: 0 0 0 2px color-mix(in srgb, var(--error) 30%, transparent);
        animation: node-validation-shake 0.4s ease-in-out;
    }

    @keyframes node-validation-shake {
        0%, 100% { transform: translateX(0); }
        20% { transform: translateX(-4px); }
        40% { transform: translateX(4px); }
        60% { transform: translateX(-3px); }
        80% { transform: translateX(3px); }
    }

    /* Collapsible validation list hanging under the error pill. */
    .flow-message-wrap {
        display: flex;
        flex-direction: column;
        align-items: center;
        gap: 4px;
        pointer-events: auto;
        max-width: 90%;
    }

    .flow-message.expandable {
        cursor: pointer;
    }

    .flow-message-caret {
        font-size: 9px;
    }

    .validation-dropdown {
        display: flex;
        flex-direction: column;
        gap: 4px;
        max-height: 220px;
        overflow-y: auto;
        background: color-mix(in srgb, var(--bg-secondary) 92%, transparent);
        -webkit-backdrop-filter: blur(8px);
        backdrop-filter: blur(8px);
        border: 1px solid color-mix(in srgb, var(--error) 55%, var(--border));
        border-radius: 8px;
        padding: 8px 10px;
        box-shadow: 0 6px 20px rgba(0, 0, 0, 0.35);
    }

    .validation-panel-item {
        font-size: 11px;
        color: var(--error);
        word-break: break-word;
    }

    .validation-dropdown-dismiss {
        align-self: flex-end;
        background: transparent;
        border: 1px solid var(--border);
        border-radius: 6px;
        color: var(--text-muted);
        font-size: 10px;
        padding: 2px 8px;
        cursor: pointer;
    }

    .validation-dropdown-dismiss:hover {
        color: var(--text);
        border-color: var(--text-muted);
    }

    .run-panel {
        position: absolute;
        right: 12px;
        bottom: 12px;
        width: 300px;
        max-height: 45%;
        display: flex;
        flex-direction: column;
        gap: 6px;
        background: color-mix(in srgb, var(--bg-secondary) 88%, transparent);
        -webkit-backdrop-filter: blur(8px);
        backdrop-filter: blur(8px);
        border: 1px solid var(--border);
        border-radius: 8px;
        padding: 8px 10px;
        box-shadow: 0 6px 20px rgba(0, 0, 0, 0.35);
        z-index: 25;
        pointer-events: auto;
        cursor: default;
    }

    .run-panel-header {
        display: flex;
        align-items: center;
        justify-content: space-between;
        flex-shrink: 0;
    }

    .run-panel-title {
        font-size: 10px;
        font-weight: 600;
        color: var(--text-muted);
        text-transform: uppercase;
        letter-spacing: 0.5px;
    }

    .run-panel-close {
        background: transparent;
        border: none;
        color: var(--text-muted);
        font-size: 11px;
        cursor: pointer;
        padding: 2px 4px;
        line-height: 1;
    }

    .run-panel-close:hover {
        color: var(--text);
    }

    .run-panel-steps {
        display: flex;
        flex-direction: column;
        gap: 3px;
        overflow-y: auto;
        flex-shrink: 1;
        min-height: 0;
    }

    .run-step {
        display: flex;
        align-items: center;
        gap: 6px;
        font-size: 11px;
        color: var(--text);
    }

    .run-step-indicator {
        display: inline-flex;
        align-items: center;
        justify-content: center;
        width: 14px;
        flex-shrink: 0;
    }

    .run-spinner {
        width: 9px;
        height: 9px;
        border: 1.5px solid color-mix(in srgb, var(--accent) 30%, transparent);
        border-top-color: var(--accent);
        border-radius: 50%;
        animation: run-spin 0.8s linear infinite;
    }

    @keyframes run-spin {
        to { transform: rotate(360deg); }
    }

    .run-check {
        color: var(--success);
        font-size: 11px;
        line-height: 1;
    }

    .run-cross {
        color: var(--error);
        font-size: 10px;
        line-height: 1;
    }

    .run-step-label {
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }

    .run-step-agent {
        margin-left: auto;
        flex-shrink: 0;
        font-size: 9px;
        font-weight: 600;
        color: var(--text-muted);
        border: 1px solid var(--border);
        border-radius: 3px;
        padding: 0 4px;
    }

    .run-step-error .run-step-label {
        color: var(--error);
    }

    .run-panel-error {
        flex-shrink: 0;
        font-size: 11px;
        color: var(--error);
        overflow-y: auto;
        max-height: 80px;
        word-break: break-word;
    }

    .run-panel-done {
        flex-shrink: 0;
        font-size: 11px;
        color: var(--success);
    }

    .run-stream {
        flex: 1;
        min-height: 0;
        overflow-y: auto;
        background: var(--bg);
        border: 1px solid var(--border);
        border-radius: 4px;
        padding: 5px 7px;
        font-size: 11px;
        color: var(--text);
        white-space: pre-wrap;
        word-break: break-word;
        user-select: text;
        cursor: text;
    }
</style>
