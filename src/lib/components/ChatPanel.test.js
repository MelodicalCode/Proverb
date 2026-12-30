import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { readFileSync } from 'node:fs';
import { compile } from 'svelte/compiler';
import { updatePendingPrompts, removePendingPrompt } from '../flowPrompts.js';

const source = readFileSync(new URL('./ChatPanel.svelte', import.meta.url), 'utf8');
const script = source.slice(source.indexOf('    let input ='), source.indexOf('</script>'));

function deferred() {
    /** @type {(value?: unknown) => void} */
    let resolve = () => {};
    const promise = new Promise(r => { resolve = r; });
    return { promise, resolve };
}

/** @param {Record<string, (...args: any[]) => any>} overrides */
function harness(overrides = {}) {
    const events = new Map();
    /** @type {any[][]} */
    const calls = [];
    const api = new Proxy(overrides, {
        get(target, key) {
            if (typeof key === 'string' && key in target) return target[key];
            return async (/** @type {any[]} */ ...args) => {
                calls.push([key, ...args]);
                if (key === 'createSession') return { id: 'new', title: 'New Chat' };
                if (key === 'getSessionMessages' || key === 'listSessions') return [];
                if (key === 'getAgentCanvasSettings') return {};
                return null;
            };
        },
    });
    const context = vm.createContext({
        $state: (/** @type {any} */ value) => value, $derived: (/** @type {any} */ value) => value, $effect: () => {},
        api, app: { chatTps: [] }, console: { ...console, error: () => {} }, setTimeout, clearTimeout,
        requestAnimationFrame: () => {}, onMount: () => {}, onDestroy: () => {},
        updatePendingPrompts, removePendingPrompt,
        listen: async (/** @type {string} */ name, /** @type {(event: any) => void} */ callback) => {
            events.set(name, callback);
            return () => { calls.push(['detach', name]); events.delete(name); };
        },
    });
    vm.runInContext(script, context);
    return {
        events, calls,
        /** @param {string} code */
        eval: code => vm.runInContext(code, context),
        /** @param {string} name @param {unknown} value */
        set(name, value) { context.value = value; vm.runInContext(`${name} = value`, context); },
    };
}

/** @param {() => boolean} predicate */
async function until(predicate) {
    for (let i = 0; i < 100 && !predicate(); i++) await Promise.resolve();
    assert.ok(predicate(), 'async operation reached the expected checkpoint');
}

test('ChatPanel compiles', () => {
    assert.doesNotThrow(() => compile(source, { filename: 'ChatPanel.svelte', generate: 'client' }));
});

for (const action of ["switchTab({id: 'b'})", 'newChat()', "closeTab('a')"]) {
    test(`${action} cancels before detaching and waits for dispatch completion`, async () => {
        const response = deferred();
        let stopped = false;
        const h = harness({
            sendMessage: () => response.promise,
            stopChat: async () => { stopped = true; },
        });
        h.eval("session = {id: 'a'}; activeTabId = 'a'; defaultServer = 'server'; chatTabs = [{id:'a'}, {id:'b'}]");
        const run = h.eval("dispatchMessage('hello')");
        await until(() => h.eval('activeDispatch?.started'));
        h.eval("toolApprovals=[{id:'approval-one'}, {id:'approval-two'}]; planQuestionRequests=[{id:'questions'}]");
        const transition = h.eval(action);
        await until(() => stopped);
        assert.equal(h.eval('activeTabId'), 'a');
        assert.ok(h.events.has('chat://done/a'));
        assert.equal(h.eval('toolApprovals.length'), 2);
        assert.equal(h.eval("dispatchMessage('overlap')"), undefined);
        response.resolve();
        await Promise.all([run, transition]);
        assert.notEqual(h.eval('activeTabId'), 'a');
        assert.equal(h.events.size, 0);
        assert.equal(h.eval('dispatching'), false);
    });
}

test('rapid history loads cannot be overwritten by an older response', async () => {
    const a = deferred();
    const b = deferred();
    const h = harness({ getSessionMessages: id => id === 'a' ? a.promise : b.promise });
    const first = h.eval("switchTab({id:'a'})");
    await Promise.resolve();
    const second = h.eval("switchTab({id:'b'})");
    await Promise.resolve();
    b.resolve([{ role: 'user', content: 'B' }]);
    await second;
    a.resolve([{ role: 'user', content: 'A' }]);
    await first;
    assert.equal(h.eval('activeTabId'), 'b');
    assert.equal(h.eval('messages[0].content'), 'B');
});

