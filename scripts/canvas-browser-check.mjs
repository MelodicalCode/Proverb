// Production DOM smoke check: npm run build && node scripts/canvas-browser-check.mjs
// Tauri IPC is stubbed; this does not exercise Rust or a real user's saved flows.
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';
import { resolve, extname, sep } from 'node:path';
import { chromium } from 'playwright-core';

const root = resolve('build');
const mime = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.png': 'image/png', '.woff2': 'font/woff2' };
const server = createServer(async (req, res) => {
    const path = resolve(root, `.${new URL(req.url, 'http://localhost').pathname === '/' ? '/index.html' : new URL(req.url, 'http://localhost').pathname}`);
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
        const flow = {
            id: 'canvas-browser-fixture', name: 'Canvas browser fixture',
            nodes: [
                { id: 'start', type: 'input', label: 'Start', x: 0, y: 0 },
                { id: 'diag', type: 'diagnose', label: 'Diagnose', x: 80, y: 300, agent: 'main' },
                { id: 'test', type: 'test', label: 'Test', x: 80, y: 600, agent: 'main', coverage_threshold: 92 },
                { id: 'finish', type: 'output', label: 'Finish', x: 135, y: 900 },
            ],
            edges: [{ id: 'e1', from: 'start', to: 'diag' }, { id: 'e2', from: 'diag', to: 'test' }, { id: 'e3', from: 'test', to: 'finish' }],
        };
        window.__canvasCalls = [];
        let callbackId = 0;
        window.__TAURI_INTERNALS__ = {
            transformCallback: () => ++callbackId,
            unregisterCallback() {},
            invoke: async (cmd, args) => {
                window.__canvasCalls.push({ cmd, args });
                if (cmd === 'list_flows') return [{ id: flow.id, name: flow.name }];
                if (cmd === 'get_active_flow_id') return flow.id;
                if (cmd === 'load_flow') return structuredClone(flow);
                if (cmd === 'save_flow') { Object.assign(flow, structuredClone(args.canvas)); return null; }
                if (cmd === 'plugin:event|listen') return ++callbackId;
                if (cmd.startsWith('list_') || cmd === 'get_custom_server_config') return [];
                if (cmd === 'get_agent_canvas_settings') return {};
                return null;
            },
        };
        window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
    });
    await page.goto(`http://127.0.0.1:${server.address().port}`, { waitUntil: 'networkidle' });
    await page.getByTitle('Open agent canvas', { exact: true }).click();
    await page.locator('[data-node-id="finish"]').waitFor();
    const positions = () => page.locator('.node[data-node-id]').evaluateAll(nodes => nodes.map(n => ({ id: n.dataset.nodeId, x: parseFloat(n.style.left), y: parseFloat(n.style.top) })));
    const before = await positions();
    assert.deepEqual(before.map(n => n.y), [0, 300, 600, 900]);
    await page.getByRole('button', { name: '⇹ Align', exact: true }).click();
    await page.waitForFunction(() => document.querySelector('[data-node-id="test"]').style.top === '232px');
    const after = await positions();
    assert.deepEqual(after, [{ id: 'start', x: 0, y: 0 }, { id: 'diag', x: 20, y: 108 }, { id: 'test', x: -40, y: 232 }, { id: 'finish', x: 0, y: 396 }]);
    await page.waitForFunction(() => window.__canvasCalls.some(c => c.cmd === 'save_flow'));
    const saved = await page.evaluate(() => window.__canvasCalls.findLast(c => c.cmd === 'save_flow').args.canvas.nodes);
    assert.equal(saved.find(n => n.id === 'test').y, 232);
    const layer = page.locator('.canvas-zoom-layer');
    const transformBefore = await layer.evaluate(el => el.style.transform);
    await page.getByRole('button', { name: '⊙ Refocus', exact: true }).click();
    const transformAfter = await layer.evaluate(el => el.style.transform);
    assert.notEqual(transformAfter, transformBefore);
    const zoom = Number(transformAfter.match(/scale\(([^)]+)\)/)[1]);
    assert.ok(zoom > 0.25 && zoom < 1, `unexpected fit zoom ${zoom}`);
    const surface = await page.locator('.canvas-surface').boundingBox();
    for (const node of await page.locator('.node[data-node-id]').all()) {
        const box = await node.boundingBox();
        assert.ok(box.x >= surface.x && box.y >= surface.y);
        assert.ok(box.x + box.width <= surface.x + surface.width);
        assert.ok(box.y + box.height <= surface.y + surface.height);
    }
    assert.deepEqual(await positions(), after, 'Refocus must not alter node positions');
    assert.deepEqual(errors, [], 'browser runtime errors');
    console.log(JSON.stringify({ result: 'PASS', backend: 'mocked Tauri IPC', before, after, transformBefore, transformAfter, zoom, runtimeErrors: errors }, null, 2));
} finally {
    await browser?.close();
    await new Promise(done => server.close(done));
}
