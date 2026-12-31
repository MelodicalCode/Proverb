import test from 'node:test';
import assert from 'node:assert/strict';
import { updatePendingPrompts, removePendingPrompt } from './flowPrompts.js';

test('parallel branch prompts remain individually resolvable even with identical node labels', () => {
    const a = { id: 'a:request', node_id: 'a', node_label: 'Step' };
    const b = { id: 'b:request', node_id: 'b', node_label: 'Step' };
    let prompts = updatePendingPrompts([], a);
    prompts = updatePendingPrompts(prompts, b);
    assert.deepEqual(prompts, [a, b]);
    prompts = removePendingPrompt(prompts, b);
    assert.deepEqual(prompts, [a]);
});

test('late resolution ack removes only its request, not a newer sibling request', () => {
    let prompts = [{ id: 'a', node_id: 'step1' }, { id: 'b', node_id: 'step2' }];
    prompts = updatePendingPrompts(prompts, { id: 'a', resolved: true });
    assert.deepEqual(prompts, [{ id: 'b', node_id: 'step2' }]);
    assert.deepEqual(updatePendingPrompts(prompts, { id: 'a', resolved: true }), prompts);
});

test('repeated request events update without duplicating and legacy node-only limits coexist', () => {
    let prompts = updatePendingPrompts([], { node_id: 'a', limit: 5 });
    prompts = updatePendingPrompts(prompts, { node_id: 'b', limit: 5 });
    prompts = updatePendingPrompts(prompts, { node_id: 'a', limit: 10 });
    assert.equal(prompts.length, 2);
    assert.equal(prompts[0].limit, 10);
});

test('partial request updates retain the node routing and usable prompt details', () => {
    const request = { id: 'request', node_id: 'node', name: 'shell', summary: 'run tests' };
    assert.deepEqual(updatePendingPrompts([request], { id: 'request', summary: 'retry tests' }), [{ ...request, summary: 'retry tests' }]);
});
