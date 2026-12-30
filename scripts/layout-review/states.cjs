const assert = require('node:assert/strict');

// Reduced IPC fixture from presentation::Cache at e210a02. The native tests in
// presentation/availability.rs own the grace counter. Never count React renders as observations.
// Event, fetchedAt, 5H, WK, autoQuotaLayout.
const frames = [
  ['no-reading', 1798451100, null, null, 'both'],
  ['full', 1798451160, 76, 42, 'both'],
  ['miss-one', 1798451220, null, 41, 'both'],
  ['same-second', 1798451220, null, 40, 'both'],
  ['miss-two', 1798451280, null, 39, 'both'],
  ['both-missing', 1798451340, null, null, 'both'],
  ['miss-three', 1798451400, null, 38, 'weeklyOnly'],
  ['both-missing-after-collapse', 1798451460, null, null, 'weeklyOnly'],
  ['restored-zero', 1798451460, 0, 37, 'both'],
  ['week-miss-one', 1798451520, 99, null, 'both'],
  ['week-miss-two', 1798451580, 89, null, 'both'],
  ['week-miss-three', 1798451640, 79, null, 'fiveHourOnly'],
  ['week-restored', 1798451700, 78, 100, 'both'],
];

module.exports = async ({ open, settle, selectPage, capture, report }) => {
  const pass = name => { report.interactions.push(name); console.log('PASS', name); };
  const saved = (page, key, expected) => page.waitForFunction(([k, v]) => fixture.settings[k] === v, [key, expected]);
  const calls = page => page.evaluate(() => fixture.calls.map(([key]) => key));
  const retry = await open('settings', 390, 650, { failSettings: true });
  await retry.locator('[role=alert]').waitFor();
  assert.equal(await retry.locator('.settings-content').count(), 0);
  await capture(retry, 'settings-read-error');
  await retry.evaluate(() => { window.scenario.failSettings = false; });
  await retry.locator('button').click();
  await retry.locator('.settings-picker').waitFor();
  assert(!(await calls(retry)).includes('patch_settings'));
  pass('Failed settings read, retry and recovery without overwriting preferences');
  await selectPage(retry, 'overlay');
  const layout = retry.locator('#overlay-layout');
  const notice = retry.locator('.settings-shell > [role=alert]');
  const patches = () => retry.evaluate(() => fixture.calls
    .filter(([cmd]) => cmd === 'patch_settings').map(([, args]) => args.patch));
  await retry.evaluate(() => { scenario.failPatch = true; });
  await layout.selectOption('stacks');
  await notice.waitFor();
  assert.equal(await notice.locator('code').innerText(), 'overlayLayout');
  assert.equal(await layout.inputValue(), 'grouped');
  assert(await notice.evaluate(el => el.scrollWidth === el.clientWidth));
  await capture(retry, 'settings-write-error');
  await notice.locator('button').first().press('Enter');
  await saved(retry, 'overlayLayout', 'stacks');
  await notice.waitFor({ state: 'detached' });
  assert.deepEqual(await patches(), [{ overlayLayout: 'stacks' }, { overlayLayout: 'stacks' }]);
  await retry.evaluate(() => { scenario.failPatch = true; });
  await layout.selectOption('grouped');
  await notice.locator('button').last().click();
  await notice.waitFor({ state: 'detached' });
  assert.equal(await layout.inputValue(), 'stacks');
  assert.equal((await patches()).length, 3);
  pass('Failed write shows the confirmed value, retries only its field, and discards without a second write');
  await retry.close();

  // The snapshot sent on failed refresh carries the last published sample and revision.
  const compact = { scalePercent: 100, showCredits: false, showBurnRate: false };
  const auto = await open('', 640, 100, { settings: compact, monitors: { codex: { usage: null } } });
  const readings = page => page.locator('.overlay-quota .overlay-value').allTextContents();
  const fit = async page => {
    const box = await page.locator('.overlay-capsule').boundingBox();
    await page.setViewportSize({ width: Math.ceil(box.width), height: Math.ceil(box.height) });
  };
  assert.deepEqual(await readings(auto), ['--%', '--%']);
  report.quotaStates = [];
  let revision = 1;
  const send = async (usage, health) => {
    await auto.evaluate(snapshot => fixture.emit('monitor_updated', snapshot),
      { provider: 'codex', sourceKey: 'codex', sourceGeneration: 1, revision: ++revision,
        available: true, monitorEnabled: true, health, usage });
    await settle(auto);
  };
  for (const [i, [tag, fetchedAt, five, week, layout]] of frames.entries()) {
    const usage = { fetchedAt, fiveHourRemainingPercent: five, weekRemainingPercent: week,
      autoQuotaLayout: layout, presentationRevision: i + 1, sourceKey: 'codex', sourceGeneration: 1,
      fiveHourResetsAt: 1798461780, weekResetsAt: 1798750800 };
    await send(usage, 'current');
    const visible = layout === 'both' ? [five, week] : [layout === 'weeklyOnly' ? week : five];
    const expected = visible.map(value => (value ?? '--') + '%');
    const actual = await readings(auto);
    assert.deepEqual(actual, expected, tag);
    const meters = await auto.locator('.overlay-meter').evaluateAll(els => els.map(el =>
      el.firstElementChild ? el.firstElementChild.style.width : null));
    assert.deepEqual(meters, visible.map(value => value === null ? null : value + '%'), tag);
    report.quotaStates.push({ tag, fetchedAt, layout, actual, meters });
    if (tag === 'full' || tag === 'miss-two') {
      await send(usage, 'failed');
      assert.deepEqual(await readings(auto), actual);
      report.quotaStates.push({ tag: 'failed-after-' + tag, fetchedAt, layout, actual });
    }
    if (['miss-two', 'miss-three', 'restored-zero', 'week-miss-three'].includes(tag)) {
      await fit(auto);
      await capture(auto, 'auto-' + tag);
    }
  }
  await auto.close();
  pass('Auto IPC replay in both directions, same-second correction, two missing, third hidden, zero restored, failed refresh retained');

  const offline = { settings: { ...compact, provider: 'dsh', quotaCarouselEnabled: false },
    monitors: { dsh: { usage: null, available: false, health: 'needsSetup' } },
    dsh: { connected: false, autoPhase: 'inactive', autoRevision: 1, accounts: [], sessions: [] } };
  const dsh = await open('', 640, 100, offline);
  assert.match(await dsh.locator('h1').innerText(), /DSH/);
  assert.deepEqual(await readings(dsh), ['--%', '--%']);
  await dsh.evaluate(() => fixture.emit('monitor_updated', { provider: 'codex', sourceKey: 'codex',
    sourceGeneration: 1, revision: 2, available: true, monitorEnabled: true, health: 'current',
    usage: { fetchedAt: 1798451999, fiveHourRemainingPercent: 99, weekRemainingPercent: 92 } }));
  await settle(dsh);
  assert.deepEqual(await readings(dsh), ['--%', '--%']);
  await fit(dsh);
  await capture(dsh, 'dsh-unavailable-overlay');
  await dsh.close();
  const setup = await open('settings', 760, 500, offline);
  await selectPage(setup, 'dsh');
  await setup.getByText('来源不可用或需要配置').waitFor();
  assert(await setup.locator('.source-title button').isDisabled());
  await capture(setup, 'dsh-unavailable-settings');
  assert(!(await calls(setup)).includes('patch_settings'));
  await setup.close();
  pass('Unavailable DSH shows placeholders even with new local Codex data, no provider change');

  const queued = {
    settings: { provider: 'dsh', dshInstanceId: 'lab', dshAccountId: 'lab-user',
      dshSessionIds: ['lab-01'], dshBaseUrl: 'https://quota-review.invalid',
      providerPreferences: { dsh: { protectionEnabled: true, monitorEnabled: true } } },
    dsh: { connected: true, autoPhase: 'ready', autoRevision: 1, connectionRevision: 1,
      instanceId: 'lab', activeAccountId: 'lab-user', accounts: [{ id: 'lab-user', label: 'Studio', active: true }],
      sessions: [{ id: 'lab-01', title: 'Interface review', busy: true }] },
    protection: { dsh: { enabled: true, summary: 'pauseRequested', mode: 'cooperative',
      quotaHealth: 'success', reason: null, acceptedRequestCount: 1, confirmedInterruptionCount: 0,
      targets: [{ periodId: 'lab-period', threadId: 'lab-01', active: true, phase: 'accepted',
        requestedAt: 1798450100, acceptedAt: 1798450101, interruptedAt: null }] } },
  };
  const requested = await open('settings', 360, 780, { ...queued, theme: 'dark' });
  await selectPage(requested, 'dsh');
  const status = requested.locator('[data-protection-status]');
  await status.getByText('已请求暂停，尚未确认停止').waitFor();
  await status.locator('summary').click();
  await status.getByText('已接收请求：1 · 已确认中断：0').waitFor();
  assert.match(await status.innerText(), /请求已接收，尚未确认停止/);
  assert.equal(await status.locator('button').count(), 0);
  await status.evaluate(el => el.scrollIntoView({ block: 'center' }));
  await capture(requested, 'dsh-pause-requested');
  assert(!(await calls(requested)).some(cmd => /^(patch_settings|resume_|pause_)/.test(cmd)));
  await requested.close();
  const tray = await open('tray-menu', 280, 460, queued);
  await tray.getByText('已请求暂停，尚未确认停止').waitFor();
  assert.match(await tray.locator('[role=status]').first().innerText(), /DSH/);
  await capture(tray, 'dsh-pause-tray');
  await tray.close();
  pass('A queued DSH request remains unconfirmed in Settings and in the tray, with no local resume actions');
};
