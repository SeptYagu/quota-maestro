const assert = require('node:assert/strict');
const { run, variants } = require('./run.cjs');

run('output/tray-viewport', async (browser, openPage) => {
    let count = 0;
    for (const colorScheme of ['dark', 'light']) {
        for (const deviceScaleFactor of variants([1, 1.5, 1.75])) {
            const context = await browser.newContext({ colorScheme, deviceScaleFactor, viewport: { width: 400, height: 650 } });
            const page = await openPage(context);
            // A protection warning adds a line above the menu.
            const show = fixture => page.evaluate(name => window.qa.render({ language: 'en-US',
                providerPreferences: { codex: { protectionEnabled: true } } }, null, false, 'tray', name), fixture);
            await show('normal');
            await page.waitForFunction(() => window.qaTrayLayout?.heightLogical > 0);
            const layout = () => page.evaluate(() => window.qaTrayLayout);
            const compact = await layout();
            await show('protection-low');
            await page.waitForFunction(height => window.qaTrayLayout.heightLogical > height, compact.heightLogical);
            const expanded = await layout();
            // Hold the larger native viewport after the menu contracts, adding
            // a pixel to represent DPI rounding. The remaining surface must be
            // painted the same color, not the WebView's default background.
            await page.setViewportSize({ width: 400, height: expanded.heightLogical + 1 });
            await show('normal');
            await page.waitForFunction(height => window.qaTrayLayout.heightLogical === height, compact.heightLogical);
            const surface = await page.getByRole('menu').evaluate(menu => {
                const viewport = menu.closest('main');
                const sample = document.elementFromPoint(20, innerHeight - 1);
                return {
                    statusInMenu: Boolean(menu.querySelector('[role="status"], [role="alert"]')),
                    hasGapBelowContent: innerHeight - menu.getBoundingClientRect().bottom > 20,
                    coversBottom: sample === viewport,
                    backgroundColor: getComputedStyle(viewport).backgroundColor,
                };
            });
            assert.deepEqual(surface, {
                statusInMenu: false,
                hasGapBelowContent: true,
                coversBottom: true,
                backgroundColor: colorScheme === 'dark' ? 'rgb(15, 23, 42)' : 'rgb(255, 255, 255)',
            }, `${colorScheme} at ${deviceScaleFactor}×`);

            // Native work-area clamp: the last row must still be reachable,
            // and changing only the viewport must not change the requested height.
            await page.setViewportSize({ width: 400, height: 260 });
            const exit = page.getByRole('menuitem', { name: 'Exit' });
            await exit.scrollIntoViewIfNeeded();
            assert.equal(await exit.evaluate(item => {
                const viewport = item.closest('[role="menu"]').closest('main');
                return viewport.scrollTop > 0 && item.getBoundingClientRect().bottom <= innerHeight;
            }), true, 'the menu viewport, not the document, scrolls to its last item');
            assert.equal((await layout()).heightLogical, compact.heightLogical);
            console.log(`PASS ${colorScheme} ${deviceScaleFactor}×: compact ${compact.heightLogical}, expanded ${expanded.heightLogical}, scroll viewport 260 CSS px`);
            await context.close();
            count++;
        }
    }
    return count;
}).catch(error => { console.error(error); process.exitCode = 1; });
