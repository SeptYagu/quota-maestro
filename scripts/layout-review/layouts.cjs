const assert = require('node:assert/strict');

const languages = ['zh-CN', 'zh-Hant', 'en-US', 'ru-RU'];
const sizes = [
  [320, 640], [360, 780], [380, 250], [479, 740], [480, 740], [568, 320],
  [719, 500], [720, 500], [760, 500], [899, 680], [900, 680], [960, 700], [1440, 900],
];

// Check the scrolling panel itself, not only the document (the native host clips it).
function measure(key) {
  const issues = [];
  const one = css => document.querySelector(css);
  const box = css => one(css).getBoundingClientRect();
  const overflow = el => el.scrollWidth - el.clientWidth;
  const settings = Boolean(one('.settings-content'));
  const panel = one(settings ? '.settings-content' : '.viz-root main');
  const result = { key, width: innerWidth, height: innerHeight, issues, rootOverflow: overflow(one('html')),
    panelOverflow: overflow(panel), panelWidth: panel.clientWidth, controls: 0 };
  if (result.rootOverflow || result.panelOverflow) issues.push('horizontal overflow');
  for (const el of document.querySelectorAll('.settings-page, .settings-surface, .settings-nav, .settings-tab span, .viz-card, .viz-header, .viz-grid, .section-jumps, .source-header')) {
    if (el.clientWidth && overflow(el) > 1) issues.push(el.className + ' +' + overflow(el));
  }
  if (settings) {
    const picker = one('.settings-picker').offsetWidth > 0;
    if (picker !== (innerWidth < 720)) issues.push('wrong navigation');
    const title = box('.settings-page h2'), surface = box('.settings-surface');
    result.inset = surface.left;
    if (Math.abs(title.left - surface.left) > 1) issues.push('misaligned title');
    result.groupGap = getComputedStyle(one('.settings-page')).rowGap;
  } else {
    const plots = Array.from(document.querySelectorAll('.viz-chart'), el => el.getBoundingClientRect());
    const sameRow = Math.abs(plots[0].y - plots[1].y) <= 1;
    if (sameRow !== (innerWidth >= 1024)) issues.push('chart alignment');
    result.axes = plots.map(r => r.y + r.height - 28);
    result.inset = box('.viz-grid').x;
    if (result.inset !== box('.viz-windows').x) issues.push('misaligned table');
    for (const svg of document.querySelectorAll('.viz-chart')) {
      const bounds = svg.getBoundingClientRect();
      const ticks = [...svg.querySelectorAll('text[text-anchor=middle]')].map(t => t.getBoundingClientRect());
      if (ticks.some((r, i) => i && r.left < ticks[i - 1].right + 1)) issues.push('overlapping time ticks');
      if (Array.from(svg.querySelectorAll('text')).some(t => {
        const r = t.getBoundingClientRect();
        return r.left < bounds.left - 1 || r.right > bounds.right + 1;
      })) issues.push('clipped chart labels');
    }
    const table = one('.viz-windows .viz-table-scroll');
    result.tableOverflow = overflow(table);
    if (overflow(table) && (!table.hasAttribute('aria-describedby') || table.tabIndex !== 0)) issues.push('table scrolling');
  }
  for (const el of panel.querySelectorAll('button, input, select, textarea, summary, [role=img][tabindex="0"]')) {
    if (!el.getBoundingClientRect().width || el.matches(':disabled')) continue;
    el.scrollIntoView({ block: 'center', inline: 'nearest' });
    const rect = el.getBoundingClientRect();
    const hit = document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2);
    if (!el.contains(hit)) issues.push('obscured ' + (el.id || el.tagName + '.' + el.getAttribute('class')));
    result.controls++;
  }
  panel.scrollTop = 0;
  one('.window-ui').scrollTop = 0;
  return result;
}

module.exports = async ({ open, selectPage, tabs, settle, capture, axe, report }) => {
  const audit = async (page, key) => {
    if (!axe) return;
    if (!await page.evaluate(() => Boolean(window.axe))) await page.addScriptTag({ path: axe });
    const issues = await page.evaluate(async () => {
      const { violations } = await axe.run({ resultTypes: ['violations'] });
      return violations.map(({ id, impact, nodes }) => ({ id, impact,
        nodes: nodes.map(({ target, failureSummary }) => [target, failureSummary]) }));
    });
    report.accessibility.push({ key, issues });
    if (issues.length) console.log('axe', key, issues.map(issue => issue.id));
  };
  for (const locale of languages) {
    for (const theme of ['light', 'dark']) {
      const dpr = theme === 'dark' ? 1.75 : 1;
      for (const route of ['settings', 'history']) {
        const page = await open(route, 960, 700, { locale, theme, dpr });
        const widths = route === 'settings' ? sizes : sizes.concat([[760, 520], [1023, 760], [1024, 760], [1040, 760]]);
        for (const tab of route === 'settings' ? tabs : ['history-view']) {
          if (route === 'settings') {
            await selectPage(page, tab);
            // Chromium can report non-empty boxes even inside a closed disclosure.
            // Actually open the details before testing each control for pointer access.
            for (const summary of await page.locator('.settings-content details > summary').all()) {
              if (await summary.evaluate(el => !el.parentElement.open)) await summary.click();
            }
            assert.equal(await page.locator('.settings-content details:not([open])').count(), 0);
          }
          const key = [tab, locale, theme].join('-');
          for (const [width, height] of widths) {
            await page.setViewportSize({ width, height });
            await settle(page);
            const layout = await page.evaluate(measure, key);
            report.layouts.push({ ...layout, dpr });
            if (layout.issues.length) console.log(key, width, height, layout.issues);
            if (width === (theme === 'dark' ? 360 : 960)) await audit(page, key);
            if (locale === 'zh-CN' && theme === 'light' && (
              (tab === 'general' && [479, 480, 719, 720, 899, 900].includes(width)) ||
              (tab === 'history-view' && [1023, 1024].includes(width))
            )) await capture(page, key + '-' + width);
          }
        }
        await page.close();
      }
      if (axe) for (const route of ['tray-menu', '']) {
        const page = await open(route, route ? 400 : 900, route ? 650 : 240, { locale, theme });
        await audit(page, [route || 'overlay-window', locale, theme].join('-'));
        await page.close();
      }
      console.log(locale, theme, 'measured', report.layouts.length, 'layouts');
    }
  }
  assert.equal(report.layouts.filter(row => row.issues.length).length, 0, 'See layout failures in review.json');
  assert.equal(report.accessibility.filter(row => row.issues.length).length, 0, 'See axe failures in review.json');
};
