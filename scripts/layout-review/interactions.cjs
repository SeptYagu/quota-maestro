const assert = require('node:assert/strict');

const command = (page, key) => page.waitForFunction(cmd => fixture.calls.some(([name]) => name === cmd), key);
const saved = (page, key, expected) => page.waitForFunction(([k, v]) => fixture.settings[k] === v, [key, expected]);
const focused = (page, selector) => page.waitForFunction(css => document.activeElement.matches(css), selector);
const calls = page => page.evaluate(() => fixture.calls.map(([key]) => key));

module.exports = async ({ open, selectPage, settle, capture, report }) => {
  const pass = name => { report.interactions.push(name); console.log('PASS', name); };
  const settings = await open('settings', 960, 700);
  await settings.locator('#settings-tab-general').press('ArrowDown');
  await focused(settings, '#settings-tab-overlay[aria-selected=true]');
  await settings.locator('#overlay-layout').selectOption('stacks');
  await saved(settings, 'overlayLayout', 'stacks');
  const scale = settings.locator('input[type=range]').first();
  await scale.press('ArrowRight');
  await saved(settings, 'scalePercent', 180);
  await settings.locator('.setting-reset').click();
  await saved(settings, 'scalePercent', 175);
  assert.equal(await scale.inputValue(), '175');
  pass('Keyboard navigation, layout save, size slider and reset');

  await settings.locator('#app-theme').selectOption('dark');
  await saved(settings, 'theme', 'dark');
  // WebView2 receives a native theme change. The browser can emulate only its CSS input.
  const surface = () => settings.locator('.settings-content').evaluate(el => getComputedStyle(el).backgroundColor);
  const light = await surface();
  await settings.emulateMedia({ colorScheme: 'dark' });
  assert.notEqual(await surface(), light);
  await settings.emulateMedia({ forcedColors: 'active' });
  await settings.locator('#app-theme').press('Tab');
  await focused(settings, '#overlay-layout:focus-visible');
  await capture(settings, 'settings-contrast');
  await settings.emulateMedia({ colorScheme: 'light', forcedColors: 'none' });
  await settings.locator('#app-theme').selectOption('system');
  await saved(settings, 'theme', 'system');
  pass('Theme patch, media change and visible keyboard focus in forced colors');

  const behavior = settings.locator('[aria-labelledby="settings-behavior"] input[type=checkbox]');
  const edge = behavior.first();
  await edge.click();
  await saved(settings, 'autoEdgeHide', false);
  assert.equal(await behavior.count(), 2);
  await edge.press('Space');
  await saved(settings, 'autoEdgeHide', true);
  assert.equal(await behavior.count(), 3);
  assert(await behavior.nth(1).isChecked());
  pass('Edge grid follows visibility without losing the preference');

  await settings.locator('#settings-tab-overlay').press('Home');
  await settings.locator('.settings-content select').selectOption('ru-RU');
  await settings.waitForFunction(() => document.documentElement.lang === 'ru-RU');
  await settings.locator('#settings-tab-general').press('End');
  await focused(settings, '#settings-tab-minimax');
  await settings.setViewportSize({ width: 360, height: 780 });
  assert.equal(await settings.locator('.settings-picker').inputValue(), 'minimax');
  await selectPage(settings, 'codex');
  await settle(settings); // Let the translated sticky header finish resizing.
  for (const button of await settings.locator('.source-header nav button').all()) {
    await button.press('Enter');
    const id = await button.getAttribute('aria-controls');
    await focused(settings, '#' + id);
    await settle(settings);
    const heading = await settings.locator('#' + id).boundingBox();
    const header = await settings.locator('.source-header').boundingBox();
    assert(heading.y >= header.y + header.height - 1 && heading.y + heading.height <= 740, id);
  }
  await capture(settings, 'settings-ru-lower');
  pass('Russian narrow picker, resize and four section jumps with focus');

  await settings.locator('#codex-quota-display').selectOption('weeklyOnly');
  await settings.waitForFunction(() => fixture.settings.providerPreferences.codex.quotaDisplayMode === 'weeklyOnly');
  await settings.locator('[aria-controls="codex-monitoring-title"]').click();
  const stop = settings.locator('[aria-describedby="stop-warning"][type=checkbox]');
  const previous = await settings.evaluate(() => fixture.revision);
  await stop.click();
  const cancel = settings.locator('[role=group][aria-describedby="stop-warning"] button').first();
  assert(await cancel.evaluate(el => el === document.activeElement));
  await cancel.press('Enter');
  assert(await stop.isChecked());
  assert.equal(await settings.evaluate(() => fixture.revision), previous);
  pass('Provider-only preference and cancellation of protected monitor stop');

  await selectPage(settings, 'history');
  const history = settings.locator('[data-usage-history-settings]');
  await history.locator('select').first().selectOption('3m');
  await history.locator('[role=group] button').last().click();
  assert.equal(await history.locator('select').first().inputValue(), 'all');
  await history.locator('.destructive').click();
  await history.locator('.danger-zone [role=group] button').last().click();
  assert(!((await calls(settings)).includes('clear_usage_history')));
  assert.equal(await settings.evaluate(() => fixture.revision), previous);
  await history.locator('.primary').click();
  await command(settings, 'open_history_window');
  pass('Retention preview, clear cancellation and open-history command');
  await settings.close();

  const mobile = await open('settings', 390, 844, { touch: true, portable: true, locale: 'zh-Hant' });
  assert.equal(await mobile.locator('[aria-labelledby="settings-language-startup"] input').count(), 0);
  await selectPage(mobile, 'rotation');
  await mobile.locator('[data-carousel-settings] label').first().tap();
  await saved(mobile, 'quotaCarouselEnabled', false);
  await mobile.locator('[data-carousel-settings] label').first().tap();
  await saved(mobile, 'quotaCarouselEnabled', true);
  await capture(mobile, 'settings-touch-rotation');
  pass('Portable controls and touch rotation toggle in Traditional Chinese');
  await mobile.close();

  const weekly = await open('settings', 960, 700, {
    locale: 'zh-CN',
    usage: { weeklyOnly: true, fiveHourRemainingPercent: null, fiveHourResetsAt: null, fiveHourBurnRatePerHour: null },
    settings: { dshInstanceId: 'lab', dshAccountId: 'lab-user', dshSessionIds: ['old'],
      providerPreferences: {
        codex: { monitorEnabled: true, protectionEnabled: true, quotaDisplayMode: 'fiveHourOnly' },
        dsh: { monitorEnabled: true, protectionEnabled: false, quotaDisplayMode: 'fiveHourOnly' },
      } },
  });
  for (const provider of ['codex', 'dsh']) {
    await selectPage(weekly, provider);
    const display = weekly.locator('#' + provider + '-quota-display');
    assert.equal(await display.inputValue(), 'weeklyOnly');
    assert(await display.isDisabled());
    assert.equal(await weekly.locator('.setting-thresholds input[type=range]').count(), 1);
    assert.equal(await weekly.evaluate(id => fixture.settings.providerPreferences[id].quotaDisplayMode, provider), 'fiveHourOnly');
    await capture(weekly, 'settings-weekly-only-' + provider);
  }
  assert(!(await calls(weekly)).includes('patch_settings'));
  pass('Weekly-only Codex and DSH show one threshold and preserve the saved five-hour view');
  const account = weekly.locator('#dsh-account');
  assert.equal(await account.inputValue(), 'lab-user');
  assert(await account.isEnabled());
  const connection = weekly.getByRole('group', { name: 'DSH 连接' });
  assert.equal(await connection.count(), 1);
  assert.equal(await connection.locator('input[type=checkbox]').count(), 0);
  await weekly.locator('[aria-describedby="dsh-guard-hint"]').check();
  await weekly.waitForFunction(() => fixture.settings.providerPreferences.dsh.protectionEnabled);
  assert(!(await calls(weekly)).includes('dsh_bind_targets'));
  assert(!(await weekly.getByText('Interface review').count()));
  await weekly.close();
  pass('DSH protection needs only its source switch, with a verified account and no session picker');

  const data = await open('history', 1040, 760);
  const graph = data.locator('.viz-chart[role=img]');
  const provider = data.locator('[role=tab][aria-selected=true]');
  const tooltip = data.locator('[role=tooltip]');
  const chart = await graph.boundingBox();
  await data.mouse.move(chart.x + chart.width - 4, chart.y + 52);
  await tooltip.waitFor();
  assert((await tooltip.textContent()).includes('76%'));
  await data.mouse.move(0, 0);
  await tooltip.waitFor({ state: 'hidden' });
  await graph.press('End');
  await tooltip.waitFor();
  assert.equal(await tooltip.locator('strong').last().innerText(), '42%');
  await graph.press('Home');
  assert.equal(await tooltip.locator('strong').first().innerText(), '100%');
  await graph.press('Escape');
  assert(!await tooltip.isVisible());
  await data.locator('.viz-mode select').selectOption('used');
  await saved(data, 'historyShowUsed', true);
  assert.deepEqual(await data.locator('.viz-legend strong').allTextContents(), ['24%', '58%']);
  pass('Timeline pointer, Home/End, Escape and persistent used/remaining mode');

  await data.emulateMedia({ forcedColors: 'active', colorScheme: 'dark' });
  await capture(data, 'history-contrast-dark');
  assert.equal(await data.locator('.viz-legend').first().evaluate(el =>
    getComputedStyle(el).color === getComputedStyle(el.closest('section')).backgroundColor), false);
  await data.emulateMedia({ forcedColors: 'none', colorScheme: 'light' });

  await provider.press('ArrowRight');
  await focused(data, '[role=tab][aria-selected=true]');
  assert.equal(await provider.innerText(), 'Claude');
  await provider.press('End');
  await data.locator('[data-series=argon]').waitFor();
  await data.locator('.viz-range button').last().click();
  await data.locator('[data-day="89"]').waitFor();
  await data.setViewportSize({ width: 320, height: 690 });
  await settle(data);
  assert.equal(await data.locator('.viz-picker').inputValue(), 'antigravity');
  await data.locator('[aria-controls=history-daily-title]').click();
  await focused(data, '#history-daily-title');
  const first = data.locator('[data-day="0"]');
  await first.press('End');
  await focused(data, '[data-day="89"]');
  await tooltip.waitFor();
  const popup = await tooltip.boundingBox();
  assert(popup.x >= 0 && popup.x + popup.width <= 320);
  assert(await data.locator('[data-day]').evaluateAll(days => days.every(day => {
    const rect = day.querySelector('rect').getBoundingClientRect();
    return Array.from(day.querySelectorAll('[data-bar]')).every(path => {
      const bar = path.getBoundingClientRect();
      return bar.left >= rect.left - .1 && bar.right <= rect.right + .1;
    });
  })));
  await capture(data, 'history-90-days');
  await data.keyboard.press('Escape');
  assert(!await tooltip.isVisible());
  pass('Provider keys, three series, 90 daily groups at 320px and bounded tooltip');
  const tableToggle = data.locator('.viz-plot button');
  await tableToggle.click();
  assert.equal(await data.locator('.viz-grid tbody tr').count(), 90);
  await tableToggle.click();
  await data.locator('.viz-picker').selectOption('codex');
  await data.locator('[data-threshold=weekly]').waitFor();
  await data.locator('[aria-controls=history-windows-title]').click();
  await focused(data, '#history-windows-title');
  await data.locator('.viz-filter button').last().click();
  assert.equal(await data.locator('[data-window=fiveHour]').count(), 0);
  assert(await data.locator('[data-window=weekly]').count() > 0);
  const grid = data.locator('.viz-windows .viz-table-scroll');
  await grid.press('ArrowRight');
  await data.waitForFunction(() => document.querySelector('.viz-table-scroll').scrollLeft > 0);
  assert.equal(await data.locator('main').evaluate(el => el.scrollLeft), 0);
  await grid.press('ArrowDown');
  await data.waitForFunction(() => document.querySelector('.viz-table-scroll').scrollTop > 0);
  await grid.evaluate(el => { el.scrollLeft = el.scrollWidth; });
  await settle(data);
  const corner = await grid.locator('th').first().boundingBox();
  const container = await grid.boundingBox();
  assert(Math.abs(corner.x - container.x) <= 1 && Math.abs(corner.y - container.y) <= 1);
  await capture(data, 'history-window-filter');
  pass('Daily data table, narrow source change, window filter and keyboard table scroll');
  await data.close();

  const many = await open('history', 760, 520, { many: true, locale: 'ru-RU', theme: 'dark' });
  await many.locator('.viz-picker').selectOption('dsh-3');
  await many.waitForFunction(() => fixture.calls.some(([cmd, arg]) => cmd === 'get_usage_history' && arg.series === 'dsh-3'));
  await many.locator('[data-series=weekly]').waitFor();
  await capture(many, 'history-multi-ru');
  pass('Multiple DSH histories remain individually selectable');
  await many.close();

  const noData = await open('history', 360, 640, { empty: true, settings: { recordUsageHistory: false } });
  await noData.locator('.viz-empty').waitFor();
  assert.equal(await noData.locator('[role=status]').count(), 2);
  assert.equal(await noData.locator('[data-series]').count(), 0);
  await capture(noData, 'history-empty');
  await noData.close();
  const failure = await open('history', 760, 520, { failHistory: true });
  await failure.locator('[role=alert] button').click();
  await failure.locator('[data-series=weekly]').waitFor();
  assert(!await failure.locator('[role=alert]').count());
  await failure.close();
  pass('Empty and disabled history, failed read and retry without stale charts');

  const tray = await open('tray-menu', 320, 260, { locale: 'en-US', theme: 'dark' });
  await tray.keyboard.press('End');
  await focused(tray, '[role=menu] > button:last-child');
  assert(await tray.locator('main').evaluate(el => el.scrollTop > 0));
  await tray.keyboard.press('Home');
  await focused(tray, '[role=menu] > button:first-child');
  const layout = () => tray.evaluate(() => fixture.calls.filter(([cmd]) => cmd === 'layout_tray_menu').at(-1)[1]);
  const compact = await layout();
  await tray.evaluate(() => fixture.emit('update_snapshot', { revision: 2, checked: true, ready: true, installing: false,
    progress: null, error: null, available: { version: '2.0.0', currentVersion: '1.0.0' } }));
  await tray.waitForFunction(height => fixture.calls.some(([cmd, args]) =>
    cmd === 'layout_tray_menu' && args.heightLogical > height), compact.heightLogical);
  const expanded = await layout();
  assert(expanded.widthLogical >= 280 && expanded.widthLogical <= 500);
  await tray.setViewportSize({ width: Math.ceil(expanded.widthLogical), height: Math.ceil(expanded.heightLogical) });
  await capture(tray, 'tray-dark-update');
  await tray.locator('[role=menuitemcheckbox]').first().press('Enter');
  await saved(tray, 'autoEdgeHide', false);
  await tray.keyboard.press('Escape');
  await command(tray, 'dismiss_tray_menu');
  const dismissal = await tray.evaluate(() => fixture.calls.filter(([cmd]) => cmd === 'dismiss_tray_menu').at(-1)[1]);
  assert.deepEqual(dismissal, { generation: 1, page: 1 });
  assert(!(await calls(tray)).includes('plugin:window|hide'));
  assert(!(await calls(tray)).includes('exit_app'));
  await tray.close();
  pass('Clamped tray scrolling, relayout for an update, saved switch and Escape');

  const main = await open('', 900, 240, { expired: true });
  await command(main, 'dock_window_resized');
  await main.locator('.overlay-provider').click();
  await command(main, 'cycle_display_provider');
  await main.locator('[data-attention="sign-in"] .overlay-attention').waitFor();
  assert(!(await calls(main)).includes('start_dragging'));
  const capsule = main.locator('.overlay-capsule');
  await capsule.click({ position: { x: 110, y: 40 }, button: 'right' });
  await command(main, 'show_overlay_menu');
  await capsule.click({ position: { x: 110, y: 40 } });
  await command(main, 'start_dragging');
  await main.close();
  pass('Provider logo isolates drag, sign-in warning, context menu and drag command');

  const blank = await open('', 900, 240, {
    usage: { fiveHourRemainingPercent: null, weekRemainingPercent: 0 },
    settings: { showCredits: false, scalePercent: 100 },
  });
  assert.equal(await blank.locator('.overlay-meter.overlay-unknown span').count(), 0);
  assert.equal((await blank.locator('.overlay-meter.overlay-low span').boundingBox()).width, 0);
  const bounds = await blank.locator('.overlay-capsule').boundingBox();
  await blank.setViewportSize({ width: Math.ceil(bounds.width), height: Math.ceil(bounds.height) });
  await capture(blank, 'overlay-missing-zero');
  await blank.close();
  pass('Missing and exhausted readings stay distinct');

  for (const edge of ['left', 'right', 'top', 'bottom']) {
    const vertical = edge === 'left' || edge === 'right';
    const width = vertical ? 46 : 100, height = vertical ? 100 : 46;
    const pill = await open('', width, height, { edge, settings: { scalePercent: 100 }, dpr: 2 });
    const host = pill.locator('.overlay-pill-host');
    assert.deepEqual(await host.boundingBox(), { x: 0, y: 0, width, height });
    assert.equal(await host.locator('[role=progressbar]').count(), 2);
    assert.equal(await host.locator('.overlay-pill-tick').count(), 18);
    await pill.emulateMedia({ reducedMotion: 'reduce' });
    assert.equal(await host.locator('.overlay-pill-fill').first().evaluate(el => getComputedStyle(el).transitionDuration), '0s');
    await host.hover();
    await command(pill, 'dock_mouse_enter');
    await host.click({ button: 'right' });
    await command(pill, 'show_overlay_menu');
    await capture(pill, 'edge-' + edge);
    if (vertical) {
      await pill.emulateMedia({ forcedColors: 'active', colorScheme: edge === 'left' ? 'light' : 'dark' });
      assert(await host.locator('.overlay-pill-track').evaluateAll(tracks => tracks.every(el => {
        const fill = getComputedStyle(el.querySelector('.overlay-pill-fill'));
        const tick = getComputedStyle(el.querySelector('.overlay-pill-tick'));
        return getComputedStyle(el).backgroundColor !== fill.backgroundColor && tick.backgroundImage !== 'none';
      })));
      await capture(pill, 'edge-contrast-' + edge);
    }
    await pill.close();
  }
  pass('Four dock edges, exact tiny hosts, hover, right click and percentage grid');
  const depleted = await open('', 100, 46, { edge: 'bottom', dpr: 2, settings: { scalePercent: 100 },
    usage: { fiveHourRemainingPercent: null, weekRemainingPercent: 0 } });
  await depleted.emulateMedia({ forcedColors: 'active', colorScheme: 'dark' });
  const track = state => depleted.locator('[data-quota-state=' + state + ']');
  assert(await track('unknown').evaluate(el => getComputedStyle(el).backgroundImage.includes('repeating-linear-gradient')));
  assert(await track('exhausted').evaluate(el =>
    getComputedStyle(el, '::after').borderColor !== getComputedStyle(el).backgroundColor));
  await capture(depleted, 'edge-contrast-missing-zero');
  await depleted.close();
  pass('Forced colors preserve fills, tick marks, missing-data hatch and exhausted marker');
};
