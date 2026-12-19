// Fingers on a phone-sized page, against the made-up desktop on loopback.
//   node clients/web/touch.mjs
import { join } from 'node:path';
import { browser, desk as start, finish, HOST, out, PAGE, pair, pause, run, wait } from './desk.mjs';

let close, page;
const results = {};
try {
  const desk = await start();
  run('laminar-web', '--listen', PAGE, `Desk=${HOST}`);
  ({ page, close } = await browser(undefined, {
    viewport: { width: 402, height: 780 }, deviceScaleFactor: 2, hasTouch: true, isMobile: true,
  }));
  await pair(page);
  await wait('control', () => page.evaluate(() => laminar.session.state?.controlling));
  const [w, h, dense] = await page.evaluate(() => { const s = laminar.session.state; return [s.width, s.height, s.width / innerWidth]; });
  const devtools = await page.context().newCDPSession(page);
  const send = (type, ...points) => devtools.send('Input.dispatchTouchEvent', {
    type, touchPoints: points.map(([x, y], id) => ({ x, y, id })),
  });
  // One gesture: each step is where every finger is. Returns what the host did.
  const gesture = async (steps, { hold = 0, rest = 450 } = {}) => {
    const from = desk.log.length;
    await send('touchStart', ...steps[0]);
    await pause(hold);
    for (const s of steps.slice(1)) {
      await send('touchMove', ...s);
      await pause(16);
    }
    await send('touchEnd');
    await pause(rest);
    return [...desk.log.slice(from).matchAll(/input (\d+) (\S+) (\S+) (\d+) (\d+)/g)].map((m) => m.slice(1).map(Number));
  };
  const expect = (what, ok, got) => {
    if (!ok) throw new Error(`${what}: ${JSON.stringify(got)}`);
    results[what] = 'ok';
  };
  const path = (a, b, n = 8) => Array.from({ length: n + 1 }, (_, i) => a.map((p, f) => p.map((v, k) => v + (b[f][k] - v) * i / n)));
  const kinds = (got) => [...new Set(got.map((a) => a[0]))].join();
  // Where the page shows the pointer, in the host's pixels.
  const pointer = () => page.evaluate(() => laminar.session.place.slice(4, 6)).then(([x, y]) => [x * w, y * h]);
  const near = ([x, y], [a, b], by = 3) => Math.abs(x - a) <= by && Math.abs(y - b) <= by;

  // More, inside the page (ring.mjs has the menu itself).
  await page.evaluate(() => laminar.act('laminar'));
  await pause(100);
  await page.screenshot({ path: join(out, 'touch-more.png') });
  const more = await page.locator('#more').boundingBox();
  expect('More is whole on the page', more.y >= 0 && more.x >= 0 && more.x + more.width <= 402 && more.y + more.height <= 780, more);
  const quiet = await gesture([[[395, 770]]]);
  expect('a tap outside only closes it', !quiet.length && !await page.locator('#more').isVisible(), quiet);

  // An on-screen keyboard over all but the top 300 of 780. Search's field, high on
  // the desktop, shows above it, and two fingers get to the rest.
  const cover = async (covered) => {
    await page.evaluate((covered) => laminar.session.worker.postMessage({ do: 'window', window: [innerWidth, innerHeight, devicePixelRatio, covered] }), covered);
    await pause(150);
  };
  const row = (y) => page.evaluate((y) => { const [, top, , high] = laminar.session.place; return (top + y * high) * innerHeight; }, y);
  await gesture([[[200, 760]]]);
  await cover(480);
  expect('what was tapped is above the keyboard', await row(760 / 780) < 300, await row(760 / 780));
  await cover(0);
  await page.evaluate(() => laminar.act('search'));
  await cover(480);
  expect('so is the search', await row(0.25) > 0 && await row(0.25) < 300, await row(0.25));
  const slid = await gesture(path([[150, 280], [250, 280]], [[150, 80], [250, 80]]));
  expect('two fingers move it there', await row(0.25) < 0 && !slid.length, [await row(0.25), slid]);
  await cover(0);
  await page.evaluate(() => document.activeElement.blur());
  await pause(100);
  expect('and it is whole again', Math.abs(await row(0)) < 1, await row(0));

  const swap = async () => {
    await page.evaluate(() => laminar.act('pointer'));
    await pause(100);
  };

  // Touch comes first, as on the phones. Then the trackpad. The page sends one
  // click, and the host makes it a press of 50 ms (`Presses`, core/live/src/input.rs).
  let got = await gesture([[[100, 200]]]);
  const at = (a) => [a[1] / 65535 * w, a[2] / 65535 * h];
  expect('a touch clicks where it lands', kinds(got) === '8,6,7' && near(at(got[0]), [100 * dense, 200 * dense]), got);
  got = await gesture(path([[100, 400]], [[100, 250]]), { rest: 1500 });
  expect('a swipe scrolls', kinds(got) === '8,3' && got.some((a) => a[0] === 3 && a[2] < -5), got);
  got = await gesture(path([[100, 200]], [[200, 300]]), { hold: 600 });
  expect('hold, then slide, drags what is under the finger',
    kinds(got) === '8,6,7' && near(at(got.findLast((a) => a[0] === 8)), [200 * dense, 300 * dense]), got);
  await swap();
  got = await gesture(path([[100, 300]], [[160, 340]]));
  const moved = got.filter((a) => a[0] === 1).reduce((s, a) => [s[0] + a[1], s[1] + a[2]], [0, 0]);
  expect('a slide moves the pointer twice as far', kinds(got) === '1' && near(moved, [120, 80]), got);
  expect('the page draws the pointer there', near(await pointer(), [200 * dense + 120, 300 * dense + 80]), await pointer());
  got = await gesture([[[200, 500]]]);
  expect('a tap clicks', kinds(got) === '6,7' && got.every((a) => a[4] === 0), got);
  got = await gesture([[[200, 500], [260, 500]]]);
  expect('two fingers right-click', kinds(got) === '6,7' && got.every((a) => a[4] === 1), got);
  got = await gesture(path([[200, 500], [260, 500]], [[200, 400], [260, 400]]), { rest: 1500 });
  expect('two fingers scroll and coast', kinds(got) === '3' && got.some((a) => a[2] < -5) && got.length > 15, got);
  got = await gesture(path([[200, 500]], [[230, 500]]), { hold: 450 });
  expect('hold, then slide, drags', got[0][0] === 6 && got.at(-1)[0] === 7 && kinds(got) === '6,1,7', got);

  await swap();

  // Pinching twice as wide about a spot keeps that spot in place.
  got = await gesture(path([[70, 200], [130, 200]], [[20, 200], [180, 200]]));
  const [left, top, across] = await page.evaluate(() => laminar.session.place);
  expect('a pinch zooms and sends nothing', !got.length && across > 2, [got, across]);
  got = await gesture([[[100, 200]]]);
  expect('the pinched spot stays put', near(at(got[0]), [100 * dense, 200 * dense], 4 * dense), [at(got[0]), left, top]);
  await page.screenshot({ path: join(out, 'touch-zoom.png') });
  await gesture([[[200, 400], [260, 400]]], { rest: 80 });
  got = await gesture([[[200, 400], [260, 400]]]);
  expect('two taps with two fingers fit it again', !got.length && await page.evaluate(() => laminar.session.place[2]) === 1, got);

  // Typing. The field is what an on-screen keyboard fills.
  await page.evaluate(() => laminar.act('keyboard'));
  let from = desk.log.length;
  const typed = () => [...desk.log.slice(from).matchAll(/input (4|11|12) \S+ \S+ \d+ (\d+) (\d+)/g)].map((m) => m.slice(1).map(Number));
  await page.keyboard.insertText('Hi there');
  await page.keyboard.press('Backspace');
  await page.keyboard.press('Enter');
  await pause(200);
  const keys = String.fromCharCode(...typed().map((k) => k[1]));
  expect('typing, backspace and return', keys === 'Hi there\b\r', typed());
  // A keyboard that replaces a word it already typed. No page can make that up.
  if (!process.env.DRIVE) {
    from = desk.log.length;
    await devtools.send('Input.imeSetComposition', { text: 'teh', selectionStart: 3, selectionEnd: 3 });
    await devtools.send('Input.imeSetComposition', { text: 'the', selectionStart: 3, selectionEnd: 3 });
    await devtools.send('Input.insertText', { text: 'the ' });
    await pause(200);
    expect('a corrected word', String.fromCharCode(...typed().map((k) => k[1])) === 'teh\b\bhe ', typed());
  }
  from = desk.log.length;
  await page.locator('[data-hold="4"]').tap();
  await page.locator('[data-key="80"]').tap();
  await page.keyboard.insertText('c');
  await pause(200);
  expect('Ctrl holds for one key', JSON.stringify(typed()) === '[[11,224,4],[11,80,4],[12,80,4],[12,224,0],[4,99,0]]', typed());
  await page.screenshot({ path: join(out, 'touch-keys.png') });
  results.ok = true;
} catch (e) {
  results.error = e.message;
  await page?.screenshot({ path: join(out, 'touch-failed.png') }).catch(() => {});
  process.exitCode = 1;
} finally {
  console.log(JSON.stringify(results, null, 2));
  await close?.();
  await finish();
}
