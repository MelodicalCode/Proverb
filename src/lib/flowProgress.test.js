import test from 'node:test';
import assert from 'node:assert/strict';
import { buildFlowProgress, parallelBranches, updateFlowStep, flowOutcomeLabel } from './flowProgress.js';

const nodes = ['finish', 'join', 'review', 'b', 'a', 'plan', 'start'].map(id => ({
    id, label: id === 'a' || id === 'b' || id === 'join' ? 'Step' : id,
    type: id === 'start' ? 'input' : id === 'finish' ? 'output' : id === 'plan' ? 'plan' : id === 'review' ? 'review' : 'step',
}));
const edges = [['start', 'plan'], ['plan', 'a'], ['plan', 'b'], ['a', 'review'], ['review', 'join'], ['b', 'join'], ['join', 'finish']].map(([from, to]) => ({ from, to }));
const initial = () => buildFlowProgress({ nodes, edges }).map(n => ({
    node_id: n.id, node_label: n.label, node_type: n.type,
    parallel_group: n.parallel_group, parallel_branch: n.parallel_branch, status: 'pending',
}));

test('three nested fan-outs preserve branch membership and propagate active descendant status', () => {
    const nodes = ['start', 'fan1', 'fan2', 'fan3', 'a', 'b', 'c', 'd', 'j3', 'j2', 'j1', 'end'].map(id => ({
        id, label: 'Step', type: id === 'start' ? 'input' : id === 'end' ? 'output' : 'step',
    }));
    const edges = [['start','fan1'],['fan1','fan2'],['fan1','d'],['fan2','fan3'],['fan2','c'],['fan3','a'],['fan3','b'],['a','j3'],['b','j3'],['j3','j2'],['c','j2'],['j2','j1'],['d','j1'],['j1','end']].map(([from,to])=>({from,to}));
    let steps = buildFlowProgress({nodes, edges}).map(n => ({node_id:n.id, parallel_group:n.parallel_group, parallel_branch:n.parallel_branch, status:'pending'}));
    assert.deepEqual(parallelBranches(steps,'fan3').map(b=>b.steps.map(s=>s.node_id)), [['a'],['b']]);
    assert.equal(steps.find(s=>s.node_id==='j3').parallel_group, 'fan2');
    assert.equal(steps.find(s=>s.node_id==='j2').parallel_group, 'fan1');
    assert.equal(steps.find(s=>s.node_id==='j1').parallel_group, null);
    steps = updateFlowStep(steps, {node_id:'a'}, 'running');
    assert.equal(parallelBranches(steps,'fan1')[0].status, 'running');
    assert.equal(parallelBranches(steps,'fan2')[0].status, 'running');
});

test('inner and outer fan-outs may share the same join without duplicating or nesting it', () => {
    const nodes = ['start','inner','a','b','c','join','end'].map(id => ({id,label:id,type:id==='start'?'input':id==='end'?'output':'step'}));
    const edges = [['start','inner'],['start','c'],['inner','a'],['inner','b'],['a','join'],['b','join'],['c','join'],['join','end']].map(([from,to])=>({from,to}));
    const progress = buildFlowProgress({nodes,edges});
    assert.equal(progress.filter(n=>n.id==='join').length, 1);
    assert.equal(progress.find(n=>n.id==='join').parallel_group, null);
    assert.equal(progress.find(n=>n.id==='a').parallel_group, 'inner');
});

test('a terminated review is not presented as completed through Finish', () => {
    const steps = initial();
    assert.equal(flowOutcomeLabel(steps), 'Flow stopped before Finish');
    assert.equal(flowOutcomeLabel(steps, true), 'Flow stopped');
    const complete = updateFlowStep(steps, {node_id:'finish'}, 'done');
    assert.equal(flowOutcomeLabel(complete), 'Flow complete');
});

test('plan fan-out groups contain pending branches and exclude join and Finish', () => {
    const steps = initial();
    assert.deepEqual(steps.filter(s => !s.parallel_group).map(s => s.node_id), ['start', 'plan', 'join', 'finish']);
    assert.deepEqual(parallelBranches(steps, 'plan').map(b => b.steps.map(s => s.node_id)), [['a', 'review'], ['b']]);
});

test('interleaved branch events track both running states, retain outputs, and complete through Finish', () => {
    let steps = initial();
    for (const id of ['a', 'b']) steps = updateFlowStep(steps, { node_id: id, parallel_group: 'plan', parallel_branch: id }, 'running');
    assert(parallelBranches(steps, 'plan').every(b => b.status === 'running'));
    for (const id of ['start', 'plan', 'a', 'b', 'review', 'join', 'finish']) {
        steps = updateFlowStep(steps, { node_id: id }, 'running');
        steps = updateFlowStep(steps, { node_id: id, response: `${id} output` }, 'done');
    }
    assert(steps.every(s => s.status === 'done' && s.response === `${s.node_id} output`));
    assert(parallelBranches(steps, 'plan').every(b => b.status === 'done'));
});

test('done events retain outputs even when the corresponding start was missed', () => {
    const steps = updateFlowStep(initial(), { node_id: 'finish', response: 'Final answer' }, 'done');
    assert.equal(steps.find(s => s.node_id === 'finish').response, 'Final answer');
    assert.equal(steps.find(s => s.node_id === 'finish').status, 'done');
});

test('review retries update the same ID without duplicate keyed rows or losing branch metadata', () => {
    let steps = initial();
    steps = updateFlowStep(steps, { node_id: 'a', response: 'first' }, 'done');
    steps = updateFlowStep(steps, { node_id: 'a' }, 'running');
    steps = updateFlowStep(steps, { node_id: 'a', response: 'retry' }, 'done');
    assert.equal(steps.length, nodes.length);
    const step = steps.find(s => s.node_id === 'a');
    assert.equal(step.parallel_group, 'plan');
    assert.equal(step.parallel_branch, 'a');
    assert.equal(step.response, 'retry');
    assert.equal(steps.find(s => s.node_id === 'b').status, 'pending');
});

test('test fallback recovery edges never create phantom parallel branches', () => {
    const nodes = ['start', 'dev', 'test', 'finish'].map(id => ({ id, label: id, type: id === 'start' ? 'input' : id === 'finish' ? 'output' : id === 'test' ? 'test' : 'step' }));
    const edges = [{ from: 'start', to: 'dev' }, { from: 'dev', to: 'test' }, { from: 'test', to: 'dev', fallback: true }, { from: 'test', to: 'finish' }];
    const progress = buildFlowProgress({ nodes, edges });
    assert.deepEqual(progress.map(n => n.id), ['start', 'dev', 'test', 'finish']);
    assert.ok(progress.every(n => n.parallel_group === null));
});
