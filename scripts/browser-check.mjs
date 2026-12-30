#!/usr/bin/env node
// Browser check helper for Proverb's browser_check tool.
// Usage: node browser-check.mjs <url> <screenshot-path> <actions-json> <full|viewport>
// Outputs JSON: { url, title, dom, consoleErrors }
//
// Requires playwright or playwright-core to be installed. Resolution order:
//   1. PROVERB_NODE_MODULES env var (set by Proverb to the project's node_modules)
//   2. Local node_modules (cwd)
//   3. Global node_modules

import { createRequire } from 'module';
import { writeFileSync } from 'fs';
import { join, dirname } from 'path';

const require = createRequire(import.meta.url);

const [url, screenshotPath, actionsJson, captureMode] = process.argv.slice(2);

if (!url || !screenshotPath) {
  console.error('Usage: browser-check.mjs <url> <screenshot-path> <actions-json> <full|viewport>');
  process.exit(1);
}

let actions = [];
try {
  actions = JSON.parse(actionsJson || '[]');
} catch (e) {
  console.error('Invalid actions JSON:', e.message);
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
  
  // 2. Local node_modules
  candidates.push('playwright');
  candidates.push('playwright-core');
  
  // 3. Try to resolve from cwd
  try {
    const cwd = process.cwd();
    candidates.push(join(cwd, 'node_modules', 'playwright'));
    candidates.push(join(cwd, 'node_modules', 'playwright-core'));
  } catch (e) {}
  
  for (const candidate of candidates) {
    try {
      return require(candidate);
    } catch (e) {}
  }
  
  throw new Error(
    'playwright not found. Install it with: npm install playwright\n' +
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
  
  try {
    browser = await chromium.launch({ headless: true });
    const context = await browser.newContext();
    const page = await context.newPage();
    
    // Capture console errors
    page.on('console', msg => {
      if (msg.type() === 'error' || msg.type() === 'warning') {
        consoleErrors.push(`[${msg.type()}] ${msg.text()}`);
      }
    });
    
    // Navigate
    await page.goto(url, { waitUntil: 'networkidle', timeout: 30000 });
    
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
            if (!text) throw new Error('type action requires text');
            await page.type(selector, text, { timeout: 5000 });
            break;
            
          case 'wait':
            await page.waitForTimeout(ms || 1000);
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
        consoleErrors.push(`[action-error] ${type}: ${e.message}`);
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
    
    console.log(JSON.stringify(result, null, 2));
    
  } catch (e) {
    // Detect missing browser and provide install instructions
    if (e.message.includes('Executable doesn\'t exist') || e.message.includes('browserType.launch')) {
      console.error('Browser check failed: Chromium browser not installed.');
      console.error('Install it with: npx playwright install chromium');
      console.error('Original error:', e.message);
    } else {
      console.error('Browser check failed:', e.message);
    }
    process.exit(1);
  } finally {
    if (browser) {
      await browser.close();
    }
  }
})();