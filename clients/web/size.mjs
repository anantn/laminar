// What the page shows all through a change of the window's size: the last picture,
// then the new one, and never black or a mix of the two.
//   node clients/web/size.mjs
import { mkdir, rm } from 'node:fs/promises';
import { join } from 'node:path';
import { browser, desk as start, finish, HOST, out, PAGE, pair, pause, run } from './desk.mjs';

const folder = join(out, 'size');
try {
  await rm(folder, { recursive: true, force: true });
  await mkdir(folder, { recursive: true });
  await start();
  run('laminar-web', '--listen', PAGE, `Desk=${HOST}`);
  const { page } = await browser();
  await pair(page, 20000);
  await pause(2500);
  const rows = [];
  for (const [width, height] of [[1500, 900], [1100, 700], [1280, 800]]) {
    await page.setViewportSize({ width, height });
    const began = Date.now();
    let i = 0;
    while (Date.now() - began < 3500) {
      const at = Date.now() - began, name = `${width}-${String(i++).padStart(2, '0')}.png`;
      await page.screenshot({ path: join(folder, name) });
      const s = await page.evaluate(() => ({ size: laminar.session?.size, shown: laminar.session?.shown }));
      rows.push([name, at, `${s.size}`, !!s.shown].join(' '));
      await pause(40);
    }
  }
  console.log(rows.join('\n'));
} catch (e) { console.log(e); process.exitCode = 1; }
await finish();
