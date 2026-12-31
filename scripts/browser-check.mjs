#!/usr/bin/env node
// Browser check helper for Proverb's browser_check tool.
// Usage: node browser-check.mjs <url> <screenshot-path> <actions-json> <full|viewport>
// Outputs JSON: { url, title, dom, consoleErrors }
//
// Requires playwright or playwright-core to be installed. Resolution order:
//   1. PROVERB_NODE_MODULES env var (including Proverb's user-local tooling)
//   2. The current working directory's node_modules
//   3. The helper script's node_modules (development fallback)

import { createRequire } from 'module';
import { join } from 'node:path';

const require = createRequire(import.meta.url);

const [url, screenshotPath, actionsJson, captureMode] = process.argv.slice(2);

if (!url || !screenshotPath) {
  console.error('Usage: browser-check.mjs <url> <screenshot-path> <actions-json> <full|viewport>');
  process.exit(1);
}

let actions = [];
try {
  const parsedUrl = new URL(url);
  if (!['http:', 'https:', 'file:'].includes(parsedUrl.protocol)) {
    throw new Error('url must use http, https, or file');
  }
  actions = JSON.parse(actionsJson || '[]');
  if (!Array.isArray(actions) || actions.length > 50) {
    throw new Error('actions must be an array containing at most 50 actions');
  }
  for (const action of actions) {
    if (!action || !['click', 'type', 'wait', 'press'].includes(action.type)) {
      throw new Error('each action must have a supported type: click, type, wait, press');
    }
    if (action.type !== 'wait' && (typeof action.selector !== 'string' || !action.selector.trim())) {
      throw new Error(`${action.type} action requires selector`);
    }
    if (['type', 'press'].includes(action.type) &&
        (typeof action.text !== 'string' || (action.type === 'press' && !action.text))) {
      throw new Error(`${action.type} action requires text`);
    }
    if (action.type === 'wait' && action.ms !== undefined &&
        (!Number.isInteger(action.ms) || action.ms < 0 || action.ms > 30000)) {
      throw new Error('wait ms must be an integer between 0 and 30000');
    }
  }
} catch (e) {
  console.error('Browser check failed: invalid input:', e.message);
  process.exit(1);
}

