import test from 'node:test';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const helper = resolve('scripts/browser-check.mjs');

function check(url, screenshot, actions = [], mode = 'viewport', env = {}, embedded = false) {
  return new Promise((done, reject) => {
    const args = embedded ? ['--input-type=module', '-'] : [helper];
    const child = spawn(process.execPath, [...args, url, screenshot, JSON.stringify(actions), mode], {
      env: { ...process.env, ...env },
      ...(embedded ? { cwd: resolve(screenshot, '..') } : {}),
    });
    if (embedded) child.stdin.end(readFileSync(helper));
    else child.stdin.end();
    let stdout = '', stderr = '';
    const timer = setTimeout(() => child.kill(), 45000);
    child.stdout.on('data', data => { stdout += data; });
    child.stderr.on('data', data => { stderr += data; });
    child.on('error', reject);
    child.on('close', code => {
      clearTimeout(timer);
      done({ code, stdout, stderr });
    });
  });
}

// All requests stay on loopback; no app/user data or external server is used.
test('browser helper integration', async t => {
  const dir = mkdtempSync(resolve('.browser-check-test-'));
  const sockets = new Set();
  const server = createServer((req, res) => {
    if (req.url === '/missing') { res.writeHead(404).end('Not found'); return; }
    if (req.url === '/redirect') { res.writeHead(302, { Location: '/' }).end(); return; }
    if (req.url === '/stream') { res.writeHead(200); res.write('pending'); return; }
    res.setHeader('Content-Type', 'text/html');
    res.end(`<!doctype html><title>Browser fixture</title>
      <input id="name"><button id="apply" onclick="document.querySelector('#result').textContent=document.querySelector('#name').value">Apply</button>
      <div id="result">Initial</div><div style="height:1800px">Tall page</div><svg><circle /></svg>
      <script>console.warn('fixture warning'); setTimeout(() => { throw new Error('fixture exception'); }, 10); fetch('/stream');</script>`);
  });
  server.on('connection', socket => { sockets.add(socket); socket.on('close', () => sockets.delete(socket)); });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const url = `http://127.0.0.1:${server.address().port}`;
  t.after(() => {
    for (const socket of sockets) socket.destroy();
    server.close();
    rmSync(dir, { recursive: true, force: true });
  });
  await t.test('actions, console errors, streaming navigation and full-page PNG', async () => {
    const shot = join(dir, 'full.png');
    const result = await check(url, shot, [
      { type: 'type', selector: '#name', text: 'Verified fixture' },
      { type: 'press', selector: '#name', text: 'End' },
      { type: 'click', selector: '#apply' },
      { type: 'wait', ms: 0 },
    ], 'full');
    assert.equal(result.code, 0, result.stderr);
    const state = JSON.parse(result.stdout);
    assert.equal(state.title, 'Browser fixture');
    assert.match(state.dom, /Verified fixture/);
    assert.ok(state.consoleErrors.some(error => error.includes('fixture warning')));
    assert.ok(state.consoleErrors.some(error => error.includes('[pageerror]') && error.includes('fixture exception')));
    const png = readFileSync(shot);
    assert.equal(png.subarray(0, 8).toString('hex'), '89504e470d0a1a0a');
    assert.ok(png.readUInt32BE(20) > 1800);
  });
  await t.test('viewport capture and empty type text', async () => {
    const shot = join(dir, 'viewport.png');
    const result = await check(url, shot, [{ type: 'type', selector: '#name', text: '' }]);
    assert.equal(result.code, 0, result.stderr);
    assert.equal(readFileSync(shot).readUInt32BE(20), 720);
  });
  await t.test('redirects and local file paths containing spaces', async () => {
    const redirected = await check(`${url}/redirect`, join(dir, 'redirect.png'));
    assert.equal(redirected.code, 0, redirected.stderr);
    assert.equal(JSON.parse(redirected.stdout).url, `${url}/`);
    const html = join(dir, 'local fixture.html');
    writeFileSync(html, '<!doctype html><title>Local file</title><body>Local fixture</body>');
    const local = await check(pathToFileURL(html).href, join(dir, 'local shot.png'));
    assert.equal(local.code, 0, local.stderr);
    assert.equal(JSON.parse(local.stdout).title, 'Local file');
  });
  await t.test('embedded production invocation works from a different working directory', async () => {
    const result = await check(url, join(dir, 'embedded.png'), [], 'viewport', {
      PROVERB_NODE_MODULES: resolve('node_modules'),
    }, true);
    assert.equal(result.code, 0, result.stderr);
    assert.equal(JSON.parse(result.stdout).title, 'Browser fixture');
    assert.equal(readFileSync(join(dir, 'embedded.png')).subarray(0, 8).toString('hex'), '89504e470d0a1a0a');
  });
  await t.test('screenshot write failures are surfaced', async () => {
    const result = await check(url, dir);
    assert.notEqual(result.code, 0);
    assert.match(result.stderr, /Browser check failed/);
    assert.equal(result.stdout, '');
  });
  await t.test('failed action is a failure, not a successful screenshot', async () => {
    const result = await check(url, join(dir, 'fail.png'), [{ type: 'click', selector: '#absent' }]);
    assert.notEqual(result.code, 0);
    assert.match(result.stderr, /Action click failed/);
    assert.equal(result.stdout, '');
  });
  await t.test('HTTP navigation error is not successful verification', async () => {
    const result = await check(`${url}/missing`, join(dir, 'missing.png'));
    assert.notEqual(result.code, 0);
    assert.match(result.stderr, /HTTP 404/);
  });
  await t.test('rejects malformed actions before launching', async () => {
    for (const actions of [null, {}, [null], [{ type: 'unknown' }], [{ type: 'wait', ms: -1 }], [{ type: 'wait', ms: 30001 }]]) {
      const result = await check(url, join(dir, 'invalid.png'), actions);
      assert.notEqual(result.code, 0);
      assert.match(result.stderr, /invalid input/);
    }
  });
  await t.test('missing browser reports actionable dependency instructions', async () => {
    const result = await check(url, join(dir, 'no-browser.png'), [], 'viewport', { PLAYWRIGHT_BROWSERS_PATH: dir });
    assert.notEqual(result.code, 0);
    assert.match(result.stderr, /Chromium browser not installed/);
    assert.match(result.stderr, /npx playwright install chromium/);
  });
});