test('failed stop leaves the active run and listeners reachable', async () => {
    const response = deferred();
    const h = harness({ sendMessage: () => response.promise, stopChat: async () => { throw new Error('offline'); } });
    h.eval("session={id:'a'}; activeTabId='a'; defaultServer='server'");
    const run = h.eval("dispatchMessage('hello')");
    await until(() => h.eval('activeDispatch?.started'));
    await h.eval("switchTab({id:'b'})");
    assert.equal(h.eval('activeTabId'), 'a');
    assert.ok(h.events.has('chat://done/a'));
    response.resolve();
    await run;
});

test('blocked preflight and conflict dismissal preserve newer editor text', async () => {
    const ready = deferred();
    const h = harness({ checkServerAvailable: () => ready.promise });
    let html = '<p>original</p>';
    h.set('tiptapEditor', { getHTML: () => html, commands: { clearContent: () => { html = ''; } } });
    h.eval("defaultServer = 'server'");
    const send = h.eval('send()');
    html = '<p>new typing</p>';
    ready.resolve();
    await send;
    assert.equal(html, '<p>new typing</p>');
    h.eval("pendingConflictContent='original'; toolConflict={}; cancelToolConflict()");
    assert.equal(html, '<p>new typing</p>');

    const blocked = harness({ checkServerAvailable: async () => { throw new Error('offline'); } });
    blocked.eval("input='keep me'; defaultServer='server'");
    await blocked.eval('send()');
    assert.equal(blocked.eval('input'), 'keep me');
});

test('tool policies survive tab round trips and new chats reset both sets', async () => {
    const h = harness();
    h.eval("session={id:'a'}; activeTabId='a'; chatTabs=[session, {id:'b'}]; toggleChatTool('fetch'); toggleChatToolForced('shell')");
    await h.eval("switchTab({id:'b'})");
    await h.eval("switchTab(chatTabs.find(t => t.id === 'a'))");
    assert.equal(h.eval("chatDisabledTools.has('fetch')"), true);
    assert.equal(h.eval("chatForcedManualTools.has('shell')"), true);
    await h.eval('newChat()');
    assert.equal(h.eval('chatDisabledTools.size + chatForcedManualTools.size'), 0);
});

test('routing uses the preflight snapshot and pasted URLs are not silently fetched', async () => {
    const ready = deferred();
    /** @type {any[][]} */
    const sent = [];
    const h = harness({ checkServerAvailable: () => ready.promise, sendMessage: (...args) => { sent.push(args); } });
    h.eval("session={id:'a'}; activeServer='old'; toolPermission='manual'");
    const run = h.eval("dispatchMessage('https://example.org')");
    h.eval("activeServer='new'; activeFlow='other'; toolPermission='allow_all'");
    ready.resolve();
    await run;
    assert.deepEqual(sent[0], ['a', 'https://example.org', 'old', null, 'manual']);
    assert.equal(h.calls.some(call => call[0] === 'fetchUrl'), false);
});

test('cancellation during preflight never starts the backend send', async () => {
    const ready = deferred();
    let sent = false;
    const h = harness({ checkServerAvailable: () => ready.promise, sendMessage: async () => { sent = true; } });
    h.eval("session={id:'a'}; activeTabId='a'; defaultServer='server'");
    const run = h.eval("dispatchMessage('hello')");
    await Promise.resolve();
    const transition = h.eval("switchTab({id:'b'})");
    ready.resolve();
    await Promise.all([run, transition]);
    assert.equal(sent, false);
    assert.equal(h.eval('activeTabId'), 'b');
});

test('new chat invalidates a pending tab history load', async () => {
    const history = deferred();
    const h = harness({ getSessionMessages: () => history.promise });
    const transition = h.eval("switchTab({id:'old'})");
    await Promise.resolve();
    await h.eval('newChat()');
    history.resolve([{ role: 'user', content: 'stale' }]);
    await transition;
    assert.equal(h.eval('activeTabId'), 'new');
    assert.equal(h.eval('messages.length'), 0);
});

test('conflict confirmation sends the original prompt without clearing edited text', async () => {
    /** @type {any[][]} */
    const sent = [];
    const h = harness({
        loadFlow: async () => ({ nodes: [{ label: 'Agent', tools: ['fetch'] }] }),
        sendMessage: async (...args) => { sent.push(args); },
    });
    let html = '<p>original</p>';
    h.set('tiptapEditor', { getHTML: () => html, commands: { clearContent: () => { html = ''; } } });
    h.eval("session={id:'a'}; defaultServer='server'; activeFlow='flow'; chatDisabledTools=new Set(['fetch'])");
    await h.eval('send()');
    assert.ok(h.eval('toolConflict'));
    assert.equal(html, '<p>original</p>');
    html = '<p>changed</p>';
    // No flow is needed for the already-confirmed retry; skip progress setup.
    h.eval('activeFlow=null');
    await h.eval('acceptToolConflict()');
    assert.equal(sent[0][1], 'original');
    assert.equal(html, '<p>changed</p>');
});

