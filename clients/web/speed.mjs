// What a picture that fills the screen costs the page, at several sizes.
//   node clients/web/speed.mjs [WIDTHxHEIGHT...]
import { browser, desk as start, finish, HOST, PAGE, pair, pause, run, stop, wait } from './desk.mjs';
const sizes = process.argv.length > 2 ? process.argv.slice(2) : ['1920x1080', '2560x1440', '3840x2160'];
run('laminar-web', '--listen', PAGE, '--page', 'clients/web/web', `Desk=${HOST}`);
try {
  for (const size of sizes) {
    const [width, height] = size.split('x').map(Number);
    const desk = await start();
    const { page, close } = await browser(undefined, { viewport: { width, height } });
    await pair(page, 20000);
    const state = () => page.evaluate(() => ({ ...laminar.session.state, now: performance.now() }));
    await wait('control', async () => (await state()).controlling);
    await page.keyboard.press('F3');
    await pause(3000);
    const a = await state(), ages = [];
    for (let i = 0; i < 20; i++) { await pause(250); ages.push((await state()).age); }
    const b = await state();
    const n = b.presented - a.presented, s = (b.now - a.now) / 1000;
    console.log(size, `${b.width}x${b.height}`, b.codec, {
      'pictures/s': +(n / s).toFixed(1), 'decode, ms': +b.decodeMs.toFixed(1), 'age, ms': Math.round(ages.sort((x, y) => x - y)[10]),
      'Mb/s': +((b.bytes - a.bytes) * 8 / s / 1e6).toFixed(1),
      'ms a picture': Object.fromEntries(Object.keys(b.spent).map((k) => [k, +((b.spent[k] - a.spent[k]) / n).toFixed(2)])),
    });
    if (process.env.LOG) console.log(b);
    await close();
    await stop(desk);
  }
} catch (e) { process.exitCode = 1; console.log(e); } finally { await finish(); }
