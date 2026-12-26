const fs = require('node:fs');
const { run, variants, languages } = require('./run.cjs');

run('output/multi-provider-qa', async (browser, openPage) => {
    const results = []; const failures = [];
        for (const colorScheme of variants(['light', 'dark'])) for (const dpr of variants([1, 1.75])) {
            const context = await browser.newContext({ colorScheme, deviceScaleFactor: dpr, viewport: { width: 1600, height: 1000 } });
            const page = await openPage(context);
            for (const language of variants(languages)) {
                for (const overlayLayout of variants(['grouped', 'stacks'])) for (const scalePercent of variants([100, 250])) {
                    await page.setViewportSize({ width: 1600, height: 1000 });
                    await page.evaluate(settings => window.qa.render(settings, null, false, 'overlay', 'multi'), { provider: 'codex', language, overlayLayout, scalePercent,
                        providerPreferences: { codex: { quotaDisplayMode: 'weeklyOnly' }, claude: { quotaDisplayMode: 'both' },
                            dsh: { quotaDisplayMode: 'fiveHourOnly' }, antigravity: { quotaDisplayMode: 'auto' } } });
                    await page.evaluate(() => window.qaInvocations = []);
                    const order = ['claude', 'dsh', 'antigravity', 'codex']; const values = [41, 23, 55, 62];
                    for (let index = 0; index < 4; index++) {
                        const logo = page.locator('.overlay-provider');
                        if (index === 0) await logo.click();
                        else { await logo.focus(); await page.keyboard.press(index === 1 ? 'Enter' : 'Space'); }
                        await page.waitForFunction(provider => document.querySelector('.overlay-provider svg')?.getAttribute('data-provider') === provider, order[index]);
                        await page.waitForFunction(() => !document.querySelector('.overlay-provider').disabled);
                        const metrics = await page.evaluate(() => {
                            const capsule = document.querySelector('.overlay-capsule'); const rect = capsule.getBoundingClientRect();
                            const logo = capsule.querySelector('.overlay-provider'); const mark = logo.getBoundingClientRect();
                            return { groups: capsule.querySelectorAll(".overlay-quota").length, text: capsule.textContent, label: logo.getAttribute('aria-label'),
                                pointer: getComputedStyle(logo).pointerEvents,
                                clipped: [...capsule.querySelectorAll('span,button')].some(el => { const r = el.getBoundingClientRect(); return r.left < rect.left - .1 || r.right > rect.right + .1 || r.bottom > rect.bottom + .1; }),
                                drag: window.qaInvocations.includes('start_dragging'),
                                credits: Boolean(capsule.querySelector('.overlay-credit')),
                                mark: { width: mark.width, height: mark.height } };
                        });
                        const item = { colorScheme, dpr, language, overlayLayout, scalePercent, provider: order[index], ...metrics }; results.push(item);
                        if (metrics.groups !== [2, 1, 2, 1][index] || !metrics.text.includes(`${values[index]}%`) || metrics.pointer !== 'auto' || metrics.drag || metrics.clipped || /switchProviderHint|singleProviderHint/.test(metrics.label)
                            || metrics.credits !== (order[index] !== 'claude' && order[index] !== 'antigravity')) failures.push(item);
                    }
                    if (dpr === 1 && scalePercent === 100 && overlayLayout === 'grouped') await page.locator('.overlay-capsule').screenshot({ path: `output/multi-provider-qa/overlay-${language}-${colorScheme}.png` });
                }
                for (const size of variants([{ width:1320,height:800 },{ width: 960, height: 620 }, { width: 760, height: 500 }])) {
                    await page.setViewportSize(size);
                    await page.evaluate(language => window.qa.render({ language, provider: 'codex' }, null, false, 'settings'), language);
                    for (const provider of ['codex', 'claude', 'dsh', 'antigravity']) {
                        await page.locator(`#settings-tab-${provider}`).click();
                        await page.locator(`[data-provider-settings="${provider}"]`).scrollIntoViewIfNeeded();
                        const metrics = await page.evaluate(provider => {
                            const grid = document.querySelector(`[data-provider-settings="${provider}"]`);
                            // Controls inside details become reachable by opening
                            // the disclosure, rather than scrolling a closed one.
                            for (const details of grid.querySelectorAll('details')) details.open = true;
                            const panel = document.querySelector('.settings-content');
                            const overflow = grid.scrollWidth > grid.clientWidth;
                            const inaccessible = [];
                            const accessible = [...grid.querySelectorAll('input,select,button')].every(control => {
                                const column = panel;
                                control.scrollIntoView({ block: 'nearest' });
                                const r = control.getBoundingClientRect(), c = column.getBoundingClientRect();
                                const fits = r.left >= c.left - 1 && r.right <= c.right + 1 && r.top >= c.top - 1 && r.bottom <= c.bottom + 1;
                                if (!fits) inaccessible.push({ label: control.getAttribute('aria-label') || control.id || control.tagName, top: r.top, bottom: r.bottom, columnTop: c.top, columnBottom: c.bottom });
                                return fits;
                            });
                            panel.scrollTop = 0;
                            const ids = [...document.querySelectorAll('[id]')].map(el=>el.id);
                            return { display: document.querySelector('[aria-pressed=true]')?.closest('[data-provider-settings]')?.getAttribute('data-provider-settings') ?? null, configured: grid.getAttribute('data-provider-settings'), duplicateIds:ids.length!==new Set(ids).size, columns:document.querySelectorAll('[data-provider-settings]').length,
                                overflow, accessible, inaccessible, rootScroll: document.documentElement.scrollHeight > innerHeight,
                                missingTranslation: /monitorHealth\.|displayedProviderHint|monitorProvider|usageProviderHint/.test(grid.textContent) };
                        }, provider);
                        const item = { settings: true, colorScheme, dpr, language, provider, size, ...metrics }; results.push(item);
                        if (metrics.display !== (provider === 'codex' ? 'codex' : null) || metrics.configured !== provider || metrics.columns !== 1 || metrics.duplicateIds || metrics.overflow || !metrics.accessible || metrics.missingTranslation) failures.push(item);
                        if (dpr === 1 && size.width >= 960) await page.screenshot({ path: `output/multi-provider-qa/settings-${language}-${provider}-${size.width}-${colorScheme}.png` });
                    }
                }
            }
            await context.close();
        }
        fs.writeFileSync('output/multi-provider-qa/results.json', JSON.stringify({ cases: results.length, failures, results }, null, 2));
        console.log(JSON.stringify({ cases: results.length, failures: failures.length, examples: failures.slice(0, 3) }, null, 2));
        process.exitCode = failures.length ? 1 : 0;
    return results.length;
}).catch(error => { console.error(error); process.exitCode = 1; });
