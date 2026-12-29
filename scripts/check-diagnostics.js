import { readFileSync, writeFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

export function parseDiagnostics(output) {
  const counts = {};
  for (const line of output.split('\n')) {
    const match = line.match(/^\d+ (ERROR|WARNING) ("(?:[^"\\]|\\.)*") \d+:\d+ ("(?:[^"\\]|\\.)*")$/);
    if (!match) continue;
    const key = JSON.stringify([match[1], JSON.parse(match[2]), JSON.parse(match[3])]);
    counts[key] = (counts[key] || 0) + 1;
  }
  return counts;
}

export function newDiagnostics(actual, baseline) {
  return Object.entries(actual).flatMap(([key, count]) => {
    // Warnings have been cleared; the baseline is only for remaining type errors.
    const allowance = JSON.parse(key)[0] === 'WARNING' ? 0 : (baseline[key] || 0);
    const added = count - allowance;
    return added > 0 ? [{ diagnostic: JSON.parse(key), added }] : [];
  });
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const result = spawnSync(process.execPath, [
    'node_modules/svelte-check/bin/svelte-check', '--tsconfig', './jsconfig.json', '--output', 'machine',
  ], { encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 });
  const output = result.stdout || '';
  if (result.error || !/^\d+ COMPLETED /m.test(output) || ![0, 1].includes(result.status)) {
    console.error(result.error || result.stderr || output || 'svelte-check did not finish');
    process.exit(1);
  }
  const actual = parseDiagnostics(output);
  const totals = output.match(/^\d+ COMPLETED \d+ FILES (\d+) ERRORS (\d+) WARNINGS/m);
  const parsedTotal = Object.values(actual).reduce((sum, count) => sum + count, 0);
  if (!totals || parsedTotal !== Number(totals[1]) + Number(totals[2])) {
    console.error('Could not parse every checker diagnostic; refusing to apply the baseline.');
    process.exit(1);
  }
  const baselinePath = new URL('../check-baseline.json', import.meta.url);
  if (process.argv.includes('--update-baseline')) {
    const errors = Object.entries(actual).filter(([key]) => JSON.parse(key)[0] === 'ERROR');
    writeFileSync(baselinePath, `${JSON.stringify(Object.fromEntries(errors.sort()), null, 2)}\n`);
    console.log('Updated the explicit static-check backlog. Review this diff before accepting it.');
  } else {
    const baseline = JSON.parse(readFileSync(baselinePath, 'utf8'));
    const added = newDiagnostics(actual, baseline);
    for (const { diagnostic: [severity, file, message], added: count } of added) {
      console.error(`${severity} ${file}: ${message} (${count} new)`);
    }
    const total = Object.values(actual).reduce((sum, count) => sum + count, 0);
    console.log(`Static check: ${added.length} new diagnostic groups; ${total} current diagnostics compared with check-baseline.json.`);
    if (added.length) process.exitCode = 1;
  }
}
