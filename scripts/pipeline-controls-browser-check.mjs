// Production pipeline controls fixture. Mocked Tauri IPC/events, not a backend integration test.
// Run: npm run build && node scripts/pipeline-controls-browser-check.mjs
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
        let completeSend;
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
                if (cmd === 'get_default_server') return 'mock-server';
                if (cmd === 'create_session') return { id: 'chat', title: 'Control fixture' };
                if (cmd === 'send_message') return new Promise(resolve => { completeSend = resolve; });
                if (cmd === 'stop_chat') { completeSend?.(); return null; }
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
    await page.waitForFunction(() => document.body.textContent.includes('Default: mock-server'));
    await page.locator('[contenteditable="true"]').fill('Exercise manual approvals');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    await page.getByTitle("Stop the AI's response", { exact: true }).waitFor();
    await page.waitForFunction(() => window.__decisionCalls.some(c => c.cmd === 'send_message'));
    await page.evaluate(() => {
        window.__emitDecision({ id: 'first', name: 'fetch', summary: 'fetch fixture' }, 'chat://tool-approval/chat');
        window.__emitDecision({ id: 'second', name: 'shell', summary: 'run fixture' }, 'chat://tool-approval/chat');
    });
    await page.getByText('fetch fixture', { exact: false }).waitFor();
    await page.getByText('run fixture', { exact: false }).waitFor();
    assert.equal(await page.getByRole('button', { name: 'Approve', exact: true }).count(), 2);
    await page.getByRole('button', { name: 'Deny', exact: true }).nth(1).click();
    assert.equal(await page.getByRole('button', { name: 'Approve', exact: true }).count(), 1);
    await page.getByRole('button', { name: 'Approve', exact: true }).click();
    const calls = await page.evaluate(() => window.__decisionCalls.filter(c => c.cmd === 'resolve_tool_approval').map(c => c.args));
    assert.deepEqual(calls, [{ id: 'second', approve: false }, { id: 'first', approve: true }]);
    await page.getByTitle("Stop the AI's response", { exact: true }).click();
    await page.getByRole('button', { name: 'Send', exact: true }).waitFor();
    assert.equal(await page.getByRole('button', { name: 'Approve', exact: true }).count(), 0);
    assert.ok(await page.evaluate(() => window.__decisionCalls.some(c => c.cmd === 'stop_chat' && c.args.sessionId === 'chat')));
    assert.deepEqual(errors, []);
    console.log(JSON.stringify({ result: 'PASS', backend: 'mocked Tauri IPC', controls: ['simultaneous direct approvals', 'deny sibling', 'approve sibling', 'stop'], runtimeErrors: errors }));
} finally {
    await browser?.close();
    await new Promise(done => server.close(done));
}
