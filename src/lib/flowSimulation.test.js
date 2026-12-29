import test from 'node:test';
import assert from 'node:assert/strict';
import { simulateFlowPass } from './flowSimulation.js';

async function collect(nodes, pairs) {
    const frames = [];
    const edges = pairs.map(([from, to], i) => ({ id: `e${i}`, from, to }));
    await simulateFlowPass({
        nodes, edges,
        delay: async () => {},
        onUpdate: ({ nodeIds, edgeIds }) => frames.push({ nodes: [...nodeIds], edges: [...edgeIds] }),
    });
    return frames;
}
const node = (id, type = 'step', extra = {}) => ({ id, type, label: 'Step', ...extra });

test('nested fan-outs wait at each join then resume the owning outer branch', async () => {
    const frames = await collect(
        ['start','f1','f2','a','b','c','d','j2','j1','end'].map(id => node(id, id === 'start' ? 'input' : id === 'end' ? 'output' : 'step')),
        [['start','f1'],['start','d'],['f1','f2'],['f1','c'],['f2','a'],['f2','b'],['a','j2'],['b','j2'],['j2','j1'],['c','j1'],['j1','end'],['d','end']],
    );
    assert(frames.some(f => f.nodes.includes('a') && f.nodes.includes('b')));
    assert(frames.some(f => f.nodes.includes('end') && f.nodes.includes('j1')));
    assert(!frames.some(f => f.nodes.includes('f2') && f.nodes.includes('a')));
    assert.deepEqual(frames.at(-1).nodes, ['end']);
});

test('unequal branches track current IDs and wait at the actual join regardless of saved order', async () => {
    const frames = await collect(
        [node('end', 'output'), node('join'), node('start', 'input'), node('a'), node('b'), node('a2'), node('a3')],
        [['start', 'a'], ['start', 'b'], ['a', 'a2'], ['a2', 'a3'], ['a3', 'join'], ['b', 'join'], ['join', 'end']],
    );
    assert(frames.some(f => f.nodes.includes('a') && f.nodes.includes('b')));
    assert(frames.some(f => f.nodes.includes('join') && f.nodes.includes('a3')));
    assert(!frames.some(f => f.nodes.includes('a') && f.nodes.includes('a2')));
    assert(!frames.some(f => f.nodes.includes('start') && f.nodes.includes('a')));
    assert.deepEqual(frames.at(-1).nodes, ['end']);
    assert(frames.some(f => f.nodes.length === 1 && f.nodes[0] === 'join'));
});

test('parallel review highlights review, retries its own step once, then rejoins', async () => {
    const frames = await collect(
        [node('start', 'input'), node('a'), node('review', 'review'), node('b'), node('join'), node('end', 'output')],
        [['start', 'a'], ['start', 'b'], ['a', 'review'], ['review', 'join'], ['b', 'join'], ['join', 'end']],
    );
    const reviewIndex = frames.findIndex(f => f.nodes.includes('review'));
    const retryIndex = frames.findIndex((f, i) => i > reviewIndex && f.nodes.includes('a'));
    assert(reviewIndex >= 0 && retryIndex > reviewIndex);
    assert(frames.slice(retryIndex + 1).some(f => f.nodes.includes('review')));
    assert(!frames.some(f => f.nodes.includes('review') && f.nodes.includes('a')));
    assert(frames[retryIndex].nodes.includes('join'));
    assert.deepEqual(frames.at(-1).nodes, ['end']);
});

test('disabled reviews do not retry and direct branch targets can be join nodes', async () => {
    const frames = await collect(
        [node('start', 'input'), node('a'), node('review', 'review', { loop_on_fail: false }), node('join'), node('end', 'output')],
        [['start', 'a'], ['start', 'join'], ['a', 'review'], ['review', 'join'], ['join', 'end']],
    );
    const reviewIndex = frames.findIndex(f => f.nodes.includes('review'));
    assert(!frames.slice(reviewIndex + 1).some(f => f.nodes.includes('a')));
    assert(frames.some(f => f.nodes.includes('join') && f.nodes.includes('a')));
    assert.deepEqual(frames.at(-1).nodes, ['end']);
});
