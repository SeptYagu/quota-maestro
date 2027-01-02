const fs = require('node:fs');
const { run, variants, languages } = require('./run.cjs');
const boundsOnly = process.argv.includes('--bounds');
const keyFor = row => [row.provider, row.overlayLayout, row.mode, row.burn, row.credit].join('/');
const reference = boundsOnly ? null : new Map(require('./overlay-bounds.json').map(row => [keyFor(row), row]));

run('output/display-qa', async (browser, openPage) => {
        const results = [];
        const failures = [];
        const bounds = new Map();
        for (const dpr of variants([1, 1.75])) {
            const context = await browser.newContext({ viewport: { width: 1600, height: 1000 }, deviceScaleFactor: dpr });
            const page = await openPage(context);
            for (const fixture of ['normal', 'full', 'argon'])
              for (const language of variants(languages))
                for (const overlayLayout of variants(['grouped', 'stacks']))
                    for (const mode of variants(['both', 'weeklyOnly', 'fiveHourOnly']))
                        for (const burn of variants([true, false]))
                            for (const credit of variants([true, false]))
                                for (const scale of variants([100, 250])) {
                                    const provider = fixture === 'argon' ? 'antigravity' : 'codex';
                                    const settings = { provider, language, overlayLayout, providerPreferences: { [provider]: { quotaDisplayMode: mode } }, showBurnRate: burn, showCredits: credit, scalePercent: scale };
                                    await page.evaluate(({ settings, fixture }) => window.qa.render(settings, null, false, 'overlay', fixture), { settings, fixture });
                                    const metrics = await page.evaluate(() => { const e = document.querySelector('.overlay-capsule'); const r = e.getBoundingClientRect(); return { width: r.width, height: r.height, groups: document.querySelectorAll('.overlay-quota').length, dividers: document.querySelectorAll('.overlay-divider').length, rateSpans: document.querySelectorAll('.overlay-burn-rate').length, clipped: [...e.querySelectorAll('span')].some(s => { const a = s.getBoundingClientRect(); return a.right > r.right + .1 || a.bottom > r.bottom + .1; }) }; });
                                    const item = { fixture, ...settings, dpr, ...metrics };
                                    results.push(item);
                                    const groups = mode === 'both' ? 2 : 1;
                                    if (metrics.groups !== groups || metrics.width <= 0 || metrics.height <= 0 || metrics.clipped)
                                        failures.push(item);
                                    // No native size formula here. The Rust regression consumes
                                    // measured CSS maxima, normalized only for the user's zoom.
                                    const key = keyFor({ provider, overlayLayout, mode, burn, credit });
                                    const row = bounds.get(key) ?? { provider, overlayLayout, mode, burn, credit, groups, width: 0, height: 0 };
                                    row.width = Math.max(row.width, Math.ceil(metrics.width * 100 / scale));
                                    row.height = Math.max(row.height, Math.ceil(metrics.height * 100 / scale));
                                    bounds.set(key, row);
                                    if (!boundsOnly && dpr === 1 && language === 'en-US' && scale === 100 && credit && burn)
                                        await page.locator('.overlay-capsule').screenshot({ path: `output/display-qa/${overlayLayout}-${mode}-${fixture}.png` });
                                }
            if (boundsOnly) { await context.close(); continue; }
            for (const edge of variants(['left', 'right', 'top', 'bottom']))
                for (const missing of [false, true]) {
                    await page.evaluate(({ edge, missing }) => window.qa.render({ language: 'zh-CN', providerPreferences: { codex: { quotaDisplayMode: 'weeklyOnly' } }, showPercentageGrid: true, scalePercent: 100 }, edge, missing), { edge, missing });
                    const pill = await page.evaluate(() => { const host = document.querySelector('.overlay-pill-host').getBoundingClientRect(), bar = document.querySelector('.overlay-pill-track').getBoundingClientRect(), bars = document.querySelector('.overlay-pill-bars').getBoundingClientRect(); return { host: { width: host.width, height: host.height }, thickness: Math.min(bar.width, bar.height), centered: Math.abs((bar.left + bar.right) / 2 - (bars.left + bars.right) / 2) < .1 && Math.abs((bar.top + bar.bottom) / 2 - (bars.top + bars.bottom) / 2) < .1, tracks: document.querySelectorAll('.overlay-pill-track').length, ticks: document.querySelectorAll('.overlay-pill-tick').length }; });
                    results.push({ edge, missing, dpr, ...pill });
                    if (!pill.centered || pill.thickness !== 9 || pill.tracks !== 1 || pill.ticks !== 9)
                        failures.push({ edge, missing, dpr, ...pill });
                    if (dpr === 1 && !missing)
                        await page.locator('.overlay-pill-host').screenshot({ path: `output/display-qa/pill-${edge}.png` });
                }
            for (const language of variants(languages))
              for (const edgeHide of [false, true])
                for (const size of variants([{ width: 960, height: 620 }, { width: 760, height: 500 }])) {
                    await page.setViewportSize(size);
                    await page.evaluate(({ language, edgeHide }) => window.qa.render({ language, autoEdgeHide: edgeHide, showPercentageGrid: true }, null, false, 'settings'), { language, edgeHide });
                    await page.locator('#settings-tab-overlay').click();
                    const m = await page.evaluate(() => {
                        const column = document.querySelector('[data-app-settings="overlay"]');
                        const panel = document.querySelector('.settings-content');
                        const accessible = [...column.querySelectorAll('input, select')].every(control => {
                            control.scrollIntoView({ block: 'nearest' });
                            const r = control.getBoundingClientRect();
                            const bounds = panel.getBoundingClientRect();
                            return r.left >= bounds.left - 1 && r.right <= bounds.right + 1 && r.top >= bounds.top - 1 && r.bottom <= bounds.bottom + 1;
                        });
                        panel.scrollTop = 0;
                        const descriptions = [...document.querySelectorAll('[aria-describedby]')].every(control =>
                            control.getAttribute('aria-describedby').split(' ').every(id => document.getElementById(id)?.textContent.length > 0));
                        return { rootScroll: document.documentElement.scrollHeight > innerHeight, accessible, descriptions,
                            horizontalOverflow: column.scrollWidth > column.clientWidth,
                            checks: column.querySelectorAll('input[type=checkbox]').length };
                    });
                    results.push({ language, dpr, edgeHide, size, settings: m });
                    if (m.checks !== (edgeHide ? 6 : 5) || !m.accessible || m.horizontalOverflow || !m.descriptions)
                        failures.push({ language, dpr, edgeHide, size, settings: m });
                    if (dpr === 1) {
                        if (edgeHide) await page.locator('[aria-labelledby="settings-behavior"] input').nth(1).scrollIntoViewIfNeeded();
                        await page.screenshot({ path: `output/display-qa/settings-${language}-${size.width}-${edgeHide ? 'edge' : 'free'}.png` });
                    }
                }
            for (const language of variants(languages))
              // Working protection says nothing. A problem is one line, in Settings and in the tray.
              for (const [fixture, expected] of [
                  ['normal', null], ['protection-requested', 'protectionSummaries.pauseRequested'], ['protection-low', 'protectionSummaries.quotaLow'],
                  ['protection-error', 'protectionReasons.bridgeUnavailable'], ['protection-retrying', 'protectionReasons.quotaReadRetrying'],
                  ['protection-quota-error', 'protectionReasons.quotaReadFailed'], ['protection-stale', 'protectionReasons.quotaStale'],
              ]) {
                for (const size of variants([{ width: 960, height: 620 }, { width: 760, height: 500 }])) {
                    await page.setViewportSize(size);
                    await page.evaluate(({ language, fixture }) => window.qa.render({ language, providerPreferences: { codex: { protectionEnabled: true } } }, null, false, 'settings', fixture), { language, fixture });
                    await page.locator('#settings-tab-codex').click();
                    const metrics = await page.evaluate(expected => {
                        const panel = document.querySelector('[data-protection-status]');
                        const column = document.querySelector('[data-provider-settings="codex"]');
                        panel?.scrollIntoView({ block: 'center' });
                        const r = column.getBoundingClientRect();
                        const overflow = [...column.querySelectorAll('input, button, summary, [data-protection-status]')]
                            .some(el => { const a = el.getBoundingClientRect(); return a.width > 0 && (a.left < r.left - 1 || a.right > r.right + 1); });
                        return { horizontalOverflow: overflow, rootScroll: document.documentElement.scrollHeight > innerHeight,
                            status: panel?.querySelector('[role=status]').textContent ?? null,
                            expected: expected && window.qa.text(expected),
                            actions: [...panel?.querySelectorAll('button') ?? []].map(button => button.textContent),
                            expectedActions: [window.qa.text('resumeChat'), window.qa.text('cancelResumePlans')] };
                    }, expected);
                    results.push({ protection: true, language, fixture, size, dpr, ...metrics });
                    const actions = fixture === 'protection-low' ? metrics.expectedActions : [];
                    if (metrics.horizontalOverflow || metrics.status !== metrics.expected || (expected && metrics.status === expected)
                        || JSON.stringify(metrics.actions) !== JSON.stringify(actions))
                        failures.push({ language, fixture, size, dpr, ...metrics });
                    if (dpr === 1 && ['protection-requested', 'protection-retrying'].includes(fixture))
                        await page.screenshot({ path: `output/display-qa/${fixture}-${language}-${size.width}.png` });
                }
                await page.setViewportSize({ width: 500, height: 620 });
                await page.evaluate(({ language, fixture }) => window.qa.render({ language, providerPreferences: { codex: { protectionEnabled: true } } }, null, false, 'tray', fixture), { language, fixture });
                const layout = await page.evaluate(() => window.qaTrayLayout);
                if (layout?.widthLogical) await page.setViewportSize({ width: Math.ceil(layout.widthLogical), height: 620 });
                const tray = await page.evaluate(expected => ({ width: innerWidth,
                    expected: expected && `${window.qa.text('providerCodex')} · ${window.qa.text(expected)}`,
                    horizontalOverflow: document.documentElement.scrollWidth > innerWidth,
                    status: document.querySelector('[role=status][aria-label]')?.textContent ?? null }), expected);
                results.push({ trayProtection: true, language, fixture, dpr, ...tray });
                if (tray.horizontalOverflow || tray.status !== tray.expected) failures.push({ language, fixture, dpr, ...tray });
              }
            await context.close();
        }
        const measured = [...bounds.values()];
        if (reference) for (const row of measured) {
            const previous = reference.get(keyFor(row));
            if (!previous || previous.width < row.width || previous.height < row.height || previous.groups !== row.groups)
                failures.push({ changedBounds: row, previous });
        }
        fs.writeFileSync('output/display-qa/overlay-bounds.json', '[\n' + measured.map(row => '  ' + JSON.stringify(row)).join(',\n') + '\n]\n');
        fs.writeFileSync('output/display-qa/results.json', JSON.stringify({ cases: results.length, failures, results }, null, 2));
        console.log(JSON.stringify({ cases: results.length, failures }, null, 2));
        process.exitCode = failures.length ? 1 : 0;
    return results.length;
}).catch(error => { console.error(error); process.exitCode = 1; });
