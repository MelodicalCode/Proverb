// Production DOM check with mocked Tauri events; run after npm run build.
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';
import { resolve, extname, sep } from 'node:path';
import { chromium } from 'playwright-core';

const root = resolve('build');
const mime = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.png': 'image/png' };
const server = createServer(async (req, res) => {
    const path = resolve(root, `.${req.url === '/' ? '/index.html' : new URL(req.url, 'http://localhost').pathname}`);
    if (!path.startsWith(root + sep)) { res.writeHead(403).end(); return; }
    try { res.setHeader('Content-Type', mime[extname(path)] || 'application/octet-stream'); res.end(await readFile(path)); }
    catch { res.writeHead(404).end(); }
});
await new Promise(done => server.listen(0, '127.0.0.1', done));
let browser;
try {
    browser = await chromium.launch({ headless: true });
    const page = await browser.newPage({ viewport: { width: 1440, height: 1000 } });
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.addInitScript(() => {
        const flow = { id: 'fixture', name: 'Decision fixture', nodes: [{ id: 'start', type: 'input', label: 'Start', x: 0, y: 0 }], edges: [] };
        let id = 0;
        const callbacks = new Map();
        const events = new Map();
        window.__decisionCalls = [];
        window.__emitDecision = (payload, name = 'flow-coverage-decision') => {
            for (const callback of events.get(name) || []) callbacks.get(callback)?.({ event: name, payload });
        };
        window.__TAURI_INTERNALS__ = {
            transformCallback: callback => { callbacks.set(++id, callback); return id; },
            unregisterCallback: callbackId => callbacks.delete(callbackId),
            invoke: async (cmd, args) => {
                window.__decisionCalls.push({ cmd, args });
                if (cmd === 'list_flows') return [{ id: flow.id, name: flow.name }];
                if (cmd === 'get_active_flow_id') return flow.id;
                if (cmd === 'load_flow') return flow;
                if (cmd === 'plugin:event|listen') { events.set(args.event, [...(events.get(args.event) || []), args.handler]); return ++id; }
                if (cmd.startsWith('list_') || cmd === 'get_custom_server_config') return [];
                if (cmd === 'get_agent_canvas_settings') return {};
                return null;
            },
        };
        window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
    });
    await page.goto(`http://127.0.0.1:${server.address().port}`, { waitUntil: 'networkidle' });
    await page.getByTitle('Open agent canvas', { exact: true }).click();
    await page.waitForFunction(() => window.__decisionCalls.some(c => c.cmd === 'plugin:event|listen' && c.args.event === 'flow-coverage-decision-resolved'));
    const emit = (id, extra = {}) => page.evaluate(({ id, extra }) => window.__emitDecision({ request_id: id, flow_id: 'fixture', session_id: null, node_id: 'test', node_label: 'Test', kind: 'coverage', threshold: 90, original_threshold: 95, attempts: 3, reason: 'Target not reached', measurement: { baseline_commit: 'abc123', percentage: 70, covered: 7, total: 10, changed_lines: 10, uncovered: [{ path: 'src/example.js', lines: [3, 7, 9] }] }, ...extra }), { id, extra });
    await emit('accept');
    await page.getByRole('button', { name: 'Continue unverified' }).click();
    await page.getByRole('status').filter({ hasText: 'accepted unverified' }).waitFor();
    await emit('lower');
    await page.getByRole('spinbutton', { name: 'Lower coverage target (%)' }).fill('80');
    await page.getByRole('button', { name: 'Use lower target' }).click();
    await emit('retry');
    await page.getByRole('spinbutton', { name: 'Extra attempts (1–3)' }).fill('2');
    await page.getByRole('button', { name: 'Grant bounded retry' }).click();
    await emit('stop');
    await page.getByRole('button', { name: 'Stop', exact: true }).click();
    await emit('quality', { kind: 'quality', measurement: null, threshold: null, original_threshold: null });
    await page.getByText('Verification measurement unavailable.', { exact: false }).waitFor();
    assert.equal(await page.getByRole('button', { name: 'Use lower target' }).count(), 0);
    await page.getByRole('button', { name: 'Continue unverified' }).click();
    const calls = await page.evaluate(() => window.__decisionCalls.filter(c => c.cmd === 'resolve_coverage_decision').map(c => c.args));
    assert.deepEqual(calls, [
        { requestId: 'accept', choice: 'accept', threshold: null, extraAttempts: null },
        { requestId: 'lower', choice: 'lower_threshold', threshold: 80, extraAttempts: null },
        { requestId: 'retry', choice: 'retry', threshold: null, extraAttempts: 2 },
        { requestId: 'stop', choice: 'stop', threshold: null, extraAttempts: null },
        { requestId: 'quality', choice: 'accept', threshold: null, extraAttempts: null },
    ]);
    assert.deepEqual(errors, []);
    console.log(JSON.stringify({ result: 'PASS', backend: 'mocked Tauri IPC', decisions: calls, runtimeErrors: errors }, null, 2));
} finally {
    await browser?.close();
    await new Promise(done => server.close(done));
}
