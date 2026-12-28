<script>
    import { tick } from 'svelte';
    import { listen } from '@tauri-apps/api/event';
    import { api } from '$lib/api/tauri.js';
    import { save as saveFileDialog, open as openFileDialog } from '@tauri-apps/plugin-dialog';

    let { onClose } = $props();

    const CANVAS_W = 2400;
    const CANVAS_H = 1600;
    const NODE_W = 140;
    const NODE_H = 68;

    let nodes = $state([]);
    let edges = $state([]);
    let selectedNodeId = $state(null);
    let selectedEdgeId = $state(null);
    let renamingId = $state(null);
    let renameValue = $state('');
    let editingInstructionId = $state(null); // node whose instruction editor is open
    let nodeOptionsId = $state(null); // node whose options panel is open
    let instructionDraft = $state(''); // textarea draft; committed on Done/Escape/outside click
    let pendingEdge = $state(null); // { fromId, x, y } while dragging from a connector
    // { fromId, x, y } — connector dropped on empty canvas; node-type picker open
    let edgeDropPicker = $state(null);
    let loaded = $state(false);
    let servers = $state([]); // available servers for subagent node selection
    let armedType = $state(null); // palette shape type awaiting placement on the canvas
    let panning = $state(false); // true while click-and-drag panning the canvas view

    let zoom = $state(1.0);
    const ZOOM_MIN = 0.25;
    const ZOOM_MAX = 3.0;

    let surfaceEl = $state(null);
    let saveTimer = null;
    let saveChain = Promise.resolve(); // serializes autosave writes so they can't interleave
    let idCounter = 0;
    let vGuideX = $state(null); // x of active vertical snap guide, or null
    let hGuideY = $state(null); // y of active horizontal snap guide, or null

    // ---- named flows ----
    let flows = $state([]); // [{ id, name }]
    let activeFlowId = $state(null);
    let activeFlowName = $state('');
    let saveBubbleOpen = $state(false);
    let saveBubbleName = $state('');
    // Unsaved-work guard: set when the user tries to close a "New Flow" canvas
    // that has content but hasn't been saved yet.
    let unsavedPromptOpen = $state(false);
    let flowMessage = $state(''); // transient status line for export/import feedback
    let flowMessageOk = $state(null); // true = success (green), false = error (red), null = default
    let flowMessageTimer = null;
    let dragDepth = 0; // dragenter/leave counter for the drop overlay

    function uid(prefix) {
        idCounter += 1;
        return `${prefix}_${Date.now().toString(36)}_${idCounter}`;
    }

    // Snapshot the current canvas content for a save.
    function snapshot() {
        return { nodes: nodes.map(n => ({ ...n })), edges: edges.map(e => ({ ...e })) };
    }

    // Queue a save on the serialized write chain so concurrent saves (e.g. a
    // debounced autosave racing a flow switch) can't interleave and clobber
    // the store with stale content.
    function queueSave(id, name, data) {
        saveChain = saveChain
            .then(() => api.saveFlow(id, name, data))
            .catch((e) => console.error('Failed to save flow:', e));
        return saveChain;
    }

    function scheduleSave() {
        if (saveTimer) clearTimeout(saveTimer);
        saveTimer = setTimeout(() => {
            saveTimer = null;
            if (!activeFlowId || activeFlowId === NEW_FLOW_ID) return;
            queueSave(activeFlowId, activeFlowName, snapshot());
        }, 500);
    }

    function mutate() {
        scheduleSave();
    }

    // Flush any pending autosave before switching flows or closing.
    function flushSave() {
        if (saveTimer) {
            clearTimeout(saveTimer);
            saveTimer = null;
        }
        if (activeFlowId && activeFlowId !== NEW_FLOW_ID) {
            queueSave(activeFlowId, activeFlowName, snapshot());
        }
    }

    async function loadFlowIntoCanvas(id) {
        try {
            const data = await api.loadFlow(id);
            nodes = data.nodes || [];
            edges = data.edges || [];
        } catch (e) {
            console.error('Failed to load flow:', e);
        }
        selectedNodeId = null;
        selectedEdgeId = null;
        renamingId = null;
        armedType = null;
        clearValidation();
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
        try {
            await refreshFlows();
            let activeId = null;
            try {
                activeId = await api.getActiveFlowId();
            } catch { /* ignore */ }
            if (!activeId || !flows.some(f => f.id === activeId)) {
                activeId = flows[0]?.id || null;
            }
            activeFlowId = activeId;
            activeFlowName = flows.find(f => f.id === activeId)?.name || 'Untitled Flow';
            if (activeId) {
                await api.setActiveFlow(activeId).catch(() => {});
                await loadFlowIntoCanvas(activeId);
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
        loaded = true;
    }

    load();

    async function loadServers() {
        try {
            servers = await api.listServers();
        } catch (e) {
            console.error('Failed to list servers:', e);
            servers = [];
        }
    }

    loadServers();

    async function selectFlow(id) {
        // Re-selecting the current option (e.g. "New Flow" while already on it)
        // still resets the canvas to a clear state.
        if (id === NEW_FLOW_ID) {
            flushSave();
            activeFlowId = NEW_FLOW_ID;
            activeFlowName = 'New Flow';
            nodes = [];
            edges = [];
            selectedNodeId = null;
            selectedEdgeId = null;
            renamingId = null;
            armedType = null;
            clearValidation();
            return;
        }
        if (id === activeFlowId) return;
        flushSave();
        if (id === NEW_FLOW_ID) {
            // Virtual option: clear the canvas without touching any stored flow.
            activeFlowId = NEW_FLOW_ID;
            activeFlowName = 'New Flow';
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
        await loadFlowIntoCanvas(id);
    }

    function openSaveBubble() {
        saveBubbleName = activeFlowName || 'Untitled Flow';
        saveBubbleOpen = true;
    }

    // Attempt to close the canvas. A "New Flow" with unsaved nodes prompts
    // first; saved flows autosave so they close immediately.
    function requestClose() {
        if (activeFlowId === NEW_FLOW_ID && nodes.length > 0) {
            unsavedPromptOpen = true;
            return;
        }
        flushSave();
        onClose();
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
            await queueSave(flow.id, name, snapshot());
            await refreshFlows();
            activeFlowId = flow.id;
            activeFlowName = name;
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
        flushSave();
        try {
            const flow = await api.createFlow(name);
            // Copy the current canvas content into the new flow.
            await queueSave(flow.id, name, snapshot());
            await refreshFlows();
            activeFlowId = flow.id;
            activeFlowName = name;
            api.setActiveFlow(flow.id).catch((e) => console.error('Failed to set active flow:', e));
            showFlowMessage(`Saved "${name}" to config`, true);
        } catch (e) {
            console.error('Failed to create flow:', e);
            showFlowMessage('Failed to save flow', false);
        }
    }

    async function deleteActiveFlow() {
        if (flows.length <= 1) return;
        if (activeFlowId === NEW_FLOW_ID) return;
        const id = activeFlowId;
        flushSave();
        try {
            await api.deleteFlow(id);
            await refreshFlows();
            // Always reset to a clear "New Flow" canvas after deleting.
            activeFlowId = NEW_FLOW_ID;
            activeFlowName = 'New Flow';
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

    function showFlowMessage(text, ok = null) {
        flowMessage = text;
        flowMessageOk = ok;
        if (flowMessageTimer) clearTimeout(flowMessageTimer);
        flowMessageTimer = setTimeout(() => { flowMessage = ''; flowMessageOk = null; }, 4000);
    }

    async function exportActiveFlow() {
        if (!activeFlowId) return;
        flushSave();
        try {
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
        flushSave();
        let finalName = name;
        if (flows.some(f => f.name === finalName)) finalName = `${name} (imported)`;
        const flow = await api.createFlow(finalName);
        await queueSave(flow.id, finalName, snapshot());
        await refreshFlows();
        activeFlowId = flow.id;
        activeFlowName = finalName;
        api.setActiveFlow(flow.id).catch((e) => console.error('Failed to set active flow:', e));
        await loadFlowIntoCanvas(flow.id);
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

    function onDragOver(e) {
        e.preventDefault();
    }

    function onDragEnter(e) {
        e.preventDefault();
        dragDepth += 1;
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
        }
        e.stopPropagation();
    }

    // ---- palette / node creation ----

    const PALETTE = [
        { type: 'input', label: 'Start', title: 'Start node — entry point the chat window hits' },
        { type: 'step', label: 'Step', title: 'Process gate / step' },
        { type: 'decision', label: 'Decision', title: 'Decision branch' },
        { type: 'review', label: 'Review', title: 'Review gate — results sent back to the main model for approval before continuing' },
        { type: 'output', label: 'Finish', title: 'Finish node' },
    ];

    function clampToCanvas(x, y) {
        return {
            x: Math.max(0, Math.min(CANVAS_W - NODE_W, x)),
            y: Math.max(0, Math.min(CANVAS_H - NODE_H, y)),
        };
    }

    // Arm a palette shape for click-to-place; clicking the armed button again cancels.
    function armPalette(type) {
        armedType = armedType === type ? null : type;
    }

    function placeNode(type, x, y) {
        const pos = clampToCanvas(x - NODE_W / 2, y - NODE_H / 2);
        const node = { id: uid('n'), type, label: PALETTE.find(p => p.type === type)?.label || type, x: pos.x, y: pos.y };
        if (type === 'step') node.agent = 'main';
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

    // ---- geometry ----

    function nodeW(n) { return n.type === 'review' ? 160 : NODE_W; }
    function nodeH(n) { return n.type === 'review' ? 88 : NODE_H; }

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
        const l = (edge.label || '').toLowerCase();
        return l === 'yes' || l === 'no' ? l : null;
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

    function toCanvasCoords(e) {
        const rect = surfaceEl.getBoundingClientRect();
        return {
            x: (e.clientX - rect.left + surfaceEl.scrollLeft) / zoom,
            y: (e.clientY - rect.top + surfaceEl.scrollTop) / zoom,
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
        const rect = surfaceEl.getBoundingClientRect();
        const vx = clientX !== null ? clientX - rect.left : surfaceEl.clientWidth / 2;
        const vy = clientY !== null ? clientY - rect.top : surfaceEl.clientHeight / 2;
        const cx = (surfaceEl.scrollLeft + vx) / oldZoom;
        const cy = (surfaceEl.scrollTop + vy) / oldZoom;
        zoom = newZoom;
        await tick();
        surfaceEl.scrollLeft = cx * newZoom - vx;
        surfaceEl.scrollTop = cy * newZoom - vy;
    }

    function onSurfaceWheel(e) {
        if (!e.ctrlKey) return;
        e.preventDefault(); // stop the browser/WebView from page-zooming
        const factor = e.deltaY < 0 ? 1.1 : 1 / 1.1;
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

    function startNodeDrag(e, node) {
        if (e.button !== 0) return;
        e.stopPropagation();
        selectedNodeId = node.id;
        selectedEdgeId = null;
        const start = toCanvasCoords(e);
        const origX = node.x;
        const origY = node.y;
        let moved = false;
        const onMove = (ev) => {
            const p = toCanvasCoords(ev);
            const dx = p.x - start.x;
            const dy = p.y - start.y;
            if (!moved && Math.abs(dx) + Math.abs(dy) < 3) return;
            moved = true;
            const rawX = Math.max(0, Math.min(CANVAS_W - nodeW(node), origX + dx));
            const rawY = Math.max(0, Math.min(CANVAS_H - nodeH(node), origY + dy));
            const snapped = applySnap(node, rawX, rawY);
            node.x = snapped.x;
            node.y = snapped.y;
            vGuideX = snapped.vGuideX;
            hGuideY = snapped.hGuideY;
        };
        const onUp = () => {
            window.removeEventListener('pointermove', onMove);
            window.removeEventListener('pointerup', onUp);
            vGuideX = null;
            hGuideY = null;
            if (moved) mutate();
        };
        window.addEventListener('pointermove', onMove);
        window.addEventListener('pointerup', onUp);
    }

    // ---- edge creation ----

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
            const target = ev.target instanceof Element ? ev.target.closest('[data-node-id]') : null;
            const targetId = target?.dataset?.nodeId;
            if (targetId && targetId !== pendingEdge.fromId) {
                const exists = edges.some(ed => ed.from === pendingEdge.fromId && ed.to === targetId);
                if (!exists) {
                    edges = [...edges, { id: uid('e'), from: pendingEdge.fromId, to: targetId }];
                    mutate();
                }
            } else if (!targetId) {
                // Dropped on empty canvas: open the node-type picker at the drop
                // point so the user can place a connected node right there.
                const p = toCanvasCoords(ev);
                edgeDropPicker = { fromId: pendingEdge.fromId, x: p.x, y: p.y };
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
        const pos = clampToCanvas(x - NODE_W / 2, y - NODE_H / 2);
        const node = { id: uid('n'), type, label: PALETTE.find(p => p.type === type)?.label || type, x: pos.x, y: pos.y };
        if (type === 'step') node.agent = 'main';
        nodes = [...nodes, node];
        const exists = edges.some(ed => ed.from === fromId && ed.to === node.id);
        if (!exists) {
            edges = [...edges, { id: uid('e'), from: fromId, to: node.id }];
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
    const DECISION_SYSTEM_PROMPT = `You are a decision node in an automated flow. Your ONLY job is to evaluate the context and the user's instructions below, then respond with exactly one word: "yes" or "no". Do not explain, do not elaborate, do not provide any other text. Your response will be used to route the flow along the matching edge. If the instructions are ambiguous, default to "no".`;
    const DECISION_DEFAULT_INSTRUCTION = 'Evaluate the context from previous steps and decide whether to continue or stop.';
    const REVIEW_SYSTEM_PROMPT_LOOP = `You are a review node in an automated flow. Your job is to evaluate the work from previous steps against the user's instructions below, then give a clear verdict: start your response with "PASS" or "FAIL" followed by a brief explanation. On FAIL the flow loops back to the previous step, so make your explanation actionable for that step.`;
    const REVIEW_SYSTEM_PROMPT_CONTINUE = `You are a review node in an automated flow. Your job is to evaluate the work from previous steps against the user's instructions below, then give a clear verdict: start your response with "PASS" or "FAIL" followed by a brief explanation. On FAIL the flow continues to the next step anyway, so make your explanation useful context for the following steps.`;
    const REVIEW_DEFAULT_INSTRUCTION = 'Evaluate the output from the previous step against the flow\'s goal. Report whether it passes review.';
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
            case 'decision':
                return DECISION_SYSTEM_PROMPT + instructions(DECISION_DEFAULT_INSTRUCTION);
            case 'review': {
                const reviewPrompt = node.loop_on_fail !== false
                    ? REVIEW_SYSTEM_PROMPT_LOOP
                    : REVIEW_SYSTEM_PROMPT_CONTINUE;
                return reviewPrompt + instructions(REVIEW_DEFAULT_INSTRUCTION);
            }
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

    function onInstructionKeydown(e) {
        if (e.key === 'Escape') {
            e.preventDefault();
            editingInstructionId = null; // discard draft
        }
        e.stopPropagation();
    }

    // ---- delete ----

    function deleteNode(id) {
        nodes = nodes.filter(n => n.id !== id);
        edges = edges.filter(ed => ed.from !== id && ed.to !== id);
        if (selectedNodeId === id) selectedNodeId = null;
        if (editingInstructionId === id) editingInstructionId = null;
        mutate();
    }

    function deleteEdge(id) {
        edges = edges.filter(ed => ed.id !== id);
        if (selectedEdgeId === id) selectedEdgeId = null;
        mutate();
    }

    // ---- static flow validation (client-side graph checks) ----

    let validationErrors = $state([]); // messages from the last failed validation
    let validationBadNodeIds = $state([]); // nodes to highlight while validation feedback is fresh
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

        const outgoing = new Map(nodes.map(n => [n.id, []]));
        for (const ed of edges) {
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

        // Every terminal node (no outgoing edges) must be a Finish node.
        for (const n of nodes) {
            if (outgoing.get(n.id).length === 0 && n.type !== 'output') {
                errors.push(`Node "${n.label}" is a dead end — all paths must end at a Finish node.`);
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

        return { errors, badNodeIds };
    }

    function clearValidation() {
        validationErrors = [];
        validationBadNodeIds = [];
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
        } catch (err) {
            console.error('Failed to stop flow:', err);
        }
        running = false;
        runSteps = runSteps.map(s => s.status === 'running' ? { ...s, status: 'error' } : s);
        showFlowMessage('Flow stopped');
        cleanupRunListeners();
    }

    function closeRunPanel() {
        runPanelOpen = false;
    }

    // ---- visual simulation (no AI — walks the graph with highlights) ----

    let simulating = $state(false);
    let simActiveNodeId = $state(null);
    let simActiveEdgeId = $state(null);
    let simTimeouts = [];

    const canSimulate = $derived(
        !!activeFlowId && activeFlowId !== NEW_FLOW_ID && nodes.length > 0
    );

    // Delay that resolves via a tracked timeout so stopSimulation can cancel it.
    function simDelay(ms) {
        return new Promise((resolve) => {
            const id = setTimeout(() => {
                simTimeouts = simTimeouts.filter(t => t !== id);
                resolve();
            }, ms);
            simTimeouts.push(id);
        });
    }

    function clearSimTimeouts() {
        for (const id of simTimeouts) clearTimeout(id);
        simTimeouts = [];
    }

    function endSimulation(message) {
        clearSimTimeouts();
        simulating = false;
        simActiveNodeId = null;
        simActiveEdgeId = null;
        if (message) showFlowMessage(message, true);
    }

    function stopSimulation() {
        if (!simulating) return;
        // Clearing the timeouts leaves any pending simDelay promise unresolved,
        // which abandons the running simulation loop.
        endSimulation();
        showFlowMessage('Simulation stopped');
    }

    async function startSimulation() {
        if (simulating || !canSimulate) return;
        const start = nodes.find(n => n.type === 'input');
        if (!start) return;
        simulating = true;
        simActiveNodeId = start.id;
        simActiveEdgeId = null;

        // Loop forever until stopped
        while (simulating) {
            const MAX_STEPS = 50;
            let current = start;
            for (let step = 0; step < MAX_STEPS; step++) {
                if (!simulating) return; // stopped mid-walk
                if (current.type === 'output') {
                    await simDelay(600);
                    if (!simulating) return;
                    // Restart: brief pause then loop again
                    simActiveNodeId = start.id;
                    simActiveEdgeId = null;
                    await simDelay(400);
                    break;
                }
                const outgoing = edges.filter(ed => ed.from === current.id);
                if (outgoing.length === 0) {
                    await simDelay(600);
                    if (!simulating) return;
                    simActiveNodeId = start.id;
                    simActiveEdgeId = null;
                    await simDelay(400);
                    break;
                }
                // Decision nodes flip a coin; other nodes follow their first edge.
                const edge = current.type === 'decision'
                    ? outgoing[Math.floor(Math.random() * outgoing.length)]
                    : outgoing[0];
                await simDelay(800);
                if (!simulating) return;
                simActiveEdgeId = edge.id;
                await simDelay(800);
                if (!simulating) return;
                const next = nodes.find(n => n.id === edge.to);
                if (!next) {
                    simActiveNodeId = start.id;
                    simActiveEdgeId = null;
                    await simDelay(400);
                    break;
                }
                simActiveNodeId = next.id;
                current = next;
            }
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

    function onSurfaceKeydown(e) {
        if (e.key === 'Escape' && armedType) {
            armedType = null;
            return;
        }
        if (e.key !== 'Delete' && e.key !== 'Backspace') return;
        if (renamingId || editingInstructionId) return;
        if (selectedEdgeId) {
            e.preventDefault();
            deleteEdge(selectedEdgeId);
        } else if (selectedNodeId) {
            e.preventDefault();
            deleteNode(selectedNodeId);
        }
    }

    function onSurfacePointerDown(e) {
        // Empty-space click: the target is the surface/background itself.
        // Nodes, edge hit-lines, the ✕ delete button, and the label picker
        // stop propagation, but guard anyway so their children never count
        // as an empty-canvas click.
        const t = e.target;
        if (!(t instanceof Element)) return;
        if (t.closest('.node, .edge-label-picker, .edge-drop-picker, .edge-label, .edge-delete, .edge-hit, .instruction-editor')) return;
        if (armedType) {
            // Placement takes precedence over deselect: drop the node where clicked.
            const p = toCanvasCoords(e);
            placeNode(armedType, p.x, p.y);
            return;
        }
        // Clicking empty canvas closes the instruction editor (saving the draft).
        if (editingInstructionId) commitInstruction();
        selectedNodeId = null;
        selectedEdgeId = null;
        edgeDropPicker = null;
        if (e.button === 0) startPan(e);
    }

    // ---- click-and-drag panning ----

    // Pan the scroll container from an empty-space left-press. A small
    // movement threshold keeps accidental jitter from starting a pan.
    function startPan(e) {
        const startX = e.clientX;
        const startY = e.clientY;
        const startScrollLeft = surfaceEl.scrollLeft;
        const startScrollTop = surfaceEl.scrollTop;
        let active = false;
        const onMove = (ev) => {
            const dx = ev.clientX - startX;
            const dy = ev.clientY - startY;
            if (!active) {
                if (Math.abs(dx) + Math.abs(dy) < 4) return;
                active = true;
                panning = true;
            }
            // Inverted: dragging right scrolls the view left.
            surfaceEl.scrollLeft = startScrollLeft - dx;
            surfaceEl.scrollTop = startScrollTop - dy;
        };
        const onUp = () => {
            window.removeEventListener('pointermove', onMove);
            window.removeEventListener('pointerup', onUp);
            panning = false;
        };
        window.addEventListener('pointermove', onMove);
        window.addEventListener('pointerup', onUp);
    }
</script>

<svelte:window onkeydown={onSurfaceKeydown} />

<div class="canvas-root">
    <div class="canvas-titlebar">
        <span class="canvas-title">Agent Canvas</span>
        <button class="canvas-close" onclick={requestClose} title="Close canvas">✕</button>
    </div>
    <div class="canvas-body">
    <div
        class="canvas-surface"
        class:placing={armedType}
        class:panning
        class:dropping={dragDepth > 0}
        bind:this={surfaceEl}
        onpointerdown={onSurfacePointerDown}
        ondragover={onDragOver}
        ondragenter={onDragEnter}
        ondragleave={onDragLeave}
        ondrop={onDrop}
        onwheel={onSurfaceWheel}
        tabindex="-1"
    >
        <div class="canvas-inner" style="width: {CANVAS_W * zoom}px; height: {CANVAS_H * zoom}px;">
            <div class="canvas-zoom-layer" style="transform: scale({zoom});">
            <svg class="canvas-svg" width={CANVAS_W} height={CANVAS_H}>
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
                </defs>
                {#each edges as edge (edge.id)}
                    {@const geo = edgeGeometry(edge)}
                    {@const lbl = edgeLabel(edge)}
                    {#if geo}
                        <line
                            class="edge-hit"
                            x1={geo.x1} y1={geo.y1} x2={geo.x2} y2={geo.y2}
                            onpointerdown={(e) => { e.stopPropagation(); selectedEdgeId = edge.id; selectedNodeId = null; }}
                        />
                        <line
                            class="edge"
                            class:selected={selectedEdgeId === edge.id}
                            class:sim-edge-active={simActiveEdgeId === edge.id}
                            class:edge-yes={lbl === 'yes'}
                            class:edge-no={lbl === 'no'}
                            x1={geo.x1} y1={geo.y1} x2={geo.x2} y2={geo.y2}
                            markerEnd={selectedEdgeId === edge.id
                                ? 'url(#arrowhead-selected)'
                                : lbl === 'yes' ? 'url(#arrowhead-yes)'
                                : lbl === 'no' ? 'url(#arrowhead-no)'
                                : 'url(#arrowhead)'}
                        />
                        {#if lbl}
                            {@const mx = (geo.x1 + geo.x2) / 2}
                            {@const my = (geo.y1 + geo.y2) / 2}
                            <g class="edge-label" class:edge-label-yes={lbl === 'yes'} class:edge-label-no={lbl === 'no'}>
                                <rect x={mx - 16} y={my - 9} width="32" height="18" rx="4" />
                                <text x={mx} y={my} text-anchor="middle" dy="4">{lbl === 'yes' ? 'Yes' : 'No'}</text>
                            </g>
                        {/if}
                        {#if selectedEdgeId === edge.id}
                            <g
                                class="edge-delete"
                                transform="translate({(geo.x1 + geo.x2) / 2}, {lbl ? (geo.y1 + geo.y2) / 2 - 26 : (geo.y1 + geo.y2) / 2})"
                                onclick={(e) => { e.stopPropagation(); deleteEdge(edge.id); }}
                            >
                                <circle r="9" />
                                <text text-anchor="middle" dy="3.5">✕</text>
                            </g>
                        {/if}
                    {/if}
                {/each}
                {#if pendingEdge}
                    {@const from = nodes.find(n => n.id === pendingEdge.fromId)}
                    {#if from}
                        {@const c = nodeCenter(from)}
                        <line class="edge pending" x1={c.x} y1={c.y} x2={pendingEdge.x} y2={pendingEdge.y} markerEnd="url(#arrowhead)" />
                    {/if}
                {/if}
                {#if vGuideX !== null}
                    <line class="snap-guide" x1={vGuideX} y1={0} x2={vGuideX} y2={CANVAS_H} />
                {/if}
                {#if hGuideY !== null}
                    <line class="snap-guide" x1={0} y1={hGuideY} x2={CANVAS_W} y2={hGuideY} />
                {/if}
            </svg>

            {#each nodes as node (node.id)}
                {@const runStatus = nodeRunStatus(node.id)}
                {@const nw = node.type === 'review' ? 160 : NODE_W}
                {@const nh = node.type === 'review' ? 88 : NODE_H}
                <div
                    class={['node', `node-${node.type}`, selectedNodeId === node.id ? 'selected' : '', runStatus ? `run-${runStatus}` : '', simActiveNodeId === node.id ? 'sim-active' : '', validationBadNodeIds.includes(node.id) ? 'validation-error' : ''].join(' ')}
                    data-node-id={node.id}
                    style="left: {node.x}px; top: {node.y}px; width: {nw}px; height: {nh}px;"
                    onpointerdown={(e) => startNodeDrag(e, node)}
                    ondblclick={() => startRename(node)}
                >
                    {#if renamingId === node.id}
                        <input
                            class="rename-input"
                            bind:value={renameValue}
                            onkeydown={(e) => onRenameKeydown(e, node)}
                            onblur={commitRename}
                            autofocus
                        />
                    {:else}
                        <span class="node-label">{node.label}</span>
                    {/if}
                    {#if node.type === 'step'}
                        <div
                            class="node-agent-toggle"
                            onpointerdown={(e) => e.stopPropagation()}
                        >
                            <button
                                class="agent-opt"
                                class:active={(node.agent || 'main') === 'main'}
                                title="Main Agent"
                                onclick={(e) => { e.stopPropagation(); setNodeAgent(node, 'main'); }}
                            >Main</button>
                            <button
                                class="agent-opt"
                                class:active={(node.agent || 'main') === 'subagent'}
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
                                    <option value={s.name}>{s.name}</option>
                                {/each}
                            </select>
                        {/if}
                    {:else if node.type === 'review'}
                        <div class="node-agent-toggle" aria-hidden="true">
                            <span class="agent-opt active">Main</span>
                        </div>
                        <button
                            class="node-loop-btn"
                            class:active={node.loop_on_fail !== false}
                            title={node.loop_on_fail !== false ? 'On failure: loop back to previous step (click to disable)' : 'On failure: continue to next node (click to enable loop)'}
                            onpointerdown={(e) => e.stopPropagation()}
                            onclick={(e) => { e.stopPropagation(); setNodeLoop(node); }}
                        >{node.loop_on_fail !== false ? '↩ Loop' : '→ Continue'}</button>
                    {:else if node.type === 'input' || node.type === 'output' || node.type === 'decision'}
                        <div class="node-agent-toggle" aria-hidden="true">
                            <span class="agent-opt active">Main</span>
                        </div>
                    {/if}
                    {#if true}
                        <button
                            class="node-instruction"
                            class:has-instruction={!!(node.instruction && node.instruction.trim())}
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
                    <span
                        class="connector"
                        title="Drag to another shape to connect"
                        onpointerdown={(e) => startEdgeDrag(e, node)}
                    ></span>
                </div>
            {/each}

            {#if editingInstructionId}
                {@const instrNode = nodes.find(n => n.id === editingInstructionId)}
                {#if instrNode}
                    <div
                        class="instruction-editor"
                        style="left: {instrNode.x + NODE_W + 10}px; top: {instrNode.y}px;"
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
                                autofocus
                            ></textarea>
                        {/if}
                        <div class="instruction-editor-buttons">
                            <button
                                class="label-btn"
                                class:active={showSystemPrompt}
                                onclick={() => showSystemPrompt = !showSystemPrompt}
                            >{showSystemPrompt ? '✎ Back' : '👁 System prompt'}</button>
                            <button class="label-btn label-yes active" onclick={commitInstruction}>✓ Done</button>
                        </div>
                    </div>
                {/if}
            {/if}

            {#if edgeDropPicker}
                <div
                    class="edge-drop-picker"
                    style="left: {edgeDropPicker.x}px; top: {edgeDropPicker.y}px;"
                    onpointerdown={(e) => e.stopPropagation()}
                    ondblclick={(e) => e.stopPropagation()}
                >
                    <div class="edge-drop-picker-title">Add connected node</div>
                    {#each PALETTE.filter(p => p.type !== 'input') as item}
                        <button
                            class="edge-drop-option"
                            class:shape-input={item.type === 'input'}
                            class:shape-step={item.type === 'step'}
                            class:shape-decision={item.type === 'decision'}
                            class:shape-review={item.type === 'review'}
                            class:shape-output={item.type === 'output'}
                            title={item.title}
                            onclick={() => placeFromEdgeDrop(item.type)}
                        >{item.label}</button>
                    {/each}
                </div>
            {/if}

            {#if selectedEdgeId}
                {@const selEdge = edges.find(ed => ed.id === selectedEdgeId)}
                {@const selGeo = selEdge ? edgeGeometry(selEdge) : null}
                {#if selEdge && selGeo}
                    <div
                        class="edge-label-picker"
                        style="left: {(selGeo.x1 + selGeo.x2) / 2 + 18}px; top: {(selGeo.y1 + selGeo.y2) / 2 + 14}px;"
                        onpointerdown={(e) => e.stopPropagation()}
                    >
                        <button class="label-btn label-yes" class:active={edgeLabel(selEdge) === 'yes'} onclick={() => setEdgeLabel(selEdge.id, 'yes')}>Yes</button>
                        <button class="label-btn label-no" class:active={edgeLabel(selEdge) === 'no'} onclick={() => setEdgeLabel(selEdge.id, 'no')}>No</button>
                        <button class="label-btn label-clear" disabled={!edgeLabel(selEdge)} onclick={() => setEdgeLabel(selEdge.id, null)}>Clear</button>
                    </div>
                {/if}
            {/if}
            </div>
        </div>
    </div>

    <div class="canvas-overlay">
        <div class="canvas-toolbar canvas-toolbar-top">
            <div class="palette">
                {#each PALETTE as item}
                    <button
                        class="palette-btn"
                        class:armed={armedType === item.type}
                        onclick={() => armPalette(item.type)}
                        title={armedType === item.type ? 'Click on the canvas to place (Esc to cancel)' : item.title}
                    >
                        {#if item.type === 'input'}<span class="shape-icon hexagon"></span>
                        {:else if item.type === 'decision'}<span class="shape-icon diamond"></span>
                        {:else if item.type === 'review'}<span class="shape-icon shield"></span>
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
                <select
                    class="flow-select"
                    value={activeFlowId || NEW_FLOW_ID}
                    onchange={(e) => selectFlow(e.currentTarget.value)}
                    title="Switch flow"
                >
                    <option value={NEW_FLOW_ID}>New Flow</option>
                    {#each flows as flow (flow.id)}
                        <option value={flow.id}>{flow.name}</option>
                    {/each}
                </select>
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
                        onclick={deleteActiveFlow}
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
                </div>
            </div>
        </div>
        {#if flowMessage}
            <div class="canvas-pill flow-message" class:msg-ok={flowMessageOk === true} class:msg-err={flowMessageOk === false}>{flowMessage}</div>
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

    {#if validationErrors.length > 0}
        <div class="validation-panel">
            <div class="run-panel-header">
                <span class="validation-panel-title">Flow validation failed</span>
                <button class="run-panel-close" onclick={clearValidation} title="Dismiss">✕</button>
            </div>
            <div class="validation-panel-list">
                {#each validationErrors as err (err)}
                    <div class="validation-panel-item">{err}</div>
                {/each}
            </div>
        </div>
    {/if}

    {#if runPanelOpen && (running || runSteps.length > 0)}
        <div class="run-panel">
            <div class="run-panel-header">
                <span class="run-panel-title">{running ? 'Running flow' : runDone ? 'Flow complete' : runError ? 'Flow failed' : 'Flow run'}</span>
                <button class="run-panel-close" onclick={closeRunPanel} title="Close panel">✕</button>
            </div>
            <div class="run-panel-steps">
                {#each runSteps as step (step.nodeId)}
                    <div class="run-step" class:run-step-error={step.status === 'error'}>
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
            <div class="flow-bubble" role="dialog">
                <label class="flow-bubble-label">Unsaved flow</label>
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

    {#if saveBubbleOpen}
        <!-- svelte-ignore a11y_click_events_have_key_events -->
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <div class="flow-bubble-backdrop" onkeydown={onBubbleKeydown}>
            <div class="flow-bubble" role="dialog" onclick={(e) => e.stopPropagation()}>
                <label class="flow-bubble-label">Save as new flow</label>
                <input
                    class="flow-bubble-input"
                    bind:value={saveBubbleName}
                    onkeydown={onBubbleKeydown}
                    placeholder="Flow name"
                    autofocus
                />
                <div class="flow-bubble-buttons">
                    <button class="label-btn" onclick={() => saveBubbleOpen = false}>Cancel</button>
                    <button class="label-btn label-yes active" onclick={confirmSaveBubble}>Create</button>
                </div>
            </div>
        </div>
    {/if}
    </div>
</div>

<style>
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

    .canvas-toolbar-top {
        /* top row: palette + zoom */
    }

    .canvas-toolbar-bottom {
        /* bottom row: flow picker + actions */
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
        color-scheme: dark;
        box-sizing: border-box;
        appearance: none;
        -webkit-appearance: none;
        background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='10' height='6'%3E%3Cpath d='M0 0l5 6 5-6z' fill='%23999'/%3E%3C/svg%3E");
        background-repeat: no-repeat;
        background-position: right 8px center;
        padding-right: 24px;
        cursor: pointer;
    }

    .flow-select:hover {
        border-color: var(--accent);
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
        background: var(--accent);
        clip-path: polygon(25% 0, 75% 0, 100% 50%, 75% 100%, 25% 100%, 0 50%);
    }
    .shape-icon.shield {
        border: none;
        width: 10px;
        height: 10px;
        background: var(--accent);
        clip-path: polygon(50% 0, 100% 25%, 100% 70%, 50% 100%, 0 70%, 0 25%);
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
        overflow: auto;
        outline: none;
        cursor: grab;
    }

    .canvas-surface.panning {
        cursor: grabbing;
    }

    .canvas-surface.placing {
        cursor: crosshair;
    }

    .canvas-inner {
        position: relative;
        overflow: hidden;
        background-image:
            linear-gradient(var(--border) 1px, transparent 1px),
            linear-gradient(90deg, var(--border) 1px, transparent 1px);
        background-size: 24px 24px;
        background-color: var(--bg);
    }

    /* Scaled content layer: nodes, edges, and guides all live inside so
       they zoom together. Origin is top-left so the scroll offset controls pan. */
    .canvas-zoom-layer {
        position: absolute;
        top: 0;
        left: 0;
        width: 2400px;
        height: 1600px;
        transform-origin: 0 0;
    }

    .canvas-svg {
        position: absolute;
        inset: 0;
        pointer-events: none;
    }

    .canvas-svg line {
        pointer-events: auto;
    }

    .canvas-svg .edge-delete {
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

    .shape-decision::before {
        clip-path: polygon(50% 0, 100% 50%, 50% 100%, 0 50%);
    }

    .shape-review::before {
        clip-path: polygon(50% 0, 78% 10%, 78% 88%, 50% 100%, 22% 88%, 22% 10%);
        background: #e0af68;
    }

    .shape-output::before { border-radius: 50%; }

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

    .edge-delete {
        cursor: pointer;
    }

    .edge-delete circle {
        fill: var(--bg-tertiary);
        stroke: var(--accent);
    }

    .edge-delete text {
        fill: var(--text);
        font-size: 10px;
        user-select: none;
    }

    .node {
        position: absolute;
        display: flex;
        flex-direction: column;
        align-items: center;
        justify-content: center;
        background: var(--bg-tertiary);
        border: 1.5px solid var(--border);
        border-radius: 6px;
        cursor: grab;
        user-select: none;
        touch-action: none;
    }

    .node:active {
        cursor: grabbing;
    }

    .node.selected {
        border-color: var(--accent);
        box-shadow: 0 0 0 2px color-mix(in srgb, var(--accent) 25%, transparent);
    }

    /* Execution feedback: pulsing glow while a node runs, green tint when done. */
    .node.run-running {
        animation: node-run-pulse 1.2s ease-in-out infinite;
    }

    .node.run-done {
        border-color: var(--success);
        box-shadow: 0 0 0 2px color-mix(in srgb, var(--success) 25%, transparent);
    }

    .node.run-error {
        border-color: var(--error);
        box-shadow: 0 0 0 2px color-mix(in srgb, var(--error) 25%, transparent);
    }

    @keyframes node-run-pulse {
        0%, 100% {
            box-shadow: 0 0 0 2px color-mix(in srgb, var(--accent) 20%, transparent);
        }
        50% {
            box-shadow: 0 0 10px 4px color-mix(in srgb, var(--accent) 55%, transparent);
        }
    }

    /* Simulation feedback: pulsing warning-yellow glow on the active node. */
    .node.sim-active {
        animation: node-sim-pulse 1.2s ease-in-out infinite;
    }

    @keyframes node-sim-pulse {
        0%, 100% {
            box-shadow: 0 0 0 2px color-mix(in srgb, var(--warning) 25%, transparent);
        }
        50% {
            box-shadow: 0 0 10px 4px color-mix(in srgb, var(--warning) 60%, transparent);
        }
    }

    /* The glow lives on ::before for clipped shapes so the diamond/triangle
       highlight follows the shape instead of the bounding box. */
    .node-input.sim-active::before,
    .node-decision.sim-active::before {
        animation: node-sim-pulse-before 1.2s ease-in-out infinite;
    }

    @keyframes node-sim-pulse-before {
        0%, 100% {
            filter: drop-shadow(0 0 2px color-mix(in srgb, var(--warning) 45%, transparent));
        }
        50% {
            filter: drop-shadow(0 0 7px color-mix(in srgb, var(--warning) 85%, transparent));
        }
    }

    /* Shape is drawn on ::before so clip-path doesn't clip the ✕ delete button. */
    .node-input {
        border: none;
        background: transparent;
        border-radius: 0;
    }

    .node-input::before {
        content: '';
        position: absolute;
        inset: 0;
        clip-path: polygon(25% 0, 75% 0, 100% 50%, 75% 100%, 25% 100%, 0 50%);
        background: color-mix(in srgb, var(--accent) 20%, var(--bg-tertiary));
        pointer-events: none;
    }

    .node-input.selected {
        box-shadow: none;
    }

    .node-input.selected::before {
        background: color-mix(in srgb, var(--accent) 35%, var(--bg-tertiary));
    }

    /* Nudge ✕ onto the triangle's right edge instead of the empty top-right corner. */
    .node-input .node-delete {
        top: 4px;
        right: 4px;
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

    .node-decision {
        border: none;
        background: transparent;
        border-radius: 0;
    }

    .node-decision::before {
        content: '';
        position: absolute;
        inset: 0;
        clip-path: polygon(50% 0, 100% 50%, 50% 100%, 0 50%);
        background: color-mix(in srgb, var(--warning) 20%, var(--bg-tertiary));
        pointer-events: none;
    }

    .node-decision.selected {
        box-shadow: none;
    }

    .node-decision.selected::before {
        background: color-mix(in srgb, var(--warning) 35%, var(--bg-tertiary));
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
        margin-left: -40px;
    }

    .node-review {
        border: none;
        background: transparent;
        border-radius: 0;
    }

    .node-review::before {
        content: '';
        position: absolute;
        inset: 0;
        clip-path: polygon(50% 0, 78% 10%, 78% 88%, 50% 100%, 22% 88%, 22% 10%);
        background: color-mix(in srgb, #e0af68 20%, var(--bg-tertiary));
        pointer-events: none;
    }

    .node-review.selected {
        box-shadow: none;
    }

    .node-review.selected::before {
        background: color-mix(in srgb, #e0af68 35%, var(--bg-tertiary));
    }

    .node-review .node-delete {
        top: 4px;
        right: 4px;
        z-index: 2;
    }

    .node-review .node-label {
        font-size: 11px;
    }

    .node-review .node-instruction {
        top: 10px;
        left: 50%;
        transform: translateX(-50%);
        margin-left: -34px;
    }

    .node-output {
        border-radius: 28px;
        background: color-mix(in srgb, var(--success) 15%, var(--bg-tertiary));
    }

    .node-output .node-instruction {
        top: 50%;
        left: 4px;
        transform: translateY(-50%);
    }

    .node-label {
        font-size: 12px;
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

    /* Compact agent-type picker inside step nodes. */
    .node-agent-toggle {
        position: relative;
        z-index: 1;
        margin-top: 3px;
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
        margin-top: 2px;
        background: color-mix(in srgb, #e0af68 18%, var(--bg-secondary));
        border: 1px solid color-mix(in srgb, #e0af68 40%, var(--border));
        border-radius: 3px;
        color: #e0af68;
        font-size: 9px;
        font-weight: 600;
        font-family: inherit;
        padding: 1px 6px;
        cursor: default;
        outline: none;
    }

    /* Compact server picker shown on subagent step nodes. */
    .node-server-select {
        position: relative;
        z-index: 1;
        margin-top: 2px;
        width: calc(100% - 12px);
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
        background: var(--bg);
        border: 1px solid var(--accent);
        border-radius: 3px;
        color: var(--text);
        font-size: 12px;
        font-family: inherit;
        text-align: center;
        padding: 2px 4px;
        outline: none;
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
        background: var(--bg-tertiary);
        border: 1px solid var(--border);
        border-radius: 50%;
        color: var(--text-muted);
        font-size: 8px;
        cursor: pointer;
        padding: 0;
        line-height: 1;
    }

    .node:hover .node-delete,
    .node.selected .node-delete {
        display: flex;
    }

    .node-delete:hover {
        color: var(--error);
        border-color: var(--error);
    }

    .connector {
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
    }

    .node:hover .connector,
    .node.selected .connector {
        opacity: 1;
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
        background: var(--bg-secondary);
        border: 1px solid var(--text-muted);
        border-radius: 4px;
        color: var(--text-muted);
        font-size: 10px;
        line-height: 1;
        padding: 0;
        cursor: pointer;
        z-index: 2;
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

    .node-option-row label {
        font-size: 11px;
        color: var(--text-muted);
        min-width: 60px;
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

    .validation-panel {
        position: absolute;
        right: 12px;
        bottom: 12px;
        width: 320px;
        max-height: 45%;
        display: flex;
        flex-direction: column;
        gap: 6px;
        background: color-mix(in srgb, var(--bg-secondary) 88%, transparent);
        -webkit-backdrop-filter: blur(8px);
        backdrop-filter: blur(8px);
        border: 1px solid color-mix(in srgb, var(--error) 55%, var(--border));
        border-radius: 8px;
        padding: 8px 10px;
        box-shadow: 0 6px 20px rgba(0, 0, 0, 0.35);
        z-index: 26;
        pointer-events: auto;
        cursor: default;
    }

    .validation-panel-title {
        font-size: 10px;
        font-weight: 600;
        color: var(--error);
        text-transform: uppercase;
        letter-spacing: 0.5px;
    }

    .validation-panel-list {
        display: flex;
        flex-direction: column;
        gap: 4px;
        overflow-y: auto;
        min-height: 0;
    }

    .validation-panel-item {
        font-size: 11px;
        color: var(--error);
        word-break: break-word;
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