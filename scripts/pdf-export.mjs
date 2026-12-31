#!/usr/bin/env node
// PDF export helper for Proverb's export_pdf tool and the chat's PDF buttons.
// Usage: node pdf-export.mjs <html-file> <pdf-output-path>
// Renders the HTML file in headless Chromium and writes a paginated PDF.
//
// Requires playwright or playwright-core to be installed. Resolution order:
//   1. PROVERB_NODE_MODULES env var (including Proverb's user-local tooling)
//   2. The current working directory's node_modules
//   3. The helper script's node_modules (development fallback)

import { createRequire } from 'module';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

const require = createRequire(import.meta.url);

const [htmlPath, pdfPath] = process.argv.slice(2);

if (!htmlPath || !pdfPath) {
  console.error('Usage: pdf-export.mjs <html-file> <pdf-output-path>');
  process.exit(1);
}

// Resolve playwright from various locations (same order as browser-check.mjs).
function resolvePlaywright() {
  const candidates = [];

  if (process.env.PROVERB_NODE_MODULES) {
    candidates.push(join(process.env.PROVERB_NODE_MODULES, 'playwright'));
    candidates.push(join(process.env.PROVERB_NODE_MODULES, 'playwright-core'));
  }

  if (process.env.PROVERB_BROWSER_MANAGED === '1') {
    for (const candidate of candidates) {
      try { return require(candidate); } catch {}
    }
    throw new Error('Playwright is unavailable. Open Settings → Browser tooling to review and approve setup.');
  }

  try {
    const cwd = process.cwd();
    candidates.push(join(cwd, 'node_modules', 'playwright'));
    candidates.push(join(cwd, 'node_modules', 'playwright-core'));
  } catch {}

  candidates.push('playwright', 'playwright-core');

  for (const candidate of candidates) {
    try {
      return require(candidate);
    } catch (e) {}
  }

  throw new Error(
    'PDF export failed: playwright not found. Install it with: npm install playwright\n' +
    'Or: npm install playwright-core (for lighter weight, no browser download)\n' +
    'Then install the browser: npx playwright install chromium'
  );
}

let playwright;
try {
  playwright = resolvePlaywright();
} catch (e) {
  console.error(e.message);
  process.exit(1);
}

const { chromium } = playwright;

(async () => {
  let browser;
  // Bound the whole export, including launch, render, and shutdown.
  const watchdog = setTimeout(() => {
    console.error('PDF export failed: exceeded the 60 second export timeout');
    process.exitCode = 1;
    setTimeout(() => process.exit(1), 2000).unref();
    if (browser) browser.close().catch(() => {});
  }, 60000);
  watchdog.unref();

  try {
    browser = await chromium.launch({ headless: true });
    const context = await browser.newContext();
    const page = await context.newPage();
    page.setDefaultTimeout(5000);

    await page.goto(pathToFileURL(htmlPath).href, { waitUntil: 'load', timeout: 30000 });
    // Let fonts/images settle before printing.
    await page.evaluate(() => document.fonts ? document.fonts.ready : Promise.resolve());
    await page.waitForTimeout(250);

    await page.pdf({
      path: pdfPath,
      format: 'A4',
      printBackground: true,
      // ~10% margins on all sides (A4: 210x297mm → ~21mm / ~30mm).
      margin: { top: '21mm', bottom: '30mm', left: '21mm', right: '21mm' },
      displayHeaderFooter: true,
      headerTemplate: '<span></span>',
      footerTemplate:
        '<div style="font-size: 9px; color: #888; width: 100%; text-align: center; font-family: sans-serif;">' +
        '<span class="pageNumber"></span> / <span class="totalPages"></span></div>',
    });

    await browser.close();
    browser = undefined;
    console.log(JSON.stringify({ ok: true, path: pdfPath }));
  } catch (e) {
    if (e.message.includes("Executable doesn't exist")) {
      console.error('PDF export failed: Chromium browser not installed.');
      console.error(process.env.PROVERB_BROWSER_MANAGED === '1'
        ? 'Open Settings → Browser tooling to review and approve Chromium setup.'
        : 'Install it with: npx playwright install chromium');
      console.error('Original error:', e.message);
    } else {
      console.error('PDF export failed:', e.message);
    }
    process.exitCode = 1;
  } finally {
    if (browser) await browser.close().catch(() => {});
    clearTimeout(watchdog);
  }
})();