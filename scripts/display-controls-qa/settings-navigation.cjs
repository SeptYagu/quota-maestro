// Exercise the actual section controls without a running app or provider accounts.
const { run, languages, variants } = require('./run.cjs');
const assert = require('node:assert/strict');

run('output/settings-navigation', async (browser, openPage) => {
  let count = 0;
  for (const deviceScaleFactor of variants([1, 1.75, 2.5])) {
    const context = await browser.newContext({ deviceScaleFactor });
    const page = await openPage(context);
    for (const colorScheme of variants(['light', 'dark'])) {
      await page.emulateMedia({ colorScheme });
      for (const language of variants(languages)) {
        for (const [width, height] of [[760, 500], [960, 700]]) {
          await page.setViewportSize({ width, height });
          await page.evaluate(lang => window.qa.render({ language: lang }, null, false, 'settings'), language);
          await page.locator('#settings-tab-overlay').click();
          assert.equal(await page.locator('[data-app-settings="overlay"] input[type=range]').nth(1).inputValue(), '23');
          for (const provider of ['codex', 'antigravity', 'claude', 'dsh']) {
            await page.locator('#settings-tab-' + provider).click();
            const issues = await page.evaluate(() => {
              const problems = [];
              const panel = document.querySelector('.settings-content');
              const header = panel.querySelector('.source-header');
              const bottom = panel.getBoundingClientRect().bottom;
              const buttons = header.querySelectorAll('nav button');
              if (buttons.length !== 4 || header.getBoundingClientRect().bottom >= bottom) problems.push('header');
              if ([...document.querySelectorAll('.settings-nav span')].some(el => el.scrollWidth > el.clientWidth + 1)) problems.push('sidebar');
              if (panel.scrollWidth > panel.clientWidth + 1) problems.push('overflow');
              const monitor = panel.querySelector('input[type="checkbox"]');
              if (monitor.getBoundingClientRect().bottom > bottom) problems.push('monitor');
              for (const btn of [...buttons].reverse()) {
                btn.click();
                const id = btn.getAttribute('aria-controls');
                const heading = document.getElementById(id);
                const rect = heading.getBoundingClientRect();
                if (document.activeElement !== heading || rect.top < header.getBoundingClientRect().bottom - 1 || rect.bottom > bottom + 1) problems.push(id);
              }
              return problems;
            });
            assert.deepEqual(issues, [], JSON.stringify({ deviceScaleFactor, colorScheme, language, width, provider, issues }));
            count++;
          }
        }
      }
    }
    await context.close();
  }
  console.log('Settings navigation:', count, 'scenarios passed');
  return count;
}).catch(error => { console.error(error); process.exitCode = 1; });
