/**
 * @typedef {{request_id: string, flow_id?: string, session_id?: string | null, node_id?: string, node_label?: string, kind?: string, threshold?: number | null, original_threshold?: number | null, attempts?: number, reason?: string, measurement?: {percentage: number | null, covered: number, total: number, changed_lines: number, baseline_commit?: string, uncovered?: {path: string, lines: number[]}[]} | null, can_retry?: boolean, resolved?: boolean, cancelled?: boolean, choice?: string, busy?: boolean, error?: string}} CoverageRequest
 * @typedef {{requests: CoverageRequest[], accepted: CoverageRequest[]}} DecisionState
 * @typedef {(request: CoverageRequest, choice: string, threshold?: number | null, extraAttempts?: number | null) => Promise<void>} Decide
 */

/** @param {CoverageRequest} request @param {string} choice @param {number | null | undefined} threshold @param {number | null | undefined} extraAttempts @returns {[number | null, number | null]} */
export function coverageDecisionOptions(request, choice, threshold, extraAttempts) {
    if (!['accept', 'lower_threshold', 'retry', 'stop'].includes(choice)) throw new Error('Invalid decision');
    if (choice === 'lower_threshold') {
        if ((request.kind || 'coverage') !== 'coverage' || typeof request.threshold !== 'number' || !Number.isFinite(request.threshold)
            || typeof threshold !== 'number' || !Number.isFinite(threshold) || threshold < 0 || threshold >= request.threshold) {
            throw new Error('Enter a coverage target from 0 up to, but below, the current target.');
        }
        return [threshold, null];
    }
    if (choice === 'retry') {
        if (typeof extraAttempts !== 'number' || !Number.isInteger(extraAttempts) || extraAttempts < 1 || extraAttempts > 3) {
            throw new Error('Grant between 1 and 3 extra attempts.');
        }
        return [null, extraAttempts];
    }
    return [null, null];
}

/**
 * Request IDs, not node labels, identify concurrent decisions.
 * @param {{listen: (name: string, callback: (event: {payload: CoverageRequest}) => void) => Promise<() => void>, resolve: (id: string, choice: string, threshold: number | null, extraAttempts: number | null) => Promise<unknown>, flowId: string, sessionId: string | null, onChange: (state: DecisionState) => void}} options
 */
export function createCoverageDecisions({ listen, resolve, flowId, sessionId, onChange }) {
    /** @type {CoverageRequest[]} */
    let requests = [];
    /** @type {CoverageRequest[]} */
    let accepted = [];
    let disposed = false;
    const settled = new Set();
    let generation = 0;
    /** @type {Array<() => void>} */
    let unlisteners = [];
    const publish = () => { if (!disposed) onChange({ requests, accepted }); };
    /** @param {CoverageRequest} p */
    const matches = p => p?.flow_id === flowId && (p.session_id ?? null) === (sessionId ?? null);
    /** @param {string} id */
    const remove = id => { requests = requests.filter(r => r.request_id !== id); };
    /** @param {CoverageRequest} request */
    function recordAccepted(request) {
        if (!accepted.some(r => r.request_id === request.request_id)) accepted = [...accepted, request];
    }
    /** @param {{payload: CoverageRequest}} event */
    function receive({ payload: p }) {
        if (disposed || !p?.request_id || settled.has(p.request_id)) return;
        const existing = requests.find(r => r.request_id === p.request_id);
        if (!matches(p) && !existing) return;
        if (p.resolved || p.cancelled) {
            settled.add(p.request_id);
            if (p.choice === 'accept') recordAccepted(existing || p);
            remove(p.request_id);
        } else {
            if (!matches(p) || settled.has(p.request_id)) return;
            requests = existing ? requests.map(r => r.request_id === p.request_id ? { ...r, ...p } : r) : [...requests, p];
        }
        publish();
    }
    return {
        async start() {
            try {
                for (const name of ['flow-coverage-decision-resolved', 'flow-coverage-decision']) {
                    if (disposed) return;
                    const unlisten = await listen(name, event => receive({ payload: name.endsWith('-resolved') ? { ...event.payload, resolved: true } : event.payload }));
                    if (disposed) unlisten();
                    else unlisteners.push(unlisten);
                }
            } catch (error) {
                this.dispose();
                throw error;
            }
        },
        /** @type {Decide} */
        async decide(request, choice, threshold = null, extraAttempts = null) {
            const current = requests.find(r => r.request_id === request.request_id);
            if (disposed || !current || current.busy) return;
            const version = generation;
            try {
                const options = coverageDecisionOptions(current, choice, threshold, extraAttempts);
                requests = requests.map(r => r.request_id === current.request_id ? { ...r, busy: true, error: '' } : r);
                publish();
                await resolve(current.request_id, choice, ...options);
                if (disposed || version !== generation) return;
                settled.add(current.request_id);
                if (choice === 'accept') recordAccepted(current);
                remove(current.request_id);
            } catch (error) {
                requests = requests.map(r => r.request_id === current.request_id ? { ...r, busy: false, error: String(error) } : r);
            }
            publish();
        },
        clearPending() {
            generation++;
            for (const request of requests) settled.add(request.request_id);
            requests = [];
            publish();
        },
        dispose() {
            disposed = true;
            for (const unlisten of unlisteners) unlisten();
            unlisteners = [];
            requests = [];
        },
    };
}
