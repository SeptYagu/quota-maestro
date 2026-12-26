const fs = require('node:fs');
const { run, variants, languages } = require('./run.cjs');

run('output/carousel-qa', async (browser, openPage) => {
    let count=0;
    for(const dpr of variants([1,1.75]))for(const theme of variants(['light','dark'])){
      const context=await browser.newContext({viewport:{width:2200,height:1000},deviceScaleFactor:dpr,colorScheme:theme});const page = await openPage(context);
      for(const language of variants(languages))for(const overlayLayout of variants(['grouped','stacks']))for(const showProviderLogo of variants([true,false])){
        for(const provider of ['codex','claude','dsh','antigravity']){
          const sizes=[];
          for(const quotaCarouselEnabled of [false,true]){
            await page.evaluate(s=>window.qa.render(s,null,false,'overlay','carousel'),{provider,language,overlayLayout,showProviderLogo,quotaCarouselEnabled,scalePercent:175});
            const m=await page.evaluate(()=>{
              const capsule=document.querySelector('.overlay-shell > .overlay-capsule'),r=capsule.getBoundingClientRect();
              const stable=capsule.cloneNode(true);stable.querySelectorAll('.overlay-countdown').forEach(el=>el.textContent='COUNTDOWN');
              return {width:r.width,height:r.height,markup:stable.innerHTML,label:!!capsule.querySelector('.overlay-source-label'),
                clipped:[...capsule.querySelectorAll('span,button')].some(el=>{const b=el.getBoundingClientRect();return b.left<r.left-.2||b.right>r.right+.2||b.bottom>r.bottom+.2;})};
            });
            if(m.clipped||m.label)throw Error(JSON.stringify({dpr,theme,language,overlayLayout,showProviderLogo,provider,quotaCarouselEnabled,...m}));sizes.push(m);count++;
          }
          if(Math.abs(sizes[0].width-sizes[1].width)>1||Math.abs(sizes[0].height-sizes[1].height)>1||sizes[0].markup!==sizes[1].markup)throw Error('Carousel toggle changes capsule: '+JSON.stringify({provider,sizes}));
        }
        if(dpr===1&&theme==='dark'&&language==='zh-CN'&&overlayLayout==='grouped'&&!showProviderLogo)await page.screenshot({path:'output/carousel-qa/no-logo-zh-dark.png'});
      }
      for (const edge of ['left', 'right', 'top', 'bottom']) for (const scalePercent of variants([100, 250])) {
        const horizontal = edge === 'top' || edge === 'bottom';
        const scale = scalePercent / 100;
        await page.setViewportSize({ width: (horizontal ? 100 : 46) * scale, height: (horizontal ? 46 : 100) * scale });
        for (const provider of ['codex', 'claude', 'dsh', 'antigravity']) {
          await page.evaluate(({ edge, provider, scalePercent }) => window.qa.render({
            provider, scalePercent, language: 'zh-CN', quotaCarouselEnabled: true,
            showProviderLogo: true, showPercentageGrid: true,
          }, edge, false, 'overlay', 'carousel'), { edge, provider, scalePercent });
          const fits = await page.evaluate(({ horizontal, provider, scale }) => {
            const logo = document.querySelector('.overlay-pill-logo svg');
            const tracks = [...document.querySelectorAll('.overlay-pill-track')];
            const mark = logo.getBoundingClientRect();
            const inside = r => r.left >= 0 && r.top >= 0 && r.right <= innerWidth && r.bottom <= innerHeight;
            return logo.dataset.provider === provider && inside(mark) && mark.width === 14 * scale &&
              tracks.length > 0 && tracks.every(track => {
                const bar = track.getBoundingClientRect();
                return inside(bar) && track.querySelectorAll('.overlay-pill-tick').length === 9 &&
                  Math.max(bar.width, bar.height) === 72 * scale &&
                  (horizontal ? mark.right < bar.left : mark.top > bar.bottom);
              });
          }, { horizontal, provider, scale });
          if (!fits) throw Error('Edge logo placement failed ' + JSON.stringify({ edge, provider, scale, dpr, theme }));
          if (dpr === 1 && provider === 'claude') {
            await page.screenshot({ path: `output/carousel-qa/${theme}-${edge}-${scalePercent}.png`, omitBackground: true });
          }
          count++;
        }
      }
      for (const language of variants(languages)) for (const [width, height] of [[1320, 800], [760, 500]]) {
        await page.setViewportSize({ width, height });
        await page.evaluate(language => window.qa.render({ language, quotaCarouselEnabled: true }, null, false, 'settings'), language);
        await page.locator('#settings-tab-rotation').click();
        const label = await page.evaluate(() => window.qa.text('quotaCarouselInterval'));
        if (!label || label === 'quotaCarouselInterval') throw Error('Missing slider label in ' + language);
        const slider = page.getByRole('slider', { name: label });
        if (await slider.getAttribute('min') !== '3' || await slider.getAttribute('max') !== '30' || await slider.getAttribute('step') !== '1')
          throw Error('Slider contract changed');
        await slider.scrollIntoViewIfNeeded();
        const fits = await slider.evaluate(el => {
          const box = el.getBoundingClientRect();
          const panel = el.closest('.settings-content');
          const bounds = panel.getBoundingClientRect();
          return panel.scrollWidth <= panel.clientWidth && box.left >= bounds.left - 1 && box.right <= bounds.right + 1
            && box.top >= bounds.top - 1 && box.bottom <= bounds.bottom + 1;
        });
        if (!fits || !await slider.isVisible()) throw Error('Slider unreachable ' + JSON.stringify({ language, width, height, theme, dpr }));
        if (language === 'zh-CN' && width === 1320 && dpr === 1 && theme === 'dark')
          await page.screenshot({ path: 'output/carousel-qa/settings-zh-dark.png' });
        count++;
      }
      await context.close();
    }
    fs.writeFileSync('output/carousel-qa/results.json',JSON.stringify({passed:count}));console.log(`Carousel QA: ${count} combinations passed`);
    return count;
}).catch(error => { console.error(error); process.exitCode = 1; });
