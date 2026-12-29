import assert from 'node:assert/strict';
import test from 'node:test';
import { createServer } from 'vite';

test('dev components include their styles without separate compiler-cache-dependent requests', async () => {
  const server = await createServer({
    server: { middlewareMode: true, hmr: false },
  });
  try {
    for (const path of [
      '/src/lib/components/StatusBar.svelte',
      '/src/lib/components/ChatPanel.svelte',
    ]) {
      const result = await server.transformRequest(path);
      assert.ok(result?.code.includes('append_styles'), `${path} must inject its styles`);
      assert.doesNotMatch(result.code, /import\s+["'][^"']*\?svelte&type=style/);
    }
  } finally {
    await server.close();
  }
});