// Resolve playwright from various locations.
function resolvePlaywright() {
  const candidates = [];
  
  // 1. PROVERB_NODE_MODULES env var
  if (process.env.PROVERB_NODE_MODULES) {
    candidates.push(join(process.env.PROVERB_NODE_MODULES, 'playwright'));
    candidates.push(join(process.env.PROVERB_NODE_MODULES, 'playwright-core'));
  }
  
  // App invocations use exactly the root selected by readiness/setup.
  if (process.env.PROVERB_BROWSER_MANAGED === '1') {
    for (const candidate of candidates) {
      try { return require(candidate); } catch {}
    }
    throw new Error('Playwright is unavailable. Open Settings → Browser tooling to review and approve setup.');
  }

  // 2. Try to resolve from cwd
  try {
    const cwd = process.cwd();
    candidates.push(join(cwd, 'node_modules', 'playwright'));
    candidates.push(join(cwd, 'node_modules', 'playwright-core'));
  } catch (e) {}
  
  // 3. Resolve relative to this helper, not the process working directory.
  candidates.push('playwright', 'playwright-core');

  for (const candidate of candidates) {
    try {
      return require(candidate);
    } catch (e) {}
  }
  
  throw new Error(
    'Browser check failed: playwright not found. Install it with: npm install playwright\n' +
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
  const consoleErrors = [];
  // Bound the whole check, including launch, many actions, and browser shutdown.
  const watchdog = setTimeout(() => {
    console.error('Browser check failed: exceeded the 90 second check timeout');
    process.exitCode = 1;
    setTimeout(() => process.exit(1), 2000).unref();
    if (browser) browser.close().catch(() => {});
  }, 90000);
  watchdog.unref();

  try {
    browser = await chromium.launch({ headless: true });
    const context = await browser.newContext();
    const page = await context.newPage();
    page.setDefaultTimeout(5000);
    page.setDefaultNavigationTimeout(30000);
    
    // Capture console errors
    page.on('console', msg => {
      if (msg.type() === 'error' || msg.type() === 'warning') {
        if (consoleErrors.length < 100) consoleErrors.push(`[${msg.type()}] ${msg.text()}`);
      }
    });
    
    page.on('pageerror', error => {
      if (consoleErrors.length < 100) consoleErrors.push(`[pageerror] ${error.message}`);
    });

    // Long polling and streaming applications may never become network-idle.
    const response = await page.goto(url, { waitUntil: 'domcontentloaded', timeout: 30000 });
    if (response && response.status() >= 400) {
      throw new Error(`Navigation returned HTTP ${response.status()} for ${page.url()}`);
    }
    
    // Perform actions
    for (const action of actions) {
      const { type, selector, text, ms } = action;
      
      try {
        switch (type) {
          case 'click':
            if (!selector) throw new Error('click action requires selector');
            await page.click(selector, { timeout: 5000 });
            break;
            
          case 'type':
            if (!selector) throw new Error('type action requires selector');
            await page.type(selector, text, { timeout: 5000 });
            break;
            
          case 'wait':
            await page.waitForTimeout(ms ?? 1000);
            break;
            
          case 'press':
            if (!selector) throw new Error('press action requires selector');
            if (!text) throw new Error('press action requires key (text)');
            await page.press(selector, text, { timeout: 5000 });
            break;
            
          default:
            throw new Error(`Unknown action type: ${type}`);
        }
      } catch (e) {
        throw new Error(`Action ${type} failed: ${e.message}`);
      }
    }
    
    // Wait a bit for any final renders
    await page.waitForTimeout(500);
    
    // Extract DOM state (simplified: visible text + structure)
    const dom = await page.evaluate(() => {
      const body = document.body;
      if (!body) return '(no body)';
      
      // Get visible text
      const text = body.innerText || body.textContent || '';
      
      // Get structure summary
      const elements = Array.from(body.querySelectorAll('*')).slice(0, 50);
      const structure = elements.map(el => {
        const tag = el.tagName.toLowerCase();
        const id = el.id ? `#${el.id}` : '';
        // className can be a string or DOMTokenList (for SVG elements)
        const classStr = typeof el.className === 'string' ? el.className : el.className.baseVal || '';
        const classes = classStr ? `.${classStr.split(' ').filter(c => c).join('.')}` : '';
        return `${tag}${id}${classes}`;
      }).join(', ');
      
      return `Text: ${text.substring(0, 2000)}\n\nStructure (first 50 elements): ${structure}`;
    });
    
    // Take screenshot
    const screenshotOptions = captureMode === 'full' 
      ? { fullPage: true }
      : { fullPage: false };
    
    await page.screenshot({ path: screenshotPath, ...screenshotOptions });
    
    // Get final URL and title
    const finalUrl = page.url();
    const title = await page.title();
    
    // Output result
    const result = {
      url: finalUrl,
      title,
      dom,
      consoleErrors,
    };
    
    await browser.close();
    browser = undefined;
    console.log(JSON.stringify(result));
    
  } catch (e) {
    // Detect missing browser and provide install instructions
    if (e.message.includes("Executable doesn't exist")) {
      console.error('Browser check failed: Chromium browser not installed.');
      console.error(process.env.PROVERB_BROWSER_MANAGED === '1'
        ? 'Open Settings → Browser tooling to review and approve Chromium setup.'
        : 'Install it with: npx playwright install chromium');
      console.error('Original error:', e.message);
    } else {
      console.error('Browser check failed:', e.message);
    }
    process.exitCode = 1;
  } finally {
    if (browser) await browser.close().catch(() => {});
    clearTimeout(watchdog);
  }
})();