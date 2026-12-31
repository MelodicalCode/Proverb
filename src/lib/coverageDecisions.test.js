import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { compile } from 'svelte/compiler';
import { createCoverageDecisions, coverageDecisionOptions } from './coverageDecisions.js';

/** @param {string | null} sessionId @param {(...args: any[]) => Promise<void>} resolve */
async function harness(sessionId = 'chat', resolve = async () => {}) {
    const listeners = new Map();
    /** @type {import('./coverageDecisions.js').DecisionState} */
    let state = { requests: [], accepted: [] };
    const controller = createCoverageDecisions({
        flowId: 'flow', sessionId, resolve,
        listen: async (name, callback) => { listeners.set(name, callback); return () => listeners.delete(name); },
        onChange: next => { state = next; },
    });
    await controller.start();
    return { controller, listeners, state: () => state,
        /** @param {import('./coverageDecisions.js').CoverageRequest} payload @param {string} name */
        emit: (payload, name = 'flow-coverage-decision') => listeners.get(name)?.({ payload }),
        /** @param {string} id @param {Partial<import('./coverageDecisions.js').CoverageRequest>} extra */
        request: (id, extra = {}) => ({ request_id: id, node_id: 'same-node', flow_id: 'flow', session_id: sessionId, threshold: 90, kind: 'coverage', ...extra }),
    };
}

test('cards and both hosting components compile', () => {
    for (const file of ['CoverageDecisionCards', 'ChatPanel', 'AgentCanvas']) {
        const source = readFileSync(new URL(`./components/${file}.svelte`, import.meta.url), 'utf8');
        assert.doesNotThrow(() => compile(source, { filename: `${file}.svelte`, generate: 'client' }));
    }
});

test('request IDs isolate sibling decisions, duplicate events and resolution acknowledgements', async () => {
    const h = await harness();
    h.emit(h.request('one'));
    h.emit(h.request('two'));
    h.emit(h.request('one', { reason: 'updated' }));
    h.emit(h.request('other-chat', { session_id: 'other' }));
    h.emit(h.request('other-flow', { flow_id: 'other' }));
    assert.equal(h.state().requests.length, 2);
    assert.equal(h.state().requests[0].reason, 'updated');
    h.emit({ request_id: 'one' }, 'flow-coverage-decision-resolved');
    assert.deepEqual(h.state().requests.map(r => r.request_id), ['two']);
    h.emit(h.request('two', { cancelled: true }));
    assert.equal(h.state().requests.length, 0);
    h.controller.dispose();
    assert.equal(h.listeners.size, 0);
});

test('canvas-only requests do not leak into chat and accepted unavailable verification is an exception', async () => {
    /** @type {any[][]} */
    const calls = [];
    const h = await harness(null, async (...args) => { calls.push(args); });
    h.emit(h.request('chat-only', { session_id: 'chat' }));
    const request = h.request('canvas', { kind: 'verification', measurement: null, threshold: null });
    h.emit(request);
    assert.equal(h.state().requests.length, 1);
    await h.controller.decide(request, 'accept');
    assert.deepEqual(calls, [['canvas', 'accept', null, null]]);
    assert.equal(h.state().accepted[0].request_id, 'canvas');
    assert.equal(h.state().requests.length, 0);
});

test('submission errors retain the card and bounded retry can resolve independently', async () => {
    let fails = true;
    /** @type {any[][]} */
    const calls = [];
    const h = await harness('chat', async (...args) => { if (fails) throw new Error('offline'); calls.push(args); });
    const request = h.request('one');
    h.emit(request);
    h.emit(h.request('sibling'));
    await h.controller.decide(request, 'retry', null, 2);
    assert.match(h.state().requests[0].error || '', /offline/);
    assert.equal(h.state().requests[0].busy, false);
    fails = false;
    await h.controller.decide(request, 'retry', null, 2);
    assert.deepEqual(calls, [['one', 'retry', null, 2]]);
    assert.deepEqual(h.state().requests.map(r => r.request_id), ['sibling']);
    h.controller.clearPending();
    assert.equal(h.state().requests.length, 0);
});

test('coverage targets and retries are bounded; generic quality cannot lower coverage', () => {
    const request = { request_id: 'request', kind: 'coverage', threshold: 90 };
    assert.deepEqual(coverageDecisionOptions(request, 'lower_threshold', 80, null), [80, null]);
    for (const value of [null, NaN, -1, 90, 100]) assert.throws(() => coverageDecisionOptions(request, 'lower_threshold', value, null));
    for (const value of [null, 0, 1.5, 4, Infinity]) assert.throws(() => coverageDecisionOptions(request, 'retry', null, value));
    assert.throws(() => coverageDecisionOptions({ request_id: 'request', kind: 'quality', threshold: 90 }, 'lower_threshold', 80, null));
});

test('cancelled subscription and pending submissions cannot resurrect disposed prompts', async () => {
    let complete = () => {};
    const h = await harness('chat', () => new Promise(resolve => { complete = resolve; }));
    const request = h.request('one');
    h.emit(request);
    const pending = h.controller.decide(request, 'accept');
    h.controller.dispose();
    complete();
    await pending;
    assert.equal(h.state().accepted.length, 0);
    assert.equal(h.listeners.size, 0);
});

test('out-of-order and duplicate request events cannot resurrect settled decisions', async () => {
    const h = await harness();
    const request = h.request('settled');
    h.emit({ ...request, choice: 'stop' }, 'flow-coverage-decision-resolved');
    h.emit(request);
    assert.equal(h.state().requests.length, 0);
    const accepted = h.request('accepted');
    h.emit(accepted);
    await h.controller.decide(accepted, 'accept');
    h.emit(accepted);
    assert.equal(h.state().requests.length, 0);
    assert.equal(h.state().accepted.length, 1);
});

test('late IPC completion after terminal cleanup cannot change accepted outcome', async () => {
    let complete = () => {};
    const h = await harness('chat', () => new Promise(resolve => { complete = resolve; }));
    const request = h.request('pending');
    h.emit(request);
    const pending = h.controller.decide(request, 'accept');
    h.controller.clearPending();
    complete();
    await pending;
    h.emit(request);
    assert.equal(h.state().requests.length, 0);
    assert.equal(h.state().accepted.length, 0);
});
