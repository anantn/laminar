// What browsers read that can't show the picture. Never a blank page.
//   node clients/web/unable.mjs
import { cp, readFile, rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { browser, desk, finish, HOST, out, PAGE, pair, run, wait } from './desk.mjs';

// The page, with one of its files changed for the case.
const folder = join(out, 'page');
const change = (file, f) => async () => writeFile(join(folder, file), f(await readFile(join(folder, file), 'utf8')));
const cases = {
  'too old': { page: (p) => p.addInitScript(() => { delete globalThis.VideoDecoder; }) },
  'no script': { file: change('main.js', () => 'const a = ;') },
  // Only a Mac host from before it could send H.264 gets a browser here.
  'no HEVC': { file: change('worker.js', (s) => s.replace("await decodes('hvc1.1.6.L153.B0')", 'true')), pairs: true },
  'no WebGL': { file: change('worker.js', (s) => `${s}\nOffscreenCanvas.prototype.getContext = () => null;`), clicks: true },
};
try {
  process.env.NO_HEVC = '1';
  await desk();
  await cp('clients/web/web', folder, { recursive: true });
  run('laminar-web', '--listen', PAGE, '--page', folder, `Desk=${HOST}`);
  for (const [name, { page: prepare, file, pairs, clicks }] of Object.entries(cases)) {
    await rm(folder, { recursive: true });
    await cp('clients/web/web', folder, { recursive: true });
    await file?.();
    const { page, close } = await browser(prepare);
    if (clicks) await page.getByRole('button', { name: 'Desk' }).click();
    if (pairs) await pair(page, 20000).then(() => { throw new Error('it showed a picture'); }, () => {});
    const says = await wait(`words for ${name}`, async () => {
      const [text, seen] = await page.locator('#note').evaluate((e) => [e.textContent, !e.firstElementChild || getComputedStyle(e.firstElementChild).opacity === '1']);
      return seen && /browser|https/.test(text) && text;
    }, 15000);
    await page.screenshot({ path: join(out, `unable-${name.replace(' ', '-')}.png`) });
    console.log(`${name}: ${says}`);
    await close();
  }
} catch (e) { process.exitCode = 1; console.log(e); } finally { await finish(); }
