import assert from 'node:assert/strict';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { resolve } from 'node:path';
import test from 'node:test';

test('production editor dependencies initialize without circular chunk errors', {
  skip: !existsSync('build/_app/immutable/chunks') && 'Run npm run build first',
}, async () => {
  const directory = resolve('build/_app/immutable/chunks');
  const chunks = readdirSync(directory).filter(name => name.endsWith('.js'));
  const historyChunks = chunks.filter(name => readFileSync(resolve(directory, name), 'utf8').includes('closeHistory'));
  assert.ok(historyChunks.length > 0, 'Run npm run build before the production startup test');
  for (const name of historyChunks) {
    await import(pathToFileURL(resolve(directory, name)).href);
  }
});
