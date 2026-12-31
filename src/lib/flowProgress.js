export function flowOutcomeLabel(steps, stopped = false) {
    if (stopped) return 'Flow stopped';
    return steps.some(step => step.node_type === 'output' && step.status === 'done')
        ? 'Flow complete' : 'Flow stopped before Finish';
}

// Progress is keyed by node ID; repeated labels and review retries are valid.
export function updateFlowStep(steps, payload, status) {
    if (!payload.node_id) return steps;
    const index = steps.findIndex(step => step.node_id === payload.node_id);
    const previous = index < 0 ? {} : steps[index];
    const step = { ...previous, ...payload, status };
    if (status === 'running') step.response = '';
    return index < 0 ? [...steps, step] : steps.map((item, i) => i === index ? step : item);
}

/** @param {{nodes?: Array<{id: string, label?: string, type: string, agent?: string, tools?: unknown}>, edges?: Array<{from: string, to: string, fallback?: boolean}>}} graph */
export function buildFlowProgress({ nodes = [], edges = [] }) {
    const byId = new Map(nodes.map(node => [node.id, node]));
    /** @type {Map<string, string[]>} */
    const outgoing = new Map(nodes.map(node => [node.id, []]));
    for (const edge of edges) {
        // Recovery routes are retries, not simultaneous forward branches.
        if (edge.fallback === true) continue;
        if (byId.has(edge.to)) outgoing.get(edge.from)?.push(edge.to);
    }
    const reachable = id => {
        const order = [id];
        const seen = new Set(order);
        for (let i = 0; i < order.length; i++) {
            for (const next of outgoing.get(order[i]) || []) {
                if (!seen.has(next)) { seen.add(next); order.push(next); }
            }
        }
        return order;
    };
    const assigned = new Set();
    const ordered = [];
    /** @param {string | null | undefined} initial @param {string | null} stop @param {string | null} group @param {string | null} branch */
    const walk = (initial, stop, group = null, branch = null) => {
        let id = initial;
        while (typeof id === 'string' && byId.has(id) && id !== stop && !assigned.has(id)) {
            const node = byId.get(id);
            if (!node) break;
            assigned.add(id);
            ordered.push({ ...node, parallel_group: group, parallel_branch: branch });
            const next = outgoing.get(id) || [];
            if (node.type !== 'decision' && next.length > 1) {
                const paths = next.map(reachable);
                const join = paths[0].find(candidate => candidate !== id && paths.every(path => path.includes(candidate))) ?? null;
                for (const start of next) walk(start, join, id, start);
                id = join;
            } else if (node.type === 'decision') {
                for (const target of next) walk(target, stop, group, branch);
                return;
            } else {
                id = next[0];
            }
        }
    };
    walk(nodes.find(node => node.type === 'input')?.id, null);
    for (const node of nodes) if (!assigned.has(node.id)) walk(node.id, null);
    return ordered.map(node => ({
        id: node.id, label: node.label, type: node.type,
        agent: node.agent || 'main', tools: node.tools || null,
        parallel_group: node.parallel_group, parallel_branch: node.parallel_branch,
    }));
}

export function parallelBranches(steps, parentId) {
    const branches = new Map();
    for (const step of steps.filter(step => step.parallel_group === parentId)) {
        const id = step.parallel_branch || step.node_id;
        if (!branches.has(id)) branches.set(id, { id, steps: [] });
        branches.get(id).steps.push(step);
    }
    return [...branches.values()].map(branch => {
        const descendants = [...branch.steps];
        const seen = new Set(descendants.map(step => step.node_id));
        for (let i = 0; i < descendants.length; i++) {
            for (const child of steps.filter(step => step.parallel_group === descendants[i].node_id)) {
                if (!seen.has(child.node_id)) {
                    seen.add(child.node_id);
                    descendants.push(child);
                }
            }
        }
        return {
            ...branch,
            status: descendants.every(step => step.status === 'done') ? 'done'
                : descendants.some(step => step.status === 'running') ? 'running' : 'pending',
        };
    });
}
