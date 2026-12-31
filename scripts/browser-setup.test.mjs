// Actual Svelte component in an isolated browser page; Tauri IPC is fake.
// No app server, dependency installation, or external requests are used.
import test from 'node:test';
import assert from 'node:assert/strict';
import { resolve } from 'node:path';
import { build } from 'vite';
import { compile } from 'svelte/compiler';
import { chromium } from 'playwright-core';

const component = resolve('src/lib/components/BrowserSetup.svelte');

test('settings opening and refresh never install; only explicit approval installs', async () => {
    const fixture = `<script>
        import BrowserSetup from ${JSON.stringify(component)};
        let open = $state(false);
    </script>
    <button onclick={() => open = !open}>Settings</button>
    {#if open}<BrowserSetup />{/if}`;
    const bundle = await build({
        configFile: false,
        logLevel: 'silent',
        plugins: [{
            name: 'browser-setup-fixture',
            resolveId(id) { if (id === 'fixture-entry' || id === 'fixture-component') return `\0${id}`; },
            load(id) {
                if (id === '\0fixture-entry') return "import { mount } from 'svelte'; import App from 'fixture-component'; mount(App, { target: document.body });";
                if (id === '\0fixture-component') return compile(fixture, { filename: resolve('BrowserSetupFixture.svelte'), generate: 'client' }).js.code;
            },
            transform(source, id) {
                if (id === component) return compile(source, { filename: component, generate: 'client', css: 'injected' }).js.code;
            },
        }],
        build: { write: false, minify: false, rolldownOptions: { input: 'fixture-entry', output: { format: 'iife' } } },
    });
    const script = bundle.output.find(output => output.type === 'chunk').code;
    const browser = await chromium.launch({ headless: true });
    try {
        const page = await browser.newPage();
        const errors = [];
        page.on('pageerror', error => errors.push(error.message));
        await page.route('**/*', route => route.abort());
        await page.setContent('<!doctype html><title>Browser setup fixture</title><body></body>');
        await page.evaluate(() => {
            window.setupCalls = [];
            window.__TAURI_INTERNALS__ = {
                invoke: async (command, args) => {
                    window.setupCalls.push({ command, args });
                    if (command === 'browser_readiness' || command === 'setup_browser_dependencies') {
                        return { node: true, npm: true, playwright: false, chromium: false, ready: false, installing: false, progress: '', installPath: '/fixture/user-data/browser-tools', instructions: 'Fixture: explicit approval required.' };
                    }
                    return null;
                },
            };
        });
        await page.addScriptTag({ content: script });
        const calls = () => page.evaluate(() => window.setupCalls);
        const installations = async () => (await calls()).filter(call => call.command === 'setup_browser_dependencies');
        assert.deepEqual(await calls(), [], 'closed settings must do nothing');
        await page.getByRole('button', { name: 'Settings', exact: true }).click();
        await page.getByText('Setup needed ·', { exact: false }).waitFor();
        assert.equal((await installations()).length, 0);
        await page.getByRole('button', { name: 'Refresh status' }).click();
        await page.waitForFunction(() => window.setupCalls.filter(call => call.command === 'browser_readiness').length === 2);
        assert.equal((await installations()).length, 0, 'refresh must not install');
        await page.getByRole('button', { name: 'Set up browser tooling…' }).click();
        await page.getByRole('button', { name: 'Approve download and install' }).waitFor();
        assert.equal((await installations()).length, 0, 'opening confirmation must not install');
        await page.getByRole('button', { name: 'Cancel', exact: true }).click();
        assert.equal((await installations()).length, 0, 'cancelling must not install');
        await page.getByRole('button', { name: 'Set up browser tooling…' }).click();
        await page.getByRole('button', { name: 'Approve download and install' }).click();
        await page.waitForFunction(() => window.setupCalls.some(call => call.command === 'setup_browser_dependencies'));
        assert.deepEqual(await installations(), [{ command: 'setup_browser_dependencies', args: { approved: true } }]);
        assert.deepEqual(errors, [], 'component runtime errors');
    } finally {
        await browser.close();
    }
});
