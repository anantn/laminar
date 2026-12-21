// A computer that answers but has its first picture only after 14 seconds: the page waits.
// One that isn't there at all is still given up.
//   node clients/web/late.mjs
import { rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { browser, desk, finish, HOST, out, PAGE, pair, run, wait } from './desk.mjs';

try {
  run('laminar-web', '--listen', PAGE, `Desk=${HOST}`);
  await desk();
  const { page } = await browser();
  await pair(page, 15000);
  await page.evaluate(() => globalThis.laminar.session.end({}));
  await wait('the list', () => page.locator('#start').isVisible());
  await writeFile(join(out, 'late'), '');
  const began = Date.now();
  await page.getByRole('button', { name: 'Desk' }).click();
  await wait('a late picture', () => page.locator('#view').isVisible(), 20000);
  const took = Date.now() - began;
  if (took < 13000) throw new Error(`the picture wasn't late: ${took} ms`);
  console.log(`a picture after ${took} ms: ok`);
} catch (e) {
  console.error(e);
  process.exitCode = 1;
} finally {
  await rm(join(out, 'late'), { force: true });
  await finish();
}
