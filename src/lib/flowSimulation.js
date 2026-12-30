// Each walker owns its current highlight. Arrivals remain at a join until
// every sibling arrives; completed steps are never retained as history.
export async function simulateFlowPass({ nodes, edges, delay, onUpdate, isRunning = () => true, random = Math.random }) {
    const byId = new Map(nodes.map(node => [node.id, node]));
    const outgoing = new Map(nodes.map(node => [node.id, []]));
    // Fallback (loop-back) edges are defect routing, not forward traversal:
    // the simulation walks normal edges only.
    for (const edge of edges) {
        if (edge.fallback === true) continue;
        if (byId.has(edge.to)) outgoing.get(edge.from)?.push(edge);
    }
    const start = nodes.find(node => node.type === 'input');
    if (!start) return;
    const walkers = new Map();
    let nextId = 0;
    const publish = () => onUpdate({
        nodeIds: new Set([...walkers.values()].map(state => state.nodeId).filter(Boolean)),
        edgeIds: [...new Set([...walkers.values()].flatMap(state => state.edgeIds))],
    });
    const update = (id, nodeId, edgeIds = []) => {
        walkers.set(id, { nodeId, edgeIds });
        publish();
    };
    const reachable = (startId) => {
        const seen = new Set([startId]);
        const queue = [startId];
        for (let i = 0; i < queue.length; i++) {
            for (const edge of outgoing.get(queue[i]) || []) {
                if (!seen.has(edge.to)) { seen.add(edge.to); queue.push(edge.to); }
            }
        }
        return seen;
    };
    const findJoin = (sourceId, branches) => {
        // BFS order follows connections, not saved node order or labels.
        const sets = branches.map(edge => reachable(edge.to));
        return [...sets[0]].find(id => id !== sourceId && sets.every(set => set.has(id))) ?? null;
    };
    const travel = async (id, edge, targetId) => {
        update(id, null, [edge.id]);
        await delay(800);
        if (!isRunning()) return;
        update(id, targetId);
    };
    const walk = async (id, initialId, stopId, reviewed = new Set()) => {
        let currentId = initialId;
        let previousEdge = null;
        update(id, currentId);
        for (let step = 0; step < 100 && isRunning(); step++) {
            if (currentId === stopId) return;
            const current = byId.get(currentId);
            if (!current) return;
            await delay(800);
            if (!isRunning()) return;
            // Demonstrate one retry per loop-enabled review, then pass.
            if (current.type === 'review' && current.loop_on_fail !== false && previousEdge && !reviewed.has(currentId)) {
                reviewed.add(currentId);
                await travel(id, previousEdge, previousEdge.from);
                if (!isRunning()) return;
                await delay(800);
                if (!isRunning()) return;
                await travel(id, previousEdge, currentId);
                if (!isRunning()) return;
                await delay(800);
                if (!isRunning()) return;
            }
            const branches = outgoing.get(currentId) || [];
            if (current.type === 'output' || branches.length === 0) return;
            if (branches.length > 1 && current.type !== 'decision') {
                const joinId = findJoin(currentId, branches);
                update(id, null, branches.map(edge => edge.id));
                await delay(800);
                if (!isRunning()) return;
                walkers.delete(id);
                const childIds = branches.map(() => ++nextId);
                await Promise.all(branches.map((edge, index) => walk(childIds[index], edge.to, joinId, new Set(reviewed))));
                if (!isRunning()) return;
                for (const childId of childIds) walkers.delete(childId);
                if (!joinId) { publish(); return; }
                currentId = joinId;
                previousEdge = null;
                update(id, currentId);
            } else {
                const edge = current.type === 'decision' ? branches[Math.floor(random() * branches.length)] : branches[0];
                await travel(id, edge, edge.to);
                if (!isRunning()) return;
                previousEdge = edge;
                currentId = edge.to;
            }
        }
    };
    await walk(++nextId, start.id, null);
}
