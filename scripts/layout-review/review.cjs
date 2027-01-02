// Offline visual review of the real app entry. No Tauri process, provider account or release is used.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { values } = require('node:util').parseArgs({ options: {
  output: { type: 'string', default: 'output/layout-review' },
  chromium: { type: 'string' }, playwright: { type: 'string' }, axe: { type: 'string' },
  only: { type: 'string' },
} });
const { chromium } = require(values.playwright || 'playwright');
const fixture = fs.readFileSync(path.join(__dirname, 'fixture.js'), 'utf8');
const save = (file, data) => fs.writeFileSync(path.join(values.output, file), JSON.stringify(data, null, 2) + '\n');
const report = { captures: {}, interactions: [], layouts: [], accessibility: [] };
const tabs = ['general', 'overlay', 'rotation', 'history', 'codex', 'claude', 'dsh', 'antigravity', 'minimax'];

async function settle(page) {
  await page.evaluate(async () => {
    await document.fonts.ready;
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  });
}

async function selectPage(page, tab) {
  const picker = page.locator('.settings-picker');
  if (await picker.isVisible()) await picker.selectOption(tab);
  else await page.locator('#settings-tab-' + tab).click();
  await page.locator(`[data-app-settings="${tab}"],[data-provider-settings="${tab}"]`).waitFor();
}

async function capture(page, name) {
  await page.mouse.move(0, 0);
  await settle(page);
  report.captures[name] = await page.evaluate(() => {
    const metrics = { viewport: [innerWidth, innerHeight], dpr: devicePixelRatio,
      locale: document.documentElement.lang, dark: matchMedia('(prefers-color-scheme:dark)').matches };
    for (const selector of ['html', '.settings-shell', '.settings-content', '.settings-nav', '.settings-page',
      '.settings-group', '.settings-group h3', '.settings-surface', '.setting-row', '.source-header',
      '.viz-root', '.viz-root main', '.viz-grid', '.viz-card', '#history-timeline-title',
      '#history-daily-title', '.viz-chart', '.viz-table-scroll', '.overlay-surface', '[role="menu"]']) {
      const el = document.querySelector(selector);
      if (!el) continue;
      const { x, y, width, height } = el.getBoundingClientRect();
      metrics[selector] = { x, y, width, height, overflow: el.scrollWidth - el.clientWidth,
        gap: getComputedStyle(el).gap, padding: getComputedStyle(el).padding };
    }
    return metrics;
  });
  await page.screenshot({ path: path.join(values.output, name + '.png'), animations: 'disabled',
    omitBackground: true, style: 'footer .select-text {visibility:hidden!important}' });
}

async function snapshots(open) {
  const pages = [
    ['settings', 960, 700, 'settings'],
    ['settings', 360, 780, 'settings-narrow'],
    ['settings', 760, 500, 'settings-min-ru', { locale: 'ru-RU', theme: 'dark' }],
    ['history', 1040, 760, 'history'],
    ['history', 360, 780, 'history-narrow'],
    ['history', 1440, 900, 'history-wide-dark', { theme: 'dark' }],
    ['tray-menu', 280, 460, 'tray'],
    ['', 900, 240, 'overlay'],
    ['', 900, 240, 'overlay-stacks', { theme: 'dark', settings: { overlayLayout: 'stacks' } }],
  ];
  for (const [route, width, height, name, options] of pages) {
    const page = await open(route, width, height, options);
    if (route === 'settings') {
      for (const tab of tabs) {
        await selectPage(page, tab);
        await capture(page, name + '-' + tab);
      }
    } else {
      if (!route) {
        const box = await page.locator('.overlay-capsule').boundingBox();
        await page.setViewportSize({ width: Math.ceil(box.width), height: Math.ceil(box.height) });
      }
      await capture(page, name);
    }
    await page.close();
    console.log('Captured', name);
  }
}

async function run() {
  const { createServer } = await import('vite');
  fs.mkdirSync(values.output, { recursive: true });
  const errors = [];
  let browser;
  const server = await createServer({
    cacheDir: 'node_modules/.vite-layout-review',
    server: { watch: null, host: '127.0.0.1', port: 1428, strictPort: false, hmr: false, open: false },
    plugins: [{ name: 'offline-layout-fixture', transformIndexHtml: { order: 'pre', handler(html) {
      const entry = '<script type="module" src="/src/main.tsx"></script>';
      assert(html.includes(entry) && html.includes('<title>QuotaMaestro</title>'));
      return html.replace(entry, () => '<script type="module">' + fixture + '</script>');
    } } }],
  });
  try {
    await server.listen();
    const base = new URL(server.resolvedUrls.local[0]);
    assert.equal(base.hostname, '127.0.0.1');
    browser = await chromium.launch(values.chromium ? { executablePath: values.chromium } : { channel: 'msedge' });
    report.browser = browser.version();
    console.log('Browser', report.browser);
    async function open(route, width, height, options = {}) {
      const { locale = 'zh-CN', theme = 'light', dpr = 1, touch = false, ...scenario } = options;
      const page = await browser.newPage({ viewport: { width, height }, locale, colorScheme: theme, hasTouch: touch,
        serviceWorkers: 'block', timezoneId: 'Asia/Shanghai', deviceScaleFactor: dpr });
      page.setDefaultTimeout(12000);
      page.on('pageerror', error => errors.push(error.message));
      page.on('console', msg => {
        if (msg.type() === 'error' && !msg.text().includes('offline fixture')) errors.push(msg.text());
      });
      await page.route('**/*', request => {
        if (new URL(request.request().url()).origin === base.origin) return request.continue();
        errors.push('Unexpected external request');
        return request.abort();
      });
      await page.clock.setFixedTime(new Date('2026-12-28T10:00:00Z'));
      await page.addInitScript(value => { window.scenario = value; }, { locale, ...scenario });
      await page.goto(new URL('#' + route, base).href);
      await page.waitForFunction(() => window.fixture?.ready &&
        (window.scenario.failSettings || document.documentElement.lang === window.scenario.locale));
      if (route === 'settings' && !scenario.failSettings) await page.locator('#settings-tab-general:visible, .settings-picker:visible').waitFor();
      if (route === 'history' && !scenario.empty && !scenario.failHistory) await page.locator('[data-series="weekly"]').waitFor();
      if (route === 'tray-menu') await page.waitForFunction(() => fixture.calls.some(([cmd]) => cmd === 'layout_tray_menu'));
      if (!route) await page.locator('.overlay-surface').waitFor();
      await settle(page);
      return page;
    }
    const helpers = { open, tabs, selectPage, settle, capture, report, axe: values.axe };
    if (!values.only || values.only === 'snapshots') await snapshots(open);
    if (!values.only || values.only === 'minimax') await require('./minimax.cjs')(helpers);
    if (!values.only || values.only === 'interactions') await require('./interactions.cjs')(helpers);
    if (!values.only || values.only === 'states') await require('./states.cjs')(helpers);
    if (!values.only || values.only === 'layouts') await require('./layouts.cjs')(helpers);
    assert(Object.keys(report.captures).length || report.layouts.length, 'No scenarios ran');
    assert.deepEqual(errors, []);
    console.log('Captures:', Object.keys(report.captures).length, 'interactions:', report.interactions.length,
      'layouts:', report.layouts.length, 'axe:', report.accessibility.length);
  } finally {
    report.errors = errors;
    save('review.json', report);
    if (errors.length) console.error(errors);
    await browser?.close();
    await server.close();
  }
}
run().catch(error => { console.error(error); process.exitCode = 1; });
