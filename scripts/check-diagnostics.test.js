import assert from 'node:assert/strict';
import test from 'node:test';
import { parseDiagnostics, newDiagnostics } from './check-diagnostics.js';

test('diagnostic baselines ignore line shifts but reject new occurrences and messages', () => {
  const original = '123 ERROR "src/chat.js" 4:3 "Missing value"';
  const baseline = parseDiagnostics(original);
  assert.deepEqual(newDiagnostics(parseDiagnostics(original.replace('4:3', '20:8')), baseline), []);
  const duplicate = parseDiagnostics(`${original}\n${original}`);
  assert.equal(newDiagnostics(duplicate, baseline)[0].added, 1);
  assert.equal(newDiagnostics(parseDiagnostics(original.replace('Missing value', 'Wrong value')), baseline).length, 1);
});

test('warnings fail even if an old baseline contains an allowance', () => {
  const warnings = parseDiagnostics('123 WARNING "src/chat.svelte" 4:3 "Missing accessible label"');
  assert.equal(newDiagnostics(warnings, warnings)[0].added, 1);
});

test('diagnostic parsing preserves quoted paths, escaped messages and warning severity', () => {
  const output = '123 WARNING "src/a b.svelte" 3:1 "Use \\"class\\" instead"\n123 COMPLETED 1 FILES 0 ERRORS 1 WARNINGS';
  const parsed = parseDiagnostics(output);
  assert.equal(Object.keys(parsed).length, 1);
  assert.deepEqual(JSON.parse(Object.keys(parsed)[0]), ['WARNING', 'src/a b.svelte', 'Use "class" instead']);
});