test('parallel tool-limit requests resolve against their run snapshot', async () => {
    /** @type {any[][]} */
    const resolved = [];
    const h = harness({ resolveToolLimitPrompt: async (...args) => { resolved.push(args); } });
    h.eval("session={id:'a'}; activeFlow='new-flow'; activeDispatch={flowId:'original-flow'}; toolLimitPrompts=[{id:'one'}, {id:'two'}]");
    await h.eval('resolveToolLimit(true, toolLimitPrompts[1])');
    assert.deepEqual(resolved[0], ['original-flow', true, 'two']);
    assert.equal(h.eval('toolLimitPrompts.length'), 1);
    assert.equal(h.eval('toolLimitPrompts[0].id'), 'one');
});

test('plan design phase resolves feedback and approval against the run snapshot', async () => {
    /** @type {any[][]} */
    const feedbackCalls = [];
    /** @type {any[][]} */
    const approvalCalls = [];
    const h = harness({
        resolvePlanFeedback: async (...args) => { feedbackCalls.push(args); },
        resolvePlanApproval: async (...args) => { approvalCalls.push(args); },
    });
    h.eval(`session={id:'a'}; activeDispatch={flowId:'f'};
        planFeedbackRequests=[{id:'fb1', node_id:'plan1'}];
        planApprovalRequests=[{id:'ap1', node_id:'plan1'}];
        planFeedbackDrafts={fb1:'tighten the scope'};
        planRejectDrafts={ap1:'rethink edge cases'}`);
    await h.eval('submitPlanFeedback(planFeedbackRequests[0])');
    assert.deepEqual(feedbackCalls[0], ['fb1', 'tighten the scope']);
    assert.equal(h.eval('planFeedbackRequests.length'), 0);
    await h.eval('resolvePlanDesign(false, planApprovalRequests[0])');
    assert.deepEqual(approvalCalls[0], ['ap1', false, 'rethink edge cases']);
    assert.equal(h.eval('planApprovalRequests.length'), 0);
    // Approval marks the node approved and keeps the document visible.
    h.eval(`planApprovalRequests=[{id:'ap2', node_id:'plan1'}];
        planDocuments=[{node_id:'plan1', document:'# Mission'}]`);
    await h.eval('resolvePlanDesign(true, planApprovalRequests[0])');
    assert.deepEqual(approvalCalls[1], ['ap2', true, null]);
    assert.equal(h.eval('approvedPlanNodes.has("plan1")'), true);
    assert.equal(h.eval('planDocuments.length'), 1);
    // A cancelled dispatch never resolves.
    h.eval("activeDispatch={flowId:'f', cancelled:true}; planApprovalRequests=[{id:'ap3', node_id:'plan1'}]");
    await h.eval('resolvePlanDesign(true, planApprovalRequests[0])');
    assert.equal(approvalCalls.length, 2);
});

test('plan document events replace the node entry and approval acks mark approved', async () => {
    const h = harness();
    h.eval("session={id:'a'}; activeFlow='flow'; defaultServer='server'");
    h.eval("loadFlowNodeList = async () => {}");
    const run = h.eval("dispatchMessage('hello')");
    await until(() => h.events.has('chat://plan-feedback/a'));
    const emit = (/** @type {string} */ name, /** @type {any} */ payload) => h.events.get(name)?.({ payload });
    emit('chat://plan-document/a', { node_id: 'plan1', node_label: 'Design', document: '# v1', round: 1, state: 'drafting' });
    emit('chat://plan-document/a', { node_id: 'plan1', node_label: 'Design', document: '# v2', round: 2, state: 'revising' });
    assert.equal(h.eval('planDocuments.length'), 1);
    assert.equal(h.eval('planDocuments[0].document'), '# v2');
    emit('chat://plan-approval/a', { id: 'ap1', node_id: 'plan1', document: '# v2', message: 'approve?' });
    assert.equal(h.eval('planApprovalRequests.length'), 1);
    emit('chat://plan-approval/a', { id: 'ap1', node_id: 'plan1', resolved: true, approved: true });
    assert.equal(h.eval('planApprovalRequests.length'), 0);
    assert.equal(h.eval('approvedPlanNodes.has("plan1")'), true);
    emit('chat://plan-feedback/a', { id: 'fb1', node_id: 'plan1', round: 3 });
    assert.equal(h.eval('planFeedbackRequests.length'), 1);
    h.eval('activeDispatch.cancelled = true');
    await run;
});
