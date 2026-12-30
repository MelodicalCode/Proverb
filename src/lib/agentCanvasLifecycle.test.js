import test from 'node:test';
import assert from 'node:assert/strict';
import { createCanvasTaskScope, createSaveQueue } from './agentCanvasLifecycle.js';
import { simulateFlowPass } from './flowSimulation.js';
import { readFile } from 'node:fs/promises';
import vm from 'node:vm';

// Exercise the component's actual handlers without a DOM renderer. Runes are
// identities here; these tests cover async ownership, not reactive rendering.
async function canvasHarness() {
    const source = await readFile(new URL('./components/AgentCanvas.svelte', import.meta.url), 'utf8');
    const script = source.split('<script>')[1].split('</script>')[0]
        .replace(/^\s*import .*;$/gm, '')
        .replace('export async function requestClose', 'async function requestClose');
    /** @type {Array<() => void>} */
    const destroy = [];
    let closed = false;
    const api = {
        listFlows: async () => [],
        getActiveFlowId: async () => null,
        listServers: async () => [],
        getCustomServerConfig: async () => [],
        listToolDefinitions: async () => [],
        setActiveFlow: async () => {},
        saveFlow: async () => {},
        createFlow: async () => ({ id: 'copy', name: 'Copy' }),
        loadFlow: async (/** @type {string} */ id) => ({ nodes: [{ id, type: 'input' }], edges: [] }),
    };
    const context = vm.createContext({
        api, createSaveQueue, createCanvasTaskScope, simulateFlowPass,
        $state: (/** @type {unknown} */ value) => value,
        $derived: () => true,
        $effect: () => {},
        $props: () => ({ onClose: () => { closed = true; } }),
        onDestroy: (/** @type {() => void} */ fn) => destroy.push(fn),
        tick: () => Promise.resolve(),
        window: { addEventListener() {}, removeEventListener() {} },
        setTimeout, clearTimeout, console: { error() {} },
        cancelAnimationFrame() {},
        // The component subscribes to backend events at mount; stub the
        // listener so the harness does not need a real Tauri event bridge.
        listen: async () => () => {},
    });
    const canvas = vm.runInContext(`${script}\n({
        loadFlowIntoCanvas, selectFlow, requestClose, confirmSaveBubble, saveAsAndClose, startSimulation,
        state: () => ({ owner: loadedFlowId, active: activeFlowId, nodes, unsavedPromptOpen, simulating, flowMessage }),
        seed: (id) => { activeFlowId = loadedFlowId = id; nodes = [{ id: 'start', type: 'input' }]; edges = []; }
    })`, context);
    // Finish the mount's initial load before seeding the test graph.
    for (let i = 0; i < 12; i++) await Promise.resolve();
    return { api, canvas, closed: () => closed, destroy: () => destroy.forEach(fn => fn()) };
}

function deferred() {
    /** @type {() => void} */
    let resolve = () => {};
    const promise = new Promise(done => { resolve = () => done(undefined); });
    return { promise, resolve };
}

test('late loads and late failures cannot change the current graph or ownership', async () => {
    for (const fails of [false, true]) {
        const scope = createCanvasTaskScope();
        const b = deferred();
        let owner = 'A';
        let graph = 'A graph';
        /** @param {string} id @param {Promise<void>} wait */
        async function load(id, wait) {
            const generation = scope.begin();
            try {
                await wait;
                if (id === 'B' && fails) throw new Error('late B failure');
                if (!scope.current(generation)) return;
                graph = `${id} graph`;
                owner = id;
            } catch {
                if (scope.current(generation)) owner = '';
            }
        }
        const late = load('B', b.promise);
        await load('C', Promise.resolve());
        b.resolve();
        await late;
        assert.equal(owner, 'C');
        assert.equal(graph, 'C graph');
    }
});

test('failed saves reject transition callers without poisoning the next queued save', async () => {
    for (const action of ['close', 'save as', 'switch']) {
        /** @type {unknown[]} */
        const errors = [];
        const queue = createSaveQueue(error => { errors.push(error); });
        const failure = new Error(`${action} write failed`);
        let transitioned = false;
        const result = queue.enqueue(async () => { throw failure; });
        const transition = result.then(() => { transitioned = true; });
        const next = queue.enqueue(async () => 'saved');
        await assert.rejects(transition, failure);
        assert.equal(transitioned, false);
        assert.equal(await next, 'saved');
        assert.deepEqual(errors, [failure]);
    }
});

