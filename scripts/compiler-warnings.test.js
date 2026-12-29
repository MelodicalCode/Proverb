import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
import { compile, preprocess } from 'svelte/compiler';
import config from '../svelte.config.js';

/** @param {string} directory @returns {string[]} */
function components(directory) {
  return readdirSync(directory, { withFileTypes: true }).flatMap(entry => {
    const path = join(directory, entry.name);
    return entry.isDirectory() ? components(path) : path.endsWith('.svelte') ? [path] : [];
  });
}

test('application components compile without suppressed Svelte warnings', () => {
  for (const filename of components('src')) {
    const source = readFileSync(filename, 'utf8');
    const result = compile(source, { filename, generate: 'client', dev: true });
    assert.deepEqual(result.warnings.map(warning => `${warning.code}: ${warning.message}`), [], filename);
  }
});

test('generated SvelteKit root declarations migrate without suppressing warnings', async () => {
  const source = '<script>let constructors = $state([null]);</script>{#if constructors[0]}{@const Component = constructors[0]}<Component />{/if}';
  for (const filename of ['/app/.svelte-kit/generated/root.svelte', 'C:\\app\\.svelte-kit\\generated\\root.svelte']) {
    const migrated = await preprocess(source, config.preprocess, { filename });
    assert.ok(migrated.code.includes('{const Component = $derived(constructors[0])}'));
    assert.deepEqual(compile(migrated.code, { filename, generate: 'client' }).warnings, []);
  }
  const ordinary = await preprocess(source, config.preprocess, { filename: '/app/src/Example.svelte' });
  assert.equal(ordinary.code, source);
});
