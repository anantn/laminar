import { test } from 'node:test';
import assert from 'node:assert/strict';
import { chromium } from 'playwright';

test('portrait, folded and landscape scenes fit the viewport', async (t) => {
  const browser = await chromium.launch();
  t.after(() => browser.close());
  const page = await browser.newPage({ offline: true });
  await page.goto(new URL('pages/index.html', import.meta.url).href);
  for (const [width,height] of [[320,600],[393,852],[669,951],[951,669],[852,393],[1280,800],[1920,1080]]) {
    await page.setViewportSize({width,height});
    for (const scene of ['typing','terminal','scroll-code','web-video','runway','idle','document','chat','window-move','dashboard','photos']) {
      const failures = await page.evaluate(async (scene) => {
        const jpeg = document.createElement('canvas').toDataURL('image/jpeg').split(',')[1];
        await window.render({scene,tick:34,ms:3000,part:0,jpeg});
        const bad = [];
        for (const el of document.querySelectorAll('section,pre,.logs,header,.player,.window,.thread,.compose,canvas,.card,article')) {
          const box = el.getBoundingClientRect();
          if (box.left < -1 || box.right > innerWidth+1 || el.scrollWidth > el.clientWidth+1)
            bad.push([el.className || el.tagName,box.left,box.right,el.scrollWidth,el.clientWidth]);
        }
        if (scene === 'scroll-code' && document.querySelector('section').scrollTop !== 360) bad.push('timing');
        if (scene === 'typing' && document.querySelector('.caret').getBoundingClientRect().bottom > innerHeight)
          bad.push('caret');
        return bad;
      },scene);
      assert.deepEqual(failures,[],width+' '+scene+' '+JSON.stringify(failures));
    }
  }
});

test('runway motion is deterministic and the HUD advances', async (t) => {
  const browser = await chromium.launch();
  t.after(() => browser.close());
  const page = await browser.newPage({offline:true});
  await page.goto(new URL('pages/index.html', import.meta.url).href);
  const result = await page.evaluate(async () => {
    async function draw(tick) {
      await window.render({scene:'runway',tick,ms:1000*tick/60});
      const canvas = document.querySelector('canvas');
      const hud = canvas.getContext('2d').getImageData(24,24,480,68).data.join();
      return {hud, image:canvas.toDataURL().split(',')[1]};
    }
    const start = await draw(0), next = await draw(1), later = await draw(30);
    return [start.image !== next.image, start.hud === next.hud, later.hud !== start.hud,
      window.runwayFrame(0) === start.image];
  });
  assert.deepEqual(result,[true,true,true,true]);
});