test('queued writes remain serialized while a caller awaits its own result', async () => {
    const queue = createSaveQueue(() => {});
    const gate = deferred();
    /** @type {string[]} */
    const writes = [];
    const first = queue.enqueue(async () => { writes.push('first'); await gate.promise; });
    const second = queue.enqueue(async () => { writes.push('second'); });
    await Promise.resolve();
    assert.deepEqual(writes, ['first']);
    gate.resolve();
    await Promise.all([first, second]);
    assert.deepEqual(writes, ['first', 'second']);
});

test('unmount cancels parallel simulation waits and settles every coroutine', async () => {
    const scope = createCanvasTaskScope();
    const generation = scope.begin();
    const frames = [];
    const simulation = simulateFlowPass({
        nodes: [{ id: 'start', type: 'input' }, { id: 'a', type: 'output' }, { id: 'b', type: 'output' }],
        edges: [{ id: 'a', from: 'start', to: 'a' }, { id: 'b', from: 'start', to: 'b' }],
        delay: (/** @type {number} */ ms) => scope.delay(ms, generation),
        isRunning: () => scope.current(generation),
        onUpdate: (/** @type {unknown} */ frame) => { frames.push(frame); },
    });
    const parallelWait = scope.delay(60_000, generation);
    const count = frames.length;
    scope.dispose();
    await Promise.all([simulation, parallelWait]);
    assert.equal(frames.length, count);
    assert.equal(scope.current(generation), false);
    assert.equal(scope.current(scope.begin()), false);
});

test('stop and immediate restart never revive an old simulation continuation', async () => {
    const scope = createCanvasTaskScope();
    const old = scope.begin();
    let staleUpdate = false;
    const pending = scope.delay(60_000, old).then(() => {
        if (scope.current(old)) staleUpdate = true;
    });
    const latest = scope.begin();
    await pending;
    assert.equal(staleUpdate, false);
    assert.equal(scope.current(latest), true);
    scope.dispose();
});

test('component ignores late B graph and failure after C becomes the owner', async () => {
    for (const fails of [false, true]) {
        const h = await canvasHarness();
        const gate = deferred();
        const original = h.api.loadFlow;
        h.api.loadFlow = async id => {
            if (id === 'B') {
                await gate.promise;
                if (fails) throw new Error('late B failure');
            }
            return original(id);
        };
        h.canvas.seed('A');
        const late = h.canvas.selectFlow('B');
        for (let i = 0; i < 12; i++) await Promise.resolve();
        await h.canvas.selectFlow('C');
        gate.resolve();
        await late;
        assert.equal(h.canvas.state().owner, 'C');
        assert.equal(h.canvas.state().nodes[0].id, 'C');
        h.destroy();
    }
});

test('component close, save-as and switch keep the graph when persistence fails, then retry', async () => {
    const h = await canvasHarness();
    h.canvas.seed('A');
    h.api.saveFlow = async () => { throw new Error('disk full'); };
    await h.canvas.requestClose();
    assert.equal(h.closed(), false);
    await h.canvas.selectFlow('B');
    assert.equal(h.canvas.state().active, 'A');
    await h.canvas.confirmSaveBubble();
    assert.equal(h.canvas.state().owner, 'A');
    await h.canvas.saveAsAndClose();
    assert.equal(h.canvas.state().owner, 'A');
    assert.equal(h.closed(), false);
    h.api.saveFlow = async () => {};
    await h.canvas.requestClose();
    assert.equal(h.closed(), true);
    h.destroy();
});

test('every modal dismissal uses the exported guard, and New Flow stays open', async () => {
    const h = await canvasHarness();
    h.canvas.seed('__new__');
    await h.canvas.requestClose();
    assert.equal(h.closed(), false);
    assert.equal(h.canvas.state().unsavedPromptOpen, true);
    const page = await readFile(new URL('../routes/+page.svelte', import.meta.url), 'utf8');
    assert.match(page, /canvas-overlay[^\n]+onclick=\{\(\) => canvas\?\.requestClose\(\)\}/);
    assert.match(page, /if \(canvasOpen\) void canvas\?\.requestClose\(\)/);
    assert.match(page, /<AgentCanvas bind:this=\{canvas\}/);
    h.destroy();
});

test('component unmount stops an active simulation and releases its coroutine', async () => {
    const h = await canvasHarness();
    h.canvas.seed('A');
    const simulation = h.canvas.startSimulation();
    assert.equal(h.canvas.state().simulating, true);
    h.destroy();
    await simulation;
    assert.equal(h.canvas.state().simulating, false);
});

test('component close waits for the final flush before dismissing', async () => {
    const h = await canvasHarness();
    const gate = deferred();
    h.canvas.seed('A');
    h.api.saveFlow = () => gate.promise;
    const closing = h.canvas.requestClose();
    await Promise.resolve();
    assert.equal(h.closed(), false);
    gate.resolve();
    await closing;
    assert.equal(h.closed(), true);
    h.destroy();
});
