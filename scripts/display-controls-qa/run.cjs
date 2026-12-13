const { spawn } = require('node:child_process');
const fs = require('node:fs');
const { chromium } = require(process.argv.slice(2).find(arg => !arg.startsWith('--')) || 'playwright');
const url = 'http://127.0.0.1:1427/scripts/display-controls-qa/index.html';
const smoke = process.argv.includes('--smoke');
const variants = values => smoke ? values.slice(0, 1) : values;

async function run(directory, verify) {
    fs.mkdirSync(directory, { recursive: true });
    const server = spawn(process.execPath, ['node_modules/vite/bin/vite.js', '--config', 'scripts/display-controls-qa/vite.config.mjs'], { windowsHide: true, stdio: 'pipe' });
    let log = '';
    server.stdout.on('data', b => log += b);
    server.stderr.on('data', b => log += b);
    const errors = [];
    let browser;
    try {
        for (let attempt = 0; ; attempt++) {
            if (server.exitCode !== null || attempt > 40) throw new Error('QA server failed: ' + log);
            try { if ((await fetch(url)).ok) break; } catch {}
            await new Promise(resolve => setTimeout(resolve, 250));
        }
        browser = await chromium.launch({ channel: 'msedge', headless: true });
        const openPage = async context => {
            const page = await context.newPage();
            page.on('pageerror', error => errors.push(error.stack || error.message));
            page.on('requestfailed', request => {
                if (request.resourceType() === 'script') errors.push(request.url());
            });
            await page.goto(url, { waitUntil: 'domcontentloaded' });
            await page.waitForFunction(() => window.qa?.render, undefined, { timeout: 10000 });
            return page;
        };
        const count = await verify(browser, openPage);
        if (!Number.isSafeInteger(count) || count <= 0) throw new Error('No QA scenarios ran.');
        if (errors.length) throw new Error(errors.join('\n'));
    } catch (error) {
        if (errors.length) console.error('Page errors:', errors);
        throw error;
    } finally {
        try { await browser?.close(); } finally { server.kill(); }
    }
}

module.exports = { run, variants };
