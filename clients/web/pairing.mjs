// The three ways a page gets in: a code of its own typed at the host, the same
// after a wrong one, and the host's eight digits. Quick, and measures nothing.
//   node clients/web/pairing.mjs
import { join } from 'node:path';
import { browser, desk, finish, HOST, out, PAGE, pair, run, stop, wait } from './desk.mjs';

try {
  run('laminar-web', '--listen', PAGE, `Desk=${HOST}`);
  for (const way of ['', 'WRONG_CODE', 'OLD_CODE']) {
    const host = await desk();
    const { page, close } = await browser();
    if (way) process.env[way] = '1';
    await pair(page, 15000, join(out, `pairing${way && `-${way}`}.png`));
    delete process.env[way];
    // It is kept: a second visit asks for nothing.
    await page.evaluate(() => globalThis.laminar.session.end({}));
    await wait('the list', () => page.locator('#start').isVisible());
    await page.getByRole('button', { name: 'Desk' }).click();
    await wait('a picture without a code', () => page.locator('#view').isVisible(), 15000);
    console.log(`${way || 'its own code'}: ok`);
    await close();
    await stop(host);
  }
} catch (e) {
  console.error(e);
  process.exitCode = 1;
} finally {
  await finish();
}
