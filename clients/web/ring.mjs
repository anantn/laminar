// The quick menu with a mouse, with keys and with a thumb, and Edit quick menu, against
// the made-up desktop on loopback.
//   node clients/web/ring.mjs
import { join } from 'node:path';
import { browser, desk as start, finish, HOST, out, PAGE, pair, pause, run, stop, wait } from './desk.mjs';

const results = {};
const expect = (what, ok, got) => {
  if (!ok) throw new Error(`${what}: ${JSON.stringify(got)}`);
  results[what] = 'ok';
};
let page, close;
try {
  let desk = await start();
  run('laminar-web', '--listen', PAGE, `Desk=${HOST}`);
  const since = (from) => [...desk.log.slice(from).matchAll(/input (\d+) (\S+) (\S+) (\d+) (\d+)/g)].map((m) => m.slice(1).map(Number));
  const keys = (from) => since(from).filter(([k]) => k === 11 || k === 12).map((a) => `${a[0] === 11 ? '+' : '-'}${a[4]}`).join(' ');
  const state = () => page.evaluate(() => laminar.session?.state);
  const shot = (name) => page.screenshot({ path: join(out, `${name}.png`) });
  const ring = () => page.locator('#menu .spot').evaluateAll((all) => all.map((b) => b.dataset.spot));
  const shown = () => page.evaluate(() => !document.querySelector('#menu').hidden && !document.querySelector('#menu').classList.contains('going'));
  const middle = async (id) => { const b = await page.locator(`#menu [data-spot="${id}"]`).boundingBox(); return [b.x + b.width / 2, b.y + b.height / 2]; };
  const taps = async () => {
    for (let i = 0; i < 2; i++) await page.keyboard.press(process.platform === 'darwin' ? 'Meta' : 'Control', { delay: 30 });
    await pause(80);
  };
  ({ page, close } = await browser());
  await pair(page);
  await wait('control', async () => (await state())?.controlling);
  const { mac } = await state();
  const windows = mac ? '+224 +82 -82 -224' : (await state()).windows ? '+227 +43 -43 -227' : '+226 +43 -43 -226';

  // A mouse.
  await page.mouse.move(500, 400);
  await taps();
  expect('two taps open it at the mouse', await shown() && await page.evaluate(() => document.querySelector('#menu .round').style.transform) === 'translate(500px, 400px)');
  expect('the usual spots', (await ring()).join() === 'lockMouse,fullScreen,windows,dictate,search,laminar', await ring());
  const names = () => page.locator('#menu .name').allTextContents();
  const said = await names();
  expect('names have their letter', ['Lock mouse (R)', 'Full screen (F)', 'Dictate (D)', 'Laminar'].every((n) => said.includes(n)), said);
  await page.evaluate(() => document.documentElement.requestFullscreen());
  await wait('it says what it does now', async () => (await names()).includes('Exit full screen (F)'));
  await page.evaluate(() => document.exitFullscreen());
  await wait('and again after leaving', async () => (await names()).includes('Full screen (F)'));
  const [x, y] = await middle('laminar');
  expect('Laminar is at the bottom', Math.abs(x - 500) < 1 && y > 460, [x, y]);
  await page.mouse.move(...await middle('windows'));
  await shot('ring');
  let from = desk.log.length;
  await page.mouse.down();
  await page.mouse.up();
  await wait('its keys', () => keys(from) === windows, 2000).catch(() => {});
  expect('a click does it, and is no click there', keys(from) === windows && !await shown() && !since(from).some(([k]) => k === 6 || k === 7), since(from));
  for (const [what, dx, dy] of [['the middle', 0, 0], ['outside', 300, 200]]) {
    await page.mouse.move(500, 400);
    await taps();
    from = desk.log.length;
    await page.mouse.click(500 + dx, 400 + dy);
    await pause(200);
    expect(`${what} closes it, unheard there`, !await shown() && !since(from).some(([k]) => k !== 8), since(from));
  }
  await page.mouse.move(500, 400);
  await taps();
  const name = await page.locator('#menu .name', { hasText: 'Laminar' }).boundingBox();
  await page.mouse.click(name.x + name.width / 2, name.y + name.height / 2);
  expect('a name counts as its spot: More', await page.locator('#more').isVisible());
  const rows = await page.locator('#rows button').evaluateAll((all) => all.map((b) => b.id.slice(4)));
  expect('More leaves out what is on the ring', !rows.some((r) => ['fullScreen', 'lockMouse', 'dictate'].includes(r)) && ['bandwidth', 'microphone', 'sound', 'editBar', 'end'].every((r) => rows.includes(r)), rows);
  await shot('ring-more');
  from = desk.log.length;
  await page.mouse.click(60, 700);
  await pause(200);
  expect('a click outside only closes More', !await page.locator('#more').isVisible() && !since(from).some(([k]) => k === 6), since(from));
  await page.mouse.click(60, 700);
  await wait('the next click', () => since(from).some(([k]) => k === 6));

  // Keys.
  await taps();
  from = desk.log.length;
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  expect('arrows and Return', await page.locator('#more').isVisible() && !keys(from), keys(from));
  await page.keyboard.press('Escape');
  await taps();
  from = desk.log.length;
  await page.keyboard.press('Escape');
  await pause(200);
  expect('Esc closes it, unheard there', !await shown() && !keys(from), keys(from));
  await taps();
  await page.keyboard.press('x');
  await wait('the x', () => /\+27/.test(keys(from)));
  expect('any other key closes it and goes there', !await shown());

  // Edit quick menu.
  await taps();
  await page.mouse.click(...await middle('laminar'));
  await page.locator('#row-editBar').click();
  await shot('edit');
  await page.locator('#edit .tile[data-spot="return"]').click();
  await page.locator('#edit .tile.new').click();
  await page.locator('#edit input').fill('Speaker');
  await page.locator('#edit [data-u="227"]').click();
  await page.locator('#edit [data-u="44"]').click();
  await page.locator('#edit [data-u="voice"]').click();
  await shot('edit-shortcut');
  await page.getByRole('button', { name: 'Add', exact: true }).click();
  const saved = () => page.evaluate(async () => (await import('./shortcuts.js')).spots(false));
  let menu = await saved();
  expect('what is added stands before Laminar', menu.length === 8 && menu[5] === 'return' && menu[7] === 'laminar', menu);
  await shot('edit-full');
  const box = async (id) => { const b = await page.locator(`#edit .round [data-spot="${id}"]`).boundingBox(); return [b.x + b.width / 2, b.y + b.height / 2]; };
  const drag = async (a, b) => { await page.mouse.move(...a); await page.mouse.down(); await page.mouse.move(...b, { steps: 6 }); await page.mouse.up(); };
  await drag(await box('return'), await box('lockMouse'));
  menu = await saved();
  expect('dragging moves it', menu[0] === 'return', menu);
  const [lx, ly] = await box('lockMouse');
  await drag([lx, ly], [lx + 260, ly - 20]);
  menu = await saved();
  expect('dragging out takes it off', menu.length === 7 && !menu.includes('lockMouse'), menu);
  const [mx, my] = await box('laminar');
  await drag([mx, my], [mx + 260, my]);
  expect('Laminar stays', (await saved()).at(-1) === 'laminar', await saved());
  await page.getByRole('button', { name: 'Done' }).click();
  await page.mouse.move(500, 400);
  await taps();
  from = desk.log.length;
  await page.locator('#menu .name', { hasText: 'Speaker' }).waitFor();
  await page.mouse.click(...await middle(menu.at(-2)));
  await wait('Speaker', () => keys(from) === '+227 +44 -44 -227', 2000).catch(() => {});
  expect('the shortcut presses its keys', keys(from) === '+227 +44 -44 -227', keys(from));
  await taps();
  await page.keyboard.press('r');
  await wait('the mouse to lock', () => page.evaluate(() => !!document.pointerLockElement), 2000);
  expect('a letter works though its spot is gone', true);
  await page.evaluate(() => document.exitPointerLock());
  await close();

  // A thumb, on a device that had a shortcut on the old bar.
  await stop(desk);
  desk = await start();
  ({ page, close } = await browser((p) => p.addInitScript(() => { localStorage['laminar.bar'] = JSON.stringify({ shown: ['keyboard', 's1'], shortcuts: [{ id: 's1', name: 'Speaker', keys: [227, 44], icon: 'voice' }] }); }), {
    viewport: { width: 402, height: 780 }, deviceScaleFactor: 2, hasTouch: true, isMobile: true, userAgent: 'Mozilla/5.0 (iPhone)',
  }));
  await pair(page);
  await wait('control', async () => (await state())?.controlling);
  const devtools = await page.context().newCDPSession(page);
  const send = (type, ...points) => devtools.send('Input.dispatchTouchEvent', { type, touchPoints: points.map(([x, y], id) => ({ x, y, id })) });
  const pull = async (...way) => {
    await send('touchStart', way[0]);
    for (const [i, b] of way.slice(1).entries()) for (let n = 1; n <= 8; n++) {
      await send('touchMove', way[i].map((v, k) => v + (b[k] - v) * n / 8));
      await pause(12);
    }
  };
  const lift = async () => { await send('touchEnd'); await pause(120); };
  const tap = async (p) => { await send('touchStart', p); await lift(); };
  await wait('the lesson', () => page.locator('#lesson').isVisible());
  await shot('lesson');
  from = desk.log.length;
  await pull([396, 400], [320, 400]);
  await lift();
  await shot('pulled');
  expect('a pull opens it and it waits', await shown() && (await ring()).join() === 'pointer,windows,dictate,search,keyboard,return,s1,laminar', await ring());
  expect('the lesson goes on', /Tap a spot/.test(await page.locator('#lesson').textContent()));
  const words = async () => `${await page.locator('#lesson b').textContent()} ${await page.locator('#pulls i').first().isVisible()}`;
  // Closed without a choice, the step stays and asks for another pull.
  await tap([200, 700]);
  expect('a wrong touch ends no lesson', await words() === 'Tap a spot true', await words());
  await pull([6, 400], [80, 400]);
  await lift();
  await tap(await middle('return'));
  await wait('Return', () => keys(from) === '+40 -40', 2000).catch(() => {});
  expect('a tap does it, and nothing else', keys(from) === '+40 -40' && since(from).length === 2 && !await shown(), since(from));
  from = desk.log.length;
  await pull([6, 400], [80, 400], [80, 400]);
  const at = await middle('windows');
  await send('touchCancel');
  await pause(200);
  expect('a touch taken away does nothing', !await shown() && !keys(from), since(from));
  from = desk.log.length;
  await pull([6, 400], [80, 400], at);
  await shot('lit');
  await lift();
  await wait('Switch windows', () => keys(from) === windows, 2000).catch(() => {});
  expect('in one go', keys(from) === windows, since(from));
  expect('the lesson is over, and says where it is', /menu false/.test(await words()) && await page.evaluate(() => localStorage['laminar.taught']) === '1', await words());
  await shot('taught');
  await page.locator('#lesson button').click();
  from = desk.log.length;
  await pull([6, 400], [80, 400], at, [80, 400]);
  await lift();
  expect('back to the middle closes it', !await shown() && !keys(from), since(from));
  from = desk.log.length;
  await tap([396, 300]);
  await wait('a tap at the edge', () => since(from).some(([k]) => k === 7), 2000);
  expect('a tap at the edge is the picture’s', true);
  from = desk.log.length;
  await pull([396, 500], [394, 350]);
  await lift();
  await pause(600);
  expect('so is a swipe along it', since(from).some(([k]) => k === 3) && !await shown(), since(from));
  await pull([396, 400], [320, 400]);
  await lift();
  await tap(await middle('laminar'));
  await shot('touch-more');
  from = desk.log.length;
  await tap([30, 40]);
  await pause(300);
  expect('a tap outside only closes More', !await page.locator('#more').isVisible() && !since(from).length, since(from));
  await pull([396, 400], [320, 400]);
  await lift();
  await tap(await middle('keyboard'));
  expect('Keyboard', await page.evaluate(() => document.activeElement.id === 'typing') && await page.locator('#keys').isVisible());
  results.ok = true;
} catch (e) {
  results.error = e.message;
  await page?.screenshot({ path: join(out, 'ring-failed.png') }).catch(() => {});
  process.exitCode = 1;
} finally {
  console.log(JSON.stringify(results, null, 2));
  await finish();
}
