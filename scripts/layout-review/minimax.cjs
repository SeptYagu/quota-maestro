const assert = require('node:assert/strict');

// Compare with an equally wide paid balance on the normal Codex surface.
// Bonus credits must use the existing metadata row in both layouts.
module.exports = async ({ open, capture, selectPage, settle }) => {
  const providerPreferences = { minimax: { monitorEnabled: true, protectionEnabled: true } };
  for (const overlayLayout of ['grouped', 'stacks']) {
    let baseline;
    for (const provider of ['codex', 'minimax']) {
      const page = await open('', 900, 240, {
        theme: overlayLayout === 'grouped' ? 'light' : 'dark',
        settings: { provider, overlayLayout, providerPreferences },
        usage: provider === 'minimax' ? { weekUnlimited: true, weekRemainingPercent: null,
          weekResetsAt: null, weekBurnRatePerHour: null, bonusCreditsDisplay: '800.00' } : {},
      });
      const capsule = page.locator('.overlay-capsule');
      await capsule.locator('.overlay-credit').waitFor();
      await settle(page);
      const box = await capsule.boundingBox();
      console.log(provider, overlayLayout, box.width, box.height);
      const count = await capsule.locator('.overlay-divider').count();
      if (provider === 'codex') baseline = { height: box.height, count };
      else {
        assert.equal(count, baseline.count);
        assert(Math.abs(box.height - baseline.height) <= 1, 'unexpected additional row');
        assert.equal(await capsule.locator('.overlay-credit').count(), 1);
        assert.match(await capsule.innerText(), /BCR 800\.00/);
        assert.match(await capsule.innerText(), /∞/);
        await page.setViewportSize({ width: Math.ceil(box.width), height: Math.ceil(box.height) });
        await capture(page, 'minimax-' + overlayLayout);
      }
      await page.close();
    }
  }
  // Five histories automatically select the existing dropdown, even on desktop.
  const history = await open('history', 1040, 760, { settings: { providerPreferences } });
  const picker = history.locator('.viz-picker');
  await picker.selectOption('minimax');
  await history.waitForFunction(() => fixture.calls.some(([cmd, arg]) =>
    cmd === 'get_usage_history' && arg.series === 'minimax'));
  await history.locator('[data-threshold=weekly]').waitFor();
  assert.equal(await picker.inputValue(), 'minimax');
  await history.getByText('按未取整的剩余额度判断。', { exact: false }).waitFor();
  await capture(history, 'minimax-history');
  await history.close();
  for (const width of [960, 360]) {
    const page = await open('settings', width, 740, { settings: { provider: 'minimax', providerPreferences } });
    await selectPage(page, 'minimax');
    await page.locator('[data-provider-settings="minimax"] details.settings-disclosure summary').first().click();
    await page.locator('#minimax-message').waitFor();
    await settle(page);
    assert(await page.locator('.settings-content').evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await capture(page, 'minimax-settings-' + width);
    await page.close();
  }
};
